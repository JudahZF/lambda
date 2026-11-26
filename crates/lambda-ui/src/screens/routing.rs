//! The routing overview, the third view of the Patch screen: one grid of
//! the strips that can send (channels, then buses) against the buses, the
//! editor of the send that the operator picked, and the outputs of the
//! buses, the cue bus, the direct outputs and the tie lines, read-only.
//!
//! A cell shows a send: `Pre` or `Post`, and its level, or `Off` while the
//! send is off. A bus's own cell, and a cell whose send would make a loop,
//! are hatched. A click on an empty cell adds the send at the bus's default
//! tap and 0 dB; a press and a drag down a column adds the sends of the
//! range in one transaction. A click on a send picks it for the editor. A
//! click on a row name selects the strip, with the modifiers of the name
//! bar.
//!
//! Over the grid, one line says why the primary selected strip is silent
//! ([`sound`]): the first thing on its way to an output that stops it.
//!
//! The grid draws only the cells and the names in view, so a show with 64
//! channels and 24 buses costs what the window shows.

use std::ops::Range;

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, UiBuilder, Vec2};
use lambda_model::{
    Bus, BusId, BusPreset, BusSend, DcaId, Edit, Mutes, OutputPatch, OutputSource, ParamRef,
    ParamValue, SendParam, Show, SourceSide, StripRef, Tap, format_channels,
};

use super::patch::{PatchMode, io_label, source_format, source_name};
use crate::app::{Armed, Cx};
use crate::edits::{can_send, set_send_levels};
use crate::scale::{Scale, fader_label};
use crate::screens::strip::find_send;
use crate::theme::widgets::{
    ChipTone, action, card, chip, hatched_rect, inline_slider, note, paint_state, paint_text,
    section, segmented, text, toggle, two_step,
};
use crate::theme::{HAIRLINE, LINE, ROW, Role, Token, radius, space};

/// The width of a cell.
const CELL_W: f32 = 80.0;
/// The height of a cell.
const CELL_H: f32 = ROW;
/// The width of the row names.
const HEAD: f32 = 168.0;
/// The height of the column names: the number, then the name.
const TOP: f32 = 40.0;
/// The width of the send editor beside the grid.
const EDITOR: f32 = 248.0;
/// The height of the outputs under the grid with a mouse: the section
/// line, the action and three rows of outputs.
const OUTPUTS: f32 = 112.0;

/// The height of the outputs under the grid: in touch mode the action and
/// the rows are taller, so they keep three rows of outputs.
fn outputs_height(ui: &Ui) -> f32 {
    OUTPUTS + (crate::theme::Density::of(ui.ctx()).row() - ROW) * 3.0
}

/// The state of the routing view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoutingView {
    /// Where a press on a cell started (row, column), while the button is
    /// down.
    pub press: Option<(usize, usize)>,
    /// The send that the editor shows.
    pub picked: Option<(StripRef, BusId)>,
}

/// What a cell of the grid holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RouteCell {
    /// The bus's own cell: a bus does not send to itself.
    Own,
    /// The bus feeds the strip, so a send would make a loop.
    Loop,
    /// No send. A click adds one.
    Empty,
    /// The send.
    Send(BusSend),
}

/// The cell of the send from `from` to the bus `to`.
pub fn route_cell(show: &Show, from: StripRef, to: BusId) -> RouteCell {
    if from == StripRef::Bus(to) {
        RouteCell::Own
    } else if let Some(send) = find_send(show, from, to) {
        RouteCell::Send(send)
    } else if can_send(show, from, to) {
        RouteCell::Empty
    } else {
        RouteCell::Loop
    }
}

/// What a strip's sound meets on its way to an output: the first thing
/// that stops it, or the output that it reaches. [`sound`] reads the show
/// only: it cannot hear the signal, and it does not know whether the
/// engine admitted the show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sound {
    /// No input is patched to the channel's active source.
    NoInput(SourceSide),
    /// The strip is muted: by its own mute, by groups, by solo in place,
    /// or several ([`Show::mutes`], the engine's own answer).
    Muted(Mutes),
    /// The fader is at off: its own (`None`), or a DCA's. No pre-fader send
    /// goes on.
    FaderOff(Option<DcaId>),
    /// The strip sends to no bus and has no output of its own.
    NoSend,
    /// Every send is off or at off.
    SendsOff,
    /// A bus on its path is muted.
    BusMuted(BusId),
    /// A bus on its path has its fader at off.
    BusOff(BusId),
    /// No bus on its path is patched to an output.
    NoOutput,
    /// The sound reaches `output`: through a bus, or with `None` through
    /// the strip's own patch (a bus's output, a channel's direct output).
    Reaches {
        /// The output patch.
        output: OutputPatch,
        /// The bus that feeds it.
        through: Option<BusId>,
    },
}

/// What `strip`'s sound meets on its way to an output through the mix
/// (see [`Sound`]): the operator's question. In path order: the input of a
/// channel, a bus's own output, the mute, the fader, the sends,
/// then the buses that the live sends reach, nearest first. A bus that is
/// muted or at off stops its path; the first such bus is the reason when
/// no path reaches an output. `None` when the show has no such strip. A
/// channel's direct outputs are not the mix: [`taps`] lists the ones that
/// play.
pub fn sound(show: &Show, strip: StripRef) -> Option<Sound> {
    let sends = show.strip(strip).ok()?.sends();
    if let StripRef::Channel(id) = strip {
        let channel = show.channel(id).ok()?;
        let patched = show
            .patch
            .inputs
            .iter()
            .any(|input| input.channel == id && input.side == channel.source);
        if !patched {
            return Some(Sound::NoInput(channel.source));
        }
    }
    let mutes = show.mutes(strip);
    let fader_on = show
        .acting_fader_db(strip)
        .is_some_and(|db| db > f32::NEG_INFINITY);
    let live = |send: &BusSend, fader_on: bool| {
        send.on && send.level_db > f32::NEG_INFINITY && (send.tap == Tap::PreFader || fader_on)
    };
    if let Some(output) = own_output(show, strip, fader_on && !mutes.any()) {
        return Some(Sound::Reaches {
            output: *output,
            through: None,
        });
    }
    // The mute stops every send, pre-fader ones too.
    if mutes.any() {
        return Some(Sound::Muted(mutes));
    }
    if !fader_on && !sends.iter().any(|send| live(send, false)) {
        let own_off = match strip {
            StripRef::Channel(id) => show.channel(id).ok()?.fader_db,
            StripRef::Bus(id) => show.bus(id).ok()?.fader_db,
        } == f32::NEG_INFINITY;
        let dca = show
            .dcas_of(strip)
            .find(|dca| dca.fader_db == f32::NEG_INFINITY)
            .map(|dca| dca.id);
        return Some(Sound::FaderOff(dca.filter(|_| !own_off)));
    }
    if sends.is_empty() {
        return Some(Sound::NoSend);
    }
    let mut next: std::collections::VecDeque<BusId> = sends
        .iter()
        .filter(|send| live(send, fader_on))
        .map(|send| send.bus)
        .collect();
    if next.is_empty() {
        return Some(Sound::SendsOff);
    }
    let mut seen = Vec::new();
    let mut stopped = None;
    while let Some(id) = next.pop_front() {
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        let Ok(bus) = show.bus(id) else {
            continue;
        };
        let at = StripRef::Bus(id);
        if show.acting_mute(at) {
            stopped.get_or_insert(Sound::BusMuted(id));
            continue;
        }
        let on = show
            .acting_fader_db(at)
            .is_some_and(|db| db > f32::NEG_INFINITY);
        if on
            && let Some(output) =
                (show.patch.outputs.iter()).find(|patch| patch.source == OutputSource::Bus(id))
        {
            return Some(Sound::Reaches {
                output: *output,
                through: Some(id),
            });
        }
        if !on {
            stopped.get_or_insert(Sound::BusOff(id));
        }
        next.extend(
            bus.sends
                .iter()
                .filter(|send| live(send, on))
                .map(|send| send.bus),
        );
    }
    Some(stopped.unwrap_or(Sound::NoOutput))
}

/// The output that a bus `strip` feeds by its own patch: it reads the
/// post-fader tap, so it plays only while the bus `passes` (not muted,
/// fader not at off).
fn own_output(show: &Show, strip: StripRef, passes: bool) -> Option<&OutputPatch> {
    (show.patch.outputs.iter()).find(|patch| {
        passes && matches!(patch.source, OutputSource::Bus(id) if StripRef::Bus(id) == strip)
    })
}

/// The direct outputs of a channel `strip` that carry its signal, as the
/// DSP runs them, also when the mix does not: a pre-insert or pre-fader
/// direct output reads before the mute and the fader; a post-fader one
/// only while the strip is not muted and its fader is not at off. The
/// recorder's tracks are outputs too, so a recorded tap is one.
pub fn taps(show: &Show, strip: StripRef) -> Vec<OutputPatch> {
    let passes = !show.mutes(strip).any()
        && show
            .acting_fader_db(strip)
            .is_some_and(|db| db > f32::NEG_INFINITY);
    (show.patch.outputs.iter())
        .filter(|patch| match patch.source {
            OutputSource::Direct { channel, tap } => {
                StripRef::Channel(channel) == strip
                    && (tap != lambda_model::DirectTap::PostFader || passes)
            }
            _ => false,
        })
        .copied()
        .collect()
}

/// What mutes a strip, apart from its own mute, in words: each group by
/// name, then `solo in place on Cue A`.
pub fn mute_causes(show: &Show, mutes: &Mutes) -> Vec<String> {
    let groups = (mutes.groups.iter()).filter_map(|group| show.group_name(*group).ok());
    let sip = (mutes.solo_in_place).map(|cue| format!("solo in place on {}", cue.name()));
    groups.map(str::to_owned).chain(sip).collect()
}

impl Sound {
    /// True when the sound reaches an output.
    pub const fn reaches(&self) -> bool {
        matches!(self, Self::Reaches { .. })
    }

    /// The sound in words: `Muted by Band`, `Reaches Out 1–2 through Main`.
    pub fn text(&self, show: &Show) -> String {
        let bus = |id: BusId| {
            show.bus(id)
                .map_or_else(|_| "A removed bus".to_owned(), |bus| bus.name.clone())
        };
        match self {
            Self::NoInput(side) => {
                let side = match side {
                    SourceSide::A => "A",
                    SourceSide::B => "B",
                };
                format!("No input is patched to source {side}")
            }
            Self::Muted(mutes) => {
                let names = mute_causes(show, mutes);
                match (mutes.own, names.is_empty()) {
                    (true, true) => "Muted".to_owned(),
                    (true, false) => format!("Muted, and by {}", names.join(", ")),
                    (false, _) => format!("Muted by {}", names.join(", ")),
                }
            }
            Self::FaderOff(None) => "Its fader is at off".to_owned(),
            Self::FaderOff(Some(dca)) => {
                let name = show.dca(*dca).map_or("a DCA", |dca| dca.name.as_str());
                format!("Its DCA {name} is at off")
            }
            Self::NoSend => "It sends to no bus".to_owned(),
            Self::SendsOff => "Every send is off or at off".to_owned(),
            Self::BusMuted(id) => format!("{}, on its path, is muted", bus(*id)),
            Self::BusOff(id) => format!("{}, on its path, has its fader at off", bus(*id)),
            Self::NoOutput => "No bus on its path is patched to an output".to_owned(),
            Self::Reaches { output, through } => {
                let width = source_format(show, output.source);
                let out = io_label(
                    crate::screens::patch::Port::Out,
                    output.output,
                    format_channels(width),
                );
                match (through, output.source) {
                    (Some(id), _) => format!("Reaches {out} through {}", bus(*id)),
                    (None, _) => format!("Reaches {out}"),
                }
            }
        }
    }
}

/// One row of the grid: a strip that can send, its number and its name.
struct Row<'a> {
    strip: StripRef,
    number: String,
    name: &'a str,
}

/// The rows: the channels, then the buses, numbered as on the mixer.
fn rows(show: &Show) -> Vec<Row<'_>> {
    let channels = (1..).zip(&show.channels).map(|(number, channel)| Row {
        strip: StripRef::Channel(channel.id),
        number: format!("{number:02}"),
        name: &channel.name,
    });
    let (mut mains, mut others) = (0, 0);
    let buses = show.buses.iter().map(move |bus| {
        let number = if bus.preset == BusPreset::Main {
            mains += 1;
            format!("M{mains}")
        } else {
            others += 1;
            format!("B{others}")
        };
        Row {
            strip: StripRef::Bus(bus.id),
            number,
            name: &bus.name,
        }
    });
    channels.chain(buses).collect()
}

/// Draws the routing view in the rest of `ui`.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let full = ui.available_rect_before_wrap();
    ui.allocate_rect(full, Sense::hover());
    let inner = Rect::from_min_max(
        full.min + Vec2::new(space::S16, space::S8),
        full.max - Vec2::new(space::S16, space::S8),
    );
    let line = Rect::from_min_size(
        inner.min,
        Vec2::new(inner.width(), silence_height(cx, show)),
    );
    silence_line(ui, cx, show, line);
    let body = Rect::from_min_max(
        Pos2::new(inner.left(), line.bottom() + space::S8),
        Pos2::new(
            inner.right(),
            inner.bottom() - outputs_height(ui) - space::S8,
        ),
    );
    // Below a grid of its names and three bus columns beside the editor (a
    // phone, a narrow tablet), the editor goes under the grid.
    let stacked = body.width() - EDITOR - space::S16 < HEAD + CELL_W * 3.0;
    let grid_rect = if stacked {
        Rect::from_min_max(
            body.min,
            Pos2::new(body.right(), body.center().y - space::S8),
        )
    } else {
        Rect::from_min_max(
            body.min,
            Pos2::new(body.right() - EDITOR - space::S16, body.bottom()),
        )
    };
    let mut grid_ui = ui.new_child(UiBuilder::new().id_salt("routing-grid").max_rect(grid_rect));
    if show.buses.is_empty() {
        note(&mut grid_ui, "The show has no bus to send to.", Token::Dim);
    } else {
        grid(&mut grid_ui, cx, show);
    }
    let editor_rect = if stacked {
        Rect::from_min_max(
            Pos2::new(body.left(), grid_rect.bottom() + space::S16),
            body.max,
        )
    } else {
        Rect::from_min_max(
            Pos2::new(grid_rect.right() + space::S16, body.top()),
            body.max,
        )
    };
    let mut editor_ui = ui.new_child(
        UiBuilder::new()
            .id_salt("routing-editor")
            .max_rect(editor_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    editor(&mut editor_ui, cx, show);
    let outputs_rect = Rect::from_min_max(
        Pos2::new(inner.left(), body.bottom() + space::S8),
        inner.max,
    );
    let mut outputs_ui = ui.new_child(
        UiBuilder::new()
            .id_salt("routing-outputs")
            .max_rect(outputs_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    outputs(&mut outputs_ui, cx, show);
}

/// "Why is it silent?" in `rect`: for the primary selected strip, the
/// first thing that stops its sound, or the output that it reaches.
fn silence_line(ui: &Ui, cx: &Cx<'_>, show: &Show, rect: Rect) {
    let found = cx.view.selected.and_then(|strip| {
        let name = show.strip(strip).ok()?.name();
        Some((name, sound(show, strip)?, taps(show, strip)))
    });
    let (dot, words, token) = match &found {
        Some((name, sound, _)) => {
            let dot = if sound.reaches() {
                Token::Success
            } else {
                Token::Warn
            };
            (dot, format!("{name}: {}", sound.text(show)), Token::Text)
        }
        None => (
            Token::Faint,
            "Select a strip to see what stops its sound".to_owned(),
            Token::Dim,
        ),
    };
    let first = Rect::from_min_size(rect.min, Vec2::new(rect.width(), ROW));
    let title = paint_text(
        ui,
        first.left_center(),
        Align2::LEFT_CENTER,
        "Why is it silent?",
        Role::Strong,
        Token::Text,
        first.width(),
    );
    let state = paint_state(
        ui,
        title.right() + space::S12,
        first.center().y,
        dot,
        &words,
        token,
        first.right() - title.right() - space::S12,
    );
    // The second line, under the answer: the direct outputs and recorder
    // tracks that still carry the strip's signal. Never without the first.
    if let Some((_, _, taps)) = found.as_ref().filter(|(_, _, taps)| !taps.is_empty()) {
        let outs: Vec<String> = (taps.iter())
            .map(|patch| {
                let width = format_channels(source_format(show, patch.source));
                io_label(crate::screens::patch::Port::Out, patch.output, width)
            })
            .collect();
        paint_text(
            ui,
            Pos2::new(state.left(), first.bottom() + ROW / 2.0),
            Align2::LEFT_CENTER,
            format!("Its direct output still feeds {}", outs.join(", ")),
            Role::Body,
            Token::Dim,
            rect.right() - state.left(),
        );
    }
    ui.interact(
        title.union(state),
        Id::new("routing-silence"),
        Sense::hover(),
    )
    .on_hover_text(
        "This reads the show only: it cannot hear the signal level, and it does not know \
         whether the engine admitted the show.",
    );
}

/// The height of "Why is it silent?": two lines while the selected strip
/// has direct outputs that carry its signal.
fn silence_height(cx: &Cx<'_>, show: &Show) -> f32 {
    let tapped = cx
        .view
        .selected
        .is_some_and(|strip| !taps(show, strip).is_empty());
    if tapped { ROW * 2.0 } else { ROW }
}

/// The visible part of `count` cells of `size` from `start` to `end`, in
/// grid coordinates.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "non-negative and clamped to the count"
)]
fn visible(start: f32, end: f32, size: f32, count: usize) -> Range<usize> {
    let first = (start / size).floor().max(0.0) as usize;
    let last = ((end / size).ceil().max(0.0) as usize).min(count);
    first.min(last)..last
}

/// The cell (row, column) under `pos` in a grid at `rect` that the area
/// `view` shows; `None` over the names or past the grid.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "non-negative and checked against the grid size"
)]
fn cell_at(
    pos: Pos2,
    rect: Rect,
    view: Rect,
    rows: usize,
    columns: usize,
) -> Option<(usize, usize)> {
    if pos.x < view.left() + HEAD || pos.y < view.top() + TOP {
        return None;
    }
    let x = (pos.x - rect.left() - HEAD) / CELL_W;
    let y = (pos.y - rect.top() - TOP) / CELL_H;
    let (row, column) = (y.max(0.0) as usize, x.max(0.0) as usize);
    (row < rows && column < columns).then_some((row, column))
}

/// The row whose name is under `pos`, if any.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "non-negative and checked against the row count"
)]
fn name_at(pos: Pos2, rect: Rect, view: Rect, rows: usize) -> Option<usize> {
    if pos.x >= view.left() + HEAD || pos.y < view.top() + TOP {
        return None;
    }
    let row = ((pos.y - rect.top() - TOP) / CELL_H).max(0.0) as usize;
    (row < rows).then_some(row)
}

/// The grid in a scroll area, with the row and column names in view.
#[allow(
    clippy::cast_precision_loss,
    reason = "row and bus counts are far below 2^24"
)]
fn grid(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let rows = rows(show);
    let buses: Vec<&Bus> = show.buses.iter().collect();
    let size = Vec2::new(
        HEAD + buses.len() as f32 * CELL_W,
        TOP + rows.len() as f32 * CELL_H,
    );
    egui::ScrollArea::both()
        .id_salt("routing-scroll")
        .auto_shrink(false)
        .show(ui, |ui| {
            let sense = if cx.online {
                Sense::click_and_drag()
            } else {
                Sense::hover()
            };
            let (rect, response) = ui.allocate_exact_size(size, sense);
            let view = ui.clip_rect().intersect(rect);
            let origin = rect.min + Vec2::new(HEAD, TOP);
            let shown_rows = visible(
                view.top() + TOP - origin.y,
                view.bottom() - origin.y,
                CELL_H,
                rows.len(),
            );
            let shown_columns = visible(
                view.left() + HEAD - origin.x,
                view.right() - origin.x,
                CELL_W,
                buses.len(),
            );
            let at = response.interact_pointer_pos().or(response.hover_pos());
            let under = at.and_then(|pos| cell_at(pos, rect, view, rows.len(), buses.len()));
            let press = &mut cx.view.patch.routing.press;
            if response.drag_started() || (response.is_pointer_button_down_on() && press.is_none())
            {
                *press = under;
            }
            let pressed = *press;
            // The cells of a drag down a column, lit.
            let lit = |row: usize, column: usize| match (pressed, under) {
                (Some((from, at)), Some((to, _))) if response.dragged() => {
                    column == at && (from.min(to)..=from.max(to)).contains(&row)
                }
                _ => false,
            };
            let picked = cx.view.patch.routing.picked;
            for row in shown_rows.clone() {
                for column in shown_columns.clone() {
                    let cell = Rect::from_min_size(
                        origin + Vec2::new(column as f32 * CELL_W, row as f32 * CELL_H),
                        Vec2::new(CELL_W, CELL_H),
                    )
                    .shrink(space::S2);
                    let (from, to) = (rows[row].strip, buses[column].id);
                    let state = route_cell(show, from, to);
                    let hot = under == Some((row, column)) || lit(row, column);
                    paint_cell(ui, cell, state, hot, picked == Some((from, to)));
                }
            }
            paint_names(
                ui,
                cx,
                rect,
                view,
                &rows,
                &rows[show.channels.len()..],
                (&shown_rows, &shown_columns),
            );
            let words = under.map(|(row, column)| cell_hint(show, &rows[row], buses[column]));
            gesture(cx, show, &response, &rows, &buses, under, rect, view);
            if let Some(words) = words {
                response.on_hover_text_at_pointer(words);
            }
        });
}

/// Acts on what the operator did on the grid in this frame: a click on a
/// cell adds a send or picks one, a drag down a column adds the sends of
/// the range in one transaction, a click on a row name selects the strip.
#[allow(clippy::too_many_arguments, reason = "one grid's facts")]
fn gesture(
    cx: &mut Cx<'_>,
    show: &Show,
    response: &egui::Response,
    rows: &[Row<'_>],
    buses: &[&Bus],
    under: Option<(usize, usize)>,
    rect: Rect,
    view: Rect,
) {
    let pressed = cx.view.patch.routing.press;
    let cells: Vec<(usize, usize)> = if response.drag_stopped() {
        cx.view.patch.routing.press = None;
        match (pressed, under) {
            (Some((from, column)), Some((to, _))) => (from.min(to)..=from.max(to))
                .map(|row| (row, column))
                .collect(),
            _ => Vec::new(),
        }
    } else if response.clicked() {
        cx.view.patch.routing.press = None;
        let name = response
            .interact_pointer_pos()
            .and_then(|pos| name_at(pos, rect, view, rows.len()));
        if let Some(row) = name {
            let modifiers = response.ctx.input(|input| input.modifiers);
            let item = rows[row].strip.into();
            if modifiers.command || modifiers.ctrl {
                cx.view.toggle_selected(item);
            } else if modifiers.shift {
                // The rows' order, as the grid shows it.
                let order: Vec<_> = rows.iter().map(|row| row.strip.into()).collect();
                cx.view.select_range(&order, item);
            } else {
                cx.view.select(rows[row].strip);
            }
        }
        under.into_iter().collect()
    } else {
        if !response.is_pointer_button_down_on() {
            cx.view.patch.routing.press = None;
        }
        Vec::new()
    };
    if let [(row, column)] = cells[..]
        && let RouteCell::Send(_) = route_cell(show, rows[row].strip, buses[column].id)
    {
        cx.view.patch.routing.picked = Some((rows[row].strip, buses[column].id));
        return;
    }
    let adds: Vec<(StripRef, BusId, f32)> = cells
        .into_iter()
        .map(|(row, column)| (rows[row].strip, buses[column].id))
        .filter(|(from, to)| route_cell(show, *from, *to) == RouteCell::Empty)
        .map(|(from, to)| (from, to, 0.0))
        .collect();
    let changes = set_send_levels(show, &adds);
    if cx.online && !changes.edits.is_empty() {
        cx.transact(changes.edits);
    }
}

/// What a click on a cell does, for its hover.
fn cell_hint(show: &Show, row: &Row<'_>, bus: &Bus) -> String {
    match route_cell(show, row.strip, bus.id) {
        RouteCell::Own => "A bus does not send to itself".to_owned(),
        RouteCell::Loop => format!("{} feeds {}: a send would make a loop", bus.name, row.name),
        RouteCell::Empty => {
            let tap = match bus.preset.default_tap() {
                Tap::PreFader => "pre fader",
                Tap::PostFader => "post fader",
            };
            format!(
                "Send {} to {} at 0 dB, {tap}. Drag down to add more",
                row.name, bus.name
            )
        }
        RouteCell::Send(_) => format!("{} to {}: click to edit", row.name, bus.name),
    }
}

/// Paints one cell in `rect`: hatched when no send is possible, an outline
/// when empty, else the tap and the level. `hot` under the pointer or in a
/// drag; `picked` while the editor shows it.
fn paint_cell(ui: &Ui, rect: Rect, state: RouteCell, hot: bool, picked: bool) {
    let painter = ui.painter();
    match state {
        RouteCell::Own | RouteCell::Loop => hatched_rect(ui, rect),
        RouteCell::Empty => {
            if hot {
                painter.rect_filled(rect, radius::SMALL, Token::HoverFill.color());
            }
            painter.rect_stroke(
                rect,
                radius::SMALL,
                Token::Hairline.hairline(),
                egui::StrokeKind::Inside,
            );
        }
        RouteCell::Send(send) => {
            let fill = if hot {
                Token::HoverFill
            } else {
                Token::SegmentOff
            };
            painter.rect_filled(rect, radius::SMALL, fill.color());
            let (tap, token) = match send.tap {
                Tap::PreFader => ("Pre", Token::Info),
                Tap::PostFader => ("Post", Token::Dim),
            };
            paint_text(
                ui,
                Pos2::new(rect.left() + space::S4, rect.center().y),
                Align2::LEFT_CENTER,
                tap,
                Role::MonoSmall,
                token,
                rect.width() / 2.0,
            );
            let (level, token) = if send.on {
                (fader_label(send.level_db), Token::Text)
            } else {
                ("Off".to_owned(), Token::Dim)
            };
            paint_text(
                ui,
                Pos2::new(rect.right() - space::S4, rect.center().y),
                Align2::RIGHT_CENTER,
                level,
                Role::Mono,
                token,
                rect.width() / 2.0,
            );
        }
    }
    if picked {
        painter.rect_stroke(
            rect,
            radius::SMALL,
            egui::Stroke::new(space::S2, Token::Accent.color()),
            egui::StrokeKind::Inside,
        );
    }
}

/// Paints the row names and the column names (the bus rows, `buses`) in
/// view, over the cells. A selected strip's name is strong, with an accent
/// bar.
#[allow(
    clippy::cast_precision_loss,
    reason = "row and bus counts are far below 2^24"
)]
fn paint_names(
    ui: &Ui,
    cx: &Cx<'_>,
    rect: Rect,
    view: Rect,
    rows: &[Row<'_>],
    buses: &[Row<'_>],
    (shown_rows, shown_columns): (&Range<usize>, &Range<usize>),
) {
    let origin = rect.min + Vec2::new(HEAD, TOP);
    let painter = ui.painter();
    let head = Rect::from_min_max(
        Pos2::new(view.left(), view.top()),
        Pos2::new(view.left() + HEAD, view.bottom()),
    );
    painter.rect_filled(head, 0.0, Token::Base.color());
    for row in shown_rows.clone() {
        let y = origin.y + row as f32 * CELL_H + CELL_H / 2.0;
        if y < view.top() + TOP {
            continue;
        }
        let selected = cx.view.is_selected(rows[row].strip.into());
        if selected {
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(view.left() + 1.0, y),
                    Vec2::new(space::S2, CELL_H - space::S4),
                ),
                0.0,
                Token::Accent.color(),
            );
        }
        let number = paint_text(
            ui,
            Pos2::new(view.left() + space::S8, y),
            Align2::LEFT_CENTER,
            &rows[row].number,
            Role::Mono,
            Token::Dim,
            f32::INFINITY,
        );
        let role = if selected { Role::Strong } else { Role::Body };
        paint_text(
            ui,
            Pos2::new(number.right() + space::S6, y),
            Align2::LEFT_CENTER,
            rows[row].name,
            role,
            Token::Text,
            (view.left() + HEAD - number.right() - space::S12).max(0.0),
        );
    }
    let top = Rect::from_min_size(view.min, Vec2::new(view.width(), TOP));
    painter.rect_filled(top, 0.0, Token::Base.color());
    for column in shown_columns.clone() {
        let x = origin.x + column as f32 * CELL_W + CELL_W / 2.0;
        if x < view.left() + HEAD {
            continue;
        }
        let bus = &buses[column];
        for (y, text, role, token) in [
            (LINE / 2.0, bus.number.as_str(), Role::MonoSmall, Token::Dim),
            (LINE * 1.5, bus.name, Role::Label, Token::Text),
        ] {
            paint_text(
                ui,
                Pos2::new(x, view.top() + y + space::S2),
                Align2::CENTER_CENTER,
                text,
                role,
                token,
                CELL_W - space::S4,
            );
        }
    }
    painter.rect_filled(
        Rect::from_min_size(view.min, Vec2::new(HEAD, TOP)),
        0.0,
        Token::Base.color(),
    );
    paint_text(
        ui,
        Pos2::new(view.left() + space::S8, view.top() + TOP - LINE / 2.0),
        Align2::LEFT_CENTER,
        "From \u{2193}  To \u{2192}",
        Role::Label,
        Token::Dim,
        HEAD,
    );
    painter.hline(
        view.left()..=view.right(),
        view.top() + TOP - HAIRLINE / 2.0,
        Token::Hairline.hairline(),
    );
    painter.vline(
        view.left() + HEAD - HAIRLINE / 2.0,
        view.top()..=view.bottom(),
        Token::Hairline.hairline(),
    );
}

/// The editor of the picked send: its level (a typed value on the
/// reading), On, Pre, the pan into a stereo bus, and Remove in two steps.
fn editor(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let rect = ui.max_rect();
    card(ui, rect, false);
    let mut inner = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink(space::S12))
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    inner.spacing_mut().item_spacing.y = space::S6;
    let ui = &mut inner;
    let picked = cx.view.patch.routing.picked.and_then(|(from, to)| {
        let send = find_send(show, from, to)?;
        Some((
            from,
            show.strip(from).ok()?.name(),
            show.bus(to).ok()?,
            send,
        ))
    });
    let Some((from, name, bus, send)) = picked else {
        text(ui, "Send", Role::Title, Token::Text);
        note(ui, "Click a send in the grid to edit it.", Token::Dim);
        return;
    };
    let to = bus.id;
    text(
        ui,
        format!("{name} to {}", bus.name),
        Role::Title,
        Token::Text,
    );
    let target = |param| ParamRef::Send { from, to, param };
    let id = Id::new(("routing-send", from, to));
    text(ui, "Level", Role::Label, Token::Dim);
    if let Some(level) = inline_slider(
        ui,
        id.with("level"),
        "Send level",
        send.level_db,
        Scale::FADER,
        0.0,
        cx.online,
    ) {
        cx.set(target(SendParam::Level), ParamValue::Number(level));
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        if toggle(ui, "On", cx.online, send.on, Token::Text, Some(64.0)).clicked() {
            cx.set(target(SendParam::On), ParamValue::Switch(!send.on));
        }
        let pre = send.tap == Tap::PreFader;
        let tap = if pre { Tap::PostFader } else { Tap::PreFader };
        // The tap as a choice of two: Pre | Post.
        if segmented(
            ui,
            ["Pre", "Post"],
            usize::from(!pre),
            cx.online,
            Token::Accent,
            None,
        )
        .is_some()
        {
            cx.set(target(SendParam::Tap), ParamValue::Tap(tap));
        }
    });
    // A stereo bus and an LCR bus take the pan; LCR adds the centre share.
    if matches!(
        bus.format,
        lambda_model::BusFormat::Stereo | lambda_model::BusFormat::Lcr
    ) {
        text(ui, "Pan", Role::Label, Token::Dim);
        if let Some(pan) = inline_slider(
            ui,
            id.with("pan"),
            "Send pan",
            send.pan,
            Scale::PAN,
            0.0,
            cx.online,
        ) {
            cx.set(target(SendParam::Pan), ParamValue::Number(pan));
        }
    }
    crate::screens::surround::send_controls(ui, cx, show, from, &send);
    if two_step(
        ui,
        &mut cx.view.armed,
        Armed::RemoveSend(from, to),
        "Remove",
        "Confirm remove",
        cx.online,
    ) {
        cx.transact(vec![Edit::RemoveSend { from, to }]);
        cx.view.patch.routing.picked = None;
    }
}

/// The outputs of each bus, the cue bus, each direct output and each tie
/// line in use, as chips, read-only, and the way to change them: the Patch
/// matrix.
fn outputs(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    section(ui, "Outputs");
    let sources = super::patch::matrix::output_sources(show);
    if action(ui, "Change in the Patch matrix", true, false)
        .on_hover_text("The outputs change on the Patch matrix")
        .clicked()
    {
        cx.view.patch.mode = PatchMode::Matrix;
    }
    ui.add_space(space::S4);
    // More outputs than fit scroll, with the bar in view; a name and its
    // outputs stay together on one line.
    egui::ScrollArea::vertical()
        .id_salt("routing-outputs-scroll")
        .auto_shrink([false, true])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(space::S6, space::S4);
                for source in sources {
                    let width = format_channels(source_format(show, source));
                    let outs: Vec<String> = (show.patch.outputs.iter())
                        .filter(|patch| patch.source == source)
                        .map(|patch| {
                            io_label(crate::screens::patch::Port::Out, patch.output, width)
                        })
                        .collect();
                    let (words, tone) = if outs.is_empty() {
                        ("No output".to_owned(), ChipTone::Warn)
                    } else {
                        (outs.join(", "), ChipTone::Neutral)
                    };
                    // A pair that does not fit in the rest of the line
                    // starts the next one, whole.
                    let name = source_name(show, source);
                    let pair = crate::theme::widgets::galley(
                        ui,
                        name.as_str(),
                        Role::Body,
                        Token::Text,
                        f32::INFINITY,
                    )
                    .size()
                    .x + space::S6
                        + crate::theme::widgets::chip_width(ui, &words);
                    if pair > ui.available_size_before_wrap().x {
                        ui.end_row();
                    }
                    ui.horizontal(|ui| {
                        text(ui, &name, Role::Body, Token::Text);
                        chip(ui, &words, tone, false);
                    });
                    ui.add_space(space::S8);
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use lambda_model::{
        Channel, ChannelId, ClockSource, GroupRef, InputPatch, IoChannel, SampleRate, ShowId,
    };

    use super::*;
    use crate::edits::new_dca;
    use lambda_model::Width;

    /// A channel patched to In 1 that sends post fader to an aux, which
    /// sends to a main bus on Out 1–2, and a DCA that holds the channel.
    fn routed() -> (Show, StripRef, BusId, BusId) {
        let mut show = Show::new(
            ShowId::generate(),
            "Routing",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let mut kick = Channel::new(ChannelId::generate(), "Kick", Width::Mono);
        let main = Bus::new(
            BusId::generate(),
            BusPreset::Main,
            Width::Stereo,
            lambda_model::BusProfile::In32,
        );
        let mut aux = Bus::new(
            BusId::generate(),
            BusPreset::Aux,
            Width::Mono,
            lambda_model::BusProfile::In32,
        );
        aux.sends.push(BusSend::new(main.id, Tap::PostFader));
        kick.sends.push(BusSend::new(aux.id, Tap::PostFader));
        let strip = StripRef::Channel(kick.id);
        show.patch.inputs.push(InputPatch {
            channel: kick.id,
            side: SourceSide::A,
            input: IoChannel(0),
        });
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Bus(main.id),
            output: IoChannel(0),
            group: None,
        });
        let (main_id, aux_id) = (main.id, aux.id);
        show.channels.push(kick);
        show.buses = vec![main, aux];
        show.apply(&[new_dca(&show)]).expect("the DCA adds");
        show.dcas[0].members.push(strip);
        (show, strip, main_id, aux_id)
    }

    /// The reason is the first stop on the path: with every fault at
    /// once, each fix in path order shows the next reason, and the last
    /// fix lets the sound reach its output.
    #[test]
    fn the_silence_reason_is_the_first_stop_on_the_path() {
        let (mut show, strip, main, aux) = routed();
        let dca = show.dcas[0].id;
        let StripRef::Channel(kick) = strip else {
            unreachable!("a channel")
        };
        let sends = show.channels[0].sends.clone();
        let outputs = show.patch.outputs.clone();
        let inputs = std::mem::take(&mut show.patch.inputs);
        show.channels[0].mute = true;
        show.dcas[0].mute = true;
        show.channels[0].fader_db = f32::NEG_INFINITY;
        show.buses[1].mute = true;
        show.patch.outputs.clear();
        let reason = |show: &Show| sound(show, strip).expect("the strip exists");
        assert_eq!(reason(&show), Sound::NoInput(SourceSide::A));
        show.patch.inputs = inputs;
        assert_eq!(
            reason(&show),
            Sound::Muted(Mutes {
                own: true,
                groups: vec![GroupRef::Dca(dca)],
                solo_in_place: None,
            })
        );
        assert_eq!(reason(&show).text(&show), "Muted, and by DCA 1");
        show.channels[0].mute = false;
        show.dcas[0].mute = false;
        assert_eq!(reason(&show), Sound::FaderOff(None));
        show.channels[0].fader_db = 0.0;
        show.dcas[0].fader_db = f32::NEG_INFINITY;
        assert_eq!(reason(&show), Sound::FaderOff(Some(dca)));
        assert_eq!(reason(&show).text(&show), "Its DCA DCA 1 is at off");
        show.dcas[0].fader_db = 0.0;
        show.channels[0].sends.clear();
        assert_eq!(reason(&show), Sound::NoSend);
        show.channels[0].sends = sends;
        show.channels[0].sends[0].on = false;
        assert_eq!(reason(&show), Sound::SendsOff);
        show.channels[0].sends[0].on = true;
        assert_eq!(reason(&show), Sound::BusMuted(aux));
        show.buses[1].mute = false;
        show.buses[1].fader_db = f32::NEG_INFINITY;
        assert_eq!(reason(&show), Sound::BusOff(aux));
        show.buses[1].fader_db = 0.0;
        assert_eq!(reason(&show), Sound::NoOutput);
        show.patch.outputs = outputs;
        assert!(reason(&show).reaches());
        assert_eq!(reason(&show).text(&show), "Reaches Out 1–2 through Main");
        assert_eq!(
            sound(&show, StripRef::Bus(main)).map(|sound| sound.text(&show)),
            Some("Reaches Out 1–2".to_owned())
        );
        assert_eq!(sound(&show, StripRef::Channel(ChannelId::generate())), None);
        // A pre-fader send goes on past a fader at off.
        show.channels[0].fader_db = f32::NEG_INFINITY;
        show.channels[0].sends[0].tap = Tap::PreFader;
        assert!(reason(&show).reaches(), "{:?}", show.channel(kick));
    }

    /// Finding V5: a muted channel read "Reaches Rec 3 through its direct
    /// output" when it fed the recorder before the mute: the tap hid the
    /// answer about the mix. The answer is the mix path ("Muted"); the
    /// direct outputs that still play are [`taps`]: a pre-insert or
    /// pre-fader one while muted, a post-fader one not.
    #[test]
    fn the_mix_answer_comes_first_and_the_taps_after() {
        let (mut show, strip, _, _) = routed();
        let StripRef::Channel(kick) = strip else {
            unreachable!("a channel")
        };
        show.channels[0].mute = true;
        let direct = |tap| OutputPatch {
            source: OutputSource::Direct { channel: kick, tap },
            output: IoChannel(4),
            group: None,
        };
        show.patch.outputs = vec![direct(lambda_model::DirectTap::PostFader)];
        assert!(matches!(sound(&show, strip), Some(Sound::Muted(_))));
        assert!(taps(&show, strip).is_empty());
        for tap in [
            lambda_model::DirectTap::PreInsert,
            lambda_model::DirectTap::PreFader,
        ] {
            show.patch.outputs = vec![direct(tap)];
            assert!(matches!(sound(&show, strip), Some(Sound::Muted(_))));
            assert_eq!(taps(&show, strip), vec![direct(tap)]);
        }
    }

    /// Solo in place mutes a channel through the model's one answer
    /// ([`Show::mutes`]), so the reason names it and its cue bus, as the
    /// engine mutes it.
    #[test]
    fn a_channel_that_solo_in_place_mutes_says_so() {
        let (mut show, strip, _, _) = routed();
        let mut other = Channel::new(ChannelId::generate(), "Vox", Width::Mono);
        other.solo_b = lambda_model::Solo::Pfl;
        show.channels.push(other);
        show.cue_b.solo_in_place = true;
        let reason = sound(&show, strip).expect("the strip exists");
        assert_eq!(reason.text(&show), "Muted by solo in place on Cue B");
        assert!(show.acting_mute(strip), "the engine mutes it too");
    }

    /// A cell is the bus's own, a loop, empty, or the send with its level
    /// and tap.
    #[test]
    fn a_route_cell_is_own_loop_empty_or_the_send() {
        let (mut show, strip, main, aux) = routed();
        assert_eq!(route_cell(&show, StripRef::Bus(aux), aux), RouteCell::Own);
        assert_eq!(route_cell(&show, StripRef::Bus(main), aux), RouteCell::Loop);
        assert_eq!(route_cell(&show, strip, main), RouteCell::Empty);
        show.channels[0].sends[0].level_db = -6.0;
        show.channels[0].sends[0].on = false;
        let RouteCell::Send(send) = route_cell(&show, strip, aux) else {
            panic!("Kick sends to the aux");
        };
        assert_eq!(send.level_db.to_bits(), (-6.0_f32).to_bits());
        assert_eq!((send.tap, send.on), (Tap::PostFader, false));
    }
}
