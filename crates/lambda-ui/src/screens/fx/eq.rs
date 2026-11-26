//! The EQ view, for the EQ family: the whole response over each band's own
//! response, a handle for each band, and the analyser behind them.
//!
//! A band is the parameter group with the band's index (`Band 2`, or the
//! console EQ's `Low`); a kind with one band has its parameters in the
//! whole kind. In a band, the frequency is its continuous Hz parameter or
//! its choice of frequencies (labels in Hz), the gain its `gain_db`
//! parameter (or its only dB parameter), the Q its `q` parameter, and
//! in/out its `enabled` parameter.
//!
//! The graph takes the room that the controls leave, with the meters
//! beside it. A band's node drags: across is the frequency, up and down
//! the gain (a band with no gain, such as a high-pass, moves across only).
//! The wheel over a node, an Alt drag up and down, or two fingers on the
//! graph set the Q. Shift drags finely; a double click resets the band
//! (frequency, gain and Q), and Ctrl or Cmd and a click resets the
//! frequency and the gain. A click selects the band: its controls (the
//! band choice, shape, frequency, gain, Q, on, and a dynamic EQ's dynamics)
//! are one strip under the graph, and the other bands show on the graph
//! only.

use std::sync::Arc;

use egui::{Align2, Id, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use lambda_dsp::{ParamGroup, Response};
use lambda_model::{FxId, FxInstance, FxKind, ParamDesc, ParamId, ParamKind, SampleRate, Unit};
use lambda_protocol::{FxSide, SpectrumTap, spectrum_band_hz};

use super::{
    Controls, Group, ROW_GAP, STACK, beside_meters, curve_key, drag_by, drag_set_all, find, flow,
    flow_height, groups, in_group, keep_graph, meter_column, meter_width, modifiers, part_group,
    rate, reset, select_part, selected_part, value_of, values,
};
use crate::app::Cx;
use crate::theme::graph::{Axis, FREQ_MARKS, Graph, HANDLE, HandleLook, paint_handle};
use crate::theme::widgets::paint_text;
use crate::theme::{Role, Token, space};

/// The number of points of a cached curve, evenly spaced on the frequency
/// axis.
pub const POINTS: usize = 161;
/// The gain axis of the graph, in dB.
const GAIN: Axis = Axis::linear(-24.0, 24.0);
/// The grid lines of the gain axis.
const GAIN_MARKS: [(f32, &str); 7] = [
    (-18.0, "-18"),
    (-12.0, "-12"),
    (-6.0, "-6"),
    (0.0, "0"),
    (6.0, "+6"),
    (12.0, "+12"),
    (18.0, "+18"),
];
/// The lowest graph: under it the controls would not show.
const LEAST: f32 = 100.0;
/// The level axis of the analyser, in dB: a full-scale sine reads 0.
pub(super) const ANALYSER: Axis = Axis::linear(-90.0, 0.0);
/// The half width of an analyser band, as a frequency ratio.
const ANALYSER_HALF_BAND: f32 = 1.059_253_7;

/// The place of point `index` of a cached curve on the frequency axis.
#[allow(clippy::cast_precision_loss, reason = "a few hundred points")]
pub fn point_place(index: usize) -> f32 {
    index as f32 / (POINTS - 1) as f32
}

/// The frequency of point `index` of a cached curve, in Hz.
pub fn point_hz(index: usize) -> f32 {
    Axis::FREQ.value(point_place(index))
}

/// The curves of one EQ instance at one set of values. A view computes
/// them when a value changes, not in every frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Curves {
    key: u64,
    /// The whole response at each point, in dB.
    pub whole: Vec<f32>,
    /// The response of each band alone at each point, in dB.
    pub bands: Vec<Vec<f32>>,
    /// The frequency of each band as the kernel uses it, in Hz.
    pub band_hz: Vec<f32>,
    /// A dynamic EQ's response with every band at its full dynamic range.
    pub full_range: Option<Vec<f32>>,
}

fn curves_id(fx: FxId) -> Id {
    Id::new(("fx-eq-curves", fx))
}

/// The curves that the view of `fx` drew last.
pub fn drawn_curves(ctx: &egui::Context, fx: FxId) -> Option<Arc<Curves>> {
    ctx.data(|data| data.get_temp(curves_id(fx)))
}

/// The curves of `kind` at `values`: the cached ones while the values
/// stay, else new ones. `None` for a kind without a response.
pub(super) fn cached(
    ui: &Ui,
    fx: FxId,
    kind: FxKind,
    values: &[(ParamId, f32)],
    rate: SampleRate,
) -> Option<Arc<Curves>> {
    let key = curve_key(kind, rate, values.iter().copied());
    if let Some(curves) = ui
        .data(|data| data.get_temp::<Arc<Curves>>(curves_id(fx)))
        .filter(|curves| curves.key == key)
    {
        return Some(curves);
    }
    let response = Response::new(kind, values.iter().copied(), rate)?;
    let sample = |response: &Response| (0..POINTS).map(|i| response.db(point_hz(i))).collect();
    let curves = Arc::new(Curves {
        key,
        whole: sample(&response),
        bands: (0..response.band_count())
            .map(|band| {
                (0..POINTS)
                    .map(|i| response.band_db(band, point_hz(i)).unwrap_or(0.0))
                    .collect()
            })
            .collect(),
        band_hz: (0..response.band_count())
            .filter_map(|band| response.band_hz(band))
            .collect(),
        full_range: Response::full_range(kind, values.iter().copied(), rate)
            .map(|full| sample(&full)),
    });
    ui.data_mut(|data| data.insert_temp(curves_id(fx), Arc::clone(&curves)));
    Some(curves)
}

/// The parameters of one band, found by its group and their keys.
#[derive(Clone, Copy, Debug)]
pub(super) struct Band {
    pub(super) group: Option<ParamGroup>,
    freq: Option<&'static ParamDesc>,
    pub(super) gain: Option<&'static ParamDesc>,
    q: Option<&'static ParamDesc>,
    enabled: Option<&'static ParamDesc>,
    /// The detail meter of the band's gain change.
    change: Option<u16>,
}

impl Band {
    /// Band `band` (from 0) of `kind`, which has `count` bands.
    pub(super) fn of(kind: FxKind, band: usize, count: usize) -> Self {
        let group = part_group(kind, band, count);
        let continuous = |desc: &&ParamDesc| desc.kind == ParamKind::Continuous;
        let freq = in_group(kind, group).find(|desc| {
            (desc.unit == Unit::Hz && continuous(desc)) || frequency_choices(desc).is_some()
        });
        let gain = find(kind, group, "gain_db").or_else(|| {
            let mut levels =
                in_group(kind, group).filter(|desc| desc.unit == Unit::Db && continuous(desc));
            levels.next().filter(|_| levels.next().is_none())
        });
        let q = in_group(kind, group)
            .filter(continuous)
            .find(|desc| desc.key == "q" || desc.key.ends_with("_q"));
        let change = kind
            .meters()
            .iter()
            .find(|meter| {
                group.is_some() && meter.group == group && meter.key.ends_with("change_db")
            })
            .map(|meter| meter.id.0);
        Self {
            group,
            freq,
            gain,
            q,
            enabled: find(kind, group, "enabled"),
            change,
        }
    }

    /// True if the band is out: switched off, or its frequency is "Off".
    fn out(&self, values: &[(ParamId, f32)]) -> bool {
        let off = self
            .enabled
            .is_some_and(|enabled| value_of(values, enabled) < 0.5);
        let no_frequency = self.freq.is_some_and(|freq| {
            let ParamKind::Choice(labels) = freq.kind else {
                return false;
            };
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a choice index"
            )]
            let index = value_of(values, freq).round().max(0.0) as usize;
            labels.get(index) == Some(&"Off")
        });
        off || no_frequency
    }
}

/// The labels of a choice of frequencies: a choice whose labels, but
/// "Off", are in Hz or kHz.
fn frequency_choices(desc: &ParamDesc) -> Option<&'static [&'static str]> {
    let ParamKind::Choice(labels) = desc.kind else {
        return None;
    };
    labels
        .iter()
        .filter(|label| **label != "Off")
        .all(|label| label.ends_with("Hz"))
        .then_some(labels)
}

/// The EQ view of a running instance: the graph and the meters, then the
/// selected band's strip.
pub(super) fn view(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) {
    let rate = rate(cx);
    let values = values(ui, fx);
    let controls = Controls::new(ui, fx, &values, editable);
    let Some(curves) = cached(ui, fx.id, fx.kind, &values, rate) else {
        let groups = groups(fx.kind.params().iter(), None);
        beside_meters(ui, cx, &controls, &groups, &[]);
        return;
    };
    let count = curves.band_hz.len();
    let bands: Vec<Band> = (0..count)
        .map(|band| Band::of(fx.kind, band, count))
        .collect();
    let selected = selected_part(ui, fx.id, count);
    let strip = band_strip(fx.kind, &bands, selected);
    let width = ui.available_width();
    let meters = meter_width(ui, fx);
    let look = (&curves, bands.as_slice(), values.as_slice(), rate);
    // A phone: the graph across, the band strip, then the meters.
    if width < STACK {
        let height = (width * 0.6).clamp(LEAST, 240.0);
        let selected = graph_part(ui, cx, fx, look, selected, editable, height);
        ui.add_space(ROW_GAP);
        let strip = band_strip(fx.kind, &bands, selected);
        flow(ui, cx, &controls, &strip);
        ui.add_space(ROW_GAP);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, 150.0), Sense::hover());
        meter_column(ui, cx, &controls, rect);
        return;
    }
    let graph_width = width - meters - space::S16;
    let room = ui.available_height() - flow_height(ui, &controls, &strip, width) - ROW_GAP;
    // A tablet's card is short: the graph gives way to the band's strip.
    let least = match crate::theme::Density::of(ui.ctx()) {
        crate::theme::Density::Mouse => LEAST,
        crate::theme::Density::Touch => 90.0,
    };
    let height = room.clamp(least, (graph_width * 0.45).clamp(least, 480.0));
    let selected = ui
        .horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let selected = ui
                .vertical(|ui| {
                    ui.set_width(graph_width);
                    graph_part(ui, cx, fx, look, selected, editable, height)
                })
                .inner;
            ui.add_space(space::S16);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, height), Sense::hover());
            meter_column(ui, cx, &controls, rect);
            selected
        })
        .inner;
    ui.add_space(ROW_GAP);
    let strip = band_strip(fx.kind, &bands, selected);
    flow(ui, cx, &controls, &strip);
}

/// The strip of controls under the graph: the selected band's controls,
/// then those of every band; a kind with one band has all its controls.
fn band_strip(kind: FxKind, bands: &[Band], selected: usize) -> Vec<Group> {
    if bands.len() < 2 {
        return groups(kind.params().iter(), None);
    }
    let group = bands[selected].group;
    let mut strip = groups(in_group(kind, group), group);
    // A dynamic EQ's band: its dynamics (from the threshold on) are a
    // group of their own beside the band's filter.
    let split = strip.iter().enumerate().find_map(|(index, group)| {
        let at = group
            .cells
            .iter()
            .position(|cell| cell.key.ends_with("threshold_db"))?;
        (at > 0).then_some((index, at))
    });
    if let Some((index, at)) = split {
        let dynamics = strip[index].cells.split_off(at);
        strip.insert(
            index + 1,
            Group {
                title: None,
                cells: dynamics,
            },
        );
    }
    strip.extend(groups(in_group(kind, None), None));
    strip
}

/// The graph, `height` high, with its curves and handles. Returns the
/// selected band.
#[allow(clippy::type_complexity, reason = "the cached curves and their inputs")]
fn graph_part(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    fx: &FxInstance,
    (curves, bands, values, rate): (&Arc<Curves>, &[Band], &[(ParamId, f32)], SampleRate),
    mut selected: usize,
    editable: bool,
    height: f32,
) -> usize {
    let count = bands.len();
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let graph = Graph {
        rect,
        x: Axis::FREQ,
        y: GAIN,
    };
    keep_graph(ui, fx.id, 0, graph);
    graph.paint_frame(ui, &FREQ_MARKS, &GAIN_MARKS, Some(0.0));
    analyser(ui, cx, fx, &graph);
    let curve = |points: &[f32]| {
        points
            .iter()
            .enumerate()
            .map(|(index, db)| (point_place(index), GAIN.fraction(*db)))
            .collect::<Vec<_>>()
    };
    for (band, points) in curves.bands.iter().enumerate() {
        let token = if band == selected && count > 1 {
            Token::Accent
        } else {
            Token::Faint
        };
        graph.paint_curve(
            ui,
            curve(points).into_iter(),
            Stroke::new(1.0, token.color()),
        );
    }
    if let Some(full) = &curves.full_range {
        graph.paint_curve(ui, curve(full).into_iter(), Token::Dim.hairline());
    }
    let live = live_response(cx, fx, bands, values, rate);
    ui.data_mut(|data| data.insert_temp(live_id(fx.id), live.clone()));
    if let Some(live) = live {
        let points: Vec<Pos2> = (live.iter().enumerate())
            .map(|(index, db)| graph.at(point_place(index), GAIN.fraction(*db)))
            .collect();
        ui.painter()
            .with_clip_rect(graph.rect)
            .add(egui::Shape::dashed_line(
                &points,
                Stroke::new(1.5, Token::Warn.color()),
                4.0,
                3.0,
            ));
        paint_text(
            ui,
            graph.rect.left_top() + Vec2::new(space::S24 + space::S6, space::S4),
            Align2::LEFT_TOP,
            "Live: the dynamic bands now (dashed)",
            Role::Label,
            Token::Dim,
            graph.rect.width() / 2.0,
        );
    }
    let main = if fx.bypass { Token::Dim } else { Token::Text };
    graph.paint_curve(
        ui,
        curve(&curves.whole).into_iter(),
        Stroke::new(2.0, main.color()),
    );
    for (index, band) in bands.iter().enumerate() {
        let handle = BandHandle {
            fx,
            graph: &graph,
            curves,
            values,
            index,
            band,
            selected: index == selected && count > 1,
            editable,
            rate,
        };
        if handle.show(ui, cx) {
            selected = index;
            select_part(ui, fx.id, index);
        }
    }
    selected
}

/// The live whole response of a dynamic EQ: each band's gain plus the gain
/// change that the engine meters for it now. `None` when no band changes
/// (by 0.05 dB or more) or the kind has no such meters.
fn live_response(
    cx: &Cx<'_>,
    fx: &FxInstance,
    bands: &[Band],
    values: &[(ParamId, f32)],
    rate: SampleRate,
) -> Option<Vec<f32>> {
    let levels = cx.mirror.fx_levels(fx.id)?;
    let mut live = values.to_vec();
    let mut moved = false;
    for band in bands {
        let (Some(id), Some(gain)) = (band.change, band.gain) else {
            continue;
        };
        let Some(change) = levels
            .value(id, cx.now)
            .filter(|change| change.abs() >= 0.05)
        else {
            continue;
        };
        if let Some((_, value)) = live.iter_mut().find(|(param, _)| *param == gain.id) {
            *value += change;
            moved = true;
        }
    }
    if !moved {
        return None;
    }
    let response = Response::new(fx.kind, live.iter().copied(), rate)?;
    Some(
        (0..POINTS)
            .map(|index| response.db(point_hz(index)))
            .collect(),
    )
}

fn live_id(fx: FxId) -> Id {
    Id::new(("fx-live-drawn", fx))
}

/// The live response that the view of `fx` drew last, in dB at each curve
/// point; `None` while no dynamic band moves.
pub fn drawn_live(ctx: &egui::Context, fx: FxId) -> Option<Vec<f32>> {
    ctx.data(|data| data.get_temp(live_id(fx))).flatten()
}

/// The levels of the analyser that the view of `fx` drew last: into the
/// insert and out of it, one per band, in dB (empty while the engine
/// sends none).
pub fn drawn_spectrum(ctx: &egui::Context, fx: FxId) -> (Vec<f32>, Vec<f32>) {
    ctx.data(|data| data.get_temp(Id::new(("fx-spectrum-drawn", fx))))
        .unwrap_or_default()
}

/// The analyser behind a frequency graph, while it is on: the spectrum
/// into the insert as a dim area, the spectrum out of it as a line, and
/// each band's held peak (1.5 s, then falling) as a tick, with a legend in
/// words. Each reading falls at 20 dB a second. A refused tap shows as a
/// quiet word.
pub(super) fn analyser(ui: &Ui, cx: &Cx<'_>, fx: &FxInstance, graph: &Graph) {
    if !super::analyser_on(ui, fx) {
        return;
    }
    let tap = |side| cx.mirror.spectrum(SpectrumTap::Fx(fx.id, side));
    let (before, after) = (tap(FxSide::Input), tap(FxSide::Output));
    if [before, after]
        .into_iter()
        .flatten()
        .any(|spectrum| spectrum.refused.is_some())
    {
        paint_text(
            ui,
            graph.rect.right_top() + Vec2::new(-space::S6, space::S4),
            Align2::RIGHT_TOP,
            "Analyser busy",
            Role::Label,
            Token::Dim,
            graph.rect.width(),
        );
        return;
    }
    let levels = |spectrum: Option<&crate::mirror::SpectrumLevels>| -> Vec<f32> {
        spectrum.map_or_else(Vec::new, |spectrum| {
            spectrum
                .bands
                .iter()
                .map(|peak| peak.level(cx.now))
                .collect()
        })
    };
    let (into, out) = (levels(before), levels(after));
    ui.data_mut(|data| {
        data.insert_temp(
            Id::new(("fx-spectrum-drawn", fx.id)),
            (into.clone(), out.clone()),
        );
    });
    if into.is_empty() && out.is_empty() {
        return;
    }
    let place = |band: usize| {
        let centre = spectrum_band_hz(u8::try_from(band).unwrap_or(u8::MAX));
        (
            graph.x.fraction(centre / ANALYSER_HALF_BAND),
            graph.x.fraction(centre * ANALYSER_HALF_BAND),
            graph.x.fraction(centre),
        )
    };
    let shade = Token::SegmentOff.color().gamma_multiply(0.6);
    let painter = ui.painter().with_clip_rect(graph.rect);
    for (band, db) in into.iter().enumerate() {
        let (left, right, _) = place(band);
        let top = ANALYSER.fraction(*db).clamp(0.0, 1.0);
        painter.rect_filled(
            egui::Rect::from_min_max(graph.at(left, top), graph.at(right, 0.0)),
            0.0,
            shade,
        );
    }
    let line = out.iter().enumerate().map(|(band, db)| {
        let (_, _, centre) = place(band);
        (centre, ANALYSER.fraction(db.max(ANALYSER.min)).max(0.0))
    });
    graph.paint_curve(ui, line, Stroke::new(1.0, Token::Dim.color()));
    if let Some(after) = after {
        for (band, peak) in after.bands.iter().enumerate() {
            let held = peak.held(cx.now);
            if held <= ANALYSER.min {
                continue;
            }
            let (left, right, _) = place(band);
            let y = graph.at(0.0, ANALYSER.fraction(held)).y;
            let (left, right) = (graph.at(left, 0.0).x, graph.at(right, 0.0).x);
            painter.hline(left..=right, y, Stroke::new(1.0, Token::Faint.color()));
        }
    }
    paint_text(
        ui,
        graph.rect.right_top() + Vec2::new(-space::S6, space::S4),
        Align2::RIGHT_TOP,
        "Spectrum: in shaded · out line · held peaks ticks",
        Role::Label,
        Token::Dim,
        graph.rect.width() / 2.0,
    );
}

/// The level of `points` (a cached curve) at `hz`, between points.
fn level_at(points: &[f32], hz: f32) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "a few hundred points")]
    let place = Axis::FREQ.fraction(hz).clamp(0.0, 1.0) * (POINTS - 1) as f32;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a point index"
    )]
    let index = (place.floor() as usize).min(POINTS - 2);
    let (low, high) = (points[index], points[index + 1]);
    #[allow(clippy::cast_precision_loss, reason = "a few hundred points")]
    let weight = place - index as f32;
    low + (high - low) * weight
}

/// One band's handle on the graph, and what it drags.
struct BandHandle<'a> {
    fx: &'a FxInstance,
    graph: &'a Graph,
    curves: &'a Curves,
    values: &'a [(ParamId, f32)],
    index: usize,
    band: &'a Band,
    selected: bool,
    editable: bool,
    rate: SampleRate,
}

impl BandHandle<'_> {
    /// Draws the handle and acts on its drag. Returns true when the
    /// operator selects the band.
    fn show(&self, ui: &Ui, cx: &mut Cx<'_>) -> bool {
        let Self {
            fx,
            graph,
            band,
            values,
            ..
        } = self;
        let hz = self.curves.band_hz[self.index];
        let db = band.gain.map_or_else(
            || level_at(&self.curves.bands[self.index], hz),
            |gain| value_of(values, gain),
        );
        let center = graph.point(hz, db);
        let center = Pos2::new(
            center.x.clamp(graph.rect.left(), graph.rect.right()),
            center.y.clamp(graph.rect.top(), graph.rect.bottom()),
        );
        if let Some(change) = band
            .change
            .and_then(|id| cx.mirror.fx_levels(fx.id)?.value(id, cx.now))
            .filter(|change| change.abs() >= 0.05)
        {
            let to = graph.point(hz, db + change);
            ui.painter().with_clip_rect(graph.rect).line_segment(
                [center, Pos2::new(center.x, to.y)],
                Stroke::new(3.0, Token::Warn.color()),
            );
        }
        let sense = if self.editable {
            Sense::click_and_drag()
        } else {
            Sense::click()
        };
        let response = ui.interact(
            Rect::from_center_size(center, Vec2::splat(HANDLE * 2.0 + 4.0)),
            Id::new(("fx-eq-handle", fx.id, self.index)),
            sense,
        );
        if response.drag_started() {
            ui.data_mut(|data| data.remove::<f32>(self.choice_id()));
        }
        let look = if self.selected {
            HandleLook::Selected
        } else if band.out(values) || !self.editable {
            HandleLook::Out
        } else {
            HandleLook::On
        };
        let label = (self.index + 1).to_string();
        paint_handle(ui, center, &label, look, response.hovered());
        if !self.editable {
            return response.clicked();
        }
        // Two fingers on the graph set the selected band's Q, and the band
        // does not move meanwhile: fingers apart widen it (a lower Q).
        let pinch = ui
            .input(egui::InputState::multi_touch)
            .filter(|touch| touch.num_touches >= 2 && graph.rect.contains(touch.start_pos));
        if let Some(pinch) = pinch {
            if let Some(q) = band
                .q
                .filter(|_| self.selected && (pinch.zoom_delta - 1.0).abs() > f32::EPSILON)
            {
                drag_by(ui, cx, fx.id, values, q, -pinch.zoom_delta.ln() / 2.0);
            }
            return response.clicked();
        }
        let (command, fine, alt) = modifiers(ui);
        if response.double_clicked() {
            let params: Vec<&ParamDesc> = [band.freq, band.gain, band.q]
                .into_iter()
                .flatten()
                .collect();
            reset(cx, fx.id, &params);
        } else if command && response.clicked() {
            let params: Vec<&ParamDesc> = [band.freq, band.gain].into_iter().flatten().collect();
            reset(cx, fx.id, &params);
        } else if response.dragged() {
            let (across, up) = graph.travel(response.drag_delta() * fine);
            match (alt, band.q) {
                (true, Some(q)) => drag_by(ui, cx, fx.id, values, q, up),
                (true, None) => {}
                (false, _) => {
                    // The frequency and the gain go in one request.
                    let mut moves = Vec::new();
                    moves.extend(self.drag_frequency(ui, hz, across));
                    if let Some(gain) = band.gain {
                        let place = graph.y.fraction(value_of(values, gain)) + up;
                        moves.push((gain, graph.y.value(place)));
                    }
                    drag_set_all(ui, cx, fx.id, &moves);
                }
            }
        }
        let scroll = ui.input(|input| input.smooth_scroll_delta.y);
        if let Some(q) = band.q.filter(|_| response.hovered() && scroll != 0.0) {
            // The wheel sets the Q here; the popout must not scroll.
            ui.input_mut(|input| input.smooth_scroll_delta.y = 0.0);
            drag_by(ui, cx, fx.id, values, q, scroll / 400.0);
        }
        response.clicked() || response.drag_started()
    }

    /// The band's frequency moved by `across` of the graph width, when it
    /// moves. A choice of frequencies takes the choice nearest to where the
    /// drag is.
    fn drag_frequency(&self, ui: &Ui, hz: f32, across: f32) -> Option<(&'static ParamDesc, f32)> {
        let freq = self.band.freq?;
        let (fx, graph, values) = (self.fx, self.graph, self.values);
        let Some(labels) = frequency_choices(freq) else {
            let place = graph.x.fraction(value_of(values, freq)) + across;
            return Some((freq, graph.x.value(place)));
        };
        // The drag keeps its own place, as the choices are steps apart.
        let id = self.choice_id();
        let place = ui
            .data(|data| data.get_temp::<f32>(id))
            .unwrap_or_else(|| graph.x.fraction(hz))
            + across;
        ui.data_mut(|data| data.insert_temp(id, place));
        let target = graph.x.value(place);
        let nearest = (0u8..)
            .zip(labels)
            .filter(|(_, label)| **label != "Off")
            .filter_map(|(index, _)| {
                let choice = f32::from(index);
                let tried = values
                    .iter()
                    .map(|&(id, value)| (id, if id == freq.id { choice } else { value }));
                let hz = Response::new(fx.kind, tried, self.rate)?.band_hz(self.index)?;
                Some((choice, (hz / target).ln().abs()))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        nearest
            .filter(|(choice, _)| (choice - value_of(values, freq)).abs() >= 0.5)
            .map(|(choice, _)| (freq, choice))
    }

    /// Where a drag of a choice of frequencies keeps its place.
    fn choice_id(&self) -> Id {
        Id::new(("fx-eq-choice", self.fx.id, self.index))
    }
}
