//! Gangs (`docs/ui-design.md` §3.5): the mark on each member's mixer
//! column, "Link as gang…" from a selection of many channels, and the gang
//! popover (name, links, Suspend, members, Remove).
//!
//! The engine links the members; this module only edits the gang. Every
//! state shows what the show holds, not the click.

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{
    ChannelId, Edit, Gang, GangId, LayerItem, Link, LinkSet, MAX_GANGS, Show, Strip, StripRef,
};

use crate::app::{Armed, Cx, Overlay};
use crate::screens::strip::rail_colour;
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    ChipTone, action, chip_at, chip_width, focus_outline, note, popover_title, text, text_field,
    toggle, two_step,
};
use crate::theme::{CHIP, Role, TARGET, Token, space};

/// The label of a link, as the popover and the hover say it.
pub const fn link_name(link: Link) -> &'static str {
    match link {
        Link::Fader => "Fader",
        Link::Mute => "Mute",
        Link::Pan => "Pan",
        Link::Sends => "Sends",
        Link::Processing => "Processing",
        Link::Input => "Input",
    }
}

/// What a gang links, in words: `fader, mute`, or `nothing`.
fn links_text(links: LinkSet) -> String {
    let names: Vec<&str> = (Link::ALL.into_iter())
        .filter(|link| links.contains(*link))
        .map(link_name)
        .collect();
    if names.is_empty() {
        "nothing".to_owned()
    } else {
        names.join(", ").to_lowercase()
    }
}

/// The gang mark of `channel` on the line through `right.y`, its right end
/// at `right.x`, at most `room` wide, if the channel is in a gang: a chip
/// with the gang's colour at its left and its name (`G` where the name
/// does not fit); filled while the gang links, outlined with `off` while
/// it is suspended. Its target is a finger's size and ends at `floor`, so
/// it stays off the control under it. A click, a tap or Enter opens the
/// gang popover. Returns the chip's left edge (`right.x` with no gang).
#[allow(clippy::too_many_arguments, reason = "one mark's place")]
pub fn mark(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    channel: ChannelId,
    right: Pos2,
    room: f32,
    floor: f32,
    id: Id,
) -> f32 {
    let Some(gang) = show.gang_of(channel) else {
        return right.x;
    };
    let (label, tone, hint) = if gang.suspended {
        (
            format!("{} off", gang.name),
            ChipTone::Quiet,
            format!(
                "Gang {} is suspended: each member moves alone. A click opens the gang.",
                gang.name
            ),
        )
    } else {
        (
            gang.name.clone(),
            ChipTone::Neutral,
            format!(
                "Gang {}: links {}. A click opens the gang.",
                gang.name,
                links_text(gang.links)
            ),
        )
    };
    let label = if chip_width(ui, &label) <= room {
        label
    } else {
        "G".to_owned()
    };
    let rect = Align2::RIGHT_CENTER.anchor_size(right, Vec2::new(chip_width(ui, &label), CHIP));
    chip_at(ui, rect, id.with("gang-chip"), &label, tone, false);
    let bar = Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height()));
    ui.painter().rect_filled(bar, 0.0, rail_colour(gang.colour));
    let area = Rect::from_min_max(
        Pos2::new(
            rect.center().x - rect.width().max(TARGET) / 2.0,
            floor - TARGET,
        ),
        Pos2::new(rect.center().x + rect.width().max(TARGET) / 2.0, floor),
    );
    let response = ui.interact(area, id.with("gang"), Sense::click());
    focus_outline(ui, &response, rect);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
    if response.hint(hint).clicked() {
        cx.view.overlay = Some((Overlay::Gang(gang.id), rect.left_bottom()));
    }
    rect.left()
}

/// The action that links the selected channels as a gang.
pub(crate) const LINK: &str = "Link as gang…";

/// The channels of the selection, in selection order.
pub(crate) fn selected_channels(cx: &Cx<'_>) -> Vec<ChannelId> {
    (cx.view.selection().into_iter())
        .filter_map(LayerItem::strip)
        .filter_map(|strip| match strip {
            StripRef::Channel(id) => Some(id),
            StripRef::Bus(_) => None,
        })
        .collect()
}

/// "Link as gang…" in the top bar while two or more channels are selected:
/// it makes a gang of them that links fader and mute, and opens it.
pub fn link_selection(ui: &mut Ui, cx: &mut Cx<'_>) {
    let channels = selected_channels(cx);
    let Some(show) = cx.mirror.show() else {
        return;
    };
    if channels.len() < 2 {
        return;
    }
    let taken = channels.iter().find_map(|id| show.gang_of(*id));
    let room = show.gangs.len() < MAX_GANGS;
    let hint = match (taken, room) {
        (Some(gang), _) => format!(
            "A selected channel is in gang {} already. Remove it from that gang first.",
            gang.name
        ),
        (None, false) => format!("The show has {MAX_GANGS} gangs, the most."),
        (None, true) => "Links the selected channels: a fader or mute change on one moves \
                         the others, on every client, MIDI and control surface."
            .to_owned(),
    };
    let editable = cx.online && cx.mirror.access().is_full();
    let response = action(ui, LINK, editable && taken.is_none() && room, false).hint(hint);
    if response.clicked() {
        let colour = show
            .channel(channels[0])
            .map(|ch| ch.colour)
            .unwrap_or_default();
        let gang = Gang {
            id: GangId::generate(),
            name: next_name(show),
            colour,
            members: channels,
            links: LinkSet::FADER_MUTE,
            suspended: false,
        };
        cx.view.overlay = Some((Overlay::Gang(gang.id), response.rect.left_bottom()));
        cx.transact(vec![Edit::PutGang(gang)]);
    }
}

/// A toggle for each link of `gang`, each hover saying its rule.
fn links(ui: &mut Ui, cx: &mut Cx<'_>, gang: &Gang, editable: bool) {
    text(ui, "Links", Role::Label, Token::Dim);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        for link in Link::ALL {
            let on = gang.links.contains(link);
            let hint = match link {
                Link::Fader => "Each fader moves by the same change in dB.",
                Link::Mute => "Each mute takes the new state.",
                Link::Pan => "Each pan moves by the same change.",
                Link::Sends => "Each send into the same bus: level by the same change, and on.",
                Link::Processing => {
                    "Each insert value, to the same FX at the same position of each member."
                }
                Link::Input => {
                    "Trim and alignment delay by the same change; polarity takes the new state."
                }
            };
            if toggle(ui, link_name(link), editable, on, Token::Accent, None)
                .hint(hint)
                .clicked()
            {
                cx.transact(vec![Edit::PutGang(Gang {
                    links: gang.links.toggled(link),
                    ..gang.clone()
                })]);
            }
        }
    });
}

/// The members of `gang`, each with Remove, and "Add selected": the
/// selected channels that are in no gang.
fn members(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, gang: &Gang, editable: bool) {
    text(ui, "Members", Role::Label, Token::Dim);
    for member in &gang.members {
        let name = show
            .channel(*member)
            .map_or("Missing channel", |ch| ch.name());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            text(ui, name, Role::Body, Token::Text);
            if two_step(
                ui,
                &mut cx.view.armed,
                Armed::RemoveGangMember(gang.id, *member),
                "Remove",
                "Confirm remove",
                editable,
            ) {
                cx.transact(vec![Edit::PutGang(Gang {
                    members: (gang.members.iter())
                        .copied()
                        .filter(|other| other != member)
                        .collect(),
                    ..gang.clone()
                })]);
            }
        });
    }
    let free: Vec<ChannelId> = (selected_channels(cx).into_iter())
        .filter(|id| show.gang_of(*id).is_none())
        .collect();
    let hint = if free.is_empty() {
        "Select channels that are in no gang to add them."
    } else {
        "Adds the selected channels that are in no gang."
    };
    if action(ui, "Add selected", editable && !free.is_empty(), false)
        .hint(hint)
        .clicked()
    {
        let mut members = gang.members.clone();
        members.extend(free);
        cx.transact(vec![Edit::PutGang(Gang {
            members,
            ..gang.clone()
        })]);
    }
}

/// `Gang n` with the first number that no gang's name has.
fn next_name(show: &Show) -> String {
    (1..=MAX_GANGS + 1)
        .map(|n| format!("Gang {n}"))
        .find(|name| show.gangs.iter().all(|gang| gang.name != *name))
        .unwrap_or_default()
}

/// The gang popover: the name, the links, Suspend, the members (each with
/// Remove), "Add selected" and Remove gang. Until the engine holds a new
/// gang it says that it waits. Returns false to close.
pub fn popover(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, id: GangId) -> bool {
    let Ok(gang) = show.gang(id) else {
        let waiting = (cx.mirror.in_flight())
            .any(|edit| matches!(edit, Edit::PutGang(gang) if gang.id == id));
        if !waiting {
            return false;
        }
        popover_title(ui, "Gang", "");
        note(
            ui,
            "Waiting for the engine to link the channels.",
            Token::Dim,
        );
        return !action(ui, "Close", true, false).clicked();
    };
    let editable = cx.online && cx.mirror.access().is_full();
    let put = |cx: &mut Cx<'_>, gang: Gang| cx.transact(vec![Edit::PutGang(gang)]);
    let detail = if gang.suspended {
        format!("{} channels · suspended", gang.members.len())
    } else {
        format!("{} channels", gang.members.len())
    };
    popover_title(ui, "Gang", &detail);
    text(ui, "Name", Role::Label, Token::Dim);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        if let Some(draft) = &mut cx.view.rename {
            let response = text_field(ui, draft, "Gang name", 180.0);
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if action(ui, "Done", editable, false).clicked() || enter {
                let name = draft.trim().to_owned();
                cx.view.rename = None;
                if !name.is_empty() && name != gang.name {
                    put(
                        cx,
                        Gang {
                            name,
                            ..gang.clone()
                        },
                    );
                }
            } else if action(ui, "Cancel", true, false).clicked() {
                cx.view.rename = None;
            }
        } else {
            text(ui, &gang.name, Role::Strong, Token::Text);
            if action(ui, "Rename", editable, false).clicked() {
                cx.view.rename = Some(gang.name.clone());
            }
        }
    });
    ui.add_space(space::S8);
    links(ui, cx, gang, editable);
    ui.add_space(space::S8);
    let suspend = toggle(ui, "Suspend", editable, gang.suspended, Token::Warn, None).hint(
        "While on, the gang links nothing, so each member moves alone. Every client sees it.",
    );
    if suspend.clicked() {
        put(
            cx,
            Gang {
                suspended: !gang.suspended,
                ..gang.clone()
            },
        );
    }
    ui.add_space(space::S8);
    members(ui, cx, show, gang, editable);
    ui.add_space(space::S8);
    let mut open = true;
    ui.horizontal(|ui| {
        if two_step(
            ui,
            &mut cx.view.armed,
            Armed::RemoveGang(id),
            "Remove gang",
            "Confirm remove",
            editable,
        ) {
            cx.transact(vec![Edit::RemoveGang(id)]);
            open = false;
        }
        if action(ui, "Close", true, false).clicked() {
            open = false;
        }
    });
    open
}
