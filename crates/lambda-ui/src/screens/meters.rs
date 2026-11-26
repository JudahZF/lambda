//! The Meters screen, and the clip latch that the other screens share.
//!
//! The screen shows every meter at once, in sections: Channels, Buses,
//! Outputs (each I/O output channel that has a patch) and Cue. Each meter
//! is a narrow vertical meter with its number and name under it. A strip's
//! meter reads the tap that the operator picks (input, pre fader or post
//! fader) and has the largest gain reduction of its inserts as a bar
//! beside it. The rows wrap to the window width and scroll; only the
//! meters in view are drawn.
//!
//! A meter latches "Clip" when a peak reaches -0.1 dBFS, until the
//! operator clears it: a click on the latch clears that meter, "Clear
//! clips" clears all ([`Clips`]). The latch shows here, on the mixer
//! columns and on the name bar tiles.
//!
//! When the engine meters the show's metered taps, the Loudness part comes
//! first ([`crate::screens::loudness`]).

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{
    IoChannel, LoudnessTap, OutputSource, Show, Strip, channel_count, format_channels,
};
use lambda_protocol::MeterTap;

use crate::app::{Cx, Screen};
use crate::meters::{Clips, MeterId, Peak};
use crate::mirror::Mirror;
use crate::screens::patch::{io_label, source_format, source_name};
use crate::screens::strip::reduction;
use crate::theme::widgets::{
    action, galley, paint_state, paint_text, reduction_bar, section, tabs, text, vertical_meter,
};
use crate::theme::{DOT, LINE, Role, Token, radius, space};

/// The width of one meter cell.
const CELL: f32 = 48.0;
/// The height of a meter.
const METER: f32 = 160.0;
/// The gap between cells.
const GAP: f32 = space::S6;
/// The width of the gain reduction bar.
const REDUCTION: f32 = 3.0;
/// The word of a latched meter.
const CLIP: &str = "Clip";

/// The state of the Meters screen, and the clip latches of the session.
#[derive(Clone, Debug, PartialEq)]
pub struct MetersView {
    /// The tap that the strip meters read.
    pub tap: MeterTap,
    /// When the operator cleared the latches.
    pub clips: Clips,
    /// The metered tap whose goniometer the Loudness part shows. `None`:
    /// the first.
    pub loudness: Option<LoudnessTap>,
}

impl Default for MetersView {
    fn default() -> Self {
        Self {
            tap: MeterTap::PostFader,
            clips: Clips::default(),
            loudness: None,
        }
    }
}

/// The taps of the tap choice, in signal order, with their labels.
const TAPS: [(MeterTap, &str); 3] = [
    (MeterTap::Input, "Input"),
    (MeterTap::PreFader, "Pre fader"),
    (MeterTap::PostFader, "Post fader"),
];

/// True if the engine sends the cue and output meters.
pub fn cue_and_outputs(mirror: &Mirror) -> bool {
    mirror
        .capabilities()
        .and_then(|capabilities| capabilities.meters)
        .is_some_and(|meters| meters.cue_and_outputs)
}

/// True if `meter` clipped since the operator last cleared it.
pub fn latched(cx: &Cx<'_>, meter: MeterId) -> bool {
    cx.view
        .meters
        .clips
        .latched(meter, cx.mirror.over_at(meter))
}

/// True if any meter of `show` is latched.
pub fn any_latched(cx: &Cx<'_>, show: &Show) -> bool {
    let outputs = (0..cx.mirror.outputs().len())
        .filter_map(|channel| u16::try_from(channel).ok())
        .map(|channel| MeterId::Output(IoChannel(channel)));
    show.strips()
        .map(|strip| MeterId::Strip(strip.strip_ref()))
        .chain(outputs)
        .chain([MeterId::Cue])
        .any(|meter| latched(cx, meter))
}

/// Paints the latch of `meter` while it is latched: a fault dot and
/// `Clip` on the line through `at.y`, placed at `at.x` by `align` (left,
/// centre or right). A click on it clears it. Returns true if it shows.
pub fn clip_latch(
    ui: &Ui,
    cx: &mut Cx<'_>,
    meter: MeterId,
    id: Id,
    at: Pos2,
    align: Align2,
) -> bool {
    if !latched(cx, meter) {
        return false;
    }
    let width = DOT
        + space::S6
        + galley(ui, CLIP, Role::Body, Token::Fault, f32::INFINITY)
            .size()
            .x;
    let left = at.x - align.x().to_factor() * width;
    let rect = paint_state(ui, left, at.y, Token::Fault, CLIP, Token::Fault, width);
    let area = crate::theme::Density::of(ui.ctx()).hit(rect.expand(space::S2));
    let response = ui.interact(area, id, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, CLIP));
    let response = response.on_hover_text("A peak reached full scale. Click to clear.");
    if response.clicked() {
        cx.view.meters.clips.clear(meter, cx.now);
    }
    true
}

/// Draws the Meters screen.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>) {
    let Some(show) = cx.mirror.show() else {
        text(ui, "No show yet.", Role::Body, Token::Dim);
        return;
    };
    // The bar shows always: more sections wait under the window's foot.
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .show(ui, |ui| {
            ui.add_space(space::S8);
            ui.horizontal(|ui| {
                ui.add_space(space::S16);
                let selected = TAPS
                    .iter()
                    .position(|(tap, _)| *tap == cx.view.meters.tap)
                    .unwrap_or(2);
                if let Some(index) = tabs(ui, &TAPS.map(|(_, label)| label), selected) {
                    cx.view.meters.tap = TAPS[index].0;
                }
                ui.add_space(space::S12);
                if action(ui, "Clear clips", any_latched(cx, show), false).clicked() {
                    cx.view.meters.clips.clear_all(cx.now);
                }
            });
            ui.horizontal_top(|ui| {
                ui.add_space(space::S16);
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width() - space::S16);
                    crate::screens::loudness::part(ui, cx, show, cx.view.meters.tap);
                    sections(ui, cx, show);
                });
            });
            ui.add_space(space::S24);
        });
}

/// The sections of the screen, or one line when there is nothing to
/// meter.
fn sections(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    if show.channels.is_empty() && show.buses.is_empty() {
        ui.add_space(space::S16);
        text(
            ui,
            "Nothing to meter: the show has no channels and no buses.",
            Role::Body,
            Token::Dim,
        );
        return;
    }
    if !show.channels.is_empty() {
        section(ui, "Channels");
        for ((number, channel), rect) in (1..)
            .zip(&show.channels)
            .zip(cells(ui, show.channels.len()))
        {
            if ui.is_rect_visible(rect) {
                strip_cell(ui, cx, show, channel, &format!("{number:02}"), rect);
            }
        }
    }
    if !show.buses.is_empty() {
        section(ui, "Buses");
        let (mut mains, mut others) = (0, 0);
        for (bus, rect) in show.buses.iter().zip(cells(ui, show.buses.len())) {
            // The numbers of the mixer: `M1` for main buses, `B1` for the others.
            let (prefix, number) = if bus.preset == lambda_model::BusPreset::Main {
                mains += 1;
                ("M", mains)
            } else {
                others += 1;
                ("B", others)
            };
            if ui.is_rect_visible(rect) {
                strip_cell(ui, cx, show, bus, &format!("{prefix}{number}"), rect);
            }
        }
    }
    if !cue_and_outputs(cx.mirror) {
        return;
    }
    let mut outputs: Vec<(IoChannel, OutputSource)> = show
        .patch
        .outputs
        .iter()
        .flat_map(|patch| {
            let first = patch.output.0;
            (first..first.saturating_add(format_channels(source_format(show, patch.source))))
                .map(move |channel| (IoChannel(channel), patch.source))
        })
        .collect();
    outputs.sort_unstable_by_key(|(channel, _)| *channel);
    outputs.dedup_by_key(|(channel, _)| *channel);
    if !outputs.is_empty() {
        section(ui, "Outputs");
        for ((channel, source), rect) in outputs.iter().zip(cells(ui, outputs.len())) {
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let peak = cx
                .mirror
                .outputs()
                .get(usize::from(channel.0))
                .and_then(|levels| levels.peaks.first())
                .copied()
                .unwrap_or_default();
            let parts = Parts {
                meter: MeterId::Output(*channel),
                label: &io_label(crate::screens::patch::Port::Out, *channel, 1),
                name: &source_name(show, *source),
                peaks: &[peak],
                reduction: None,
            };
            cell(ui, cx, rect, &parts);
        }
    }
    section(ui, "Cue");
    let silent = [Peak::default(); 2];
    let cue = cx.mirror.cue();
    let peaks = if cue.peaks.is_empty() {
        &silent[..]
    } else {
        &cue.peaks[..]
    };
    let parts = Parts {
        meter: MeterId::Cue,
        label: "Q",
        name: "Cue",
        peaks,
        reduction: None,
    };
    if let Some(rect) = cells(ui, 1).next() {
        cell(ui, cx, rect, &parts);
    }
}

/// Lays out `count` cells in rows that wrap to the width. Returns the
/// rectangle of each, in order.
fn cells(ui: &mut Ui, count: usize) -> impl Iterator<Item = Rect> + use<> {
    // A wider card above (the loudness on a phone) widens the layout; the
    // cells wrap at the screen's edge all the same.
    let edge = ui.clip_rect().right() - space::S16;
    let width = ui.available_width().min(edge - ui.cursor().left());
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a window holds a few dozen cells per row"
    )]
    let per_row = (((width - SCALE + GAP) / (CELL + GAP)).floor() as usize).max(1);
    let rows = count.div_ceil(per_row);
    let height = cell_height();
    #[allow(clippy::cast_precision_loss, reason = "a few hundred cells")]
    let total = rows as f32 * (height + GAP);
    let (full, _) = ui.allocate_exact_size(Vec2::new(width, total), Sense::hover());
    // A dBFS scale at the left of each row of meters.
    for row in 0..rows {
        #[allow(clippy::cast_precision_loss, reason = "a few rows")]
        let top = full.top() + row as f32 * (height + GAP) + LINE + space::S4;
        row_scale(
            ui,
            Rect::from_min_size(Pos2::new(full.left(), top), Vec2::new(SCALE, METER)),
        );
    }
    let area = Rect::from_min_max(Pos2::new(full.left() + SCALE, full.top()), full.max);
    (0..count).map(move |index| {
        #[allow(clippy::cast_precision_loss, reason = "a few hundred cells")]
        let (row, column) = ((index / per_row) as f32, (index % per_row) as f32);
        Rect::from_min_size(
            Pos2::new(
                area.left() + column * (CELL + GAP),
                area.top() + row * (height + GAP),
            ),
            Vec2::new(CELL, height),
        )
    })
}

/// The width of the dBFS scale at the left of a row of meters.
const SCALE: f32 = 24.0;

/// The dBFS marks of a row of meters, right-aligned in `rect`, which is as
/// high as a meter.
fn row_scale(ui: &Ui, rect: Rect) {
    for (db, label) in [
        (0.0, "0"),
        (-6.0, "-6"),
        (-12.0, "-12"),
        (-20.0, "-20"),
        (-40.0, "-40"),
    ] {
        let y = rect.bottom() - crate::meters::fraction(db) * rect.height();
        paint_text(
            ui,
            Pos2::new(rect.right() - space::S6, y),
            Align2::RIGHT_CENTER,
            label,
            Role::MonoSmall,
            Token::Dim,
            f32::INFINITY,
        );
    }
}

/// The height of a cell: the latch line, the meter, the number and the
/// name.
const fn cell_height() -> f32 {
    LINE + space::S4 + METER + space::S4 + LINE * 2.0
}

/// What one cell shows.
struct Parts<'a> {
    meter: MeterId,
    label: &'a str,
    name: &'a str,
    peaks: &'a [Peak],
    /// The gain reduction bar, in positive dB: `Some` for a strip.
    reduction: Option<f32>,
}

/// The cell of a strip: the chosen tap, the largest gain reduction of its
/// inserts. A click selects the strip; a double-click opens it.
fn strip_cell(ui: &Ui, cx: &mut Cx<'_>, show: &Show, strip: &dyn Strip, label: &str, rect: Rect) {
    let strip_ref = strip.strip_ref();
    let response = ui.interact(rect, Id::new(("meters-strip", strip_ref)), Sense::click());
    let selected = cx.view.selected == Some(strip_ref);
    if selected || response.hovered() {
        ui.painter().rect_filled(
            rect.expand(space::S2),
            radius::TILE,
            Token::HoverFill.color(),
        );
    }
    if selected {
        ui.painter().rect_stroke(
            rect.expand(space::S2),
            radius::TILE,
            Token::Accent.hairline(),
            egui::StrokeKind::Inside,
        );
    }
    let silent = [Peak::default(); 2];
    let levels = cx.mirror.levels(strip_ref);
    let peaks = levels
        .map(|levels| match cx.view.meters.tap {
            MeterTap::Input => &levels.input[..],
            MeterTap::PreFader => &levels.pre_fader[..],
            MeterTap::PostFader => &levels.post_fader[..],
        })
        .filter(|peaks| !peaks.is_empty())
        .unwrap_or(&silent[..usize::from(channel_count(strip.width()))]);
    let reduction = strip
        .inserts()
        .iter()
        .flatten()
        .filter_map(|fx| show.fx(*fx).ok())
        .filter_map(|instance| reduction(cx, instance))
        .fold(0.0, f32::max);
    let parts = Parts {
        meter: MeterId::Strip(strip_ref),
        label,
        name: strip.name(),
        peaks,
        reduction: Some(reduction),
    };
    cell(ui, cx, rect, &parts);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Button,
            true,
            selected,
            format!("{label} {}", strip.name()),
        )
    });
    if response.clicked() {
        cx.view.select(strip_ref);
    }
    if response.double_clicked() {
        cx.view.select(strip_ref);
        cx.view.screen = Screen::Strip;
    }
}

/// One cell in `rect`: the latch line, the meter (and the reduction bar),
/// the number and the name.
fn cell(ui: &Ui, cx: &mut Cx<'_>, rect: Rect, parts: &Parts<'_>) {
    let id = Id::new(("meters-clip", parts.meter));
    clip_latch(
        ui,
        cx,
        parts.meter,
        id,
        Pos2::new(rect.center().x, rect.top() + LINE / 2.0),
        Align2::CENTER_CENTER,
    );
    let meter_width = if parts.peaks.len() > 1 { 18.0 } else { 8.0 };
    let top = rect.top() + LINE + space::S4;
    let meter = Rect::from_min_size(
        Pos2::new(rect.center().x - meter_width / 2.0, top),
        Vec2::new(meter_width, METER),
    );
    vertical_meter(ui, meter, parts.peaks, cx.now, cx.online);
    if let Some(db) = parts.reduction {
        let bar = Rect::from_min_size(
            Pos2::new(meter.right() + space::S4, top),
            Vec2::new(REDUCTION, METER),
        );
        reduction_bar(ui, bar, db);
    }
    let y = meter.bottom() + space::S4 + LINE / 2.0;
    paint_text(
        ui,
        Pos2::new(rect.center().x, y),
        Align2::CENTER_CENTER,
        parts.label,
        Role::MonoSmall,
        Token::Dim,
        rect.width(),
    );
    paint_text(
        ui,
        Pos2::new(rect.center().x, y + LINE),
        Align2::CENTER_CENTER,
        parts.name,
        Role::Label,
        Token::Text,
        rect.width(),
    );
}
