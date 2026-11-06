//! The strip editor: one strip in full.
//!
//! A rail at the left lists every strip. The page shows the strip's name,
//! colour and the latest rejection reasons that name it; then three
//! columns: base parameters and sends; insert positions; the FX panel of
//! the selected insert.

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, UiBuilder, Vec2};
use lambda_model::{
    BusSend, ChannelParam, Colour, Edit, InsertSlot, ObjectRef, ParamRef, ParamValue, SendParam,
    Show, Solo, SourceSide, Strip, StripRef, Tap, Width,
};

use crate::app::{Armed, Cx, Overlay};
use crate::scale::Scale;
use crate::screens::notice::reason_text;
use crate::screens::strip::{Base, base_param, placeholder_text, rail_colour, width_name};
use crate::screens::{fx, plugin};
use crate::theme::widgets::{
    action, list_row, note, paint_text, section, slider, text, text_field, toggle, two_step,
};
use crate::theme::{HAIRLINE, LINE, Role, Token, space};

/// The width of the strip rail.
const RAIL: f32 = 200.0;
/// The width of the base and insert columns.
const COLUMN: f32 = 280.0;

/// Strip colours: muted tones that read on graphite. The first is "none".
pub const PALETTE: [Colour; 9] = [
    Colour { r: 0, g: 0, b: 0 },
    Colour {
        r: 0x8A,
        g: 0x8E,
        b: 0x96,
    },
    Colour {
        r: 0xB0,
        g: 0x8D,
        b: 0x57,
    },
    Colour {
        r: 0x7E,
        g: 0x9A,
        b: 0x6E,
    },
    Colour {
        r: 0x5F,
        g: 0x9C,
        b: 0x96,
    },
    Colour {
        r: 0x6C,
        g: 0x8C,
        b: 0xBF,
    },
    Colour {
        r: 0x96,
        g: 0x7A,
        b: 0xB0,
    },
    Colour {
        r: 0xB0,
        g: 0x6E,
        b: 0x86,
    },
    Colour {
        r: 0xB4,
        g: 0x6A,
        b: 0x58,
    },
];

/// Draws the strip editor.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>) {
    let mirror = cx.mirror;
    let Some(show) = mirror.show() else {
        text(ui, "No show yet.", Role::Body, Token::Dim);
        return;
    };
    let full = ui.available_rect_before_wrap();
    let rail_rect = Rect::from_min_size(full.min, Vec2::new(RAIL, full.height()));
    ui.painter().vline(
        rail_rect.right() - HAIRLINE / 2.0,
        rail_rect.y_range(),
        Token::Hairline.hairline(),
    );
    let mut rail_ui = ui.new_child(UiBuilder::new().id_salt("rail").max_rect(rail_rect));
    rail(&mut rail_ui, cx, show);
    let selected = cx
        .view
        .selected
        .filter(|strip| show.strip(*strip).is_ok())
        .or_else(|| show.strips().next().map(Strip::strip_ref));
    let page_rect = Rect::from_min_max(
        Pos2::new(rail_rect.right() + space::S16, full.top()),
        full.right_bottom(),
    );
    let mut page = ui.new_child(UiBuilder::new().id_salt("page").max_rect(page_rect));
    let Some(strip) = selected else {
        text(
            &mut page,
            "No strips yet. Add channels on the mixer.",
            Role::Body,
            Token::Dim,
        );
        return;
    };
    cx.view.select(strip);
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(&mut page, |ui| {
            ui.add_space(space::S16);
            title(ui, cx, show, strip);
            reasons(ui, cx, show, strip);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = space::S24;
                ui.vertical(|ui| {
                    ui.set_width(COLUMN);
                    base(ui, cx, show, strip);
                    sends(ui, cx, show, strip);
                });
                ui.vertical(|ui| {
                    ui.set_width(COLUMN);
                    inserts(ui, cx, show, strip);
                });
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width().max(COLUMN) - space::S16);
                    fx_column(ui, cx, show, strip);
                });
            });
            ui.add_space(space::S24);
        });
}

/// The rail: every channel, then every bus.
fn rail(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(space::S8);
            let groups: [(&str, Vec<&dyn Strip>); 2] = [
                (
                    "Channels",
                    show.channels.iter().map(|ch| ch as &dyn Strip).collect(),
                ),
                (
                    "Buses",
                    show.buses.iter().map(|bus| bus as &dyn Strip).collect(),
                ),
            ];
            for (label, strips) in groups {
                ui.horizontal(|ui| {
                    ui.add_space(space::S8);
                    text(ui, label, Role::Label, Token::Dim);
                });
                for strip in strips {
                    let current = cx.view.selected == Some(strip.strip_ref());
                    if list_row(ui, strip.name(), width_name(strip.width()), current, true)
                        .clicked()
                    {
                        cx.view.select(strip.strip_ref());
                    }
                }
                ui.add_space(space::S8);
            }
        });
}

/// The kind of a strip in words: `Channel, mono, 4 inserts`.
fn kind_text(show: &Show, strip: StripRef) -> String {
    match strip {
        StripRef::Channel(id) => show.channel(id).map_or_else(
            |_| String::new(),
            |ch| {
                format!(
                    "Channel, {}, {} inserts",
                    width_name(ch.width),
                    ch.inserts.len()
                )
            },
        ),
        StripRef::Bus(id) => show.bus(id).map_or_else(
            |_| String::new(),
            |bus| {
                format!(
                    "{} bus, {}, {} inputs",
                    bus.preset.default_name(),
                    width_name(bus.width),
                    bus.profile.get()
                )
            },
        ),
    }
}

/// The name (or the rename field), the kind, Move left and right, Rename
/// and Remove, and the colour swatches.
fn title(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef) {
    let Ok(view) = show.strip(strip) else { return };
    let online = cx.online;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S12;
        if let Some(draft) = &mut cx.view.rename {
            let response = text_field(ui, draft, "Strip name", 200.0);
            let enter =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if action(ui, "Done", online, false).clicked() || enter {
                let name = draft.trim().to_owned();
                cx.view.rename = None;
                if !name.is_empty() && name != view.name() {
                    cx.transact(vec![Edit::RenameStrip { strip, name }]);
                }
            } else if action(ui, "Cancel", true, false).clicked() {
                cx.view.rename = None;
            }
        } else {
            text(ui, view.name(), Role::Title, Token::Text);
            text(ui, kind_text(show, strip), Role::Body, Token::Dim);
            if let Some(edit) = move_buttons(ui, show, strip, online) {
                cx.transact(vec![edit]);
            }
            if action(ui, "Rename", online, false).clicked() {
                cx.view.rename = Some(view.name().to_owned());
            }
            let remove = action(ui, "Remove", online, false);
            if remove.clicked() {
                cx.view.overlay = Some((Overlay::RemoveStrip(strip), remove.rect.left_bottom()));
            }
        }
    });
    ui.add_space(space::S8);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        text(ui, "Colour", Role::Body, Token::Dim);
        ui.add_space(space::S8);
        for colour in PALETTE {
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(LINE), Sense::click());
            ui.painter()
                .rect_filled(rect.shrink(2.0), 0.0, rail_colour(colour));
            let border = if view.colour() == colour {
                Some(Token::Text)
            } else if response.hovered() {
                Some(Token::Dim)
            } else {
                None
            };
            if let Some(border) = border {
                ui.painter()
                    .rect_stroke(rect, 0.0, border.hairline(), egui::StrokeKind::Inside);
            }
            if response.clicked() && view.colour() != colour && online {
                cx.transact(vec![Edit::SetColour { strip, colour }]);
            }
        }
    });
}

/// Move left and Move right: the strip one place along the channel or bus
/// order. Returns the edit when the operator clicks one.
fn move_buttons(ui: &mut Ui, show: &Show, strip: StripRef, online: bool) -> Option<Edit> {
    let (index, count) = match strip {
        StripRef::Channel(id) => (
            show.channels.iter().position(|ch| ch.id == id),
            show.channels.len(),
        ),
        StripRef::Bus(id) => (
            show.buses.iter().position(|bus| bus.id == id),
            show.buses.len(),
        ),
    };
    let index = index?;
    let left = action(ui, "Move left", online && index > 0, false).clicked();
    let right = action(ui, "Move right", online && index + 1 < count, false).clicked();
    let to = match (left, right) {
        (true, _) => index - 1,
        (_, true) => index + 1,
        _ => return None,
    };
    let to = u32::try_from(to).ok()?;
    Some(match strip {
        StripRef::Channel(channel) => Edit::MoveChannel { channel, to },
        StripRef::Bus(bus) => Edit::MoveBus { bus, to },
    })
}

/// The reasons of the latest rejection that name this strip or its FX.
fn reasons(ui: &mut Ui, cx: &Cx<'_>, show: &Show, strip: StripRef) {
    let Some(rejection) = cx.mirror.rejection() else {
        return;
    };
    if !rejection.strips(show).contains(&strip) {
        return;
    }
    ui.add_space(space::S8);
    for reason in &rejection.rejected.reasons {
        ui.horizontal(|ui| {
            text(ui, "REJ", Role::Body, Token::Fault);
            text(ui, reason_text(reason), Role::Body, Token::Text);
        });
    }
}

/// A dim row label, 96 px wide, then `add_contents` in a row.
fn row(ui: &mut Ui, label: &str, add_contents: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(96.0, LINE), Sense::hover());
        paint_text(
            ui,
            rect.left_center(),
            Align2::LEFT_CENTER,
            label,
            Role::Body,
            Token::Dim,
            rect.width(),
        );
        add_contents(ui);
    });
    ui.add_space(space::S8);
}

/// Input (channels only) and output parameters.
fn base(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef) {
    let id = Id::new(("editor", strip));
    if let StripRef::Channel(channel_id) = strip
        && let Ok(channel) = show.channel(channel_id)
    {
        let param = |param| ParamRef::Channel(channel_id, param);
        section(ui, "Input");
        row(ui, "Source", |ui| {
            for (label, side) in [("A", SourceSide::A), ("B", SourceSide::B)] {
                let on = channel.source == side;
                if toggle(ui, label, cx.online, on, Token::Text, Some(32.0)).clicked() && !on {
                    cx.set(param(ChannelParam::Source), ParamValue::Source(side));
                }
            }
        });
        if let Some(value) = slider(
            ui,
            id.with("trim"),
            "Trim",
            channel.trim_db,
            Scale::TRIM,
            0.0,
            cx.online,
        ) {
            cx.set(param(ChannelParam::Trim), ParamValue::Number(value));
        }
        ui.add_space(space::S4);
        row(ui, "Polarity", |ui| {
            let sides: &[(&str, usize, ChannelParam)] = match channel.width {
                Width::Mono => &[("Invert", 0, ChannelParam::InvertLeft)],
                Width::Stereo => &[
                    ("Invert L", 0, ChannelParam::InvertLeft),
                    ("Invert R", 1, ChannelParam::InvertRight),
                ],
            };
            for (label, index, target) in sides {
                let on = channel.invert[*index];
                if toggle(ui, label, cx.online, on, Token::Text, None).clicked() {
                    cx.set(param(*target), ParamValue::Switch(!on));
                }
            }
        });
        if let Some(value) = slider(
            ui,
            id.with("align"),
            "Alignment",
            channel.align_ms,
            Scale::ALIGN,
            0.0,
            cx.online,
        ) {
            cx.set(param(ChannelParam::Align), ParamValue::Number(value));
        }
    }
    let (mute, fader_db, pan, solo) = match strip {
        StripRef::Channel(id) => show
            .channel(id)
            .map(|ch| (ch.mute, ch.fader_db, ch.pan, ch.solo)),
        StripRef::Bus(id) => show
            .bus(id)
            .map(|bus| (bus.mute, bus.fader_db, bus.pan, bus.solo)),
    }
    .unwrap_or((false, 0.0, 0.0, Solo::Off));
    section(ui, "Output");
    if let Some(value) = slider(
        ui,
        id.with("fader"),
        "Fader",
        fader_db,
        Scale::FADER,
        0.0,
        cx.online,
    ) {
        cx.set(base_param(strip, Base::Fader), ParamValue::Number(value));
    }
    ui.add_space(space::S4);
    if let Some(value) = slider(ui, id.with("pan"), "Pan", pan, Scale::PAN, 0.0, cx.online) {
        cx.set(base_param(strip, Base::Pan), ParamValue::Number(value));
    }
    ui.add_space(space::S4);
    row(ui, "Switches", |ui| {
        if toggle(ui, "Mute", cx.online, mute, Token::Warn, None).clicked() {
            cx.set(base_param(strip, Base::Mute), ParamValue::Switch(!mute));
        }
        for (label, kind) in [("PFL", Solo::Pfl), ("AFL", Solo::Afl)] {
            let on = solo == kind;
            if toggle(ui, label, cx.online, on, Token::Info, None).clicked() {
                let next = if on { Solo::Off } else { kind };
                cx.set(ParamRef::Solo(strip), ParamValue::Solo(next));
            }
        }
    });
}

/// The sends of the strip: on, tap, level and pan; Add send.
fn sends(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef) {
    let Ok(view) = show.strip(strip) else { return };
    section(ui, "Sends");
    for send in view.sends() {
        send_controls(ui, cx, show, strip, send);
    }
    let add = action(ui, "Add send", cx.online, false);
    if add.clicked() {
        cx.view.overlay = Some((Overlay::AddSend(strip), add.rect.left_bottom()));
    }
}

fn send_controls(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef, send: &BusSend) {
    let target = |param| ParamRef::Send {
        from: strip,
        to: send.bus,
        param,
    };
    let bus_name = show
        .bus(send.bus)
        .map_or_else(|_| "Missing bus".to_owned(), |bus| bus.name.clone());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(96.0, LINE), Sense::hover());
        paint_text(
            ui,
            rect.left_center(),
            Align2::LEFT_CENTER,
            bus_name,
            Role::Title,
            Token::Text,
            rect.width(),
        );
        if toggle(ui, "On", cx.online, send.on, Token::Text, None).clicked() {
            cx.set(target(SendParam::On), ParamValue::Switch(!send.on));
        }
        let pre = send.tap == Tap::PreFader;
        if toggle(ui, "Pre fader", cx.online, pre, Token::Text, None).clicked() {
            let tap = if pre { Tap::PostFader } else { Tap::PreFader };
            cx.set(target(SendParam::Tap), ParamValue::Tap(tap));
        }
        ui.add_space(space::S12);
        if two_step(
            ui,
            &mut cx.view.armed,
            Armed::RemoveSend(strip, send.bus),
            "Remove",
            "Confirm",
            cx.online,
        ) {
            cx.transact(vec![Edit::RemoveSend {
                from: strip,
                to: send.bus,
            }]);
        }
    });
    ui.add_space(space::S4);
    let id = Id::new(("send", strip, send.bus));
    if let Some(value) = slider(
        ui,
        id.with("level"),
        "Level",
        send.level_db,
        Scale::FADER,
        0.0,
        cx.online,
    ) {
        cx.set(target(SendParam::Level), ParamValue::Number(value));
    }
    ui.add_space(space::S4);
    if let Some(value) = slider(
        ui,
        id.with("pan"),
        "Pan",
        send.pan,
        Scale::PAN,
        0.0,
        cx.online,
    ) {
        cx.set(target(SendParam::Pan), ParamValue::Number(value));
    }
    ui.add_space(space::S12);
}

/// The insert positions: kind, BYP, gain reduction, REJ, Not running for
/// a placeholder, and the runtime badge of a plug-in that does not run on
/// Linux, with the reason on hover. Click a filled one to edit it; click an
/// empty one to pick an FX.
fn inserts(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef) {
    let Ok(view) = show.strip(strip) else { return };
    section(ui, "Inserts");
    let rejected = cx
        .mirror
        .rejection()
        .map(|rejection| rejection.slots(show))
        .unwrap_or_default();
    ui.spacing_mut().item_spacing.y = 0.0;
    for (index, position) in (0u8..).zip(view.inserts()) {
        let instance = position.and_then(|fx| show.fx(fx).ok());
        let runtime = position
            .and_then(|fx| cx.mirror.rack(fx))
            .map(|rack| rack.runtime);
        let label = format!(
            "{}  {}",
            index + 1,
            instance.map_or("Empty", |fx| fx.kind.name())
        );
        let detail = if rejected.contains(&(strip, index)) {
            "REJ".to_owned()
        } else if instance.is_some_and(|fx| !cx.mirror.runs_fx(fx.kind)) {
            "Not running".to_owned()
        } else if let Some(fx) = instance {
            let reduction = cx
                .mirror
                .reduction(fx.id)
                .map_or(0.0, |peak| peak.level(cx.now).max(0.0));
            if fx.bypass {
                "BYP".to_owned()
            } else if fx::reduces_gain(fx.kind) && reduction >= 0.5 {
                format!("GR {reduction:.0} dB")
            } else if let Some((badge, _)) = runtime.and_then(plugin::runtime_badge) {
                badge.to_owned()
            } else {
                String::new()
            }
        } else {
            "Add".to_owned()
        };
        let current = instance.is_some() && cx.view.insert == Some(index);
        let response = list_row(
            ui,
            &label,
            &detail,
            current,
            instance.is_some() || cx.online,
        );
        let response = match runtime {
            Some(runtime) => response.on_hover_text(plugin::runtime_text(runtime)),
            None => response,
        };
        if response.clicked() {
            if instance.is_some() {
                cx.view.insert = Some(index);
            } else {
                let slot = InsertSlot { strip, index };
                cx.view.overlay = Some((Overlay::FxPicker(slot), response.rect.left_bottom()));
            }
        }
    }
}

/// The FX panel of the selected insert.
fn fx_column(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef) {
    let Ok(view) = show.strip(strip) else { return };
    let selected = cx
        .view
        .insert
        .and_then(|index| Some((index, view.inserts().get(usize::from(index)).copied()??)));
    let Some((index, fx_id)) = selected else {
        section(ui, "FX");
        text(
            ui,
            "Select an insert to edit its FX.",
            Role::Body,
            Token::Dim,
        );
        return;
    };
    let Ok(instance) = show.fx(fx_id) else { return };
    section(
        ui,
        &format!("{}, insert {}", instance.kind.name(), index + 1),
    );
    let running = cx.mirror.runs_fx(instance.kind);
    if !running {
        note(
            ui,
            &format!("Not running. {}", placeholder_text(instance.kind)),
            Token::Warn,
        );
        ui.add_space(space::S8);
    }
    if cx.mirror.reasons_for(ObjectRef::Fx(fx_id)).next().is_some() {
        text(
            ui,
            "The latest change to this FX was not admitted.",
            Role::Body,
            Token::Fault,
        );
    }
    if fx::panel(ui, cx, instance, running) {
        cx.transact(vec![Edit::RemoveFx(fx_id)]);
        cx.view.insert = None;
    }
}
