//! The personal mix: the Mixer screen of a client with mix access
//! (`Access::Mix`, `docs/remote-control.md`, "Client access").
//!
//! It shows only what the client may change, in mix mode on its bus: one
//! column for each strip that can send to the bus, with the send's On, its
//! pan (on a stereo or LCR bus) and its level on the fader, then the bus
//! master pinned at the right with its Mute and fader. With several buses,
//! switches pick the mix, in as many rows as they need. Columns that do not fit page, with
//! ‹ and › as on the mixer. The faders and readings are the mixer's own
//! ([`strip::fader`], [`strip::level_reading`], [`strip::move_fader`]);
//! as in mix mode, "+ Send" adds a missing send and its fader does
//! nothing until then.

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{
    BusId, BusParam, LayerItem, ParamRef, ParamValue, SendParam, Show, StripRef, Tap,
};

use crate::app::Cx;
use crate::edits::{Gang, can_send};
use crate::scale::Scale;
use crate::screens::mixer::{MIN_COLUMN, strip_view};
use crate::screens::strip::{
    self, Bound, FaderLook, STRIP_WIDTH, find_send, level_reading, move_fader, paint_rail, peaks,
    press_mute, rail_colour,
};
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    action, card, inline_slider, list_row, paint_text, text, toggle, toggle_at, two_step,
};
use crate::theme::{LINE, ROW, Role, Token, space};

/// Draws the personal mix of the buses `buses`, in the mix of `cx.view.mix`.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, buses: &[BusId]) {
    let Some(StripRef::Bus(to)) = cx.view.mix else {
        text(
            ui,
            "This client's buses are not in the show.",
            Role::Body,
            Token::Warn,
        );
        return;
    };
    let full = ui.available_rect_before_wrap().shrink(space::S12);
    ui.allocate_rect(full, Sense::hover());
    let mut top = full.top();
    if buses.len() > 1 {
        // The switches wrap onto more rows, so no bus is cut.
        let mut picker = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(full)
                .layout(egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true)),
        );
        picker.spacing_mut().item_spacing = Vec2::splat(space::S4);
        for bus in buses.iter().filter_map(|bus| show.bus(*bus).ok()) {
            let on = bus.id == to;
            if toggle(&mut picker, &bus.name, true, on, Token::Accent, None)
                .hint("Show this mix")
                .clicked()
            {
                cx.view.mix = Some(StripRef::Bus(bus.id));
            }
        }
        top = picker.min_rect().bottom() + space::S8;
    }
    let body = Rect::from_min_max(Pos2::new(full.left(), top), full.max);
    let master = Rect::from_min_max(Pos2::new(body.right() - STRIP_WIDTH, body.top()), body.max);
    let strips = Rect::from_min_max(
        body.min,
        Pos2::new(master.left() - space::S12, body.bottom()),
    );
    // A mix client may add a send from a channel only: a bus shows when its
    // send exists.
    let senders: Vec<StripRef> = (show.strips().map(lambda_model::Strip::strip_ref))
        .filter(|from| *from != StripRef::Bus(to) && can_send(show, *from, to))
        .filter(|from| matches!(from, StripRef::Channel(_)) || find_send(show, *from, to).is_some())
        .collect();
    // A column is wide enough for a name and a level.
    let min = MIN_COLUMN.max(COLUMN);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "a few dozen columns on a screen"
    )]
    let per = (((strips.width() + space::S6) / (min + space::S6)).floor() as usize).max(1);
    // A member that is gone from the show leaves its groups.
    for group in &mut cx.view.personal.groups {
        group.members.retain(|member| show.strip(*member).is_ok());
    }
    // The musician's groups, when there are any, are the first pages.
    let grouped = cx.view.personal.groups.len().div_ceil(per);
    let pages = senders.len().div_ceil(per).max(1) + grouped;
    cx.view.page = cx.view.page.min(pages - 1);
    let columns = pager(ui, cx, show, strips, &senders, pages, per);
    if cx.view.page < grouped {
        group_columns(ui, cx, show, columns, to, per);
        master_column(ui, cx, show, master, to);
        return;
    }
    let page: Vec<StripRef> = senders
        .iter()
        .copied()
        .skip((cx.view.page - grouped) * per)
        .take(per)
        .collect();
    #[allow(clippy::cast_precision_loss, reason = "a few columns")]
    let width = ((columns.width() - space::S6 * (per as f32 - 1.0)) / per as f32).min(STRIP_WIDTH);
    for (at, from) in (0..).zip(page) {
        #[allow(clippy::cast_precision_loss, reason = "a few columns")]
        let left = columns.left() + at as f32 * (width + space::S6);
        let rect = Rect::from_min_size(
            Pos2::new(left, columns.top()),
            Vec2::new(width, columns.height()),
        );
        send_column(ui, cx, show, rect, from, to);
    }
    master_column(ui, cx, show, master, to);
}

/// The row over the columns: "Find…", which lists every source by name
/// (a pick shows its page: any source in two taps), "Groups…", then, with
/// more than one page, ‹, the words of the page and ›. Returns the
/// columns' rectangle under it.
#[allow(clippy::too_many_lines, reason = "one row of four controls")]
fn pager(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    strips: Rect,
    senders: &[StripRef],
    pages: usize,
    per: usize,
) -> Rect {
    let height = ROW;
    let button = Vec2::new(height.max(space::S24 + space::S16), height);
    let page = cx.view.page;
    let grouped = cx.view.personal.groups.len().div_ceil(per);
    // As wide as their words, so the row keeps room for the columns.
    let find = Rect::from_min_size(
        strips.min,
        Vec2::new(crate::theme::widgets::toggle_width(ui, "Find…"), height),
    );
    let response = toggle_at(
        ui,
        find,
        Id::new("personal-find"),
        "Find…",
        true,
        false,
        Token::Text,
    )
    .hint("Jump to a source by its name");
    egui::Popup::menu(&response).show(|ui| {
        ui.set_min_width(200.0);
        egui::ScrollArea::vertical()
            .max_height(360.0)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (at, from) in senders.iter().enumerate() {
                    let name = strip_view(show, *from).map_or("", |view| view.name);
                    let at = at / per.max(1) + grouped;
                    if list_row(ui, name, "", at == page, true).clicked() {
                        cx.view.page = at;
                    }
                }
            });
    });
    let groups = Rect::from_min_size(
        Pos2::new(find.right() + space::S6, strips.top()),
        Vec2::new(crate::theme::widgets::toggle_width(ui, "Groups…"), height),
    );
    if toggle_at(
        ui,
        groups,
        Id::new("personal-groups"),
        "Groups…",
        true,
        false,
        Token::Text,
    )
    .hint("Make groups of sources that move together")
    .clicked()
    {
        cx.view.overlay = Some((crate::app::Overlay::SendGroups, groups.left_bottom()));
    }
    if pages > 1 {
        let steps = Rect::from_min_max(
            Pos2::new(groups.right() + space::S6, strips.top()),
            strips.max,
        );
        for (rect, arrow, forward, hint) in [
            (
                Rect::from_min_size(steps.min, button),
                "‹",
                false,
                "Previous columns",
            ),
            (
                Rect::from_min_size(Pos2::new(steps.right() - button.x, steps.top()), button),
                "›",
                true,
                "Next columns",
            ),
        ] {
            let enabled = if forward { page + 1 < pages } else { page > 0 };
            let id = Id::new(("personal-page", forward));
            if toggle_at(ui, rect, id, arrow, enabled, false, Token::Text)
                .hint(hint)
                .clicked()
            {
                cx.view.page = if forward {
                    page + 1
                } else {
                    page.saturating_sub(1)
                };
            }
        }
        let count = senders.len();
        // Where the words do not fit, ‹ and › say enough.
        let room = steps.width() - button.x * 2.0;
        let words = if room < space::S24 * 3.0 {
            String::new()
        } else if page < grouped {
            "Groups".to_owned()
        } else {
            let first = (page - grouped) * per + 1;
            let last = (first + per - 1).min(count);
            format!("{first}–{last} of {count}")
        };
        paint_text(
            ui,
            Pos2::new(steps.center().x, steps.top() + height / 2.0),
            Align2::CENTER_CENTER,
            words,
            Role::Label,
            Token::Dim,
            room,
        );
    }
    Rect::from_min_max(
        Pos2::new(strips.left(), strips.top() + height + space::S8),
        strips.max,
    )
}

/// The least width of a column of the personal mix: a name and a level.
const COLUMN: f32 = 104.0;
/// The most groups of sources that a client keeps.
pub const MAX_GROUPS: usize = 4;

/// A group of sources that the musician made on this client. Its fader
/// moves its members' sends to the shown mix by the same amount in dB, in
/// one request.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SendGroup {
    /// The name, as the musician typed it.
    pub name: String,
    /// The members, in the order of picking.
    pub members: Vec<StripRef>,
}

/// A group's move to `db` in one mix: `members` with their send level
/// into the mix (`None`: no send, so left out). Returns the new level of
/// each member that moves. It keeps nothing between calls. The rule:
///
/// - The group's level is the level of its loudest member that is above
///   Off.
/// - A move of the group fader by d dB moves every member that is above
///   Off by d dB, each clamped to the range of a send; a member at Off
///   stays at Off, always.
/// - The group fader's travel ends at the bottom of the send range above
///   Off (the link floor): the group cannot take a member to Off.
/// - A member between Off and the link floor stays where it is: it does
///   not stop the others.
pub fn group_move(members: &[(StripRef, Option<f32>)], db: f32) -> Vec<(StripRef, f32)> {
    let floor = lambda_model::LINK_FLOOR_DB;
    let up: Vec<(StripRef, f32)> = (members.iter())
        .filter_map(|(member, level)| Some((*member, (*level)?)))
        .filter(|(_, level)| level.is_finite())
        .collect();
    let level = (up.iter().map(|(_, db)| *db)).fold(f32::NEG_INFINITY, f32::max);
    let up: Vec<(StripRef, f32)> = up.into_iter().filter(|(_, at)| *at >= floor).collect();
    let lowest = (up.iter().map(|(_, db)| *db)).fold(f32::INFINITY, f32::min);
    if up.is_empty() {
        return Vec::new();
    }
    let top = *lambda_model::range::SEND_DB.end();
    // The quietest member stops at the link floor, so none goes to Off.
    let delta = (db.max(floor) - level).max(floor - lowest);
    (up.into_iter())
        .map(|(member, at)| (member, (at + delta).clamp(floor, top)))
        .filter(|(member, new)| {
            members
                .iter()
                .any(|(m, at)| m == member && *at != Some(*new))
        })
        .collect()
}

/// The personal mix's own state: the groups, which the program around the
/// app keeps for this client (as it keeps the display scale), and the group
/// whose members the editor shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PersonalView {
    /// At most [`MAX_GROUPS`] groups.
    pub groups: Vec<SendGroup>,
    /// The group that the editor shows.
    pub editing: Option<usize>,
}

/// The groups as text to keep on the client: a line per group, its name
/// then its members (`c` or `b` and the ID), separated by tabs.
pub fn groups_text(groups: &[SendGroup]) -> String {
    let line = |group: &SendGroup| {
        let name: String = (group.name.chars())
            .filter(|c| *c != '\t' && *c != '\n')
            .collect();
        // An empty line would read as no group.
        let name = if name.is_empty() {
            "Group".to_owned()
        } else {
            name
        };
        let members = group.members.iter().map(|member| match member {
            StripRef::Channel(id) => format!("c{}", id.0),
            StripRef::Bus(id) => format!("b{}", id.0),
        });
        std::iter::once(name)
            .chain(members)
            .collect::<Vec<_>>()
            .join("\t")
    };
    groups.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// The groups that [`groups_text`] wrote. A member that does not read is
/// left out (so are the offsets of an older client), and so are groups
/// past [`MAX_GROUPS`].
pub fn groups_from_text(text: &str) -> Vec<SendGroup> {
    let member = |word: &str| {
        let (kind, id) = word.split_at_checked(1)?;
        let id = uuid::Uuid::parse_str(id).ok()?;
        match kind {
            "c" => Some(StripRef::Channel(lambda_model::ChannelId(id))),
            "b" => Some(StripRef::Bus(BusId(id))),
            _ => None,
        }
    };
    (text.lines())
        .filter(|line| !line.is_empty())
        .take(MAX_GROUPS)
        .map(|line| {
            let words: Vec<&str> = line.split('\t').collect();
            SendGroup {
                name: words.first().copied().unwrap_or_default().to_owned(),
                members: words
                    .iter()
                    .skip(1)
                    .filter_map(|word| member(word))
                    .collect(),
            }
        })
        .collect()
}

/// A page of groups: a fader for each, `per` to a page as the sources.
fn group_columns(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, columns: Rect, to: BusId, per: usize) {
    let first = cx.view.page * per;
    let count = cx.view.personal.groups.len().saturating_sub(first).min(per);
    #[allow(clippy::cast_precision_loss, reason = "a few columns")]
    let width = ((columns.width() - space::S6 * (per as f32 - 1.0)) / per as f32).min(STRIP_WIDTH);
    for (column, at) in (0u8..).zip(first..first + count) {
        let left = columns.left() + f32::from(column) * (width + space::S6);
        let rect = Rect::from_min_size(
            Pos2::new(left, columns.top()),
            Vec2::new(width, columns.height()),
        );
        group_column(ui, cx, show, rect, at, to);
    }
}

/// One group: its name, how many members send, and its fader at its
/// loudest member's send level with the meter (at its send's tap) of the
/// member that is loudest now. A move moves its members ([`group_move`])
/// in one request; a group with no member at or above the link floor has
/// an inert fader.
#[allow(
    clippy::too_many_lines,
    reason = "one column: its words, fader and request"
)]
fn group_column(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, rect: Rect, at: usize, to: BusId) {
    let Some(group) = cx.view.personal.groups.get(at).cloned() else {
        return;
    };
    card(ui, rect, false);
    let inner = rect.shrink(space::S8);
    let sends: Vec<(StripRef, f32)> = (group.members.iter())
        .filter_map(|from| Some((*from, find_send(show, *from, to)?.level_db)))
        .collect();
    // Over the members that a move can move: at or above the link floor.
    let level = (sends.iter().map(|(_, db)| *db))
        .filter(|db| *db >= lambda_model::LINK_FLOOR_DB)
        .fold(f32::NEG_INFINITY, f32::max);
    // Each member with its send level into this mix, if it sends.
    let members: Vec<(StripRef, Option<f32>)> = (group.members.iter())
        .map(|from| (*from, find_send(show, *from, to).map(|send| send.level_db)))
        .collect();
    let name = ui.interact(
        Rect::from_min_size(inner.min, Vec2::new(inner.width(), LINE * 2.0)),
        Id::new(("personal-group-name", at)),
        Sense::hover(),
    );
    paint_text(
        ui,
        Pos2::new(inner.left(), inner.top() + LINE / 2.0),
        Align2::LEFT_CENTER,
        &group.name,
        Role::Strong,
        Token::Text,
        inner.width(),
    );
    paint_text(
        ui,
        Pos2::new(inner.left(), inner.top() + LINE * 1.5),
        Align2::LEFT_CENTER,
        format!("{} of {} sending", sends.len(), group.members.len()),
        Role::Label,
        Token::Dim,
        inner.width(),
    );
    // A console gang that links sends moves its other members too, by
    // design: say so.
    let ganged: Vec<&str> = (group.members.iter())
        .filter_map(|member| match member {
            StripRef::Channel(id) => show.gang_of(*id),
            StripRef::Bus(_) => None,
        })
        .filter(|gang| gang.links.contains(lambda_model::Link::Sends))
        .map(|gang| gang.name.as_str())
        .collect();
    if let Some(gang) = ganged.first() {
        name.hint(format!(
            "A member is in console gang {gang}, which links sends: a move here also moves \
             that gang's other members."
        ));
    }
    // Each member's signal at its send's tap; the loudest shows.
    let bus = show.bus(to).ok();
    let (meter, note) = (sends.iter())
        .filter_map(|(from, _)| {
            let tap = find_send(show, *from, to)?.tap;
            let [_, pre, post] = peaks(cx, *from, strip_view(show, *from)?.channels);
            let meter = if tap == Tap::PreFader { pre } else { post };
            let loudest =
                (meter.iter().map(|peak| peak.level(cx.now))).fold(f32::NEG_INFINITY, f32::max);
            let note = bus.and_then(|bus| strip::send_meter_note(bus, tap));
            Some((loudest, meter, note))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map_or_else(
            || (vec![crate::meters::Peak::default()], None),
            |(_, meter, note)| (meter, note),
        );
    let top = inner.top() + LINE * 2.0 + space::S6;
    let mut body = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_max(Pos2::new(inner.left(), top), inner.max))
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    let colour = show
        .bus(to)
        .map_or_else(|_| lambda_model::Colour::default(), |bus| bus.colour);
    let look = if sends.is_empty() {
        FaderLook::Absent(rail_colour(colour), "No member sends to this mix")
    } else if !level.is_finite() {
        FaderLook::Absent(rail_colour(colour), "Raise a source first")
    } else {
        FaderLook::Send(rail_colour(colour), note)
    };
    let label = if sends.is_empty() { "No send" } else { "group" };
    let id = Id::new(("personal-group", at, to));
    // The thumb stops where the quietest member reaches the link floor,
    // where the group's move stops ([`group_move`]). A member under the
    // floor stays where it is, so it does not count.
    let quietest = (sends.iter().map(|(_, db)| *db))
        .filter(|db| *db >= lambda_model::LINK_FLOOR_DB)
        .fold(level, f32::min);
    let bottom = level - (quietest - lambda_model::LINK_FLOOR_DB).max(0.0);
    let moved = fader_and_reading(
        &mut body,
        cx,
        id,
        inner,
        level,
        look,
        &meter,
        (label, level.is_finite().then_some(bottom)),
    );
    let changes = moved.map_or_else(Vec::new, |(db, _)| group_move(&members, db));
    if cx.online && !changes.is_empty() {
        // A member under the link floor stays: the request names it with
        // the level it has, so a console gang's fan-out leaves it alone.
        let kept = (members.iter())
            .filter_map(|(from, level)| Some((*from, (*level)?)))
            .filter(|(_, db)| db.is_finite() && *db < lambda_model::LINK_FLOOR_DB);
        let sets = (changes.into_iter().chain(kept))
            .map(|(from, db)| lambda_model::ParamSet {
                target: ParamRef::Send {
                    from,
                    to,
                    param: SendParam::Level,
                },
                value: ParamValue::Number(db),
                ramp: None,
            })
            .collect();
        // One request: the engine commits the group's move once, and a
        // console gang cannot move a member that the request sets.
        cx.commands
            .push(crate::app::Command::Request(lambda_protocol::Request::Set(
                sets,
            )));
    }
}

/// The group editor (`Overlay::SendGroups`): each group's name, Members
/// and Remove, then "+ New group" while there are fewer than
/// [`MAX_GROUPS`], then the sources of the group whose members show, each
/// a switch that is lit for a member. Returns false to close.
pub fn groups_popover(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) -> bool {
    crate::theme::widgets::popover_title(ui, "Groups", "Kept on this device");
    let view = &mut cx.view.personal;
    let mut remove = None;
    for (at, group) in view.groups.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            crate::theme::widgets::text_field(ui, &mut group.name, "Group name", 120.0);
            let on = view.editing == Some(at);
            if toggle(ui, "Members", true, on, Token::Accent, None).clicked() {
                view.editing = (!on).then_some(at);
            }
            if two_step(
                ui,
                &mut cx.view.armed,
                crate::app::Armed::RemoveSendGroup(at),
                "Remove",
                "Confirm remove",
                true,
            ) {
                remove = Some(at);
            }
        });
    }
    if let Some(at) = remove {
        view.groups.remove(at);
        view.editing = None;
    }
    if view.groups.len() < MAX_GROUPS && action(ui, "+ New group", true, false).clicked() {
        let name = format!("Group {}", view.groups.len() + 1);
        view.groups.push(SendGroup {
            name,
            ..SendGroup::default()
        });
        view.editing = Some(view.groups.len() - 1);
    }
    let editing = view.editing;
    if let (Some(StripRef::Bus(to)), Some(group)) = (
        cx.view.mix,
        editing.and_then(|at| cx.view.personal.groups.get_mut(at)),
    ) {
        ui.add_space(space::S8);
        crate::theme::widgets::note(ui, "A lit source is in the group.", Token::Dim);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
            // The sources that send into this mix (this client cannot add a
            // send from a bus), and the members that no longer do, marked,
            // so that they can leave.
            let sources = (show.strips().map(lambda_model::Strip::strip_ref)).filter(|from| {
                *from != StripRef::Bus(to)
                    && (find_send(show, *from, to).is_some() || group.members.contains(from))
            });
            let sources: Vec<StripRef> = sources.collect();
            for from in sources {
                let name = strip_view(show, from).map_or("", |view| view.name);
                let name = if find_send(show, from, to).is_some() {
                    name.to_owned()
                } else {
                    format!("{name} · no send")
                };
                let member = group.members.contains(&from);
                if toggle(ui, &name, true, member, Token::Accent, None).clicked() {
                    if member {
                        group.members.retain(|m| *m != from);
                    } else {
                        group.members.push(from);
                    }
                }
            }
        });
    }
    ui.add_space(space::S8);
    !action(ui, "Close", true, false).clicked()
}

/// The card, the rail and the name of a column; returns the space under
/// the name.
fn head(ui: &Ui, show: &Show, rect: Rect, strip: StripRef) -> Rect {
    card(ui, rect, false);
    let Some(view) = strip_view(show, strip) else {
        return rect;
    };
    paint_rail(ui, rect, view.colour);
    let inner = rect.shrink(space::S8);
    paint_text(
        ui,
        Pos2::new(inner.left(), inner.top() + LINE / 2.0),
        Align2::LEFT_CENTER,
        view.name,
        Role::Strong,
        Token::Text,
        inner.width(),
    );
    Rect::from_min_max(
        Pos2::new(inner.left(), inner.top() + LINE + space::S6),
        inner.max,
    )
}

/// A sending strip: On, the send pan on a stereo or LCR bus, and the
/// send level on the fader, with the sender's meter at the send's tap
/// (pre-fader or post-fader).
fn send_column(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, rect: Rect, from: StripRef, to: BusId) {
    let (Some(view), Ok(bus)) = (strip_view(show, from), show.bus(to)) else {
        return;
    };
    let inner = head(ui, show, rect, from);
    let id = Id::new(("personal-send", from, to));
    let send = find_send(show, from, to);
    let target = |param| ParamRef::Send { from, to, param };
    let row = ROW;
    let mut body = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    body.spacing_mut().item_spacing = Vec2::splat(space::S4);
    let (on_rect, _) = body.allocate_exact_size(Vec2::new(inner.width(), row), Sense::hover());
    let on = send.is_some_and(|send| send.on);
    if send.is_none() {
        // No send yet: "+ Send" adds it at Off ("Adding…" while its request
        // waits); the fader does nothing until it exists.
        let adding = strip::adding_send(cx.mirror, from, to);
        let label = if adding {
            strip::ADDING
        } else {
            strip::ADD_SEND
        };
        if toggle_at(
            &body,
            on_rect,
            id.with("add"),
            label,
            cx.online && !adding,
            false,
            Token::Text,
        )
        .hint("Add this source to your mix at Off")
        .clicked()
        {
            strip::add_send(cx, show, from, to);
        }
    } else if toggle_at(
        &body,
        on_rect,
        id.with("on"),
        "On",
        cx.online && send.is_some(),
        on,
        Token::Text,
    )
    .clicked()
    {
        cx.set(target(SendParam::On), ParamValue::Switch(!on));
    }
    if matches!(
        bus.format,
        lambda_model::BusFormat::Stereo | lambda_model::BusFormat::Lcr
    ) && let Some(value) = inline_slider(
        &mut body,
        id.with("pan"),
        "Send pan",
        send.map_or(0.0, |send| send.pan),
        Scale::PAN,
        0.0,
        cx.online && send.is_some(),
    ) {
        cx.set(target(SendParam::Pan), ParamValue::Number(value));
    }
    let colour = rail_colour(bus.colour);
    let (level, look) = match send {
        Some(send) => (
            send.level_db,
            FaderLook::Send(colour, strip::send_meter_note(bus, send.tap)),
        ),
        None => (
            f32::NEG_INFINITY,
            FaderLook::Absent(colour, strip::PRESS_SEND),
        ),
    };
    let [_, pre, post] = peaks(cx, from, view.channels);
    let tap = send.map_or(bus.preset.default_tap(), |send| send.tap);
    let meter = if tap == Tap::PreFader { &pre } else { &post };
    // The level says enough; a missing send says so.
    let label = if send.is_some() { "" } else { "No send" };
    let moved = fader_and_reading(&mut body, cx, id, inner, level, look, meter, (label, None));
    if let Some((db, gang)) = moved.filter(|_| send.is_some()) {
        move_fader(cx, show, Bound::Send { from, to }, db, gang);
    }
}

/// The bus master: its Mute and its fader, with its post-fader meter.
fn master_column(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, rect: Rect, to: BusId) {
    let strip = StripRef::Bus(to);
    let Some(view) = strip_view(show, strip) else {
        return;
    };
    let inner = head(ui, show, rect, strip);
    let id = Id::new(("personal-master", to));
    let mut body = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    body.spacing_mut().item_spacing = Vec2::splat(space::S4);
    let row = ROW;
    let (mute, _) = body.allocate_exact_size(Vec2::new(inner.width(), row), Sense::hover());
    if toggle_at(
        &body,
        mute,
        id.with("mute"),
        "Mute",
        cx.online,
        view.mute,
        Token::Warn,
    )
    .hint("Mutes this mix")
    .clicked()
    {
        press_mute(cx, show, LayerItem::from(strip));
    }
    let [_, _, post] = peaks(cx, strip, view.channels);
    let moved = fader_and_reading(
        &mut body,
        cx,
        id,
        inner,
        view.fader_db,
        FaderLook::Plain,
        &post,
        ("mix", None),
    );
    if let Some((db, gang)) = moved {
        move_fader(
            cx,
            show,
            Bound::Param(ParamRef::Bus(to, BusParam::Fader)),
            db,
            gang,
        );
    }
}

/// The fader from under the controls to over the footer, and the footer:
/// `label` and the level, which a click types. Returns a move.
#[allow(
    clippy::too_many_arguments,
    reason = "one fader's place, value and look"
)]
fn fader_and_reading(
    body: &mut Ui,
    cx: &Cx<'_>,
    id: Id,
    inner: Rect,
    level: f32,
    look: FaderLook,
    post: &[crate::meters::Peak],
    (label, lowest): (&str, Option<f32>),
) -> Option<(f32, Gang)> {
    let area = Rect::from_min_max(
        Pos2::new(inner.left(), body.cursor().top() + space::S4),
        Pos2::new(inner.right(), inner.bottom() - LINE - space::S8),
    );
    let (shown, moved) = strip::fader(body, cx, id.with("fader"), area, level, look, post, lowest);
    let at = Pos2::new(inner.left(), inner.bottom() - LINE / 2.0);
    paint_text(
        body,
        at,
        Align2::LEFT_CENTER,
        label,
        Role::Label,
        Token::Dim,
        inner.width() / 2.0,
    );
    let typed = level_reading(
        body,
        cx,
        (id.with("fader"), "Level"),
        inner.right(),
        at.y,
        inner.width() / 2.0,
        shown,
        match look {
            FaderLook::Absent(_, why) => Some(why),
            _ => None,
        },
    );
    strip::fader_move(moved, typed)
}

#[cfg(test)]
mod tests {
    use lambda_model::{ChannelId, LINK_FLOOR_DB, StripRef};
    use uuid::Uuid;

    use super::group_move;

    fn strip(n: u128) -> StripRef {
        StripRef::Channel(ChannelId(Uuid::from_u128(n)))
    }

    /// A group's move follows its rule, case by case, with nothing kept
    /// between calls.
    #[test]
    fn a_group_move_moves_the_members_above_off_by_the_same_amount() {
        let (a, b, c) = (strip(1), strip(2), strip(3));
        let off = f32::NEG_INFINITY;
        let level = |sets: &[(StripRef, f32)], member: StripRef| {
            sets.iter().find(|(m, _)| *m == member).map(|(_, db)| *db)
        };
        // Each member above Off moves by the same amount; one at Off stays
        // at Off after any sequence of moves.
        let mut levels = [(a, Some(-6.0)), (b, Some(-12.0)), (c, Some(off))];
        for db in [0.0, -40.0, off, 10.0, -20.0] {
            for (member, db) in group_move(&levels, db) {
                for (m, at) in &mut levels {
                    if *m == member {
                        *at = Some(db);
                    }
                }
            }
            assert_eq!(levels[2].1, Some(off), "c stays at Off");
            assert!(
                levels[0].1.is_some_and(f32::is_finite),
                "the group never takes a to Off"
            );
        }
        assert_eq!(levels[0].1.zip(levels[1].1).map(|(a, b)| a - b), Some(6.0));
        // The travel ends at the link floor: the quietest member stops
        // there, above Off.
        let sets = group_move(&[(a, Some(-6.0)), (b, Some(-12.0))], off);
        assert_eq!(level(&sets, b), Some(LINK_FLOOR_DB));
        assert_eq!(level(&sets, a), Some(LINK_FLOOR_DB + 6.0));
        // A member at the top clamps; the others still move.
        let sets = group_move(&[(a, Some(8.0)), (b, Some(-10.0))], 12.0);
        assert_eq!((level(&sets, a), level(&sets, b)), (Some(10.0), Some(-6.0)));
        // A member between Off and the link floor stays where it is, and
        // the others move.
        let sets = group_move(&[(a, Some(-6.0)), (b, Some(-90.0))], -10.0);
        assert_eq!((level(&sets, a), level(&sets, b)), (Some(-10.0), None));
        // A member whose send is gone is left out.
        let sets = group_move(&[(a, Some(-6.0)), (b, None)], 0.0);
        assert_eq!((level(&sets, a), level(&sets, b)), (Some(0.0), None));
        // A group with no member above Off moves nothing.
        assert!(group_move(&[(a, Some(off)), (b, None)], 0.0).is_empty());
    }
}
