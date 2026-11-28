//! The blocks of a console-style editor: one block per band or section,
//! all in view at once, under the editor's graph or beside its curve.
//!
//! A block has a title (its band's name in its band's colour), its In
//! switch in the title row where the kind has one (lit while the band
//! acts, an EQ band's `enabled` or a multiband band's `bypass` off), its shape or
//! mode buttons, its value boxes ([`value_box`]) and, for a band with a
//! dynamic gain, a bar of that gain change at its right. A block of a band
//! is tied to its node and its fill in the graph: a click on either
//! selects the band, and the selected band's block and node show it; a
//! pointer over one lights the other.
//!
//! The blocks go side by side, as many in a row as fit, each as wide as
//! its share of the row; a block puts its value boxes in as many columns
//! as its width holds, so a wide block is low and leaves the graph room.
//! A layout is kept while its blocks, width and density stay
//! ([`layout`]), so a frame does not measure the words again.
//!
//! A control whose switch is off (a key filter's frequency while the
//! filter is out, a delay's tempo while Sync is off) is dim, and still
//! takes a change ([`acts`]).

use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use egui::{Align2, Color32, Id, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use lambda_model::{FxId, FxInstance, FxKind, ParamDesc, ParamId, ParamKind, ParamRef, ParamValue};

use super::{Controls, SHORT_CHOICE, control_name, select_part, value_of};
use crate::app::Cx;
use crate::scale::Scale;
use crate::theme::value_box::{self, ValueBox};
use crate::theme::widgets::{
    choice, focus_outline, galley, list_row, paint_text, picker_at, toggle_at, toggle_width,
};
use crate::theme::{Density, LINE, Role, Token, radius, space};

/// The space between two blocks, and between a block's edge and its cells.
pub(super) const GAP: f32 = space::S6;
/// The space between two cells of a block.
const CELL_GAP: f32 = space::S4;
/// The width of a block's gain change bar and its reading.
const METER: f32 = 34.0;
/// The width that a block's gain change bar takes at its right, in a
/// block `inner` wide: a column, unless a dense block has the bar in its
/// title row.
fn side_meter(ui: &Ui, block: &Block, inner: f32, dense: bool) -> f32 {
    let beside = block.change.is_some() && (!dense || bar_in_title(ui, block, inner).is_none());
    if beside { METER + CELL_GAP } else { 0.0 }
}

/// The scale of a block's gain change bar, in dB either side of 0.
const CHANGE_DB: f32 = 18.0;

/// The parameter of the In switch in a block's title row: the switch
/// always reads `In` and is lit while the band acts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Switch {
    /// Lit when the parameter is on: the band is in (`enabled`).
    In,
    /// Lit when the parameter is off: the parameter is the band's
    /// `bypass`.
    Bypass,
}

/// One block's facts.
#[derive(Clone, Debug)]
pub(super) struct Block {
    pub(super) title: Cow<'static, str>,
    /// The title where the whole one does not fit a narrow block (a band's
    /// number: its node has the same).
    pub(super) short: Cow<'static, str>,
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
        let title = title.into();
        Self {
            short: title.clone(),
            title,
            colour: None,
            part: None,
            switch: None,
            cells,
            change: None,
        }
    }
}

/// The blocks of a kind with no bands, in the order of their function
/// ([`super::function`]): the modes (a block of one choice takes the
/// choice's name, such as `Type`), the levels (`Level` for a dynamics kind,
/// `Sound` for the others), the times, the filters, each part of the
/// kind's catalogue (such as `Key filter`, `Voice A`) under its name, then
/// the output.
pub(super) fn sections(kind: FxKind) -> Vec<Block> {
    let mut keyed: Vec<(u16, Block)> = Vec::new();
    for desc in kind.params() {
        let (order, title) = super::function(desc);
        if let Some((_, block)) = keyed.iter_mut().find(|(key, _)| *key == order) {
            block.cells.push(desc);
        } else {
            let title = title.unwrap_or(match order {
                0 => "Mode",
                1 if kind.family() == lambda_dsp::FxFamily::Dynamics => "Level",
                1 => "Sound",
                2 => "Time",
                super::OUTPUT => "Output",
                _ => "Filter",
            });
            keyed.push((order, Block::section(title, vec![desc])));
        }
    }
    keyed.sort_by_key(|(order, _)| *order);
    for (order, block) in &mut keyed {
        if let ([desc], 0) = (block.cells.as_slice(), *order) {
            block.title = control_name(desc);
        }
    }
    keyed.into_iter().map(|(_, block)| block).collect()
}

/// True while `desc` of `kind` acts at `values`: false for a control whose
/// switch is off (a key filter's frequency while the filter is out, a
/// delay's tempo and division while Sync is off and its time while Sync is
/// on, a release while auto release is on).
pub(super) fn acts(kind: FxKind, desc: &ParamDesc, values: &[(ParamId, f32)]) -> bool {
    let switch = |key: &str| {
        (kind.params().iter())
            .find(|desc| desc.key == key)
            .map(|desc| value_of(values, desc) >= 0.5)
    };
    match desc.key {
        "key_hp_freq_hz" => switch("key_hp_enabled") != Some(false),
        "key_lp_freq_hz" => switch("key_lp_enabled") != Some(false),
        // The gate's key filter is a choice; its first, `Off`, is 0.
        "key_freq_hz" => switch("key_filter") != Some(false),
        "tempo_bpm" | "division" => switch("sync") != Some(false),
        "time_ms" => switch("sync") != Some(true),
        "release_ms" => switch("auto_release") != Some(true),
        // Stage two works in Dual (1), not in Single (0).
        "stage_two_drive_db" => switch("stages") != Some(false),
        // A delay's age and noise colour the analogue characters only:
        // Digital (0) ignores them.
        "age_percent" | "noise" => switch("character") != Some(false),
        _ => true,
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
        Some(short) if dense || box_width(ui, desc, &short, dense) <= width => Cow::Owned(short),
        // A two-line box has its name on a line of its own: it keeps it.
        None if dense => name,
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
    let title_words = if dense { &block.short } else { &block.title };
    let title = galley(
        ui,
        title_words.as_ref(),
        Role::Strong,
        Token::Text,
        f32::INFINITY,
    )
    .size()
    .x + block
        .switch
        .map_or(0.0, |_| space::S8 + toggle_width(ui, SWITCH));
    let cells = (block.cells.iter())
        .map(|desc| match desc.kind {
            ParamKind::Continuous if dense => least_value(ui, desc),
            ParamKind::Continuous => {
                value_box::width(ui, &control_name(desc), &Scale::fx(desc), desc.default)
            }
            ParamKind::Toggle => toggle_width(ui, &control_name(desc)),
            ParamKind::Choice(labels) if labels.len() > SHORT_CHOICE => {
                (labels.iter())
                    .map(|label| {
                        galley(ui, *label, Role::Body, Token::Text, f32::INFINITY)
                            .size()
                            .x
                    })
                    .fold(0.0, f32::max)
                    .max(
                        galley(
                            ui,
                            control_name(desc).as_ref(),
                            Role::Label,
                            Token::Dim,
                            f32::INFINITY,
                        )
                        .size()
                        .x,
                    )
                    + space::S16 * 2.0
            }
            // A dense block may show its shapes as one button that steps
            // through them.
            ParamKind::Choice(_) if has_icons(desc) && dense => icon_width(ui),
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
    title.max(cells + side_meter(ui, block, f32::INFINITY, dense))
}

/// The words of a block's switch.
const SWITCH: &str = "In";

/// The height of the title row of a block.
fn title_height(ui: &Ui) -> f32 {
    Density::of(ui.ctx()).row()
}

/// The value boxes of `block` in a block `inner` wide: the columns, and
/// the height of the block's cells.
fn cells_shape(ui: &Ui, block: &Block, inner: f32, dense: bool) -> (usize, f32) {
    let room = inner - side_meter(ui, block, inner, dense);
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
            // A long choice is a picker field under its name.
            ParamKind::Choice(labels) if labels.len() > SHORT_CHOICE => add(LINE + row),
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

/// Whether a dense block `inner` wide has the room for its gain change
/// bar in its title row, between the title and the switch: `Some(false)`
/// with its whole title, `Some(true)` with its short one; `None`: the bar
/// is a row of its own under the title.
fn bar_in_title(ui: &Ui, block: &Block, inner: f32) -> Option<bool> {
    let width = |title: &str| {
        galley(ui, title, Role::Strong, Token::Text, f32::INFINITY)
            .size()
            .x
    };
    let switch = block.switch.map_or(0.0, |_| toggle_width(ui, SWITCH));
    let room = |title: f32| inner - title - switch - space::S8 * 2.0 >= 64.0;
    if room(width(&block.title)) {
        Some(false)
    } else {
        room(width(&block.short)).then_some(true)
    }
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
pub(super) fn layout(ui: &Ui, blocks: &[Block], width: f32, most: f32) -> Arc<Layout> {
    let mut hasher = std::hash::DefaultHasher::new();
    for block in blocks {
        block.title.hash(&mut hasher);
        block.part.hash(&mut hasher);
        block.change.hash(&mut hasher);
        block.switch.map(|(desc, _)| desc.id).hash(&mut hasher);
        for desc in &block.cells {
            desc.id.hash(&mut hasher);
        }
    }
    let shape = hasher.finish();
    let density = Density::of(ui.ctx()) == Density::Touch;
    let key = (shape, width.to_bits(), most.to_bits(), density);
    let id = Id::new(("fx-blocks-layout", shape));
    if let Some((_, kept)) = ui
        .data(|data| data.get_temp::<((u64, u32, u32, bool), Arc<Layout>)>(id))
        .filter(|(at, _)| *at == key)
    {
        return kept;
    }
    let roomy = place(ui, blocks, width, false);
    let layout = Arc::new(if roomy.height <= most {
        roomy
    } else {
        let dense = place(ui, blocks, width, true);
        if dense.height < roomy.height {
            dense
        } else {
            roomy
        }
    });
    ui.data_mut(|data| data.insert_temp(id, (key, Arc::clone(&layout))));
    layout
}

/// Lays out `blocks` into the given row ranges `rows` inside `width`.
fn layout_rows(
    ui: &Ui,
    blocks: &[Block],
    least: &[f32],
    width: f32,
    dense: bool,
    rows: &[std::ops::Range<usize>],
) -> Layout {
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
    // Wrapped rows of uniform band blocks share them out evenly (eight
    // bands: four and four, not six and two), where the even share fits.
    // Mixed rows (bands followed by short global sections, as in Multiband)
    // keep the bands together so a tall band does not push down the footer.
    let all_parts = blocks.iter().all(|block| block.part.is_some());
    if rows.len() > 1 && all_parts {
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
    let mut best = layout_rows(ui, blocks, &least, width, dense, &rows);
    // When every block squeezes into one narrow row, each block can drop to
    // one tall column of controls. Try splitting into two wider rows and keep
    // the split if it is shorter.
    if rows.len() == 1 && blocks.len() >= 4 {
        let split = if all_parts {
            Some(blocks.len().div_ceil(2))
        } else {
            blocks
                .iter()
                .position(|block| block.part.is_none())
                .filter(|&split| split >= 2 && split < blocks.len())
        };
        if let Some(split) = split {
            let two = [0..split, split..blocks.len()];
            let candidate = layout_rows(ui, blocks, &least, width, dense, &two);
            if candidate.height < best.height {
                best = candidate;
            }
        }
    }
    best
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
#[allow(
    clippy::too_many_lines,
    reason = "the blocks: their frames, titles, switches, bars and cells"
)]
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
            // The boxes in the block take the pointer; the block still
            // lights its node while the pointer is anywhere in it.
            if ui.rect_contains_pointer(rect) {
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
        let switch_width = block
            .switch
            .map_or(0.0, |_| toggle_width(ui, SWITCH) + space::S8);
        let whole = galley(
            ui,
            block.title.as_ref(),
            Role::Strong,
            Token::Text,
            f32::INFINITY,
        );
        let in_title = (block.change.is_some() && layout.dense)
            .then(|| bar_in_title(ui, block, inner.width()))
            .flatten();
        let title_words = match in_title {
            Some(short) if short => block.short.as_ref(),
            Some(_) => block.title.as_ref(),
            None if whole.size().x + switch_width <= title_row.width() => block.title.as_ref(),
            None => block.short.as_ref(),
        };
        let words = galley(
            ui,
            title_words,
            Role::Strong,
            Token::Text,
            title_row.width() - switch_width,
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
            // and the switch, where it fits; else it is beside the cells.
            Some(meter) if in_title.is_some() => {
                let switch = block.switch.map_or(0.0, |_| toggle_width(ui, SWITCH));
                let bar = Rect::from_min_max(
                    Pos2::new(title_end + space::S8, title_row.center().y - LINE / 2.0),
                    Pos2::new(
                        title_row.right() - switch - space::S8,
                        title_row.center().y + LINE / 2.0,
                    ),
                );
                change_bar(ui, cx, fx, meter, bar, colour);
                cells
            }
            Some(meter) => {
                let bar =
                    Rect::from_min_max(Pos2::new(cells.right() - METER, cells.top()), cells.max);
                change_bar(ui, cx, fx, meter, bar, colour);
                Rect::from_min_max(cells.min, Pos2::new(bar.left() - CELL_GAP, cells.bottom()))
            }
            None => cells,
        };
        cells_ui(ui, cx, controls, block, (cells, layout.dense));
    }
}

/// The In switch of a block at the right of its title row: lit while the
/// band acts, so an EQ band and a multiband band read the same way.
fn switch_ui(
    ui: &Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    desc: &ParamDesc,
    switch: Switch,
    row: Rect,
) {
    let words = SWITCH;
    let on = value_of(controls.values, desc) >= 0.5;
    let width = toggle_width(ui, words);
    let rect = Rect::from_min_max(Pos2::new(row.right() - width, row.top()), row.max);
    let lit = match switch {
        Switch::In => on,
        Switch::Bypass => !on,
    };
    let id = Id::new(("fx-block-switch", controls.fx.id, desc.id));
    // Named after the parameter for screen readers, not its words.
    let state = if lit { "in" } else { "out" };
    let switch = toggle_at(ui, rect, id, words, controls.editable, lit, Token::Success)
        .on_hover_text(format!("{}: the band is {state}", desc.name));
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
fn change_bar(ui: &Ui, cx: &Cx<'_>, fx: &FxInstance, meter: u16, rect: Rect, colour: Color32) {
    let db = super::levels(cx, fx)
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
        // In the bar's column, flush with its right edge, so it never
        // reaches the block's border.
        paint_text(
            ui,
            reading.right_center(),
            Align2::RIGHT_CENTER,
            words,
            Role::MonoSmall,
            Token::Text,
            rect.width(),
        );
    }
    ui.interact(
        rect,
        Id::new(("fx-block-change", fx.id, meter)),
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
                #[allow(clippy::cast_precision_loss, reason = "a few icons")]
                let fits = icon_width(ui) * labels.len() as f32 <= line.width() + space::S2;
                let picked = if fits {
                    icons(ui, controls, desc, labels, line, colour)
                } else {
                    shape_step(ui, controls, desc, labels, line, colour)
                };
                if let Some(picked) = picked {
                    cx.set(
                        target,
                        ParamValue::Number(f32::from(u16::try_from(picked).unwrap_or(0))),
                    );
                }
                y += row + CELL_GAP;
            }
            ParamKind::Choice(labels) if labels.len() > SHORT_CHOICE => {
                let name =
                    Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(rect.width(), LINE));
                let acting = acts(fx.kind, desc, controls.values);
                paint_text(
                    ui,
                    name.left_center(),
                    Align2::LEFT_CENTER,
                    control_name(desc),
                    Role::Label,
                    Token::Dim,
                    name.width(),
                );
                let place = Rect::from_min_size(
                    Pos2::new(rect.left(), name.bottom()),
                    Vec2::new(rect.width(), row),
                );
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a choice index"
                )]
                let index = value.round().max(0.0) as usize;
                let current = labels.get(index).copied().unwrap_or_default();
                let token = if acting { Token::Text } else { Token::Dim };
                let id = Id::new(("fx-block-picker", fx.id, desc.id));
                let field = picker_at(ui, place, id, current, token, controls.editable)
                    .on_hover_text(desc.name);
                let mut picked = None;
                if controls.editable {
                    egui::Popup::menu(&field).show(|ui| {
                        for (at, label) in labels.iter().enumerate() {
                            if list_row(ui, label, "", at == index, true).clicked() {
                                picked = Some(at);
                            }
                        }
                    });
                }
                if let Some(at) = picked.filter(|at| *at != index) {
                    cx.set(
                        target,
                        ParamValue::Number(f32::from(u16::try_from(at).unwrap_or(0))),
                    );
                }
                y += LINE + row + CELL_GAP;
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
                let switch = toggle_at(ui, place, id, &name, controls.editable, on, Token::Text);
                // A switch that does nothing now (the delay's noise in its
                // digital character) is dim, and says why; it still takes
                // a change.
                let acting = acts(fx.kind, desc, controls.values);
                if !acting {
                    ui.painter().rect_filled(
                        switch.rect,
                        radius::CONTROL,
                        Token::Base.color().gamma_multiply(0.6),
                    );
                }
                let switch = if acting {
                    switch.on_hover_text(desc.name)
                } else {
                    switch.on_hover_text(format!(
                        "{}: off now; it acts when its mode uses it",
                        desc.name
                    ))
                };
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
    let (columns, names) = &*cells_names(ui, fx.id, block, (rect.width(), dense));
    let columns = *columns;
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
        let name = names.get(index).map_or("", AsRef::as_ref);
        let shown = ValueBox {
            id: super::drag_id(fx.id, desc.id),
            name,
            full: desc.name,
            value: value_of(controls.values, desc),
            scale: Scale::fx(desc),
            reset: desc.default,
            enabled: controls.editable,
            active: acts(fx.kind, desc, controls.values),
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
                super::touch(
                    ui,
                    fx.id,
                    super::Touched {
                        param: desc.id,
                        face: None,
                    },
                );
            }
        }
    }
}

/// The columns of the value boxes of `block` in cells `width` wide, and
/// each box's fitted name: measured once and kept while the block, its
/// width and the density stay.
fn cells_names(
    ui: &Ui,
    fx: FxId,
    block: &Block,
    (width, dense): (f32, bool),
) -> Arc<(usize, Vec<Cow<'static, str>>)> {
    type Kept = (u64, Arc<(usize, Vec<Cow<'static, str>>)>);
    let density = Density::of(ui.ctx());
    let mut hasher = std::hash::DefaultHasher::new();
    width.to_bits().hash(&mut hasher);
    (dense, density == Density::Touch).hash(&mut hasher);
    let key = hasher.finish();
    // One entry for each block, whatever its width: the width is in the
    // key it keeps, so a resize replaces the entry.
    let first = block.cells.first().map(|desc| desc.id);
    let id = Id::new(("fx-cells", fx, block.title.as_ref(), first));
    if let Some((kept, cells)) = ui.data(|data| data.get_temp::<Kept>(id))
        && kept == key
    {
        return cells;
    }
    // The block's inner width: the cells and the bar beside them.
    let with_bar = width + METER + CELL_GAP;
    let inner = if side_meter(ui, block, with_bar, dense) > 0.0 {
        with_bar
    } else {
        width
    };
    let (columns, _) = cells_shape(ui, block, inner, dense);
    #[allow(clippy::cast_precision_loss, reason = "a few columns")]
    let cell = (width - CELL_GAP * (columns - 1) as f32) / columns as f32;
    let names = (block.cells.iter())
        .filter(|desc| desc.kind == ParamKind::Continuous)
        .map(|desc| fitted_name(ui, desc, cell, dense))
        .collect();
    let cells = Arc::new((columns, names));
    ui.data_mut(|data| data.insert_temp::<Kept>(id, (key, cells.clone())));
    cells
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
        let (fill, ink) = match (on, controls.editable, response.hovered()) {
            (true, true, _) => (colour, Token::Base.color()),
            // A choice that takes no input keeps its pick, faint.
            (true, false, _) => (colour.gamma_multiply(0.35), Token::Text.color()),
            (false, true, true) => (Token::SegmentOff.color(), Token::Text.color()),
            (false, true, false) => (Token::Base.color(), Token::Dim.color()),
            (false, false, _) => (Token::Base.color(), Token::Faint.color()),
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

/// A choice with icons as one button in `rect` that shows the current
/// shape and steps to the next on a click (a narrow block's form of
/// [`icons`]). Returns the next one when it is clicked.
fn shape_step(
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
    let label = labels.get(index).copied().unwrap_or_default();
    let sense = if controls.editable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(
        Density::of(ui.ctx()).hit(rect),
        Id::new(("fx-icon-step", controls.fx.id, desc.id)),
        sense,
    );
    let painter = ui.painter();
    let (fill, ink) = if controls.editable {
        (colour, Token::Base.color())
    } else {
        (colour.gamma_multiply(0.35), Token::Text.color())
    };
    painter.rect_filled(rect, radius::SMALL, fill);
    let icon = Rect::from_center_size(
        rect.center(),
        Vec2::new(rect.height() * 1.1, rect.height() * 0.6),
    );
    if let Some(points) = icon_points(label, icon) {
        painter.add(Shape::line(points, Stroke::new(1.5, ink)));
    }
    focus_outline(ui, &response, rect);
    let spoken = format!("{}: {label}", desc.name);
    let response = response.on_hover_text(format!("{spoken} (a click steps to the next)"));
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, controls.editable, &spoken)
    });
    response
        .clicked()
        .then(|| (index + 1) % labels.len().max(1))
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
