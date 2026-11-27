//! The blocks of a console-style editor: one block per band or section,
//! all in view at once, under the editor's graph or beside its curve.
//!
//! A block has a title (its band's name in its band's colour), its In or
//! Bypass switch in the title row where the kind has one, its shape or
//! mode buttons, its value boxes ([`value_box`]) and, for a band with a
//! dynamic gain, a bar of that gain change at its right. A block of a band
//! is tied to its node and its fill in the graph: a click on either
//! selects the band, and the selected band's block and node show it; a
//! pointer over one lights the other.
//!
//! The blocks go side by side, as many in a row as fit, each as wide as
//! its share of the row; a block puts its value boxes in as many columns
//! as its width holds, so a wide block is low and leaves the graph room.

use std::borrow::Cow;

use egui::{Align2, Color32, Id, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use lambda_model::{FxId, ParamDesc, ParamKind, ParamRef, ParamValue};

use super::{Controls, control_name, select_part, touched_id, value_of};
use crate::app::Cx;
use crate::scale::Scale;
use crate::theme::value_box::{self, ValueBox};
use crate::theme::widgets::{choice, focus_outline, galley, paint_text, toggle_at, toggle_width};
use crate::theme::{Density, LINE, Role, Token, radius, space};

/// The space between two blocks, and between a block's edge and its cells.
pub(super) const GAP: f32 = space::S6;
/// The space between two cells of a block.
const CELL_GAP: f32 = space::S4;
/// The width of a block's gain change bar and its reading.
const METER: f32 = 26.0;
/// The width that a block's gain change bar takes at its right: a column
/// in a roomy block; a dense block has the bar across, under its title.
fn side_meter(block: &Block, dense: bool) -> f32 {
    if block.change.is_some() && !dense {
        METER + CELL_GAP
    } else {
        0.0
    }
}

/// The scale of a block's gain change bar, in dB either side of 0.
const CHANGE_DB: f32 = 18.0;

/// What an In or Bypass switch in a block's title row says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Switch {
    /// Lit when the parameter is on: the band is in (`enabled`).
    In,
    /// Lit when the parameter is on: the band is out (`bypass`).
    Bypass,
}

/// One block's facts.
#[derive(Clone, Debug)]
pub(super) struct Block {
    pub(super) title: Cow<'static, str>,
    /// The band's colour; `None` for a section with no band.
    pub(super) colour: Option<Color32>,
    /// The band (part) that the block edits, for the selection.
    pub(super) part: Option<usize>,
    /// The switch in the title row and its parameter.
    pub(super) switch: Option<(&'static ParamDesc, Switch)>,
    /// The controls, in order: a choice is a row of buttons, a toggle a
    /// lit button, a continuous parameter a value box.
    pub(super) cells: Vec<&'static ParamDesc>,
    /// The detail meter of the band's gain change, for its bar.
    pub(super) change: Option<u16>,
}

impl Block {
    /// A block of `cells` under `title`, with no band.
    pub(super) fn section(
        title: impl Into<Cow<'static, str>>,
        cells: Vec<&'static ParamDesc>,
    ) -> Self {
        Self {
            title: title.into(),
            colour: None,
            part: None,
            switch: None,
            cells,
            change: None,
        }
    }
}

/// The place of each block of a layout, from the top left of the blocks,
/// and the height of them all.
#[derive(Clone, Debug, Default)]
pub(super) struct Layout {
    pub(super) places: Vec<Rect>,
    pub(super) height: f32,
    /// True when the value boxes take as many columns as their short names
    /// allow, so the blocks are low.
    pub(super) dense: bool,
}

/// The least width of the value box of `desc` named `name`: one row, or
/// two lines when `dense`.
fn box_width(ui: &Ui, desc: &ParamDesc, name: &str, dense: bool) -> f32 {
    let scale = Scale::fx(desc);
    if dense {
        value_box::stacked_width(ui, name, &scale, desc.default)
    } else {
        value_box::width(ui, name, &scale, desc.default)
    }
}

/// The name of a control in a value box of `width`: its name under its
/// block, or a short form where that does not fit with its reading.
fn fitted_name(ui: &Ui, desc: &ParamDesc, width: f32, dense: bool) -> Cow<'static, str> {
    let name = control_name(desc);
    if box_width(ui, desc, &name, dense) <= width {
        return name;
    }
    let short = [
        ("Frequency", "Freq"),
        ("Threshold", "Thr"),
        ("Attack", "Att"),
        ("Release", "Rel"),
        ("Hysteresis", "Hyst"),
        ("Range", "Rng"),
        ("Ratio", "Rat"),
        ("Knee", "Kn"),
        ("Crossover", "X"),
        ("HP freq", "HP"),
        ("Filter freq", "Freq"),
    ]
    .into_iter()
    .find_map(|(long, short)| name.strip_prefix(long).map(|rest| format!("{short}{rest}")));
    match short {
        Some(short) if box_width(ui, desc, &short, dense) <= width => Cow::Owned(short),
        _ => Cow::Borrowed(""),
    }
}

/// The least width of the two-line value box of `desc`: its short name
/// over its widest reading.
fn least_value(ui: &Ui, desc: &ParamDesc) -> f32 {
    let short = fitted_name(ui, desc, 0.0, true);
    box_width(ui, desc, &short, true).max(60.0)
}

/// True for a choice that shows as icon buttons: every label has an icon.
fn has_icons(desc: &ParamDesc) -> bool {
    matches!(desc.kind, ParamKind::Choice(labels) if labels.iter().all(|label| icon_points(label, Rect::ZERO).is_some()))
}

/// The width of one icon button.
fn icon_width(ui: &Ui) -> f32 {
    match Density::of(ui.ctx()) {
        Density::Mouse => 34.0,
        Density::Touch => 42.0,
    }
}

/// The parts (label widths) of a choice of `labels` and the rows they take
/// in `width`, as [`choice`] lays them out.
fn choice_rows(ui: &Ui, labels: &[&str], width: f32) -> usize {
    let density = Density::of(ui.ctx());
    let mut rows = 1;
    let mut used = 0.0;
    for label in labels {
        let text = galley(ui, *label, Role::Body, Token::Text, f32::INFINITY)
            .size()
            .x;
        let part = density
            .least(Vec2::new(text + space::S10 * 2.0, density.row()))
            .x;
        if used > 0.0 && used + part > width {
            rows += 1;
            used = 0.0;
        }
        used += part;
    }
    rows
}

/// The least inner width of `block`: its title and switch, its widest
/// value box (with its whole name, or its short one when `dense`) and its
/// icon rows.
fn least_inner(ui: &Ui, block: &Block, dense: bool) -> f32 {
    let title = galley(
        ui,
        block.title.as_ref(),
        Role::Strong,
        Token::Text,
        f32::INFINITY,
    )
    .size()
    .x + block.switch.map_or(0.0, |(_, switch)| {
        space::S8 + toggle_width(ui, switch_words(switch))
    });
    let cells = (block.cells.iter())
        .map(|desc| match desc.kind {
            ParamKind::Continuous if dense => least_value(ui, desc),
            ParamKind::Continuous => {
                value_box::width(ui, &control_name(desc), &Scale::fx(desc), desc.default)
            }
            ParamKind::Toggle => toggle_width(ui, &control_name(desc)),
            ParamKind::Choice(labels) if has_icons(desc) => {
                #[allow(clippy::cast_precision_loss, reason = "a few icons")]
                let width = icon_width(ui) * labels.len() as f32;
                width
            }
            // A choice wraps its parts, so its widest part is its least.
            ParamKind::Choice(labels) => (labels.iter())
                .map(|label| {
                    galley(ui, *label, Role::Body, Token::Text, f32::INFINITY)
                        .size()
                        .x
                        + space::S10 * 2.0
                })
                .fold(0.0, f32::max),
        })
        .fold(0.0, f32::max);
    title.max(cells + side_meter(block, dense))
}

/// The words of a switch.
const fn switch_words(switch: Switch) -> &'static str {
    match switch {
        Switch::In => "In",
        Switch::Bypass => "Bypass",
    }
}

/// The height of the title row of a block.
fn title_height(ui: &Ui) -> f32 {
    Density::of(ui.ctx()).row()
}

/// The value boxes of `block` in a block `inner` wide: the columns, and
/// the height of the block's cells.
fn cells_shape(ui: &Ui, block: &Block, inner: f32, dense: bool) -> (usize, f32) {
    let room = inner - side_meter(block, dense);
    let row = Density::of(ui.ctx()).row();
    let values: Vec<&&ParamDesc> = (block.cells.iter())
        .filter(|desc| desc.kind == ParamKind::Continuous)
        .collect();
    // As many columns as hold the whole names; one at least, where the
    // short names do.
    let whole = (values.iter())
        .map(|desc| {
            if dense {
                least_value(ui, desc)
            } else {
                value_box::width(ui, &control_name(desc), &Scale::fx(desc), desc.default)
            }
        })
        .fold(0.0, f32::max);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a few columns"
    )]
    let columns =
        (((room + CELL_GAP) / (whole + CELL_GAP)).floor() as usize).clamp(1, values.len().max(1));
    let mut height = 0.0;
    let mut add = |part: f32| {
        if height > 0.0 {
            height += CELL_GAP;
        }
        height += part;
    };
    for desc in &block.cells {
        match desc.kind {
            ParamKind::Choice(_) if has_icons(desc) => add(row),
            ParamKind::Choice(labels) => {
                #[allow(clippy::cast_precision_loss, reason = "a few rows")]
                let rows = choice_rows(ui, labels, room) as f32;
                add(rows * (row + space::S4) - space::S4);
            }
            ParamKind::Toggle => add(row),
            ParamKind::Continuous => {}
        }
    }
    let rows = values.len().div_ceil(columns);
    for _ in 0..rows {
        add(if dense {
            value_box::stacked_height(ui.ctx())
        } else {
            value_box::height(ui.ctx())
        });
    }
    (columns, height)
}

/// The height of `block` in a block `width` wide.
fn block_height(ui: &Ui, block: &Block, width: f32, dense: bool) -> f32 {
    let (_, cells) = cells_shape(ui, block, width - GAP * 2.0, dense);
    GAP + title_height(ui) + CELL_GAP + cells + GAP
}

/// The places of `blocks` in `width`: as many in a row as fit at their
/// least widths, the room of a row shared out among its blocks, the rows
/// as high as their highest block. When that is higher than `most`, the
/// value boxes take more columns with short names ([`Layout::dense`]).
pub(super) fn layout(ui: &Ui, blocks: &[Block], width: f32, most: f32) -> Layout {
    let roomy = place(ui, blocks, width, false);
    if roomy.height <= most {
        return roomy;
    }
    let dense = place(ui, blocks, width, true);
    if dense.height < roomy.height {
        dense
    } else {
        roomy
    }
}

/// The places of `blocks` in `width`, [`Layout::dense`] or not.
fn place(ui: &Ui, blocks: &[Block], width: f32, dense: bool) -> Layout {
    let least: Vec<f32> = (blocks.iter())
        .map(|block| (least_inner(ui, block, dense) + GAP * 2.0).min(width))
        .collect();
    let mut rows: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start = 0;
    let mut used = 0.0;
    for (index, block) in least.iter().enumerate() {
        if index > start && used + GAP + block > width {
            rows.push(start..index);
            start = index;
            used = 0.0;
        }
        used += if index > start { GAP } else { 0.0 } + block;
    }
    if start < blocks.len() {
        rows.push(start..blocks.len());
    }
    // Wrapped rows share the blocks out evenly (eight bands: four and
    // four, not six and two), where the even share fits.
    if rows.len() > 1 {
        let per = blocks.len().div_ceil(rows.len());
        #[allow(clippy::cast_precision_loss, reason = "a few blocks")]
        let fits = (0..blocks.len()).step_by(per).all(|first| {
            let row = &least[first..(first + per).min(blocks.len())];
            row.iter().sum::<f32>() + GAP * (row.len() - 1) as f32 <= width
        });
        if fits {
            rows = (0..blocks.len())
                .step_by(per)
                .map(|first| first..(first + per).min(blocks.len()))
                .collect();
        }
    }
    let mut places = Vec::with_capacity(blocks.len());
    let mut top = 0.0;
    for row in rows {
        let wanted: f32 = least[row.clone()].iter().sum();
        #[allow(clippy::cast_precision_loss, reason = "a few blocks")]
        let gaps = GAP * (row.len() - 1) as f32;
        // The room left goes to the blocks in proportion to their least.
        let stretch = ((width - gaps) / wanted).max(1.0);
        let widths: Vec<f32> = least[row.clone()]
            .iter()
            .map(|least| (least * stretch).min(width))
            .collect();
        let height = (row.clone().zip(&widths))
            .map(|(index, width)| block_height(ui, &blocks[index], *width, dense))
            .fold(0.0, f32::max);
        let mut left = 0.0;
        for block_width in widths {
            places.push(Rect::from_min_size(
                Pos2::new(left, top),
                Vec2::new(block_width, height),
            ));
            left += block_width + GAP;
        }
        top += height + GAP;
    }
    Layout {
        places,
        height: (top - GAP).max(0.0),
        dense,
    }
}

/// The egui memory key of the band under the pointer in the view of `fx`:
/// a block and a node light each other.
fn hovered_id(fx: FxId) -> Id {
    Id::new(("fx-hovered-part", fx))
}

/// The band that the pointer was over in the last frame, in the graph or
/// in its block.
pub(super) fn hovered(ui: &Ui, fx: FxId) -> Option<usize> {
    ui.data(|data| data.get_temp::<(u64, usize)>(hovered_id(fx)))
        .filter(|(pass, _)| pass + 1 >= ui.ctx().cumulative_pass_nr())
        .map(|(_, part)| part)
}

/// Notes that the pointer is over band `part` of the view of `fx`.
pub(super) fn hover(ui: &Ui, fx: FxId, part: usize) {
    let pass = ui.ctx().cumulative_pass_nr();
    ui.data_mut(|data| data.insert_temp(hovered_id(fx), (pass, part)));
}

/// Draws `blocks` at `origin` in the places of `layout`, and acts on their
/// controls. `selected` is the selected band; a click on a band's block
/// selects it.
pub(super) fn show(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    blocks: &[Block],
    (origin, layout): (Pos2, &Layout),
    selected: Option<usize>,
) {
    let fx = controls.fx;
    let lit_part = hovered(ui, fx.id);
    for (block, place) in blocks.iter().zip(&layout.places) {
        let rect = place.translate(origin.to_vec2());
        let colour = block.colour.unwrap_or(Token::Dim.color());
        let chosen = block.part.is_some() && block.part == selected;
        let lit = block.part.is_some() && block.part == lit_part;
        let response = ui.interact(
            rect,
            Id::new(("fx-block", fx.id, block.title.as_ref())),
            Sense::click(),
        );
        if let Some(part) = block.part {
            if response.clicked() {
                select_part(ui, fx.id, part);
            }
            if response.hovered() {
                hover(ui, fx.id, part);
            }
        }
        let painter = ui.painter();
        let tint = if chosen {
            0.14
        } else if lit {
            0.09
        } else {
            0.05
        };
        painter.rect_filled(rect, radius::CONTROL, colour.gamma_multiply(tint));
        let border = if chosen {
            Stroke::new(2.0, colour)
        } else if lit {
            Stroke::new(1.0, colour)
        } else {
            Stroke::new(1.0, colour.gamma_multiply(0.45))
        };
        painter.rect_stroke(rect, radius::CONTROL, border, StrokeKind::Inside);
        let inner = rect.shrink(GAP);
        let title_row = Rect::from_min_size(inner.min, Vec2::new(inner.width(), title_height(ui)));
        let out = block.switch.is_some_and(|(desc, switch)| {
            let on = value_of(controls.values, desc) >= 0.5;
            match switch {
                Switch::In => !on,
                Switch::Bypass => on,
            }
        });
        let title_colour = match (block.colour, out) {
            (_, true) => Token::Dim.color(),
            (Some(colour), false) => colour,
            (None, false) => Token::Text.color(),
        };
        let words = galley(
            ui,
            block.title.as_ref(),
            Role::Strong,
            Token::Text,
            title_row.width(),
        );
        let at = Align2::LEFT_CENTER
            .anchor_size(title_row.left_center(), words.size())
            .min;
        let title_end = at.x + words.size().x;
        ui.painter().galley(at, words, title_colour);
        if let Some((desc, switch)) = block.switch {
            switch_ui(ui, cx, controls, desc, switch, title_row);
        }
        let cells = Rect::from_min_max(
            Pos2::new(inner.left(), title_row.bottom() + CELL_GAP),
            inner.max,
        );
        let colour = block.colour.unwrap_or(Token::Warn.color());
        let cells = match block.change {
            // A dense block has the bar in its title row, between the title
            // and the switch.
            Some(meter) if layout.dense => {
                let switch = block
                    .switch
                    .map_or(0.0, |(_, switch)| toggle_width(ui, switch_words(switch)));
                let bar = Rect::from_min_max(
                    Pos2::new(title_end + space::S8, title_row.center().y - LINE / 2.0),
                    Pos2::new(
                        title_row.right() - switch - space::S8,
                        title_row.center().y + LINE / 2.0,
                    ),
                );
                if bar.width() > 40.0 {
                    change_bar(ui, cx, fx.id, meter, bar, colour);
                }
                cells
            }
            Some(meter) => {
                let bar =
                    Rect::from_min_max(Pos2::new(cells.right() - METER, cells.top()), cells.max);
                change_bar(ui, cx, fx.id, meter, bar, colour);
                Rect::from_min_max(cells.min, Pos2::new(bar.left() - CELL_GAP, cells.bottom()))
            }
            None => cells,
        };
        cells_ui(ui, cx, controls, block, (cells, layout.dense));
    }
}

/// The In or Bypass switch of a block at the right of its title row.
fn switch_ui(
    ui: &Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    desc: &ParamDesc,
    switch: Switch,
    row: Rect,
) {
    let words = switch_words(switch);
    let on = value_of(controls.values, desc) >= 0.5;
    let width = toggle_width(ui, words);
    let rect = Rect::from_min_max(Pos2::new(row.right() - width, row.top()), row.max);
    let lit = match switch {
        Switch::In => Token::Success,
        Switch::Bypass => Token::Info,
    };
    let id = Id::new(("fx-block-switch", controls.fx.id, desc.id));
    // Named after the parameter for screen readers, not its words.
    let switch =
        toggle_at(ui, rect, id, words, controls.editable, on, lit).on_hover_text(desc.name);
    switch.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, controls.editable, on, desc.name)
    });
    if switch.clicked() {
        cx.set(
            ParamRef::Fx(controls.fx.id, desc.id),
            ParamValue::Number(if on { 0.0 } else { 1.0 }),
        );
    }
}

/// A band's gain change in `rect`: a bar from 0 dB at its middle (down,
/// or left, for a cut; up, or right, for a boost) and its reading, at its
/// foot in a tall `rect`, at its right in a wide one.
fn change_bar(ui: &Ui, cx: &Cx<'_>, fx: FxId, meter: u16, rect: Rect, colour: Color32) {
    let db = cx
        .mirror
        .fx_levels(fx)
        .and_then(|levels| levels.value(meter, cx.now))
        .filter(|db| db.is_finite() && db.abs() >= 0.05);
    let words = db.map_or_else(|| "0.0".to_owned(), |db| format!("{db:+.1}"));
    let painter = ui.painter();
    let part = db.map_or(0.0, |db| db.clamp(-CHANGE_DB, CHANGE_DB) / CHANGE_DB);
    if rect.width() > rect.height() {
        let reading = Rect::from_min_max(Pos2::new(rect.right() - 36.0, rect.top()), rect.max);
        let bar = Rect::from_min_max(
            Pos2::new(rect.left(), rect.center().y - 3.0),
            Pos2::new(reading.left() - space::S4, rect.center().y + 3.0),
        );
        painter.rect_filled(bar, 0.0, Token::SegmentOff.color());
        let zero = bar.center().x;
        painter.vline(
            zero,
            (bar.top() - 3.0)..=(bar.bottom() + 3.0),
            Token::Dim.hairline(),
        );
        let x = zero + part * bar.width() / 2.0;
        painter.rect_filled(
            Rect::from_x_y_ranges(zero.min(x)..=zero.max(x), bar.y_range()),
            0.0,
            colour,
        );
        paint_text(
            ui,
            reading.right_center(),
            Align2::RIGHT_CENTER,
            words,
            Role::MonoSmall,
            Token::Text,
            reading.width(),
        );
    } else {
        let reading = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - LINE), rect.max);
        let bar = Rect::from_center_size(
            Pos2::new(rect.center().x, f32::midpoint(rect.top(), reading.top())),
            Vec2::new(8.0, (reading.top() - rect.top() - space::S4).max(0.0)),
        );
        painter.rect_filled(bar, 0.0, Token::SegmentOff.color());
        let zero = bar.center().y;
        painter.hline(
            (bar.left() - 3.0)..=(bar.right() + 3.0),
            zero,
            Token::Dim.hairline(),
        );
        let y = zero - part * bar.height() / 2.0;
        painter.rect_filled(
            Rect::from_x_y_ranges(bar.x_range(), zero.min(y)..=zero.max(y)),
            0.0,
            colour,
        );
        // `-12.5` is a little wider than the bar's column.
        paint_text(
            ui,
            reading.center(),
            Align2::CENTER_CENTER,
            words,
            Role::MonoSmall,
            Token::Text,
            rect.width() + CELL_GAP * 2.0,
        );
    }
    ui.interact(
        rect,
        Id::new(("fx-block-change", fx, meter)),
        Sense::hover(),
    )
    .on_hover_text("Gain change now, in dB: a cut is down or left, a boost up or right");
}

/// The controls of `block` in `rect`: the choices and switches across,
/// then the value boxes in columns.
#[allow(
    clippy::too_many_lines,
    reason = "one block's choices, switches and value boxes"
)]
fn cells_ui(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    block: &Block,
    (rect, dense): (Rect, bool),
) {
    let fx = controls.fx;
    let colour = block.colour.unwrap_or(Token::Accent.color());
    let row = Density::of(ui.ctx()).row();
    let mut y = rect.top();
    for desc in &block.cells {
        let target = ParamRef::Fx(fx.id, desc.id);
        let value = value_of(controls.values, desc);
        match desc.kind {
            ParamKind::Choice(labels) if has_icons(desc) => {
                let line =
                    Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(rect.width(), row));
                if let Some(picked) = icons(ui, controls, desc, labels, line, colour) {
                    cx.set(
                        target,
                        ParamValue::Number(f32::from(u16::try_from(picked).unwrap_or(0))),
                    );
                }
                y += row + CELL_GAP;
            }
            ParamKind::Choice(labels) => {
                #[allow(clippy::cast_precision_loss, reason = "a few rows")]
                let height =
                    choice_rows(ui, labels, rect.width()) as f32 * (row + space::S4) - space::S4;
                let place =
                    Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(rect.width(), height));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(place)
                        .layout(egui::Layout::left_to_right(egui::Align::Min)),
                );
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a choice index"
                )]
                let index = value.round().max(0.0) as usize;
                if let Some(picked) = choice(&mut child, labels, Some(index), controls.editable) {
                    cx.set(
                        target,
                        ParamValue::Number(f32::from(u16::try_from(picked).unwrap_or(0))),
                    );
                }
                y += height + CELL_GAP;
            }
            ParamKind::Toggle => {
                let name = control_name(desc);
                let on = value >= 0.5;
                let place =
                    Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(rect.width(), row));
                let id = Id::new(("fx-block-toggle", fx.id, desc.id));
                // Named after the parameter for screen readers, not its words.
                let switch = toggle_at(ui, place, id, &name, controls.editable, on, Token::Text)
                    .on_hover_text(desc.name);
                switch.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Checkbox,
                        controls.editable,
                        on,
                        desc.name,
                    )
                });
                if switch.clicked() {
                    cx.set(target, ParamValue::Number(if on { 0.0 } else { 1.0 }));
                }
                y += row + CELL_GAP;
            }
            ParamKind::Continuous => {}
        }
    }
    let (columns, _) = cells_shape(ui, block, rect.width() + side_meter(block, dense), dense);
    #[allow(clippy::cast_precision_loss, reason = "a few columns")]
    let width = (rect.width() - CELL_GAP * (columns - 1) as f32) / columns as f32;
    let height = if dense {
        value_box::stacked_height(ui.ctx())
    } else {
        value_box::height(ui.ctx())
    };
    let values = block
        .cells
        .iter()
        .filter(|desc| desc.kind == ParamKind::Continuous);
    for (index, desc) in values.enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "a few cells")]
        let (column, line) = ((index % columns) as f32, (index / columns) as f32);
        let place = Rect::from_min_size(
            Pos2::new(
                rect.left() + column * (width + CELL_GAP),
                y + line * (height + CELL_GAP),
            ),
            Vec2::new(width, height),
        );
        let name = fitted_name(ui, desc, width, dense);
        let shown = ValueBox {
            id: super::drag_id(fx.id, desc.id),
            name: &name,
            full: desc.name,
            value: value_of(controls.values, desc),
            scale: Scale::fx(desc),
            reset: desc.default,
            enabled: controls.editable,
            colour,
        };
        let turned = value_box::value_box(ui, place, &shown);
        if let Some(new) = turned.value {
            cx.set(ParamRef::Fx(fx.id, desc.id), ParamValue::Number(new));
        }
        if turned.touched {
            if let Some(part) = block.part {
                select_part(ui, fx.id, part);
            }
            if Density::of(ui.ctx()) == Density::Touch {
                ui.data_mut(|data| data.insert_temp(touched_id(fx.id), desc.id));
            }
        }
    }
}

/// A choice as a row of icon buttons in `rect` (an EQ band's shapes, a
/// filter's modes), each with its label as its hover and accessible name.
/// Returns the one that a click picks.
fn icons(
    ui: &Ui,
    controls: &Controls<'_>,
    desc: &ParamDesc,
    labels: &[&str],
    rect: Rect,
    colour: Color32,
) -> Option<usize> {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a choice index"
    )]
    let index = value_of(controls.values, desc).round().max(0.0) as usize;
    let width = icon_width(ui);
    let mut picked = None;
    for (at, label) in labels.iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "a few icons")]
        let place = Rect::from_min_size(
            Pos2::new(rect.left() + width * at as f32, rect.top()),
            Vec2::new(width - space::S2, rect.height()),
        );
        let sense = if controls.editable {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui.interact(
            place,
            Id::new(("fx-icon", controls.fx.id, desc.id, at)),
            sense,
        );
        let on = at == index;
        let painter = ui.painter();
        let (fill, ink) = match (on, response.hovered() && controls.editable) {
            (true, _) => (colour, Token::Base.color()),
            (false, true) => (Token::SegmentOff.color(), Token::Text.color()),
            (false, false) => (Token::Base.color(), Token::Dim.color()),
        };
        painter.rect_filled(place, radius::SMALL, fill);
        painter.rect_stroke(
            place,
            radius::SMALL,
            Token::Hairline.hairline(),
            StrokeKind::Inside,
        );
        if let Some(points) = icon_points(
            label,
            place.shrink2(Vec2::new(place.width() * 0.22, place.height() * 0.26)),
        ) {
            painter.add(Shape::line(points, Stroke::new(1.5, ink)));
        }
        focus_outline(ui, &response, place);
        let spoken = format!("{}: {label}", desc.name);
        let response = response.on_hover_text(&spoken);
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::RadioButton,
                controls.editable,
                on,
                &spoken,
            )
        });
        if response.clicked() && !on {
            picked = Some(at);
        }
    }
    picked
}

/// The line of the icon of a filter shape named `label` in `rect`, or
/// `None` for a label with no icon.
fn icon_points(label: &str, rect: Rect) -> Option<Vec<Pos2>> {
    let curve = |f: &dyn Fn(f32) -> f32| {
        (0..=16u8)
            .map(|step| {
                let x = f32::from(step) / 16.0;
                Pos2::new(
                    rect.left() + rect.width() * x,
                    rect.bottom() - rect.height() * f(x),
                )
            })
            .collect()
    };
    let smooth = |x: f32| x * x * (3.0 - 2.0 * x);
    Some(match label {
        "Bell" => curve(&|x| 0.25 + 0.75 * (-((x - 0.5) * 4.0).powi(2)).exp()),
        "Low shelf" => curve(&|x| 0.25 + 0.75 * (1.0 - smooth(((x - 0.2) / 0.6).clamp(0.0, 1.0)))),
        "High shelf" => curve(&|x| 0.25 + 0.75 * smooth(((x - 0.2) / 0.6).clamp(0.0, 1.0))),
        "High-pass" => curve(&|x| 0.75 * smooth((x / 0.55).clamp(0.0, 1.0))),
        "Low-pass" => curve(&|x| 0.75 * (1.0 - smooth(((x - 0.45) / 0.55).clamp(0.0, 1.0)))),
        _ => return None,
    })
}
