//! The patch matrix: one grid of channels against backend inputs (source A
//! or B), one grid of output sources against backend outputs.
//!
//! A click on a free cross point patches it; a click on a patched one
//! removes it. A press on a cross point and a drag down the grid patches
//! the rows from there one to one to the next I/O channels, as one
//! transaction on release. A stereo row takes a pair, and shows and
//! patches it as the pair. An input may feed many channels: the cross
//! points of an input that feeds another channel have a dot. An output has
//! one source: a patch that replaces a source waits until the operator
//! confirms it.
//!
//! The functions that build the edits are pure, so tests check them
//! without a UI.

use egui::{Align2, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{
    BusFormat, ChannelId, Edit, InputPatch, IoChannel, OutputPatch, OutputSource, Show, SourceSide,
    channel_count, format_channels,
};

use super::{covers, port_label, source_format, source_name};
use crate::app::Cx;
use crate::theme::widgets::{action, dot, note, paint_text, section, text, toggle};
use crate::theme::{ROW, Role, Token, space};

/// The side of a cross point.
const CELL: f32 = ROW;
/// The width of the row names.
const HEAD: f32 = 160.0;
/// The height of the column numbers.
const TOP: f32 = ROW;
/// The most rows that a grid shows before it scrolls.
const ROWS: f32 = 12.0;

/// The state of the matrix view.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MatrixView {
    /// The input grid patches source B, not A.
    pub side_b: bool,
    /// Where a press on a cross point started, while the button is down.
    pub press: Option<(Grid, Cell)>,
    /// An output patch that replaces other sources, until the operator
    /// confirms it.
    pub confirm: Option<Confirm>,
}

/// One of the two grids.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grid {
    /// Channels against backend inputs.
    Inputs,
    /// Output sources against backend outputs.
    Outputs,
}

/// A cross point: a row and the column of an I/O channel, from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// The row: a channel, or an output source.
    pub row: usize,
    /// The I/O channel.
    pub column: u16,
}

/// An output patch that waits for the confirmation.
#[derive(Clone, Debug, PartialEq)]
pub struct Confirm {
    /// The edits.
    pub edits: Vec<Edit>,
    /// The names of the sources that it replaces.
    pub replaces: Vec<String>,
}

/// The first I/O channel of a row of `width` at `column`: the start of the
/// pair for stereo; for a surround bus the column itself, or the last
/// start where it fits. `None` when the row does not fit there.
pub fn start_at(column: u16, width: impl Into<BusFormat>, count: u16) -> Option<IoChannel> {
    let size = format_channels(width.into());
    let first = if size > 2 {
        column.min(count.saturating_sub(size))
    } else {
        column - column % size
    };
    (u32::from(first) + u32::from(size) <= u32::from(count)).then_some(IoChannel(first))
}

/// The edits of a click on the cross point of `channel` and `input`: the
/// patch goes if it is there, else the channel source takes the input.
pub fn input_click(
    show: &Show,
    channel: ChannelId,
    side: SourceSide,
    input: IoChannel,
) -> Vec<Edit> {
    let patched = show
        .patch
        .inputs
        .iter()
        .any(|patch| (patch.channel, patch.side, patch.input) == (channel, side, input));
    if patched {
        vec![Edit::UnpatchInput { channel, side }]
    } else {
        vec![Edit::PatchInput(InputPatch {
            channel,
            side,
            input,
        })]
    }
}

/// The edits of a drag: `channels`, in order, take the inputs from `first`
/// one to one. A stereo channel takes the next pair. The channels past the
/// last input keep their patch.
pub fn input_range(
    show: &Show,
    channels: &[ChannelId],
    side: SourceSide,
    first: IoChannel,
    count: u16,
) -> Vec<Edit> {
    let widths = channels.iter().filter_map(|id| {
        show.channel(*id)
            .ok()
            .map(|channel| (*id, channel.width.into()))
    });
    ranges(widths, first, count)
        .map(|(channel, input)| {
            Edit::PatchInput(InputPatch {
                channel,
                side,
                input,
            })
        })
        .collect()
}

/// The edits of a click on the cross point of `source` and `output`: the
/// patch goes if it is there, else the source feeds the output in place of
/// what fed it.
pub fn output_click(show: &Show, source: OutputSource, output: IoChannel) -> Vec<Edit> {
    let patched = show
        .patch
        .outputs
        .iter()
        .any(|patch| patch.source == source && patch.output == output);
    if patched {
        vec![Edit::UnpatchOutput(output)]
    } else {
        vec![Edit::PatchOutput(OutputPatch {
            source,
            output,
            group: None,
        })]
    }
}

/// The edits of a drag on the output grid, as [`input_range`] does it.
pub fn output_range(
    show: &Show,
    sources: &[OutputSource],
    first: IoChannel,
    count: u16,
) -> Vec<Edit> {
    let widths = sources
        .iter()
        .map(|source| (*source, source_format(show, *source)));
    ranges(widths, first, count)
        .map(|(source, output)| {
            Edit::PatchOutput(OutputPatch {
                source,
                output,
                group: None,
            })
        })
        .collect()
}

/// The sources other than the patched ones that `edits` take outputs
/// from: what the patch replaces.
pub fn replaced(show: &Show, edits: &[Edit]) -> Vec<OutputSource> {
    let mut replaced = Vec::new();
    for edit in edits {
        let Edit::PatchOutput(patch) = edit else {
            continue;
        };
        let width = source_format(show, patch.source);
        for other in &show.patch.outputs {
            let overlaps = covers(
                other.output,
                source_format(show, other.source),
                patch.output,
            ) || covers(patch.output, width, other.output);
            let patched = edits
                .iter()
                .any(|edit| matches!(edit, Edit::PatchOutput(new) if new.source == other.source));
            if overlaps && !patched && !replaced.contains(&other.source) {
                replaced.push(other.source);
            }
        }
    }
    replaced
}

/// Rows of the given widths, in order, on the I/O channels from `first`:
/// each takes the next channel, a stereo row the next pair, a surround row
/// the next channels. Stops at the first row that does not fit in `count`.
fn ranges<K>(
    rows: impl Iterator<Item = (K, BusFormat)>,
    first: IoChannel,
    count: u16,
) -> impl Iterator<Item = (K, IoChannel)> {
    let mut next = first.0;
    rows.map_while(move |(key, width)| {
        let size = format_channels(width);
        let start = if size > 2 {
            next
        } else {
            next.next_multiple_of(size)
        };
        (u32::from(start) + u32::from(size) <= u32::from(count)).then(|| {
            next = start + size;
            (key, IoChannel(start))
        })
    })
}

/// How a cross point looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    /// Not patched.
    Free,
    /// Not patched here; the I/O channel feeds or is fed by another row.
    Used,
    /// Patched.
    Patched,
    /// Patched, on the side that the channel does not play now.
    Idle,
}

/// One row of a grid.
struct Row {
    name: String,
    width: BusFormat,
}

/// What the operator did on a grid in one frame.
enum Gesture {
    /// A click on one cross point.
    Click(Cell),
    /// A drag from the first cross point to the second.
    Range(Cell, Cell),
}

/// Draws the matrix view of the Patch screen.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let backend = super::active_backend(show, cx.mirror.capabilities());
    let (inputs, outputs) = backend.map_or((0, 0), |backend| (backend.inputs, backend.outputs));
    let input_names = backend.map_or(&[][..], |backend| &backend.input_names);
    let output_names = backend.map_or(&[][..], |backend| &backend.output_names);
    if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        cx.view.patch.matrix.confirm = None;
    }
    input_grid(ui, cx, show, inputs, input_names);
    output_grid(ui, cx, show, outputs, output_names);
}

fn input_grid(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, count: u16, names: &[String]) {
    section(ui, "Inputs");
    let side = if cx.view.patch.matrix.side_b {
        SourceSide::B
    } else {
        SourceSide::A
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        for (label, b) in [("Source A", false), ("Source B", true)] {
            let on = cx.view.patch.matrix.side_b == b;
            if toggle(ui, label, true, on, Token::Text, None).clicked() {
                cx.view.patch.matrix.side_b = b;
            }
        }
    });
    ui.add_space(space::S4);
    if show.channels.is_empty() {
        text(ui, "No channels yet.", Role::Body, Token::Dim);
        return;
    }
    let rows: Vec<Row> = show
        .channels
        .iter()
        .map(|channel| Row {
            name: channel.name.clone(),
            width: channel.width.into(),
        })
        .collect();
    let mark = |row: usize, first: IoChannel| {
        let channel = &show.channels[row];
        let mut mark = Mark::Free;
        for patch in &show.patch.inputs {
            let Ok(user) = show.channel(patch.channel) else {
                continue;
            };
            if patch.channel == channel.id && patch.side == side {
                if patch.input == first {
                    mark = if channel.source == side {
                        Mark::Patched
                    } else {
                        Mark::Idle
                    };
                }
            } else if mark == Mark::Free
                && (covers(patch.input, user.width, first)
                    || covers(first, channel.width, patch.input))
            {
                mark = Mark::Used;
            }
        }
        mark
    };
    let hint = |cell: Cell| {
        let channel = &show.channels[cell.row];
        start_at(cell.column, channel.width, count).map(|first| {
            format!(
                "{} to {}",
                port_label("In", first, channel_count(channel.width), names),
                channel.name
            )
        })
    };
    let gesture = grid(ui, cx, Grid::Inputs, &rows, count, mark, hint);
    let edits = match gesture {
        Some(Gesture::Click(cell)) => {
            let channel = &show.channels[cell.row];
            start_at(cell.column, channel.width, count)
                .map(|first| input_click(show, channel.id, side, first))
        }
        Some(Gesture::Range(from, to)) => {
            let (top, bottom) = (from.row.min(to.row), from.row.max(to.row));
            let column = if from.row <= to.row {
                from.column
            } else {
                to.column
            };
            let channels: Vec<ChannelId> = show.channels[top..=bottom]
                .iter()
                .map(|channel| channel.id)
                .collect();
            let width = show.channels[top].width;
            start_at(column, width, count)
                .map(|first| input_range(show, &channels, side, first, count))
        }
        None => None,
    };
    if let Some(edits) = edits.filter(|edits| !edits.is_empty()) {
        cx.transact(edits);
    }
    note(
        ui,
        "A dot marks an input that feeds another channel. Drag down the grid to patch \
         channels to inputs one to one.",
        Token::Dim,
    );
}

/// The output sources in grid order: buses, the cue bus, then the direct
/// outputs that feed outputs, in channel order.
fn output_sources(show: &Show) -> Vec<OutputSource> {
    let mut sources: Vec<OutputSource> = show
        .buses
        .iter()
        .map(|bus| OutputSource::Bus(bus.id))
        .chain([OutputSource::Cue])
        .collect();
    let mut direct: Vec<OutputSource> = Vec::new();
    for output in &show.patch.outputs {
        if matches!(output.source, OutputSource::Direct { .. }) && !direct.contains(&output.source)
        {
            direct.push(output.source);
        }
    }
    direct.sort_by_key(|source| match source {
        OutputSource::Direct { channel, tap } => (
            show.channels.iter().position(|ch| ch.id == *channel),
            lambda_model::DirectTap::ALL
                .iter()
                .position(|each| each == tap),
        ),
        _ => (None, None),
    });
    sources.extend(direct);
    sources
}

fn output_grid(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, count: u16, names: &[String]) {
    section(ui, "Outputs");
    let sources = output_sources(show);
    let rows: Vec<Row> = sources
        .iter()
        .map(|source| Row {
            name: source_name(show, *source),
            width: source_format(show, *source),
        })
        .collect();
    let widths: Vec<(IoChannel, BusFormat, OutputSource)> = show
        .patch
        .outputs
        .iter()
        .map(|patch| {
            (
                patch.output,
                source_format(show, patch.source),
                patch.source,
            )
        })
        .collect();
    let mark = |row: usize, first: IoChannel| {
        let source = sources[row];
        let width = rows[row].width;
        let mut mark = Mark::Free;
        for (output, other_width, other) in &widths {
            if *other == source && *output == first {
                return Mark::Patched;
            }
            if covers(*output, *other_width, first) || covers(first, width, *output) {
                mark = Mark::Used;
            }
        }
        mark
    };
    let hint = |cell: Cell| {
        let row = &rows[cell.row];
        start_at(cell.column, row.width, count).map(|first| {
            format!(
                "{} to {}",
                row.name,
                port_label("Out", first, format_channels(row.width), names)
            )
        })
    };
    let gesture = grid(ui, cx, Grid::Outputs, &rows, count, mark, hint);
    let edits = match gesture {
        Some(Gesture::Click(cell)) => start_at(cell.column, rows[cell.row].width, count)
            .map(|first| output_click(show, sources[cell.row], first)),
        Some(Gesture::Range(from, to)) => {
            let (top, bottom) = (from.row.min(to.row), from.row.max(to.row));
            let column = if from.row <= to.row {
                from.column
            } else {
                to.column
            };
            start_at(column, rows[top].width, count)
                .map(|first| output_range(show, &sources[top..=bottom], first, count))
        }
        None => None,
    };
    if let Some(edits) = edits.filter(|edits| !edits.is_empty()) {
        let replaces: Vec<String> = replaced(show, &edits)
            .into_iter()
            .map(|source| source_name(show, source))
            .collect();
        if replaces.is_empty() {
            cx.transact(edits);
        } else {
            cx.view.patch.matrix.confirm = Some(Confirm { edits, replaces });
        }
    }
    confirm(ui, cx);
    note(
        ui,
        "An output has one source. A patch that replaces one asks first.",
        Token::Dim,
    );
}

/// The confirmation of an output patch that replaces sources.
fn confirm(ui: &mut Ui, cx: &mut Cx<'_>) {
    let Some(pending) = cx.view.patch.matrix.confirm.clone() else {
        return;
    };
    ui.add_space(space::S4);
    note(
        ui,
        &format!(
            "This patch replaces {} on its outputs. Esc cancels.",
            pending.replaces.join(", ")
        ),
        Token::Warn,
    );
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if action(ui, "Replace", cx.online, true).clicked() {
            cx.transact(pending.edits);
            cx.view.patch.matrix.confirm = None;
        }
        if action(ui, "Cancel", true, false).clicked() {
            cx.view.patch.matrix.confirm = None;
        }
    });
}

/// The cross point under `pos` in a grid at `rect` that the area `view`
/// shows, or `None` over the headers or past the grid.
fn cell_at(pos: Pos2, rect: Rect, view: Rect, rows: usize, count: u16) -> Option<Cell> {
    if pos.x < view.left() + HEAD || pos.y < view.top() + TOP {
        return None;
    }
    let x = (pos.x - rect.left() - HEAD) / CELL;
    let y = (pos.y - rect.top() - TOP) / CELL;
    if x < 0.0 || y < 0.0 {
        return None;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "non-negative and checked against the grid size"
    )]
    let (column, row) = (x as u16, y as usize);
    (column < count && row < rows).then_some(Cell { row, column })
}

/// Draws one grid in a scroll area with its row names and column numbers
/// in view, and returns what the operator did. `mark` gives the look of
/// the cross point of a row at the first channel of its range; `hint` the
/// words for a cross point under the pointer.
#[allow(
    clippy::cast_precision_loss,
    reason = "row and channel counts are far below 2^24"
)]
fn grid(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    which: Grid,
    rows: &[Row],
    count: u16,
    mark: impl Fn(usize, IoChannel) -> Mark,
    hint: impl Fn(Cell) -> Option<String>,
) -> Option<Gesture> {
    if count == 0 {
        note(ui, "The clock source has no channels here.", Token::Dim);
        return None;
    }
    let size = Vec2::new(
        HEAD + f32::from(count) * CELL,
        TOP + rows.len() as f32 * CELL,
    );
    let online = cx.online;
    let press = &mut cx.view.patch.matrix.press;
    egui::ScrollArea::both()
        .id_salt(("patch-matrix", which as u8))
        .max_height(TOP + CELL * ROWS)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let sense = if online {
                Sense::click_and_drag()
            } else {
                Sense::hover()
            };
            let (rect, response) = ui.allocate_exact_size(size, sense);
            let view = ui.clip_rect().intersect(rect);
            let at = response.interact_pointer_pos().or(response.hover_pos());
            let under = at.and_then(|pos| cell_at(pos, rect, view, rows.len(), count));
            if response.drag_started() || (response.is_pointer_button_down_on() && press.is_none())
            {
                *press = under.map(|cell| (which, cell));
            }
            let pressed = press
                .filter(|(grid, _)| *grid == which)
                .map(|(_, cell)| cell);
            let origin = rect.min + Vec2::new(HEAD, TOP);
            // The cross points, with the drag's rows lit.
            let lit = |row: usize| match (pressed, under) {
                (Some(from), Some(to)) if response.dragged() => {
                    (from.row.min(to.row)..=from.row.max(to.row)).contains(&row)
                }
                _ => false,
            };
            for (index, row) in rows.iter().enumerate() {
                let top = origin.y + index as f32 * CELL;
                if top + CELL < view.top() || top > view.bottom() {
                    continue;
                }
                let target = under
                    .filter(|under| under.row == index)
                    .and_then(|under| start_at(under.column, row.width, count));
                let cells = RowCells {
                    origin: Pos2::new(origin.x, top),
                    view,
                    count,
                    target,
                    lit: lit(index),
                };
                cells.paint(ui, row, |first| mark(index, first));
            }
            paint_headers(ui, rect, view, rows, count);
            let gesture = if response.drag_stopped() {
                let gesture = pressed.zip(under).map(|(from, to)| {
                    if from.row == to.row {
                        Gesture::Click(from)
                    } else {
                        Gesture::Range(from, to)
                    }
                });
                *press = None;
                gesture
            } else if response.clicked() {
                *press = None;
                under.map(Gesture::Click)
            } else {
                if !response.is_pointer_button_down_on() {
                    *press = None;
                }
                None
            };
            if let Some(words) = under.and_then(&hint) {
                response.on_hover_text_at_pointer(words);
            }
            gesture
        })
        .inner
}

/// The cross points of one grid row, for [`RowCells::paint`].
struct RowCells {
    /// The top left of the row's first cell.
    origin: Pos2,
    view: Rect,
    count: u16,
    /// The range that a click at the pointer would patch on this row.
    target: Option<IoChannel>,
    /// True while a drag covers the row.
    lit: bool,
}

impl RowCells {
    /// Paints the cross points of `row`; `mark` gives the look of the
    /// range that starts at a channel. A surround row may start at any
    /// column: one cell per column, with the look of the range that starts
    /// there (or of the last start that fits), and a patched range as one
    /// cell over its columns.
    #[allow(
        clippy::cast_precision_loss,
        reason = "channel counts are far below 2^24"
    )]
    fn paint(&self, ui: &Ui, row: &Row, mark: impl Fn(IoChannel) -> Mark) {
        let Self {
            origin,
            view,
            count,
            target,
            lit,
        } = *self;
        let span = format_channels(row.width);
        let cells: Vec<(u16, u16, IoChannel)> = if span > 2 {
            (0..count)
                .filter_map(|column| Some((column, 1, start_at(column, row.width, count)?)))
                .collect()
        } else {
            (super::starts(count, row.width))
                .map(|first| (first.0, span, first))
                .collect()
        };
        let patched = (super::starts(count, row.width))
            .filter(|first| span > 2 && mark(*first) == Mark::Patched)
            .map(|first| (first.0, span, first));
        let painter = ui.painter();
        for (column, width, first) in cells.into_iter().chain(patched) {
            let cell = Rect::from_min_size(
                Pos2::new(origin.x + f32::from(column) * CELL, origin.y),
                Vec2::new(CELL * f32::from(width), CELL),
            )
            .shrink(space::S2);
            if cell.right() < view.left() || cell.left() > view.right() {
                continue;
            }
            let hovered = target.is_some_and(|target| covers(target, row.width, IoChannel(column)));
            let look = match mark(first) {
                Mark::Patched if width < span => Mark::Used,
                look => look,
            };
            let fill = match look {
                Mark::Patched => Token::Accent,
                Mark::Idle => Token::Dim,
                Mark::Free | Mark::Used if hovered || lit => Token::HoverFill,
                Mark::Free | Mark::Used => Token::SegmentOff,
            };
            painter.rect_filled(cell, crate::theme::radius::SMALL, fill.color());
            if look == Mark::Used {
                dot(ui, cell.center(), Token::Dim);
            }
        }
    }
}

/// Paints the row names and the column numbers of a grid at `rect`, in
/// view of `view`, over the cross points.
#[allow(
    clippy::cast_precision_loss,
    reason = "row and channel counts are far below 2^24"
)]
fn paint_headers(ui: &Ui, rect: Rect, view: Rect, rows: &[Row], count: u16) {
    let size = rect.size();
    let origin = rect.min + Vec2::new(HEAD, TOP);
    let painter = ui.painter();
    let head = Rect::from_min_size(
        Pos2::new(view.left(), rect.top() + TOP),
        Vec2::new(HEAD, size.y - TOP),
    );
    painter.rect_filled(head, 0.0, Token::Base.color());
    for (index, row) in rows.iter().enumerate() {
        let center = origin.y + index as f32 * CELL + CELL / 2.0;
        if center < view.top() + TOP || center > view.bottom() {
            continue;
        }
        paint_text(
            ui,
            Pos2::new(view.left(), center),
            Align2::LEFT_CENTER,
            &row.name,
            Role::Body,
            Token::Text,
            HEAD - space::S8,
        );
    }
    let numbers = Rect::from_min_size(Pos2::new(rect.left(), view.top()), Vec2::new(size.x, TOP));
    painter.rect_filled(numbers, 0.0, Token::Base.color());
    for column in 0..count {
        let center = origin.x + f32::from(column) * CELL + CELL / 2.0;
        if center < view.left() + HEAD || center > view.right() {
            continue;
        }
        paint_text(
            ui,
            Pos2::new(center, view.top() + TOP / 2.0),
            Align2::CENTER_CENTER,
            (column + 1).to_string(),
            Role::MonoSmall,
            Token::Dim,
            CELL,
        );
    }
    painter.rect_filled(
        Rect::from_min_size(view.min, Vec2::new(HEAD, TOP)),
        0.0,
        Token::Base.color(),
    );
    painter.hline(
        view.left()..=view.right(),
        view.top() + TOP,
        Token::Hairline.hairline(),
    );
}

#[cfg(test)]
mod tests {
    use lambda_model::{
        AlignmentGroup, AlignmentGroupId, Bus, BusId, BusPreset, BusProfile, Channel, ChannelId,
        ClockSource, SampleRate, ShowId, Width,
    };

    use super::*;

    /// Two mono channels, a stereo channel, a stereo main and a mono aux.
    fn fixture() -> (Show, [ChannelId; 3], [BusId; 2]) {
        let mut show = Show::new(
            ShowId::generate(),
            "Matrix",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let channels = [
            ChannelId::generate(),
            ChannelId::generate(),
            ChannelId::generate(),
        ];
        for (at, (id, width)) in channels
            .iter()
            .zip([Width::Mono, Width::Mono, Width::Stereo])
            .enumerate()
        {
            let channel = Channel::new(*id, format!("Ch {at}"), width);
            show.apply(&[Edit::AddChannel {
                channel,
                at: u32::try_from(at).unwrap(),
            }])
            .unwrap();
        }
        let buses = [BusId::generate(), BusId::generate()];
        for (at, (id, preset, width)) in [
            (buses[0], BusPreset::Main, Width::Stereo),
            (buses[1], BusPreset::Aux, Width::Mono),
        ]
        .into_iter()
        .enumerate()
        {
            show.apply(&[Edit::AddBus {
                bus: Bus::new(id, preset, width, BusProfile::In32),
                at: u32::try_from(at).unwrap(),
            }])
            .unwrap();
        }
        (show, channels, buses)
    }

    /// A click patches a free cross point and removes a patched one.
    #[test]
    fn a_click_patches_a_cross_point_and_a_second_click_removes_it() {
        let (mut show, [kick, ..], _) = fixture();
        let edits = input_click(&show, kick, SourceSide::A, IoChannel(2));
        assert_eq!(
            edits,
            [Edit::PatchInput(InputPatch {
                channel: kick,
                side: SourceSide::A,
                input: IoChannel(2),
            })]
        );
        show.apply(&edits).unwrap();
        assert_eq!(
            input_click(&show, kick, SourceSide::A, IoChannel(2)),
            [Edit::UnpatchInput {
                channel: kick,
                side: SourceSide::A
            }]
        );
        // Another input moves the patch: the model keeps one per side.
        assert!(matches!(
            input_click(&show, kick, SourceSide::A, IoChannel(3))[..],
            [Edit::PatchInput(_)]
        ));
    }

    /// A drag patches rows one to one from the first input; a stereo row
    /// takes the next pair; rows past the last input are left out.
    #[test]
    fn a_diagonal_drag_patches_a_range_and_a_stereo_row_takes_a_pair() {
        let (show, [a, b, keys], _) = fixture();
        let inputs = |edits: Vec<Edit>| -> Vec<(ChannelId, u16)> {
            edits
                .into_iter()
                .map(|edit| match edit {
                    Edit::PatchInput(patch) => (patch.channel, patch.input.0),
                    other => panic!("not a patch: {other:?}"),
                })
                .collect()
        };
        assert_eq!(
            inputs(input_range(
                &show,
                &[a, b, keys],
                SourceSide::A,
                IoChannel(4),
                16
            )),
            [(a, 4), (b, 5), (keys, 6)]
        );
        // From input 1 (index 0): a 0, b 1, the pair 2-3.
        assert_eq!(
            inputs(input_range(
                &show,
                &[a, b, keys],
                SourceSide::B,
                IoChannel(0),
                16
            )),
            [(a, 0), (b, 1), (keys, 2)]
        );
        // The pair does not fit after input 7 of 8.
        assert_eq!(
            inputs(input_range(
                &show,
                &[a, b, keys],
                SourceSide::A,
                IoChannel(5),
                8
            )),
            [(a, 5), (b, 6)]
        );
        // A stereo row starts on a pair.
        assert_eq!(start_at(5, Width::Stereo, 16), Some(IoChannel(4)));
        assert_eq!(start_at(15, Width::Stereo, 15), None);
    }

    /// An output has one source: a patch on a fed output names what it
    /// replaces, and a click on the source's own output removes it.
    #[test]
    fn an_output_patch_names_the_source_that_it_replaces() {
        let (mut show, _, [main, aux]) = fixture();
        let main = OutputSource::Bus(main);
        let aux = OutputSource::Bus(aux);
        show.apply(&output_click(&show, main, IoChannel(0)))
            .unwrap();
        assert!(replaced(&show, &output_click(&show, aux, IoChannel(2))).is_empty());
        // Aux on output 2 takes half of Main's pair.
        let edits = output_click(&show, aux, IoChannel(1));
        assert_eq!(replaced(&show, &edits), [main]);
        show.apply(&edits).unwrap();
        assert!(show.patch.outputs.iter().all(|patch| patch.source == aux));
        assert_eq!(
            output_click(&show, aux, IoChannel(1)),
            [Edit::UnpatchOutput(IoChannel(1))]
        );
        // A range from output 1: Main on 1-2, Aux on 3. Aux moves, so it
        // replaces nothing.
        let range = output_range(&show, &[main, aux], IoChannel(0), 8);
        assert_eq!(
            range,
            [
                Edit::PatchOutput(OutputPatch {
                    source: main,
                    output: IoChannel(0),
                    group: None,
                }),
                Edit::PatchOutput(OutputPatch {
                    source: aux,
                    output: IoChannel(2),
                    group: None,
                }),
            ]
        );
        assert!(replaced(&show, &range).is_empty());
    }

    /// Finding: a surround row starts at any column where its channels
    /// fit. A click past the last start patches the last range that fits;
    /// a drag puts a 5.1 bus right after a stereo bus; mono and stereo
    /// rows keep their grid.
    #[test]
    fn a_surround_row_starts_where_it_fits() {
        let surround = BusFormat::Surround51;
        assert_eq!(
            super::super::starts(8, surround).collect::<Vec<_>>(),
            [IoChannel(0), IoChannel(1), IoChannel(2)]
        );
        assert_eq!(start_at(2, surround, 8), Some(IoChannel(2)));
        assert_eq!(start_at(7, surround, 8), Some(IoChannel(2)));
        assert_eq!(start_at(0, surround, 5), None);
        assert_eq!(start_at(3, BusFormat::Stereo, 8), Some(IoChannel(2)));
        let (mut show, _, [main, _]) = fixture();
        let wide = BusId::generate();
        show.apply(&[Edit::AddBus {
            at: 2,
            bus: Bus::new(wide, BusPreset::Group, surround, BusProfile::In32),
        }])
        .unwrap();
        let sources = [OutputSource::Bus(main), OutputSource::Bus(wide)];
        let range = output_range(&show, &sources, IoChannel(0), 8);
        let starts: Vec<IoChannel> = (range.iter())
            .filter_map(|edit| match edit {
                Edit::PatchOutput(patch) => Some(patch.output),
                _ => None,
            })
            .collect();
        assert_eq!(starts, [IoChannel(0), IoChannel(2)]);
    }

    /// Finding: a replacement in the matrix keeps the alignment group of
    /// the output (the model's rule for `PatchOutput`), with the same
    /// source by a drag and with another source by a click, so a monitor
    /// output keeps its fixed latency.
    #[test]
    fn a_replaced_output_keeps_its_group() {
        let (mut show, _, [main, aux]) = fixture();
        let group = AlignmentGroupId::generate();
        let aux = OutputSource::Bus(aux);
        show.apply(&[
            Edit::AddAlignmentGroup(AlignmentGroup {
                id: group,
                name: "Monitors".into(),
                fixed_us: Some(10_000),
            }),
            Edit::PatchOutput(OutputPatch::new(aux, IoChannel(0))),
            Edit::SetOutputGroup {
                output: IoChannel(0),
                group: Some(group),
            },
        ])
        .unwrap();
        let groups = |show: &Show| {
            (show.patch.outputs.iter())
                .map(|output| (output.output, output.group))
                .collect::<Vec<_>>()
        };
        show.apply(&output_range(&show, &[aux], IoChannel(0), 8))
            .unwrap();
        assert_eq!(groups(&show), [(IoChannel(0), Some(group))]);
        show.apply(&output_click(&show, OutputSource::Bus(main), IoChannel(0)))
            .unwrap();
        assert_eq!(groups(&show), [(IoChannel(0), Some(group))]);
    }
}
