//! The name bar: one tile per strip, always at the bottom of the window.
//!
//! The tiles show the mixer's layer and line up with its columns; the
//! main section's tiles stay at the right. At the left, under the layer
//! rail, a cell names the layer and steps through the layers, so the
//! operator can change layer from every screen. A tile shows the strip's
//! number, name and colour, its post-fader level (or `Clip` while its
//! clip latch is set; a click on it clears it), and a flag when it is
//! muted, soloed or named by a rejection. A strip that a group mutes has a
//! `Muted ·` flag with the group's name, apart from its own `M`. A click
//! selects the strip; Ctrl-click or Cmd-click adds it to the selection or
//! removes it, Shift-click selects the range from the primary; a
//! double-click opens it on the strip page. Every selected tile has the
//! accent ring.
//!
//! A DCA or mute group has a tile too: its number, name and colour, a Mix
//! chip, and its fader level and mute (a DCA) or its switch (a mute group).
//! Ctrl, Cmd or Shift and a click add it to the selection; a double-click
//! opens its settings.
//!
//! A tile's Mix chip makes the strip the active mix. While a mix is
//! active, its tile has a ring in its colour, and the other tiles show
//! their send in the mix (the tap and the level, or `No send`) in place of
//! the level meter.
//!
//! In layer edit mode, a click on a column picks its strip, and a strip's
//! tile drags onto another column of the layer. While a verb of the top bar
//! is armed, a tile is the target of its strip's processing and the Mix
//! chip of its sends.

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{GroupRef, Show, Solo, StripRef, Tap};

use crate::app::{Cx, Overlay, Screen, Target};
use crate::edits::move_column;
use crate::meters::MeterId;
use crate::scale::fader_label;
use crate::screens::meters;
use crate::screens::mixer::{self, Slot, solo_of};
use crate::screens::strip::{
    MixRole, NARROW, STRIP_WIDTH, find_send, group_mute_text, peaks, rail_colour, rejected,
    verb_target,
};
use crate::theme::widgets::{
    ChipTone, chip_at, chip_width, dashed_rect, dot, drop_target, horizontal_meter, paint_text,
};
use crate::theme::{CHIP, DOT, HAIRLINE, Role, Token, radius, space};

/// Draws the name bar into the bottom panel.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>) {
    let full = ui.max_rect();
    ui.painter().hline(
        full.x_range(),
        full.top() + HAIRLINE / 2.0,
        Token::Hairline.hairline(),
    );
    let Some(show) = cx.mirror.show() else {
        return;
    };
    let row = Rect::from_min_max(
        Pos2::new(full.left() + space::S12, full.top() + space::S6),
        Pos2::new(full.right() - space::S12, full.bottom() - space::S10),
    );
    let (rail, strips, main) = mixer::split(row, show);
    ui.painter().vline(
        mixer::divider(main),
        main.y_range(),
        Token::Hairline.hairline(),
    );
    layer_cell(ui, cx, show, rail);
    let size = show.layers.size;
    let slots = mixer::current(show, cx.view)
        .map(|layer| mixer::layer_slots(show, &layer))
        .unwrap_or_default();
    for (index, slot) in slots.into_iter().enumerate() {
        let rect = mixer::column_rect(strips, size, index);
        match slot {
            Slot::Strip(strip, label) => {
                tile_at(ui, cx, show, strip, &label, rect, Some(index));
                if cx.view.layer_edit && !Target::Strip(strip).armed(cx, show) {
                    dashed_rect(ui, rect.expand(space::S2), Token::Accent, radius::TILE);
                    assign_target(ui, cx, show, strips, rect, index, true);
                }
            }
            Slot::Group(group, label) => {
                group_tile(ui, cx, show, group, &label, rect, index);
                if cx.view.layer_edit {
                    dashed_rect(ui, rect.expand(space::S2), Token::Accent, radius::TILE);
                    assign_target(ui, cx, show, strips, rect, index, true);
                }
            }
            Slot::Add(_) | Slot::Empty => {
                let border = if cx.view.layer_edit {
                    Token::Accent
                } else {
                    Token::HoverFill
                };
                dashed_rect(ui, rect, border, radius::TILE);
                assign_target(ui, cx, show, strips, rect, index, false);
            }
        }
    }
    let mut left = main.left();
    for (strip, label) in mixer::mains(show) {
        let rect = Rect::from_min_size(
            Pos2::new(left, row.top()),
            Vec2::new(STRIP_WIDTH, row.height()),
        );
        tile_at(ui, cx, show, strip, &label, rect, None);
        left += STRIP_WIDTH + space::S6;
    }
    let rect = Rect::from_min_size(
        Pos2::new(left, row.top()),
        Vec2::new(STRIP_WIDTH, row.height()),
    );
    cue_tile(ui, show, rect);
}

/// The layer cell under the rail: "Layer" over the shown layer's letter
/// (the page of a spill), with a step to the previous layer at the left
/// and the next at the right.
fn layer_cell(ui: &Ui, cx: &mut Cx<'_>, show: &Show, rect: Rect) {
    let painter = ui.painter();
    painter.rect_filled(rect, radius::TILE, Token::Surface.color());
    painter.rect_stroke(
        rect,
        radius::TILE,
        Token::Hairline.hairline(),
        egui::StrokeKind::Inside,
    );
    let (shown, count, label) = mixer::layer_position(show, cx.view);
    paint_text(
        ui,
        Pos2::new(rect.center().x, rect.top() + space::S6 + 8.0),
        Align2::CENTER_CENTER,
        "Layer",
        Role::Label,
        Token::Dim,
        rect.width(),
    );
    let y = rect.bottom() - space::S6 - CHIP / 2.0;
    paint_text(
        ui,
        Pos2::new(rect.center().x, y),
        Align2::CENTER_CENTER,
        label,
        Role::Label,
        Token::Text,
        rect.width() - space::S24,
    );
    let half = |left: bool| {
        let x = if left { rect.left() } else { rect.center().x };
        Rect::from_min_size(
            Pos2::new(x, rect.top()),
            Vec2::new(rect.width() / 2.0, rect.height()),
        )
    };
    for (left, arrow, enabled) in [(true, "‹", shown > 0), (false, "›", shown + 1 < count)] {
        let area = half(left);
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui.interact(area, Id::new(("layer-step", left)), sense);
        let token = match (enabled, response.hovered()) {
            (false, _) => Token::Faint,
            (true, true) => Token::Text,
            (true, false) => Token::Dim,
        };
        let x = if left {
            rect.left() + space::S8
        } else {
            rect.right() - space::S8
        };
        paint_text(
            ui,
            Pos2::new(x, y),
            Align2::CENTER_CENTER,
            arrow,
            Role::Body,
            token,
            f32::INFINITY,
        );
        let hint = if left { "Previous layer" } else { "Next layer" };
        if response.on_hover_text(hint).clicked() {
            mixer::step_layer(show, cx.view, !left);
        }
    }
}

/// The frame of a tile: the surface, a wash of the strip colour, the
/// colour bar and the border.
fn frame(ui: &Ui, rect: Rect, colour: egui::Color32, border: Token, ring: bool) {
    let painter = ui.painter();
    painter.rect_filled(rect, radius::TILE, Token::Surface.color());
    painter.rect_filled(rect, radius::TILE, colour.gamma_multiply(0.08));
    painter.rect_filled(
        Rect::from_min_max(
            Pos2::new(rect.left() + space::S8, rect.top()),
            Pos2::new(rect.right() - space::S8, rect.top() + 3.0),
        ),
        egui::CornerRadius {
            nw: 0,
            ne: 0,
            sw: 2,
            se: 2,
        },
        colour,
    );
    if ring {
        painter.rect_stroke(
            rect.expand(space::S2),
            radius::TILE,
            egui::Stroke::new(space::S2, Token::Accent.color().gamma_multiply(0.3)),
            egui::StrokeKind::Outside,
        );
    }
    painter.rect_stroke(
        rect,
        radius::TILE,
        border.hairline(),
        egui::StrokeKind::Inside,
    );
}

/// The number and the name on the tile's first line.
fn title(ui: &Ui, rect: Rect, label: &str, name: &str) {
    let y = rect.top() + space::S6 + 9.0;
    let number = paint_text(
        ui,
        Pos2::new(rect.left() + space::S8, y),
        Align2::LEFT_CENTER,
        label,
        Role::Mono,
        Token::Dim,
        f32::INFINITY,
    );
    paint_text(
        ui,
        Pos2::new(number.right() + space::S6, y),
        Align2::LEFT_CENTER,
        name,
        Role::Strong,
        Token::Text,
        (rect.right() - number.right() - space::S6 * 2.0).max(0.0),
    );
}

/// In layer edit mode, `rect` picks the strip of column `index`: a click
/// opens the strip picker. A strip's tile (`movable`) also drags onto
/// another column of the layer, whose tiles are in `strips`: the two
/// columns swap, so an empty column takes the strip and leaves this one
/// empty.
#[allow(clippy::too_many_arguments, reason = "one column's place")]
fn assign_target(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    strips: Rect,
    rect: Rect,
    index: usize,
    movable: bool,
) {
    if !cx.view.layer_edit {
        return;
    }
    let movable = movable && cx.online;
    let sense = if movable {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let response = ui.interact(rect, Id::new(("name-assign", index)), sense);
    if movable && (response.dragged() || response.drag_stopped()) {
        let size = show.layers.size;
        let to = ui
            .ctx()
            .pointer_latest_pos()
            .and_then(|pos| {
                (0..size.columns()).find(|column| {
                    mixer::column_rect(strips, size, *column)
                        .x_range()
                        .contains(pos.x)
                })
            })
            .filter(|to| *to != index);
        if response.drag_stopped() {
            let layer = mixer::current_index(show, cx.view);
            if let Some(edits) = to.and_then(|to| move_column(show, layer, index, to)) {
                cx.transact(edits);
            }
        } else if let Some(to) = to {
            drop_target(
                ui,
                mixer::column_rect(strips, size, to),
                radius::TILE,
                "Move here",
            );
        }
        return;
    }
    let hint = if movable {
        "Pick the strip of this column, or drag it onto another column"
    } else {
        "Pick the strip of this column"
    };
    if response.on_hover_text(hint).clicked() {
        cx.view.overlay = Some((
            Overlay::AssignColumn {
                column: index,
                fill: false,
            },
            Pos2::new(rect.left(), rect.top() - 420.0),
        ));
    }
}

/// One strip's tile in `rect`: in layer column `column`, or in the main
/// section for `None`. A main bus may show in both.
#[allow(clippy::too_many_arguments, reason = "one tile's place")]
fn tile_at(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    strip: StripRef,
    label: &str,
    rect: Rect,
    column: Option<usize>,
) {
    let Some(view) = mixer::strip_view(show, strip) else {
        return;
    };
    let id = Id::new(("name-tile", strip, column));
    let response = ui.interact(rect, id, Sense::click());
    let selected = cx.view.is_selected(strip.into());
    let border = if response.hovered() && !selected {
        Token::Dim
    } else {
        Token::Hairline
    };
    let colour = rail_colour(view.colour);
    frame(ui, rect, colour, border, selected);
    let mixing = cx.view.mix == Some(strip);
    if mixing {
        ui.painter().rect_stroke(
            rect.expand(space::S2),
            radius::TILE,
            egui::Stroke::new(space::S2, colour),
            egui::StrokeKind::Outside,
        );
    }
    let mut title_rect = rect;
    if rect.width() >= NARROW {
        let width = chip_width(ui, "Mix");
        let chip = Rect::from_min_size(
            Pos2::new(
                rect.right() - space::S8 - width,
                rect.top() + space::S6 + 9.0 - CHIP / 2.0,
            ),
            Vec2::new(width, CHIP),
        );
        let tone = if mixing {
            ChipTone::Neutral
        } else {
            ChipTone::Quiet
        };
        let response = chip_at(ui, chip, id.with("mix"), "Mix", tone, true);
        if !verb_target(ui, cx, show, Target::Sends(strip), &response, radius::SMALL)
            && response
                .on_hover_text("Make this strip the active mix")
                .clicked()
        {
            cx.view.toggle_mix(strip);
        }
        title_rect.max.x = chip.left() - space::S4;
    }
    title(ui, title_rect, label, view.name);
    let y = rect.bottom() - space::S6 - CHIP / 2.0;
    let mut right = rect.right() - space::S8;
    let flag = |ui: &Ui, right: f32, text: &str, tone: ChipTone| {
        let width = chip_width(ui, text);
        let chip = Rect::from_min_size(
            Pos2::new(right - width, y - CHIP / 2.0),
            Vec2::new(width, CHIP),
        );
        chip_at(ui, chip, id.with(text), text, tone, false);
        chip.left() - space::S4
    };
    if rejected(cx, show, strip) {
        dot(ui, Pos2::new(right - DOT / 2.0, y), Token::Fault);
        right -= DOT + space::S4;
    }
    match view.solo {
        Solo::Pfl => right = flag(ui, right, "PFL", ChipTone::Info),
        Solo::Afl => right = flag(ui, right, "AFL", ChipTone::Info),
        Solo::Off => {}
    }
    if view.mute {
        right = flag(ui, right, "M", ChipTone::Warn);
    }
    if let Some(text) = group_mute_text(show, strip)
        && rect.width() >= NARROW
    {
        right = flag(ui, right, &text, ChipTone::Warn);
    }
    let left = rect.left() + space::S8;
    match MixRole::of(show, cx.view.mix, strip) {
        MixRole::Own => level(ui, cx, strip, view.width, id, left..=right, y),
        MixRole::Send { from, to } => send_state(ui, show, from, to, id, left, right, y),
        MixRole::Out => {}
    }
    let name = format!("{label} {}", view.name);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, &name)
    });
    if verb_target(ui, cx, show, Target::Strip(strip), &response, radius::TILE) {
        return;
    }
    if response.clicked() {
        mixer::click_select(ui, show, cx.view, strip.into());
    }
    if response.double_clicked() {
        cx.view.select(strip);
        cx.view.screen = Screen::Strip;
    }
}

/// The tile of a DCA or mute group in layer column `column`: a Mix chip
/// that makes it the active group mix, and on the lower line its fader
/// level and `M` while muted (a DCA), or `On` (a mute group).
#[allow(clippy::too_many_arguments, reason = "one tile's place")]
fn group_tile(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    group: GroupRef,
    label: &str,
    rect: Rect,
    column: usize,
) {
    let Ok(name) = show.group_name(group) else {
        return;
    };
    let id = Id::new(("group-tile", group, column));
    let response = ui.interact(rect, id, Sense::click());
    let selected = cx.view.is_selected(group.into());
    let border = if response.hovered() && !selected {
        Token::Dim
    } else {
        Token::Hairline
    };
    let colour = mixer::group_colour(show, group);
    frame(ui, rect, colour, border, selected);
    let mixing = cx.view.group_mix == Some(group);
    if mixing {
        ui.painter().rect_stroke(
            rect.expand(space::S2),
            radius::TILE,
            egui::Stroke::new(space::S2, colour),
            egui::StrokeKind::Outside,
        );
    }
    let mut title_rect = rect;
    if rect.width() >= NARROW {
        let width = chip_width(ui, "Mix");
        let chip = Rect::from_min_size(
            Pos2::new(
                rect.right() - space::S8 - width,
                rect.top() + space::S6 + 9.0 - CHIP / 2.0,
            ),
            Vec2::new(width, CHIP),
        );
        let tone = if mixing {
            ChipTone::Neutral
        } else {
            ChipTone::Quiet
        };
        if chip_at(ui, chip, id.with("mix"), "Mix", tone, true)
            .on_hover_text("Show and set the members on the strip columns")
            .clicked()
        {
            cx.view.toggle_group_mix(group);
        }
        title_rect.max.x = chip.left() - space::S4;
    }
    title(ui, title_rect, label, name);
    let y = rect.bottom() - space::S6 - CHIP / 2.0;
    let (level, flag) = match group {
        GroupRef::Dca(id) => show.dca(id).map_or((String::new(), None), |dca| {
            (fader_label(dca.fader_db), dca.mute.then_some("M"))
        }),
        GroupRef::Mute(id) => show.mute_group(id).map_or((String::new(), None), |group| {
            ("Mute group".to_owned(), group.on.then_some("On"))
        }),
    };
    let mut right = rect.right() - space::S8;
    if let Some(flag) = flag {
        let width = chip_width(ui, flag);
        let chip = Rect::from_min_size(
            Pos2::new(right - width, y - CHIP / 2.0),
            Vec2::new(width, CHIP),
        );
        chip_at(ui, chip, id.with(flag), flag, ChipTone::Warn, false);
        right = chip.left() - space::S4;
    }
    let left = rect.left() + space::S8;
    paint_text(
        ui,
        Pos2::new(left, y),
        Align2::LEFT_CENTER,
        level,
        Role::Mono,
        Token::Text,
        (right - left).max(0.0),
    );
    let text = format!("{label} {name}");
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, &text)
    });
    if response.clicked() {
        mixer::click_select(ui, show, cx.view, group.into());
    }
    if response.double_clicked() {
        cx.view.overlay = Some((
            Overlay::GroupSettings(group),
            Pos2::new(rect.left(), rect.top() - 220.0),
        ));
    }
}

/// The post-fader level of `strip` on a tile's lower line, across `span`:
/// a meter, or `Clip` while the strip's clip latch is set.
fn level(
    ui: &Ui,
    cx: &mut Cx<'_>,
    strip: StripRef,
    width: lambda_model::Width,
    id: Id,
    span: std::ops::RangeInclusive<f32>,
    y: f32,
) {
    let (left, right) = (*span.start(), *span.end());
    let at = Pos2::new(left, y);
    if meters::clip_latch(
        ui,
        cx,
        MeterId::Strip(strip),
        id.with("clip"),
        at,
        Align2::LEFT_CENTER,
    ) {
        return;
    }
    let [_, _, post] = peaks(cx, strip, width);
    let meter = Rect::from_min_max(Pos2::new(left, y - 2.0), Pos2::new(right, y + 2.0));
    if meter.width() > space::S8 {
        horizontal_meter(ui, meter, &post, cx.now, cx.online);
    }
}

/// The state of the send from `from` to `to` on a tile's lower line, from
/// `left` to `right`: a `Pre` or `Post` chip and the level (or `Send off`),
/// or `No send`.
#[allow(clippy::too_many_arguments, reason = "one line's place")]
fn send_state(
    ui: &Ui,
    show: &Show,
    from: StripRef,
    to: lambda_model::BusId,
    id: Id,
    left: f32,
    right: f32,
    y: f32,
) {
    let Some(send) = find_send(show, from, to) else {
        paint_text(
            ui,
            Pos2::new(left, y),
            Align2::LEFT_CENTER,
            "No send",
            Role::Label,
            Token::Dim,
            (right - left).max(0.0),
        );
        return;
    };
    let (tap, tone) = match send.tap {
        Tap::PreFader => ("Pre", ChipTone::Info),
        Tap::PostFader => ("Post", ChipTone::Quiet),
    };
    let width = chip_width(ui, tap);
    if left + width > right {
        return;
    }
    let chip = Rect::from_min_size(Pos2::new(left, y - CHIP / 2.0), Vec2::new(width, CHIP));
    chip_at(ui, chip, id.with("tap"), tap, tone, false);
    let level = if send.on {
        fader_label(send.level_db)
    } else {
        "Send off".to_owned()
    };
    paint_text(
        ui,
        Pos2::new(chip.right() + space::S4, y),
        Align2::LEFT_CENTER,
        level,
        Role::Mono,
        if send.on { Token::Text } else { Token::Dim },
        (right - chip.right() - space::S4).max(0.0),
    );
}

/// The cue bus's tile: its name and the solo count.
fn cue_tile(ui: &Ui, show: &Show, rect: Rect) {
    frame(ui, rect, Token::Info.color(), Token::Hairline, false);
    title(ui, rect, "Q", "Cue");
    let soloed = show
        .strips()
        .filter(|strip| solo_of(show, strip.strip_ref()) != Solo::Off)
        .count();
    let text = if soloed == 0 {
        "No solo".to_owned()
    } else {
        format!("Solo · {soloed}")
    };
    paint_text(
        ui,
        Pos2::new(
            rect.left() + space::S8,
            rect.bottom() - space::S6 - CHIP / 2.0,
        ),
        Align2::LEFT_CENTER,
        text,
        Role::Label,
        if soloed == 0 { Token::Dim } else { Token::Info },
        rect.width() - space::S16,
    );
}
