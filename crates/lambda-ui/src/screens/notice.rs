//! The fault lines and the words for notices, reasons and objects.

use egui::{Align2, Pos2, Sense, Ui};
use lambda_model::{Edit, ObjectRef, Show, StripRef};
use lambda_protocol::{Failure, Limit, Reason, RefusalReason};

use crate::app::{Cx, HostNotice, NoticeLevel, Overlay};
use crate::mirror::{Notice, Rejection};
use crate::theme::widgets::{action, galley, paint_text};
use crate::theme::{Role, Token, space};

/// The operator name of an object: from the show, or from the edits that
/// were to create it.
pub fn object_name(show: Option<&Show>, edits: &[Edit], object: ObjectRef) -> String {
    let strip_name = |strip: StripRef| {
        show.and_then(|show| show.strip(strip).ok())
            .map(|strip| strip.name().to_owned())
            .or_else(|| {
                edits.iter().find_map(|edit| match edit {
                    Edit::AddChannel { channel, .. } if StripRef::Channel(channel.id) == strip => {
                        Some(channel.name.clone())
                    }
                    Edit::AddBus { bus, .. } if StripRef::Bus(bus.id) == strip => {
                        Some(bus.name.clone())
                    }
                    _ => None,
                })
            })
            .unwrap_or_else(|| "a removed strip".to_owned())
    };
    match object {
        ObjectRef::Channel(id) => strip_name(StripRef::Channel(id)),
        ObjectRef::Bus(id) => strip_name(StripRef::Bus(id)),
        ObjectRef::Fx(id) => {
            let existing = show.and_then(|show| {
                let kind = show.fx(id).ok()?.kind;
                Some((kind, show.fx_owner(id)?))
            });
            let new = || {
                edits.iter().find_map(|edit| match edit {
                    Edit::CreateFx { fx, slot } if fx.id == id => Some((fx.kind, slot.strip)),
                    _ => None,
                })
            };
            match existing.or_else(new) {
                Some((kind, strip)) => format!("{} on {}", kind.name(), strip_name(strip)),
                None => "an FX instance".to_owned(),
            }
        }
        ObjectRef::Scene(id) => show
            .and_then(|show| show.scene(id).ok())
            .map_or_else(|| "a scene".to_owned(), |scene| scene.name.clone()),
        ObjectRef::Template(id) => show
            .and_then(|show| show.templates.iter().find(|t| t.id == id))
            .map_or_else(|| "a template".to_owned(), |t| t.name.clone()),
    }
}

/// One rejection reason in words: the limit and the numbers.
pub fn reason_text(reason: &Reason) -> String {
    let (needed, available) = (reason.needed, reason.available);
    #[allow(
        clippy::cast_precision_loss,
        reason = "nanoseconds per block are small"
    )]
    let ms = |ns: u64| ns as f64 / 1_000_000.0;
    match reason.limit {
        Limit::DspBudget => format!(
            "DSP budget: needs {:.2} ms per block, the budget is {:.2} ms",
            ms(needed),
            ms(available)
        ),
        Limit::IoChannels => format!("I/O channels: needs {needed}, the backend has {available}"),
        Limit::Inserts => {
            format!("Insert positions: needs {needed}, the engine runs {available}")
        }
        Limit::BusInputs => {
            format!("Bus inputs: needs {needed} connections, the profile has {available}")
        }
        Limit::UnsupportedFx => "FX kind: this engine does not run it".to_owned(),
        Limit::Rate => format!("Rate: this engine does not run {needed} Hz"),
    }
}

/// The words of a notice: one line for the fault line, and every detail
/// for the details popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeText {
    /// The title, in the fault colour.
    pub title: &'static str,
    /// What the fault line says: the first reason, with at most two object
    /// names.
    pub line: String,
    /// Every reason in full, one per entry. Never empty.
    pub details: Vec<String>,
}

/// The object names that the fault line lists before it counts the rest.
const LINE_NAMES: usize = 2;

impl NoticeText {
    /// The words of `notice`, with object names from `show`.
    pub fn of(notice: &Notice, show: Option<&Show>) -> Self {
        let (title, message) = match notice {
            Notice::Rejected(rejection) => return Self::rejection(rejection, show),
            Notice::Invalid(error) => ("Not valid", error.to_string()),
            Notice::Stale => (
                "Not applied",
                "Another client changed the show first. Try again.".to_owned(),
            ),
            Notice::Failed(failure) => (
                "Failed",
                match failure {
                    Failure::ShowNotFound => "No stored show has this ID.",
                    Failure::Storage => "The engine could not store or read the show.",
                    Failure::ChunkOrder => "The transfer is out of order.",
                    Failure::BadDocument => "The document is not a show this engine reads.",
                    Failure::Unsupported => "The request has a value this engine does not support.",
                }
                .to_owned(),
            ),
            Notice::Refused(reason) => (
                "Refused",
                match reason {
                    RefusalReason::UnsupportedVersion => {
                        "The engine speaks another protocol version."
                    }
                    RefusalReason::Unauthorized => "This client is not paired with the engine.",
                }
                .to_owned(),
            ),
        };
        Self {
            title,
            line: message.clone(),
            details: vec![message],
        }
    }

    fn rejection(rejection: &Rejection, show: Option<&Show>) -> Self {
        let reason = |reason: &Reason, shown: Option<usize>| {
            let names: Vec<String> = reason
                .objects
                .iter()
                .map(|object| object_name(show, &rejection.edits, *object))
                .collect();
            if names.is_empty() {
                reason_text(reason)
            } else {
                let shown = shown.unwrap_or(names.len());
                format!(
                    "{}. Change {}",
                    reason_text(reason),
                    name_list(&names, shown)
                )
            }
        };
        let reasons = &rejection.rejected.reasons;
        Self {
            title: "Not admitted",
            line: reasons
                .first()
                .map(|first| reason(first, Some(LINE_NAMES)))
                .unwrap_or_default(),
            details: reasons.iter().map(|each| reason(each, None)).collect(),
        }
    }

    /// True if the line shows less than the details.
    pub fn has_more(&self) -> bool {
        self.details.len() > 1 || self.details.first() != Some(&self.line)
    }
}

/// Names as a list: `Vox`, `Vox and Bass`, `Vox, Bass and Keys`. After
/// `shown` names the rest is a count: `Vox, Bass and 10 more`.
fn name_list(names: &[String], shown: usize) -> String {
    if names.len() > shown + 1 {
        let (listed, rest) = names.split_at(shown);
        return format!("{} and {} more", listed.join(", "), rest.len());
    }
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [listed @ .., last] => format!("{} and {last}", listed.join(", ")),
    }
}

/// Paints one fault line in `ui`'s rectangle: `title` in `title_token`,
/// then `message`, cut with an ellipsis before the actions that
/// `add_actions` adds from the right. A hover on a cut message shows it
/// whole.
fn line(
    ui: &mut Ui,
    title: &str,
    title_token: Token,
    message: &str,
    add_actions: impl FnOnce(&mut Ui),
) {
    let rect = ui.max_rect().shrink2(egui::vec2(space::S16, 0.0));
    let mut actions = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    actions.spacing_mut().item_spacing.x = space::S8;
    add_actions(&mut actions);
    let actions_left = actions.min_rect().left();
    let title_rect = paint_text(
        ui,
        Pos2::new(rect.left(), rect.center().y),
        Align2::LEFT_CENTER,
        title,
        Role::Title,
        title_token,
        f32::INFINITY,
    );
    let left = title_rect.right() + space::S12;
    let galley = galley(
        ui,
        message,
        Role::Body,
        Token::Text,
        (actions_left - left - space::S12).max(0.0),
    );
    let elided = galley.elided;
    let message_rect =
        Align2::LEFT_CENTER.anchor_size(Pos2::new(left, rect.center().y), galley.size());
    ui.painter()
        .galley(message_rect.min, galley, Token::Text.color());
    if elided {
        ui.interact(message_rect, ui.id().with("message"), Sense::hover())
            .on_hover_text(message);
    }
}

/// The notice fault line: the title in the fault colour, the first reason,
/// and at the right Dismiss and, when the line does not show everything,
/// an action that opens [`Overlay::Reasons`]. Returns true when the
/// operator dismisses the notice.
pub fn fault_line(ui: &mut Ui, cx: &mut Cx<'_>) -> bool {
    let Some(notice) = cx.mirror.notice() else {
        return false;
    };
    let text = NoticeText::of(notice, cx.mirror.show());
    let mut dismissed = false;
    let mut open = None;
    line(ui, text.title, Token::Fault, &text.line, |actions| {
        dismissed = action(actions, "Dismiss  Esc", true, false).clicked();
        if text.has_more() {
            let label = match text.details.len() - 1 {
                0 => "Details".to_owned(),
                1 => "1 more reason".to_owned(),
                more => format!("{more} more reasons"),
            };
            let response = action(actions, &label, true, false);
            if response.clicked() {
                open = Some(response.rect.left_bottom());
            }
        }
    });
    if let Some(pos) = open {
        cx.view.overlay = Some((Overlay::Reasons, pos));
    }
    dismissed
}

/// A fault line for a notice of the program around the app.
pub fn host_line(ui: &mut Ui, notice: &HostNotice) {
    let token = match notice.level {
        NoticeLevel::Fault => Token::Fault,
        NoticeLevel::Warn => Token::Warn,
    };
    line(ui, notice.title, token, &notice.message, |_| {});
}

#[cfg(test)]
mod tests {
    use lambda_model::{
        Channel, ChannelId, ClockSource, InsertCount, ObjectRef, SampleRate, Show, ShowId, Width,
    };
    use lambda_protocol::{Limit, Reason, Rejected, Revision};
    use uuid::Uuid;

    use super::{NoticeText, name_list};
    use crate::mirror::{Notice, Rejection};

    /// The fault line keeps to one reason and two names; the details keep
    /// every reason and every name.
    #[test]
    fn the_line_shows_the_first_reason_and_counts_the_rest() {
        let mut show = Show::new(
            ShowId(Uuid::from_u128(1)),
            "Test",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        show.channels = (1..=12)
            .map(|n| {
                let id = ChannelId(Uuid::from_u128(n));
                Channel::new(id, format!("Ch {n}"), Width::Mono, InsertCount::Four)
            })
            .collect();
        let objects = show
            .channels
            .iter()
            .map(|channel| ObjectRef::Channel(channel.id))
            .collect();
        let notice = Notice::Rejected(Rejection {
            rejected: Rejected {
                revision: Revision::default(),
                reasons: vec![
                    Reason {
                        limit: Limit::DspBudget,
                        needed: 450_000,
                        available: 400_000,
                        objects,
                    },
                    Reason {
                        limit: Limit::IoChannels,
                        needed: 70,
                        available: 64,
                        objects: Vec::new(),
                    },
                ],
            },
            edits: Vec::new(),
        });
        let text = NoticeText::of(&notice, Some(&show));
        assert_eq!(
            text.line,
            "DSP budget: needs 0.45 ms per block, the budget is 0.40 ms. \
             Change Ch 1, Ch 2 and 10 more"
        );
        assert_eq!(text.details.len(), 2);
        assert_eq!(
            text.details[1],
            "I/O channels: needs 70, the backend has 64"
        );
        assert!(text.has_more());
    }

    /// Short lists read as a sentence; a list one longer than the cut
    /// names every object rather than "1 more".
    #[test]
    fn name_lists_read_as_sentences() {
        let names = |list: &[&str]| {
            list.iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(name_list(&names(&["Vox"]), 2), "Vox");
        assert_eq!(name_list(&names(&["Vox", "Bass"]), 2), "Vox and Bass");
        assert_eq!(
            name_list(&names(&["Vox", "Bass", "Keys"]), 2),
            "Vox, Bass and Keys"
        );
        assert_eq!(
            name_list(&names(&["Vox", "Bass", "Keys", "Kick"]), 2),
            "Vox, Bass and 2 more"
        );
    }
}
