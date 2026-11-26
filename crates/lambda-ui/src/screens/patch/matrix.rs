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
//! confirms it. The prompt is bound to what it names: the clock's device,
//! each patch's source and span, and the routes that it replaces. When one
//! of them changes, the prompt ends ("The patch changed. Select again."),
//! and the patch goes on the revision that the prompt shows.
//!
//! The output grid has a row per bus, the cue bus, each direct output in
//! use and each tie line in use (an input straight to an output; Add tie
//! line makes a new one). The columns are the clock's channels, then the
//! host's player tracks (inputs) or recorder tracks (outputs) as their own
//! group, folded until the operator opens it, so an unused recorder adds
//! no columns.
//!
//! By touch nothing patches on a touch: the cells take a finger, a drag
//! scrolls the grid both ways under its pinned row names and numbers, and a
//! tap selects a cross point, a second tap on another row the range from
//! the first. A bar under the grid says what Apply would change, with Apply
//! and Cancel; Apply goes the way of a click, so a patch that replaces a
//! source still asks first.
//!
//! The functions that build the edits are pure, so tests check them
//! without a UI.

use egui::{Align2, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{
    BusFormat, ChannelId, CueId, Edit, InputPatch, IoChannel, OutputPatch, OutputSource, Show,
    SourceSide, VIRTUAL_BASE, channel_count, format_channels,
};
use lambda_protocol::{BackendKind, Request, Revision, Transaction};

use super::{Port, covers, port_label, source_format, source_name};
use crate::app::{Command, Cx, Overlay};
use crate::theme::widgets::{action, dot, note, paint_text, section, tabs, text, toggle};
use crate::theme::{Density, TOUCH};
use crate::theme::{ROW, Role, Token, space};

/// The help under the output grid.
const OUTPUT_HELP: &str = "An output has one source. A patch that replaces one asks first.";

/// The most rows that a grid shows before it scrolls.
const ROWS: f32 = 12.0;

/// The sizes of a grid: a cross point, the row names, the column numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Geometry {
    cell: f32,
    head: f32,
    top: f32,
}

impl Geometry {
    /// Mouse cells of a list row; touch cells that take a finger, with
    /// narrower row names so a phone shows some cross points.
    const fn of(density: Density) -> Self {
        match density {
            Density::Mouse => Self {
                cell: ROW,
                head: 160.0,
                top: ROW,
            },
            Density::Touch => Self {
                cell: TOUCH,
                head: 112.0,
                top: TOUCH,
            },
        }
    }
}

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
    /// The input grid shows the player tracks.
    pub players_open: bool,
    /// The output grid shows the recorder tracks.
    pub recorder_open: bool,
    /// By touch, the cross points that the operator tapped, until Apply or
    /// Cancel.
    pub pick: Option<Pick>,
    /// The grid whose selection went stale: its bar says so until the next
    /// tap.
    pub stale: Option<Grid>,
    /// The pass in which the matrix last showed: a selection ends when the
    /// operator leaves the matrix.
    pub shown: u64,
}

/// What a grid row is, by identity: a channel's source A or B (inputs) or
/// an output source (outputs). A row's place in the grid is not kept: the
/// show can reorder or remove rows between two frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowId {
    /// A channel's source on a side.
    Source(ChannelId, SourceSide),
    /// An output source.
    Output(OutputSource),
}

/// A cross point by identity: its row and its I/O channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    /// The row.
    pub row: RowId,
    /// The I/O channel of the column.
    pub port: IoChannel,
}

/// The clock's device, as a selection or a prompt names it: the backend
/// kind and the device's name.
pub type Device = Option<(BackendKind, String)>;

/// A touch selection: the first tap, the last tap on another row for a
/// range, and what Apply does as the bar shows it, with the clock's device
/// and the show revision that it was computed from.
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    /// The first cross point.
    pub first: Point,
    /// The last cross point, on another row: the range from the first.
    pub last: Option<Point>,
    /// The device of the clock's I/O channels.
    pub device: Device,
    /// The show revision of the preview. Apply sends on it.
    pub revision: Revision,
    /// The edits that the bar shows.
    pub edits: Vec<Edit>,
}

impl Pick {
    /// The grid of the selection.
    const fn grid(&self) -> Grid {
        match self.first.row {
            RowId::Source(..) => Grid::Inputs,
            RowId::Output(_) => Grid::Outputs,
        }
    }

    /// The points after a tap on `point`: a range to it from the first tap
    /// on another row of the same grid, else a new selection. A tap after a
    /// range, or on the first tap's row, starts again.
    fn tap(pick: Option<&Self>, point: Point) -> (Point, Option<Point>) {
        let same_grid = |row: RowId| {
            matches!(
                (row, point.row),
                (RowId::Source(_, a), RowId::Source(_, b)) if a == b
            ) || matches!((row, point.row), (RowId::Output(_), RowId::Output(_)))
        };
        match pick {
            Some(pick)
                if pick.last.is_none()
                    && pick.first.row != point.row
                    && same_grid(pick.first.row) =>
            {
                (pick.first, Some(point))
            }
            _ => (point, None),
        }
    }
}

/// The gesture of `first` and `last` on the grid of today, or `None` when a
/// row or a column of theirs is gone.
fn gesture_of(
    (first, last): (Point, Option<Point>),
    ids: &[RowId],
    columns: Columns,
) -> Option<Gesture> {
    let cell = |point: Point| {
        Some(Cell {
            row: ids.iter().position(|id| *id == point.row)?,
            column: columns.column(point.port)?,
        })
    };
    Some(match last {
        Some(last) => Gesture::Range(cell(first)?, cell(last)?),
        None => Gesture::Click(cell(first)?),
    })
}

/// The columns of a grid: the clock's channels, then the host's virtual
/// tracks from [`VIRTUAL_BASE`] while their group is open. A row's range
/// never crosses from one group to the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Columns {
    /// The clock's channels.
    pub device: u16,
    /// The virtual tracks that show: 0 while the group is folded.
    pub tracks: u16,
}

impl Columns {
    /// The groups: (first column, first I/O channel, size).
    const fn groups(self) -> [(u16, u16, u16); 2] {
        [
            (0, 0, self.device),
            (self.device, VIRTUAL_BASE, self.tracks),
        ]
    }

    /// The group of `column`: (first column, first I/O channel, size).
    const fn group(self, column: u16) -> (u16, u16, u16) {
        let [device, tracks] = self.groups();
        if column < self.device { device } else { tracks }
    }

    /// The column of the I/O channel `io`, if the grid shows it.
    const fn column(self, io: IoChannel) -> Option<u16> {
        if io.0 < VIRTUAL_BASE {
            if io.0 < self.device { Some(io.0) } else { None }
        } else if io.0 - VIRTUAL_BASE < self.tracks {
            Some(self.device + io.0 - VIRTUAL_BASE)
        } else {
            None
        }
    }

    /// The I/O channel of `column`.
    const fn io(self, column: u16) -> IoChannel {
        let (from, base, _) = self.group(column);
        IoChannel(base + column - from)
    }

    /// The first I/O channel of a row of `width` at `column`: [`start_at`]
    /// inside the column's group.
    pub fn start(self, column: u16, width: impl Into<BusFormat>) -> Option<IoChannel> {
        let (from, base, size) = self.group(column);
        start_at(column - from, width, size).map(|first| IoChannel(base + first.0))
    }

    /// One past the last I/O channel of the group of `column`: where a drag
    /// from it stops.
    pub const fn end(self, column: u16) -> u16 {
        let (_, base, size) = self.group(column);
        base + size
    }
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

/// A patch that waits for the confirmation: an output patch of the
/// matrix, or a recording patch shortcut of the soundcheck panel. It names
/// what it patches as a selection does: the clock's device, each patch with
/// its span, and what the patches replace with their spans.
#[derive(Clone, Debug, PartialEq)]
pub struct Confirm {
    /// The edits.
    pub edits: Vec<Edit>,
    /// The routes that the edits replace, as the prompt names them.
    pub replaces: Vec<OutputPatch>,
    /// The input patches that the edits replace.
    pub inputs: Vec<InputPatch>,
    /// The revision of the show that the prompt shows. Replace sends the
    /// edits on this base, so the engine refuses them as stale after a
    /// structural change that the prompt did not show.
    pub revision: Revision,
    /// The device of the clock's I/O channels.
    pub device: Device,
    /// The channel count of each patch of `edits`, then of each replaced
    /// route, in order: their spans.
    pub spans: Vec<u16>,
}

impl Confirm {
    /// The prompt of `edits` on `show` at `revision`, on `device`.
    pub fn new(show: &Show, edits: Vec<Edit>, revision: Revision, device: Device) -> Self {
        Self {
            replaces: replaced(show, &edits),
            inputs: replaced_inputs(show, &edits),
            spans: spans(show, &edits),
            edits,
            revision,
            device,
        }
    }
}

/// The channel count of each patch of `edits`, then of each route that
/// they replace, in order.
fn spans(show: &Show, edits: &[Edit]) -> Vec<u16> {
    let width = |source| format_channels(source_format(show, source));
    let own = edits.iter().filter_map(|edit| match edit {
        Edit::PatchOutput(patch) => Some(width(patch.source)),
        Edit::PatchInput(patch) => Some(
            show.channel(patch.channel)
                .map_or(0, |ch| channel_count(ch.width)),
        ),
        _ => None,
    });
    let displaced = replaced(show, edits)
        .into_iter()
        .map(|route| width(route.source));
    own.chain(displaced).collect()
}

/// The input patches that the input patches of `edits` replace: the patch
/// of the same channel and side, where it differs.
fn replaced_inputs(show: &Show, edits: &[Edit]) -> Vec<InputPatch> {
    (edits.iter())
        .filter_map(|edit| match edit {
            Edit::PatchInput(new) => (show.patch.inputs.iter())
                .find(|old| (old.channel, old.side) == (new.channel, new.side) && *old != new)
                .copied(),
            _ => None,
        })
        .collect()
}

/// True if the source or channel of each patch of `edits` exists in
/// `show`.
fn sources_exist(show: &Show, edits: &[Edit]) -> bool {
    edits.iter().all(|edit| match edit {
        Edit::PatchOutput(patch) => match patch.source {
            OutputSource::Bus(bus) => show.bus(bus).is_ok(),
            OutputSource::Direct { channel, .. } => show.channel(channel).is_ok(),
            OutputSource::Cue(_) | OutputSource::Tie(_) => true,
        },
        Edit::PatchInput(patch) => show.channel(patch.channel).is_ok(),
        _ => true,
    })
}

/// The first I/O channel of a row of `width` at `column`: the column
/// itself, odd or even, or the last start where the row fits. `None` when
/// the row does not fit in `count` at all.
pub fn start_at(column: u16, width: impl Into<BusFormat>, count: u16) -> Option<IoChannel> {
    let size = format_channels(width.into());
    let first = column.min(count.saturating_sub(size));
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
/// one to one, up to the input before `end`. A stereo channel takes the
/// next pair. The channels past the last input keep their patch.
pub fn input_range(
    show: &Show,
    channels: &[ChannelId],
    side: SourceSide,
    first: IoChannel,
    end: u16,
) -> Vec<Edit> {
    let widths = channels.iter().filter_map(|id| {
        show.channel(*id)
            .ok()
            .map(|channel| (*id, channel.width.into()))
    });
    ranges(widths, first, end)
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
    end: u16,
) -> Vec<Edit> {
    let widths = sources
        .iter()
        .map(|source| (*source, source_format(show, *source)));
    ranges(widths, first, end)
        .map(|(source, output)| {
            Edit::PatchOutput(OutputPatch {
                source,
                output,
                group: None,
            })
        })
        .collect()
}

/// The existing routes whose outputs overlap the outputs of `edits` and
/// that `edits` do not leave as they are: what the patch replaces. The
/// matrix prompt, the touch Apply bar and the soundcheck shortcuts use it.
pub fn replaced(show: &Show, edits: &[Edit]) -> Vec<OutputPatch> {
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
            // By destination: only a route that the edits leave exactly as
            // it is stays; one of the same source elsewhere goes too.
            let kept = edits.iter().any(|edit| {
                matches!(edit, Edit::PatchOutput(new)
                    if (new.source, new.output) == (other.source, other.output))
            });
            if overlaps && !kept && !replaced.contains(other) {
                replaced.push(*other);
            }
        }
    }
    replaced
}

/// Rows of the given widths, in order, on the I/O channels from `first`:
/// each takes the next channels after the row before. Stops at the first
/// row that does not fit before `end`.
fn ranges<K>(
    rows: impl Iterator<Item = (K, BusFormat)>,
    first: IoChannel,
    end: u16,
) -> impl Iterator<Item = (K, IoChannel)> {
    let mut next = first.0;
    rows.map_while(move |(key, width)| {
        let size = format_channels(width);
        let start = next;
        (u32::from(start) + u32::from(size) <= u32::from(end)).then(|| {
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    let (players, recorder) = cx
        .mirror
        .recorder()
        .map_or((0, 0), |state| (state.players, state.tracks));
    let matrix = &mut cx.view.patch.matrix;
    let pass = ui.ctx().cumulative_pass_nr();
    // Another screen or view, or Esc, ends a selection.
    if matrix.shown + 1 < pass || ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        matrix.confirm = None;
        matrix.pick = None;
        matrix.stale = None;
    }
    matrix.shown = pass;
    let device: Device = backend.map(|backend| (backend.kind, backend.name.clone()));
    input_grid(ui, cx, show, (inputs, players), (input_names, &device));
    output_grid(ui, cx, show, (outputs, recorder), (output_names, &device));
}

/// The fold switch of the host's `count` virtual tracks of `port` (`Play`
/// for inputs, `Rec` for outputs),
/// with the patches that use them, so a folded group still says it is in
/// use. Returns the tracks that the grid shows. Nothing while the host has
/// none.
fn track_group(ui: &mut Ui, port: Port, count: u16, used: usize, open: &mut bool) -> u16 {
    if count == 0 {
        return 0;
    }
    let range = super::io_label(port, IoChannel(VIRTUAL_BASE), count);
    let label = match used {
        0 => range,
        1 => format!("{range}, 1 patch"),
        used => format!("{range}, {used} patches"),
    };
    let hover = if *open {
        "Fold these tracks out of the grid"
    } else {
        "Show these tracks as columns of the grid"
    };
    if toggle(ui, &label, true, *open, Token::Text, None)
        .on_hover_text(hover)
        .clicked()
    {
        *open = !*open;
    }
    if *open { count } else { 0 }
}

/// The switches over the input grid: Source A or B, and the fold of the
/// host's `players` tracks. Returns the side and the tracks that show.
fn input_switches(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, players: u16) -> (SourceSide, u16) {
    let view = &mut cx.view.patch.matrix;
    let tracks = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S4;
            // The segmented look of List, Matrix and Routing. Another side
            // ends a touch selection: it named the side it was made on.
            if let Some(index) = tabs(ui, &["Source A", "Source B"], usize::from(view.side_b)) {
                let b = index == 1;
                if b != view.side_b {
                    view.side_b = b;
                    view.pick = None;
                }
            }
            ui.add_space(space::S8);
            let used = (show.patch.inputs.iter()).filter(|patch| patch.input.0 >= VIRTUAL_BASE);
            track_group(ui, Port::In, players, used.count(), &mut view.players_open)
        })
        .inner;
    let side = if view.side_b {
        SourceSide::B
    } else {
        SourceSide::A
    };
    (side, tracks)
}

/// The channels against the clock's `device` inputs and the host's
/// `players` tracks.
fn input_grid(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    (device, players): (u16, u16),
    (names, port_device): (&[String], &Device),
) {
    section(ui, "Inputs");
    let (side, tracks) = input_switches(ui, cx, show, players);
    let columns = Columns { device, tracks };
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
        let channel = show.channels.get(cell.row)?;
        columns.start(cell.column, channel.width).map(|first| {
            format!(
                "{} to {}",
                port_label(Port::In, first, channel_count(channel.width), names),
                channel.name
            )
        })
    };
    // Every row and column is checked: a press or a selection can name a
    // row that another client removed since.
    let edits_of = |gesture| match gesture {
        Gesture::Click(cell) => {
            let channel = show.channels.get(cell.row)?;
            columns
                .start(cell.column, channel.width)
                .map(|first| input_click(show, channel.id, side, first))
        }
        Gesture::Range(from, to) => {
            let (top, bottom) = (from.row.min(to.row), from.row.max(to.row));
            let column = if from.row <= to.row {
                from.column
            } else {
                to.column
            };
            let span = show.channels.get(top..=bottom)?;
            let channels: Vec<ChannelId> = span.iter().map(|channel| channel.id).collect();
            let end = columns.end(column);
            columns
                .start(column, span.first()?.width)
                .map(|first| input_range(show, &channels, side, first, end))
        }
    };
    let ids: Vec<RowId> = (show.channels.iter())
        .map(|channel| RowId::Source(channel.id, side))
        .collect();
    let at = Selection {
        grid: Grid::Inputs,
        ids: &ids,
        columns,
        device: port_device,
    };
    let send = select(ui, cx, show, names, &at, &rows, (mark, hint), &edits_of);
    if let Some((edits, base)) = send {
        transact_on(cx, edits, base);
    }
    // The help sits clear of the grid's last row.
    ui.add_space(space::S8);
    note(
        ui,
        if touched(ui) {
            "A dot marks an input that feeds another channel. Tap a cross point, or two on \
             other rows for a range, then Apply."
        } else {
            "A dot marks an input that feeds another channel. Drag down the grid to patch \
             channels to inputs one to one."
        },
        Token::Dim,
    );
}

/// The output sources in grid order: buses, the cue bus, the direct
/// outputs that feed outputs, in channel order, then the tie lines that
/// feed outputs, in input order.
pub fn output_sources(show: &Show) -> Vec<OutputSource> {
    let mut sources: Vec<OutputSource> = show
        .buses
        .iter()
        .map(|bus| OutputSource::Bus(bus.id))
        .chain(CueId::ALL.map(OutputSource::Cue))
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
    let mut ties: Vec<OutputSource> = Vec::new();
    for output in &show.patch.outputs {
        if let OutputSource::Tie(_) = output.source
            && !ties.contains(&output.source)
        {
            ties.push(output.source);
        }
    }
    ties.sort_by_key(|source| match source {
        OutputSource::Tie(input) => input.0,
        _ => 0,
    });
    sources.extend(ties);
    sources
}

/// The look of a cross point of the output grid: the row of `sources` at
/// an output.
fn output_marks<'a>(
    show: &'a Show,
    sources: &'a [OutputSource],
) -> impl Fn(usize, IoChannel) -> Mark + 'a {
    let widths: Vec<(IoChannel, BusFormat, OutputSource)> = (show.patch.outputs.iter())
        .map(|patch| {
            (
                patch.output,
                source_format(show, patch.source),
                patch.source,
            )
        })
        .collect();
    move |row: usize, first: IoChannel| {
        let Some(&source) = sources.get(row) else {
            return Mark::Free;
        };
        let width = source_format(show, source);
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
    }
}

/// The output sources against the clock's `device` outputs and the host's
/// `recorder` tracks.
fn output_grid(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    (device, recorder): (u16, u16),
    (names, port_device): (&[String], &Device),
) {
    section(ui, "Outputs");
    let used = (show.patch.outputs.iter()).filter(|patch| patch.output.0 >= VIRTUAL_BASE);
    let open = &mut cx.view.patch.matrix.recorder_open;
    let tracks = track_group(ui, Port::Out, recorder, used.count(), open);
    if recorder > 0 {
        ui.add_space(space::S4);
    }
    let columns = Columns { device, tracks };
    let sources = output_sources(show);
    let rows: Vec<Row> = sources
        .iter()
        .map(|source| Row {
            name: source_name(show, *source),
            width: source_format(show, *source),
        })
        .collect();
    let mark = output_marks(show, &sources);
    let hint = |cell: Cell| {
        let row = rows.get(cell.row)?;
        columns.start(cell.column, row.width).map(|first| {
            format!(
                "{} to {}",
                row.name,
                port_label(Port::Out, first, format_channels(row.width), names)
            )
        })
    };
    let edits_of = |gesture| match gesture {
        Gesture::Click(cell) => {
            let source = *sources.get(cell.row)?;
            columns
                .start(cell.column, rows.get(cell.row)?.width)
                .map(|first| output_click(show, source, first))
        }
        Gesture::Range(from, to) => {
            let (top, bottom) = (from.row.min(to.row), from.row.max(to.row));
            let column = if from.row <= to.row {
                from.column
            } else {
                to.column
            };
            let end = columns.end(column);
            let span = sources.get(top..=bottom)?;
            columns
                .start(column, rows.get(top)?.width)
                .map(|first| output_range(show, span, first, end))
        }
    };
    let ids: Vec<RowId> = sources.iter().copied().map(RowId::Output).collect();
    let at = Selection {
        grid: Grid::Outputs,
        ids: &ids,
        columns,
        device: port_device,
    };
    let send = select(ui, cx, show, names, &at, &rows, (mark, hint), &edits_of);
    if let Some((edits, base)) = send {
        let matrix = &mut cx.view.patch.matrix;
        matrix.stale = None;
        if replaced(show, &edits).is_empty() {
            transact_on(cx, edits, base);
        } else {
            matrix.confirm = Some(Confirm::new(show, edits, base, port_device.clone()));
        }
    }
    let matrix = &mut cx.view.patch.matrix;
    if !follow_confirm(&mut matrix.confirm, show, cx.mirror.revision(), port_device) {
        matrix.stale = Some(Grid::Outputs);
    }
    confirm(ui, cx, show);
    ui.add_space(space::S8);
    note(ui, OUTPUT_HELP, Token::Dim);
    let add = action(ui, "Add tie line", cx.online, false)
        .on_hover_text("Feed one input straight to outputs, with no channel between");
    if add.clicked() {
        cx.view.overlay = Some((Overlay::AddTie, add.rect.left_bottom()));
    }
}

/// Keeps a waiting confirmation true to the show at `revision` on
/// `device`. While its device, its sources, what it replaces and all
/// their spans stay, it moves to `revision`. Else it ends, as a selection
/// does, and this returns false: the prompt shows only what Replace sends.
/// The matrix and the soundcheck shortcuts use it.
pub fn follow_confirm(
    confirm: &mut Option<Confirm>,
    show: &Show,
    revision: Revision,
    device: &Device,
) -> bool {
    let Some(pending) = confirm.as_mut() else {
        return true;
    };
    if pending.revision == revision && pending.device == *device {
        return true;
    }
    let same = pending.device == *device
        && sources_exist(show, &pending.edits)
        && spans(show, &pending.edits) == pending.spans
        && replaced(show, &pending.edits) == pending.replaces
        && replaced_inputs(show, &pending.edits) == pending.inputs;
    if same {
        pending.revision = revision;
    } else {
        *confirm = None;
    }
    same
}

/// The confirmation of an output patch that replaces sources.
fn confirm(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let Some(pending) = cx.view.patch.matrix.confirm.clone() else {
        // By touch the bar says it.
        if cx.view.patch.matrix.stale == Some(Grid::Outputs) && !touched(ui) {
            ui.add_space(space::S4);
            note(ui, "The patch changed. Select again.", Token::Warn);
        }
        return;
    };
    let mut names: Vec<String> = Vec::new();
    for route in &pending.replaces {
        let name = source_name(show, route.source);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let words = format!(
        "This patch replaces {} on its outputs. Esc cancels.",
        names.join(", ")
    );
    ui.add_space(space::S4);
    note(ui, &words, Token::Warn);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if action(ui, "Replace", cx.online, true).clicked() {
            cx.commands
                .push(Command::Request(Request::Transaction(Transaction {
                    base: pending.revision,
                    edits: pending.edits,
                })));
            cx.view.patch.matrix.confirm = None;
        }
        if action(ui, "Cancel", true, false).clicked() {
            cx.view.patch.matrix.confirm = None;
        }
    });
}

/// True while the frame has touch sizes: the grid then patches only on
/// Apply ([`touch_bar`]).
fn touched(ui: &Ui) -> bool {
    Density::of(ui.ctx()) == Density::Touch
}

/// `edits` in words, as the hints say them: `In 3 to Kick`, `Main to Out
/// 1–2`, `Out 4 off`; after three, a count of the rest.
fn change_words(show: &Show, edits: &[Edit], names: &[String]) -> String {
    let words: Vec<String> = (edits.iter())
        .filter_map(|edit| match *edit {
            Edit::PatchInput(patch) => {
                let channel = show.channel(patch.channel).ok()?;
                let count = channel_count(channel.width);
                let input = port_label(Port::In, patch.input, count, names);
                Some(format!("{input} to {}", channel.name))
            }
            Edit::UnpatchInput { channel, side } => {
                let side = if side == SourceSide::A { "A" } else { "B" };
                Some(format!(
                    "{} off source {side}",
                    show.channel(channel).ok()?.name
                ))
            }
            Edit::PatchOutput(patch) => {
                let count = format_channels(source_format(show, patch.source));
                let output = port_label(Port::Out, patch.output, count, names);
                Some(format!("{} to {output}", source_name(show, patch.source)))
            }
            Edit::UnpatchOutput(output) => {
                Some(format!("{} off", port_label(Port::Out, output, 1, names)))
            }
            _ => None,
        })
        .collect();
    match words.len() {
        0..=3 => words.join(" · "),
        count => format!("{} · {} more", words[..2].join(" · "), count - 2),
    }
}

/// Sends `edits` as a transaction on `base`: the revision that the
/// operator saw them on, so the engine refuses them as stale after a
/// structural change in between.
fn transact_on(cx: &mut Cx<'_>, edits: Vec<Edit>, base: Revision) {
    cx.commands
        .push(Command::Request(Request::Transaction(Transaction {
            base,
            edits,
        })));
}

/// One grid as a touch selection names it: its rows by identity, its
/// columns and the clock's device.
struct Selection<'a> {
    grid: Grid,
    ids: &'a [RowId],
    columns: Columns,
    device: &'a Device,
}

impl Selection<'_> {
    /// The point of `cell` today.
    fn point(&self, cell: Cell) -> Option<Point> {
        Some(Point {
            row: *self.ids.get(cell.row)?,
            port: self.columns.io(cell.column),
        })
    }
}

/// Draws one grid and runs what the operator does on it. A mouse click or
/// drag gives its edits at once. By touch, a tap makes or extends the
/// selection, the bar under the grid shows it, and Apply gives its edits on
/// the revision that the bar showed. Each frame a selection whose show
/// moved is computed again from its identities; when a row is gone or the
/// result differs from the bar, it ends and the bar says so. Returns the
/// edits to send and their base revision.
#[allow(
    clippy::too_many_arguments,
    reason = "one grid: its show, names, rows, looks and edits"
)]
fn select(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    names: &[String],
    at: &Selection<'_>,
    rows: &[Row],
    (mark, hint): (
        impl Fn(usize, IoChannel) -> Mark,
        impl Fn(Cell) -> Option<String>,
    ),
    edits_of: &impl Fn(Gesture) -> Option<Vec<Edit>>,
) -> Option<(Vec<Edit>, Revision)> {
    let revision = cx.mirror.revision();
    let matrix = &mut cx.view.patch.matrix;
    // A selection stays true to the show, or ends.
    if let Some(pick) = matrix.pick.as_mut().filter(|pick| pick.grid() == at.grid)
        && (pick.revision != revision || pick.device != *at.device)
    {
        let now = gesture_of((pick.first, pick.last), at.ids, at.columns).and_then(edits_of);
        if now.as_ref() == Some(&pick.edits) && pick.device == *at.device {
            pick.revision = revision;
        } else {
            matrix.pick = None;
            matrix.stale = Some(at.grid);
        }
    }
    let selected = (matrix.pick.as_ref())
        .filter(|pick| pick.grid() == at.grid)
        .and_then(|pick| gesture_of((pick.first, pick.last), at.ids, at.columns));
    let gesture = grid(ui, cx, at.grid, rows, at.columns, selected, (mark, hint));
    if !touched(ui) {
        return gesture.and_then(edits_of).map(|edits| (edits, revision));
    }
    if let Some(point) = gesture.and_then(|gesture| match gesture {
        Gesture::Click(cell) => at.point(cell),
        Gesture::Range(..) => None,
    }) {
        let matrix = &mut cx.view.patch.matrix;
        let (first, last) = Pick::tap(matrix.pick.as_ref(), point);
        let edits = gesture_of((first, last), at.ids, at.columns)
            .and_then(edits_of)
            .unwrap_or_default();
        matrix.pick = Some(Pick {
            first,
            last,
            device: at.device.clone(),
            revision,
            edits,
        });
        matrix.stale = None;
    }
    touch_bar(ui, cx, show, at.grid, names)
}

/// By touch, the bar under a grid with a selection: what Apply changes,
/// then Apply and Cancel; or, after a selection went stale, that it did.
/// Returns the edits of Apply and the revision that the bar showed.
fn touch_bar(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    which: Grid,
    names: &[String],
) -> Option<(Vec<Edit>, Revision)> {
    let matrix = &mut cx.view.patch.matrix;
    if matrix.stale == Some(which) {
        ui.add_space(space::S4);
        note(ui, "The patch changed. Select again.", Token::Warn);
        return None;
    }
    let pick = matrix.pick.clone().filter(|pick| pick.grid() == which)?;
    let (words, token) = if pick.edits.is_empty() {
        ("The range does not fit from here.".to_owned(), Token::Warn)
    } else {
        // The verb first, so the line reads as what Apply does.
        let words = change_words(show, &pick.edits, names);
        (format!("Apply patches {words}"), Token::Text)
    };
    let mut apply = false;
    ui.add_space(space::S4);
    note(ui, &words, token);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        apply = action(ui, "Apply", cx.online && !pick.edits.is_empty(), true)
            .on_disabled_hover_text("Tap a cross point where the rows fit")
            .clicked();
        if action(ui, "Cancel", true, false).clicked() {
            cx.view.patch.matrix.pick = None;
        }
    });
    apply.then(|| {
        cx.view.patch.matrix.pick = None;
        (pick.edits, pick.revision)
    })
}

/// The cross point under `pos` in a grid at `rect` that the area `view`
/// shows, or `None` over the headers or past the grid.
fn cell_at(
    geo: Geometry,
    pos: Pos2,
    (rect, view): (Rect, Rect),
    rows: usize,
    columns: u16,
) -> Option<Cell> {
    if pos.x < view.left() + geo.head || pos.y < view.top() + geo.top {
        return None;
    }
    let x = (pos.x - rect.left() - geo.head) / geo.cell;
    let y = (pos.y - rect.top() - geo.top) / geo.cell;
    if x < 0.0 || y < 0.0 {
        return None;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "non-negative and checked against the grid size"
    )]
    let (column, row) = (x as u16, y as usize);
    (column < columns && row < rows).then_some(Cell { row, column })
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
    columns: Columns,
    selected: Option<Gesture>,
    (mark, hint): (
        impl Fn(usize, IoChannel) -> Mark,
        impl Fn(Cell) -> Option<String>,
    ),
) -> Option<Gesture> {
    let count = columns.device + columns.tracks;
    if count == 0 {
        note(ui, "The clock source has no channels here.", Token::Dim);
        return None;
    }
    let touch = touched(ui);
    let geo = Geometry::of(Density::of(ui.ctx()));
    let size = Vec2::new(
        geo.head + f32::from(count) * geo.cell,
        geo.top + rows.len() as f32 * geo.cell,
    );
    let online = cx.online;
    let press = &mut cx.view.patch.matrix.press;
    egui::ScrollArea::both()
        .id_salt(("patch-matrix", which as u8))
        .max_height(geo.top + geo.cell * ROWS)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            // By touch the grid takes only taps: a drag scrolls it.
            let sense = match (online, touch) {
                (false, _) => Sense::hover(),
                (true, true) => Sense::click(),
                (true, false) => Sense::click_and_drag(),
            };
            let (rect, response) = ui.allocate_exact_size(size, sense);
            let view = ui.clip_rect().intersect(rect);
            let at = response.interact_pointer_pos().or(response.hover_pos());
            let under = at.and_then(|pos| cell_at(geo, pos, (rect, view), rows.len(), count));
            if !touch
                && (response.drag_started()
                    || (response.is_pointer_button_down_on() && press.is_none()))
            {
                *press = under.map(|cell| (which, cell));
            }
            let pressed = press
                .filter(|(grid, _)| *grid == which)
                .map(|(_, cell)| cell);
            // What lights: the drag's rows, or the tapped range; the cell
            // under the pointer, or the tapped cells.
            let picked = selected.map(|gesture| match gesture {
                Gesture::Click(cell) => (cell, None),
                Gesture::Range(from, to) => (from, Some(to)),
            });
            let (from, to) = match picked {
                Some((first, last)) => (Some(first), Some(last.unwrap_or(first))),
                None if response.dragged() => (pressed, under),
                None => (None, None),
            };
            let lit = |row: usize| match (from, to) {
                (Some(from), Some(to)) => {
                    (from.row.min(to.row)..=from.row.max(to.row)).contains(&row)
                }
                _ => false,
            };
            let origin = rect.min + Vec2::new(geo.head, geo.top);
            for (index, row) in rows.iter().enumerate() {
                let top = origin.y + index as f32 * geo.cell;
                if top + geo.cell < view.top() || top > view.bottom() {
                    continue;
                }
                let aim = match picked {
                    Some((first, last)) => [Some(first), last]
                        .into_iter()
                        .flatten()
                        .find(|cell| cell.row == index),
                    None => under.filter(|under| under.row == index),
                };
                let target = aim.and_then(|cell| columns.start(cell.column, row.width));
                let cells = RowCells {
                    geo,
                    origin: Pos2::new(origin.x, top),
                    view,
                    columns,
                    target,
                    lit: lit(index),
                };
                cells.paint(ui, row, |first| mark(index, first));
            }
            paint_headers(ui, geo, (rect, view), rows, columns, which);
            // By touch a tap is a click that only selects.
            if touch {
                return under.filter(|_| response.clicked()).map(Gesture::Click);
            }
            let gesture = mouse_gesture(&response, press, pressed, under);
            if let Some(words) = under.and_then(&hint) {
                response.on_hover_text_at_pointer(words);
            }
            gesture
        })
        .inner
}

/// What a mouse did on a grid this frame: a click, or a drag from the
/// cross point `pressed` to the one `under` the pointer at its end. Ends
/// the press when the button is up.
fn mouse_gesture(
    response: &egui::Response,
    press: &mut Option<(Grid, Cell)>,
    pressed: Option<Cell>,
    under: Option<Cell>,
) -> Option<Gesture> {
    if response.drag_stopped() {
        *press = None;
        pressed.zip(under).map(|(from, to)| {
            if from.row == to.row {
                Gesture::Click(from)
            } else {
                Gesture::Range(from, to)
            }
        })
    } else if response.clicked() {
        *press = None;
        under.map(Gesture::Click)
    } else {
        if !response.is_pointer_button_down_on() {
            *press = None;
        }
        None
    }
}

/// The cross points of one grid row, for [`RowCells::paint`].
struct RowCells {
    geo: Geometry,
    /// The top left of the row's first cell.
    origin: Pos2,
    view: Rect,
    columns: Columns,
    /// The range that a click at the pointer would patch on this row.
    target: Option<IoChannel>,
    /// True while a drag covers the row.
    lit: bool,
}

impl RowCells {
    /// Paints the cross points of `row`; `mark` gives the look of the
    /// range that starts at a channel. A row wider than one channel may
    /// start at any column: one cell per column, with the look of the range
    /// that starts there (or of the last start that fits), and a patched
    /// range as one cell over its columns. Each column group has its own
    /// ranges.
    fn paint(&self, ui: &Ui, row: &Row, mark: impl Fn(IoChannel) -> Mark) {
        let span = format_channels(row.width);
        let mut cells: Vec<(u16, u16, IoChannel)> = Vec::new();
        for (from, base, size) in self.columns.groups() {
            let at = |first: IoChannel| (from + first.0, IoChannel(base + first.0));
            if span > 1 {
                cells.extend((0..size).filter_map(|column| {
                    let (_, first) = at(start_at(column, row.width, size)?);
                    Some((from + column, 1, first))
                }));
                cells.extend(
                    (0..size.saturating_sub(span - 1))
                        .map(|first| at(IoChannel(first)))
                        .filter(|(_, first)| mark(*first) == Mark::Patched)
                        .map(|(column, first)| (column, span, first)),
                );
            } else {
                cells.extend((0..size).map(|column| (from + column, 1, at(IoChannel(column)).1)));
            }
        }
        self.paint_cells(ui, row, &cells, mark);
    }

    /// Paints `cells`: (column, columns wide, first I/O channel).
    #[allow(
        clippy::cast_precision_loss,
        reason = "channel counts are far below 2^24"
    )]
    fn paint_cells(
        &self,
        ui: &Ui,
        row: &Row,
        cells: &[(u16, u16, IoChannel)],
        mark: impl Fn(IoChannel) -> Mark,
    ) {
        let Self {
            geo,
            origin,
            view,
            columns,
            target,
            lit,
        } = *self;
        let span = format_channels(row.width);
        let painter = ui.painter();
        for &(column, width, first) in cells {
            let cell = Rect::from_min_size(
                Pos2::new(origin.x + f32::from(column) * geo.cell, origin.y),
                Vec2::new(geo.cell * f32::from(width), geo.cell),
            )
            .shrink(space::S2);
            if cell.right() < view.left() || cell.left() > view.right() {
                continue;
            }
            let hovered =
                target.is_some_and(|target| covers(target, row.width, columns.io(column)));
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
/// view of `view`, over the cross points. A virtual track is numbered with
/// its device's prefix (`P1` for Play 1, `R1` for Rec 1), after a line that
/// starts its group.
#[allow(
    clippy::cast_precision_loss,
    reason = "row and channel counts are far below 2^24"
)]
fn paint_headers(
    ui: &Ui,
    geo: Geometry,
    (rect, view): (Rect, Rect),
    rows: &[Row],
    columns: Columns,
    which: Grid,
) {
    let Geometry { cell, head, top } = geo;
    let count = columns.device + columns.tracks;
    let size = rect.size();
    let origin = rect.min + Vec2::new(head, top);
    let painter = ui.painter();
    let names = Rect::from_min_size(
        Pos2::new(view.left(), rect.top() + top),
        Vec2::new(head, size.y - top),
    );
    painter.rect_filled(names, 0.0, Token::Base.color());
    for (index, row) in rows.iter().enumerate() {
        let center = origin.y + index as f32 * cell + cell / 2.0;
        if center < view.top() + top || center > view.bottom() {
            continue;
        }
        paint_text(
            ui,
            Pos2::new(view.left(), center),
            Align2::LEFT_CENTER,
            &row.name,
            Role::Body,
            Token::Text,
            head - space::S8,
        );
    }
    let numbers = Rect::from_min_size(Pos2::new(rect.left(), view.top()), Vec2::new(size.x, top));
    painter.rect_filled(numbers, 0.0, Token::Base.color());
    for column in 0..count {
        let center = origin.x + f32::from(column) * cell + cell / 2.0;
        if center < view.left() + head || center > view.right() {
            continue;
        }
        let number = match column.checked_sub(columns.device) {
            Some(track) if which == Grid::Inputs => format!("P{}", track + 1),
            Some(track) => format!("R{}", track + 1),
            None => (column + 1).to_string(),
        };
        paint_text(
            ui,
            Pos2::new(center, view.top() + top / 2.0),
            Align2::CENTER_CENTER,
            number,
            Role::MonoSmall,
            Token::Dim,
            cell,
        );
    }
    let split = origin.x + f32::from(columns.device) * cell;
    if columns.tracks > 0 && columns.device > 0 && split > view.left() + head {
        painter.vline(
            split,
            view.top()..=view.bottom(),
            Token::Hairline.hairline(),
        );
    }
    painter.rect_filled(
        Rect::from_min_size(view.min, Vec2::new(head, top)),
        0.0,
        Token::Base.color(),
    );
    painter.hline(
        view.left()..=view.right(),
        view.top() + top,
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
        // A stereo row starts where it is clicked, odd or even, and at the
        // end where it still fits.
        assert_eq!(start_at(5, Width::Stereo, 16), Some(IoChannel(5)));
        assert_eq!(start_at(14, Width::Stereo, 15), Some(IoChannel(13)));
        assert_eq!(start_at(0, Width::Stereo, 1), None);
    }

    /// Finding P3: a stereo channel on In 8–9 (an odd first index) has a
    /// cell there: a click on its first socket names that span, and a
    /// click on the patched span takes it off.
    #[test]
    fn a_stereo_span_on_any_socket_shows_and_unpatches() {
        let (mut show, [_, _, keys], _) = fixture();
        let columns = Columns {
            device: 16,
            tracks: 0,
        };
        let first = columns.start(7, Width::Stereo).unwrap();
        assert_eq!(first, IoChannel(7));
        show.apply(&input_click(&show, keys, SourceSide::A, first))
            .unwrap();
        assert_eq!(
            input_click(&show, keys, SourceSide::A, first),
            [Edit::UnpatchInput {
                channel: keys,
                side: SourceSide::A
            }]
        );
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
        assert_eq!(
            replaced(&show, &edits),
            [OutputPatch {
                source: main,
                output: IoChannel(0),
                group: None,
            }]
        );
        show.apply(&edits).unwrap();
        assert!(show.patch.outputs.iter().all(|patch| patch.source == aux));
        assert_eq!(
            output_click(&show, aux, IoChannel(1)),
            [Edit::UnpatchOutput(IoChannel(1))]
        );
        // A range from output 1: Main on 1-2, Aux on 3. Aux leaves output 2,
        // so the range replaces that route.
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
        assert_eq!(
            replaced(&show, &range),
            [OutputPatch::new(aux, IoChannel(1))]
        );
    }

    /// Finding P1 (pass 7b): displaced routes are found by destination,
    /// not by source. Three channels tie to Rec 1-3 over a feed on Rec 3;
    /// while the prompt waits, another operator ties In 1 to Rec 2. In 1
    /// is a source of the prompt, but that route is not one of its edits:
    /// the prompt ends.
    #[test]
    fn a_route_onto_a_prompted_output_ends_the_prompt() {
        let mut show = Show::new(
            ShowId::generate(),
            "Rec",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let rec = |track| IoChannel(VIRTUAL_BASE + track);
        let tie = |input| OutputSource::Tie(IoChannel(input));
        show.patch.outputs.push(OutputPatch::new(tie(9), rec(2)));
        let edits: Vec<Edit> = (0..3)
            .map(|n| Edit::PatchOutput(OutputPatch::new(tie(n), rec(n))))
            .collect();
        let device: Device = None;
        let mut confirm = Some(Confirm::new(&show, edits, Revision(1), device.clone()));
        show.apply(&[Edit::PatchOutput(OutputPatch::new(tie(0), rec(1)))])
            .unwrap();
        assert!(!follow_confirm(&mut confirm, &show, Revision(2), &device));
        assert_eq!(confirm, None);
    }

    /// Findings: a Replace prompt stays bound to what it names. A commit
    /// that leaves its device, its sources, what it replaces and their
    /// spans moves it on; a new clock device, a bus of the patch or a
    /// replaced bus that became wider, or a repatch of an affected output
    /// ends it, so Replace never sends what the prompt did not show.
    #[test]
    fn a_replace_prompt_ends_when_what_it_names_changes() {
        let (mut show, [channel, ..], [main, aux]) = fixture();
        let (main, aux_id) = (OutputSource::Bus(main), aux);
        let aux = OutputSource::Bus(aux);
        show.apply(&output_click(&show, main, IoChannel(0)))
            .unwrap();
        let device: Device = Some((BackendKind::Jack, "interface".to_owned()));
        let prompt = |show: &Show| {
            let edits = output_click(show, aux, IoChannel(1));
            Some(Confirm::new(show, edits, Revision(4), device.clone()))
        };
        let mut confirm = prompt(&show);
        assert!(follow_confirm(&mut confirm, &show, Revision(5), &device));
        assert_eq!(confirm.as_ref().unwrap().revision, Revision(5));

        let other: Device = Some((BackendKind::Jack, "other".to_owned()));
        assert!(!follow_confirm(&mut confirm, &show, Revision(5), &other));
        assert_eq!(confirm, None, "a new clock device ends it");

        let mut confirm = prompt(&show);
        let mut wider = show.clone();
        wider
            .apply(&[Edit::SetBusFormat {
                bus: aux_id,
                format: BusFormat::Stereo,
            }])
            .unwrap();
        assert!(!follow_confirm(&mut confirm, &wider, Revision(6), &device));
        assert_eq!(confirm, None, "a wider bus ends it");

        let mut confirm = prompt(&show);
        let mut main_wider = show.clone();
        main_wider
            .apply(&[Edit::SetBusFormat {
                bus: match main {
                    OutputSource::Bus(id) => id,
                    _ => unreachable!("a bus"),
                },
                format: BusFormat::Surround51,
            }])
            .unwrap();
        assert!(!follow_confirm(
            &mut confirm,
            &main_wider,
            Revision(6),
            &device
        ));
        assert_eq!(confirm, None, "a replaced bus that became wider ends it");

        let mut confirm = prompt(&show);
        let direct = OutputSource::Direct {
            channel,
            tap: lambda_model::DirectTap::ALL[0],
        };
        show.apply(&[Edit::PatchOutput(OutputPatch::new(direct, IoChannel(1)))])
            .unwrap();
        assert!(!follow_confirm(&mut confirm, &show, Revision(6), &device));
        assert_eq!(confirm, None, "a repatch ends it");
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
        assert_eq!(start_at(3, BusFormat::Stereo, 8), Some(IoChannel(3)));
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

    /// A tie line in use is a row of the output grid, after the direct
    /// outputs; a patch onto its output names it in the Replace prompt.
    #[test]
    fn the_matrix_lists_a_tie_line_and_a_replace_names_it() {
        let (mut show, _, [main, _]) = fixture();
        let tie = OutputSource::Tie(IoChannel(3));
        show.apply(&[Edit::PatchOutput(OutputPatch::new(tie, IoChannel(4)))])
            .unwrap();
        assert_eq!(output_sources(&show).last(), Some(&tie));
        let edits = output_click(&show, OutputSource::Bus(main), IoChannel(4));
        let names: Vec<String> = (replaced(&show, &edits).iter())
            .map(|route| source_name(&show, route.source))
            .collect();
        assert_eq!(names, ["Tie line from In 4"]);
    }

    /// The recorder's tracks are their own column group: a stereo row at
    /// the last clock column does not reach into them, and a drag from a
    /// track stops at the last track.
    #[test]
    fn a_row_range_stays_in_its_column_group() {
        let columns = Columns {
            device: 3,
            tracks: 4,
        };
        assert_eq!(columns.start(2, BusFormat::Stereo), Some(IoChannel(1)));
        assert_eq!(columns.start(1, BusFormat::Stereo), Some(IoChannel(1)));
        assert_eq!(
            columns.start(4, BusFormat::Stereo),
            Some(IoChannel(VIRTUAL_BASE + 1))
        );
        assert_eq!(columns.end(4), VIRTUAL_BASE + 4);
        assert_eq!(columns.end(2), 3);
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
