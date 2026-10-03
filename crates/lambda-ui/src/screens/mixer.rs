//! The mixer: channel strips, then bus strips, in one horizontal scroll;
//! the main section (main buses and the cue bus) stays at the right.

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, UiBuilder, Vec2};
use lambda_model::{
    BusPreset, CueSource, ParamRef, ParamSet, ParamValue, Show, Solo, Strip, StripRef,
};
use lambda_protocol::Request;

use crate::app::{Command, Cx, Overlay};
use crate::edits::{NewBus, NewChannels};
use crate::screens::strip::{STRIP_WIDTH, StripView, column, fader};
use crate::theme::widgets::{action, paint_text, picker};
use crate::theme::{LINE, Role, Token, space};

/// The height of the mixer's action line.
const TOOLBAR: f32 = LINE + space::S16;

/// Draws the mixer.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>) {
    let mirror = cx.mirror;
    let Some(show) = mirror.show() else {
        let message = if cx.online {
            "Waiting for the show."
        } else {
            "No engine. Waiting for the link to open."
        };
        centred(ui, message);
        return;
    };
    toolbar(ui, cx, show);
    let body = ui.available_rect_before_wrap();
    let mains: Vec<_> = show
        .buses
        .iter()
        .filter(|bus| bus.preset == BusPreset::Main)
        .collect();
    #[allow(clippy::cast_precision_loss, reason = "a few main buses")]
    let main_width = (mains.len() + 1) as f32 * STRIP_WIDTH + space::S8;
    let main_rect = Rect::from_min_max(
        Pos2::new(body.right() - main_width, body.top()),
        body.right_bottom(),
    );
    let strips_rect =
        Rect::from_min_max(body.left_top(), Pos2::new(main_rect.left(), body.bottom()));
    let mut strips = ui.new_child(UiBuilder::new().id_salt("strips").max_rect(strips_rect));
    egui::ScrollArea::horizontal()
        .auto_shrink(false)
        .show(&mut strips, |ui| {
            // Not `horizontal`: it caps the row at one line, and a strip
            // column takes the full height.
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                if show.channels.is_empty() {
                    let (rect, _) = ui.allocate_exact_size(
                        Vec2::new(320.0, ui.available_height()),
                        Sense::hover(),
                    );
                    paint_text(
                        ui,
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "No channels yet. Add channels to start.",
                        Role::Body,
                        Token::Dim,
                        rect.width(),
                    );
                }
                for (index, channel) in show.channels.iter().enumerate() {
                    column(
                        ui,
                        cx,
                        show,
                        StripView::channel(channel),
                        &format!("{:02}", index + 1),
                    );
                }
                let buses = show
                    .buses
                    .iter()
                    .filter(|bus| bus.preset != BusPreset::Main);
                for (index, bus) in buses.enumerate() {
                    if index == 0 {
                        ui.add_space(space::S8);
                    }
                    column(
                        ui,
                        cx,
                        show,
                        StripView::bus(bus),
                        &format!("B{}", index + 1),
                    );
                }
            });
        });
    let mut main = ui.new_child(
        UiBuilder::new()
            .id_salt("main")
            .max_rect(main_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Min)),
    );
    main.spacing_mut().item_spacing.x = 0.0;
    main.painter().vline(
        main_rect.left() + 0.5,
        main_rect.y_range(),
        Token::Dim.hairline(),
    );
    main.add_space(space::S8);
    for (index, bus) in mains.iter().enumerate() {
        column(
            &mut main,
            cx,
            show,
            StripView::bus(bus),
            &format!("M{}", index + 1),
        );
    }
    cue_column(&mut main, cx, show);
}

/// A dim message in the middle of the screen.
fn centred(ui: &mut Ui, message: &str) {
    let rect = ui.available_rect_before_wrap();
    paint_text(
        ui,
        rect.center(),
        Align2::CENTER_CENTER,
        message,
        Role::Body,
        Token::Dim,
        rect.width(),
    );
    ui.allocate_rect(rect, Sense::hover());
}

/// The action line: add channels, add a bus, and the strip counts.
fn toolbar(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), TOOLBAR), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Token::Hairline.hairline(),
    );
    let mut line = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(Vec2::new(space::S12, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    line.spacing_mut().item_spacing.x = space::S8;
    let online = cx.online;
    let add_channels = action(&mut line, "Add channels", online, false);
    if add_channels.clicked() {
        cx.view.overlay = Some((
            Overlay::AddChannels(NewChannels::default()),
            add_channels.rect.left_bottom(),
        ));
    }
    let add_bus = action(&mut line, "Add bus", online, false);
    if add_bus.clicked() {
        cx.view.overlay = Some((
            Overlay::AddBus(NewBus::default()),
            add_bus.rect.left_bottom(),
        ));
    }
    let count = |count: usize, one: &str, many: &str| {
        format!("{count} {}", if count == 1 { one } else { many })
    };
    let counts = format!(
        "{}  {}",
        count(show.channels.len(), "channel", "channels"),
        count(show.buses.len(), "bus", "buses")
    );
    paint_text(
        ui,
        Pos2::new(rect.right() - space::S12, rect.center().y),
        Align2::RIGHT_CENTER,
        counts,
        Role::Body,
        Token::Dim,
        rect.width() / 2.0,
    );
}

/// The cue column: solo state, the idle source, Clear solo and the cue
/// level.
fn cue_column(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(STRIP_WIDTH, ui.available_height()),
        Sense::hover(),
    );
    let inner = rect.shrink(space::S8);
    paint_text(
        ui,
        Pos2::new(inner.left(), rect.top() + f32::midpoint(LINE, space::S4)),
        Align2::LEFT_CENTER,
        "Cue",
        Role::Title,
        Token::Text,
        inner.width(),
    );
    let soloed: Vec<StripRef> = show
        .strips()
        .filter(|strip| solo_of(show, strip.strip_ref()) != Solo::Off)
        .map(Strip::strip_ref)
        .collect();
    let (state, token) = if soloed.is_empty() {
        ("No solo".to_owned(), Token::Dim)
    } else {
        (format!("Solo {}", soloed.len()), Token::Info)
    };
    let top = rect.top() + LINE + space::S12;
    paint_text(
        ui,
        Pos2::new(inner.left(), top + LINE / 2.0),
        Align2::LEFT_CENTER,
        state,
        Role::Body,
        token,
        inner.width(),
    );
    let idle = match show.cue.idle {
        CueSource::Silent => "Silent".to_owned(),
        CueSource::Bus(id) => show
            .bus(id)
            .map_or_else(|_| "Missing".to_owned(), |bus| bus.name.clone()),
    };
    let mut source = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(
        Pos2::new(inner.left(), top + LINE + space::S4),
        Vec2::new(inner.width(), LINE + space::S2),
    )));
    let response = picker(&mut source, &idle, Token::Text, inner.width())
        .on_hover_text("What the cue bus plays when no strip is soloed");
    if response.clicked() && cx.online {
        cx.view.overlay = Some((Overlay::CueSource, response.rect.left_bottom()));
    }
    let mut clear = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(
        Pos2::new(inner.left() - space::S6, top + LINE * 2.0 + space::S12),
        Vec2::new(inner.width() + space::S6, LINE),
    )));
    if action(&mut clear, "Clear solo", !soloed.is_empty(), false).clicked() {
        let sets = soloed
            .into_iter()
            .map(|strip| ParamSet {
                target: ParamRef::Solo(strip),
                value: ParamValue::Solo(Solo::Off),
                ramp: None,
            })
            .collect();
        cx.commands.push(Command::Request(Request::Set(sets)));
    }
    let area = Rect::from_min_max(
        Pos2::new(inner.left(), top + LINE * 4.0 + space::S8),
        Pos2::new(inner.right(), inner.bottom() - LINE - space::S4),
    );
    let shown = fader(
        ui,
        cx,
        Id::new("cue-level"),
        area,
        show.cue.level_db,
        ParamRef::CueLevel,
        &[],
    );
    paint_text(
        ui,
        Pos2::new(area.center().x, inner.bottom() - LINE / 2.0),
        Align2::CENTER_CENTER,
        crate::scale::fader_label(shown),
        Role::Body,
        Token::Text,
        inner.width(),
    );
}

/// The solo state of a strip; off for a strip that does not exist.
fn solo_of(show: &Show, strip: StripRef) -> Solo {
    match strip {
        StripRef::Channel(id) => show.channel(id).map_or(Solo::Off, |ch| ch.solo),
        StripRef::Bus(id) => show.bus(id).map_or(Solo::Off, |bus| bus.solo),
    }
}
