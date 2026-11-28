//! The EQ view, for the EQ family, in the layout of a console's PEQ
//! screen: the response on top, with a node and a fill in each band's
//! colour, and under it one block per band, in the same colour, all in view
//! at once ([`blocks`](super::blocks)).
//!
//! A band is the parameter group with the band's index (`Band 2`, or the
//! console EQ's `Low`); a kind with one band has its parameters in the
//! whole kind. In a band, the frequency is its continuous Hz parameter or
//! its choice of frequencies (labels in Hz), the gain its `gain_db`
//! parameter (or its only dB parameter), the Q its `q` parameter, and
//! in/out its `enabled` parameter (the block's In switch).
//!
//! The graph takes the room that the blocks leave, with the meters beside
//! it. A band's node drags: across is the frequency, up and down the gain
//! (a band with no gain, such as a high-pass, moves across only). The
//! wheel over a node, an Alt drag up and down, or two fingers on the graph
//! set the Q. Shift drags finely; a double click resets the band
//! (frequency, gain and Q), and Ctrl or Cmd and a click resets the
//! frequency and the gain. A click on a node or on a block selects the
//! band; a pointer over one lights the other. The console EQ has a
//! hardware face in place of the blocks ([`face`](super::face)).
//!
//! Where the blocks of more than eight bands do not fit under a usable
//! graph (twelve bands on a touch tablet), the blocks show a bank of bands
//! at a time (`1–6`, `7–12`), with a switch at their left. The bank follows the selected band, so a click on
//! a node shows its block.

use std::sync::Arc;

use egui::{Align2, Color32, Id, Mesh, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use lambda_dsp::{ParamGroup, Response};
use lambda_model::{FxId, FxInstance, FxKind, ParamDesc, ParamId, ParamKind, SampleRate, Unit};
use lambda_protocol::{FxSide, SpectrumTap, spectrum_band_hz};

use super::blocks::{self, Block, Switch};
use super::{
    Controls, ROW_GAP, STACK, curve_key, drag_by, drag_set, drag_set_all, face, find, in_group,
    keep_graph, meter_column, meter_width, modifiers, part_group, rate, reset, select_part,
    selected_part, value_of, values,
};
use crate::app::Cx;
use crate::scale::Scale;
use crate::theme::graph::{Axis, FREQ_MARKS, Graph, HANDLE, handle_area};
use crate::theme::hardware::text_width;
use crate::theme::rotary::wheel_notches;
use crate::theme::value_box;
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
/// The lowest graph: under it the blocks would not show.
const LEAST: f32 = 64.0;
/// The share of the fill under a band's part of the curve: a band, the
/// selected band.
const FILL: (f32, f32) = (0.22, 0.42);
/// The level axis of the analyser, in dB: a full-scale sine reads 0.
pub(super) const ANALYSER: Axis = Axis::linear(-90.0, 0.0);
/// The levels of the analyser's own scale, in dBFS.
pub(super) const ANALYSER_MARKS: [f32; 2] = [-30.0, -60.0];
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

/// The EQ view of a running instance: the graph and the meters, then a
/// block for each band (or the console EQ's face).
pub(super) fn view(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) {
    let rate = rate(cx);
    let values = values(ui, fx);
    let controls = Controls {
        fx,
        values: &values,
        editable,
    };
    let Some(curves) = cached(ui, fx.id, fx.kind, &values, rate) else {
        let samples = super::history::record_levels(ui, cx, fx);
        super::sections_view(ui, cx, &controls, (&samples, &[]));
        return;
    };
    let count = curves.band_hz.len();
    let bands: Vec<Band> = (0..count)
        .map(|band| Band::of(fx.kind, band, count))
        .collect();
    let selected = selected_part(ui, fx.id, count);
    let width = ui.available_width();
    let meters = meter_width(ui, fx);
    let look = (&curves, bands.as_slice(), values.as_slice(), rate);
    let console = fx.kind == FxKind::ConsoleEq;
    let blocks = if console {
        Vec::new()
    } else {
        band_blocks(fx.kind, &bands)
    };
    // The graph keeps at least this much; the blocks take more columns
    // (or the face less height) to leave it.
    let least = match crate::theme::Density::of(ui.ctx()) {
        crate::theme::Density::Mouse => 200.0,
        crate::theme::Density::Touch => 160.0,
    };
    let room = ui.available_height();
    let mut layout = blocks::layout(ui, &blocks, width, room - least - ROW_GAP);
    // Bands that do not fit over a graph of most of its least (twelve
    // bands on a touch tablet) show a bank at a time.
    let most = room - least * 0.8 - ROW_GAP;
    let bank = (!console && width >= STACK && count > 8 && layout.height > most)
        .then(|| bank_of(ui, &blocks, selected, (width, most)))
        .flatten();
    let blocks = match &bank {
        Some(bank) => {
            layout = Arc::clone(&bank.layout);
            blocks[bank.shown.clone()].to_vec()
        }
        None => blocks,
    };
    let under = if console {
        face::console_height(ui, width, room - least - ROW_GAP)
    } else {
        layout.height
    };
    // A phone: the graph across, the blocks, then the meters.
    if width < STACK {
        let height = super::PHONE_DISPLAY;
        let selected = graph_part(ui, cx, fx, look, selected, editable, height);
        ui.add_space(ROW_GAP);
        under_graph(
            ui,
            cx,
            &controls,
            (&blocks, &layout, under, None),
            (selected, width, &bands),
        );
        ui.add_space(ROW_GAP);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, 150.0), Sense::hover());
        meter_column(ui, cx, &controls, rect);
        return;
    }
    let graph_width = width - meters - space::S16;
    // The graph takes all the height that the blocks leave.
    let height = (room - under - ROW_GAP).max(LEAST);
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
    under_graph(
        ui,
        cx,
        &controls,
        (&blocks, &layout, under, bank.as_ref()),
        (selected, width, &bands),
    );
}

/// The width of the bank switch of an EQ whose blocks show a bank of bands
/// at a time.
const BANK_SWITCH: f32 = 64.0;

/// The bank of band blocks that an EQ view shows.
struct Bank {
    /// The bands in a bank.
    per: usize,
    /// The blocks of the bank of the selected band.
    shown: std::ops::Range<usize>,
    layout: Arc<blocks::Layout>,
}

/// The bank of `blocks` (bands only) that holds the `selected` band, in a
/// row `width` wide at the bank switch's right: the largest bank size
/// (six, four or three) whose tallest bank is at most `most` high, falling
/// back to three when none fits. `None` when `blocks` holds a non-band
/// section.
fn bank_of(ui: &Ui, blocks: &[Block], selected: usize, (width, most): (f32, f32)) -> Option<Bank> {
    if blocks.iter().any(|block| block.part.is_none()) {
        return None;
    }
    let width = width - BANK_SWITCH - blocks::GAP;
    let mut chosen = None;
    for per in [6, 4, 3] {
        let tallest = (0..blocks.len())
            .step_by(per)
            .map(|start| {
                let end = (start + per).min(blocks.len());
                blocks::layout(ui, &blocks[start..end], width, most).height
            })
            .fold(0.0, f32::max);
        let first = selected / per * per;
        let shown = first..(first + per).min(blocks.len());
        let layout = blocks::layout(ui, &blocks[shown.clone()], width, most);
        chosen = Some(Bank { per, shown, layout });
        if tallest <= most {
            break;
        }
    }
    chosen
}

/// The bank switch in the left of `rect`: one button per bank of `count`
/// bands (`1–6`, `7–12`), the shown bank lit. A click selects the first
/// band of its bank, so the bank follows the selection (a node's too).
fn bank_switch(ui: &Ui, fx: FxId, bank: &Bank, (rect, count): (Rect, usize)) {
    let banks = count.div_ceil(bank.per.max(1));
    let row = crate::theme::Density::of(ui.ctx()).row();
    #[allow(clippy::cast_precision_loss, reason = "a few banks")]
    let pitch = (rect.height() / banks.max(1) as f32).min(row + space::S4);
    for index in 0..banks {
        let first = index * bank.per;
        let last = (first + bank.per).min(count);
        #[allow(clippy::cast_precision_loss, reason = "a few banks")]
        let button = Rect::from_min_size(
            Pos2::new(rect.left(), rect.top() + pitch * index as f32),
            Vec2::new(BANK_SWITCH, pitch - space::S4),
        );
        let label = format!("{}\u{2013}{last}", first + 1);
        let on = bank.shown.start == first;
        let response = crate::theme::widgets::toggle_at(
            ui,
            button,
            Id::new(("fx-eq-bank", fx, index)),
            &label,
            true,
            on,
            Token::Accent,
        )
        .on_hover_text(format!("Bands {} to {last}", first + 1));
        if response.clicked() && !on {
            select_part(ui, fx, first);
        }
    }
}

/// What goes under the graph: the blocks (a bank of them with the bank
/// switch at their left, [`bank_of`]), or the console EQ's face.
#[allow(clippy::type_complexity, reason = "the blocks, their layout and bank")]
fn under_graph(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    (blocks, layout, height, bank): (&[Block], &blocks::Layout, f32, Option<&Bank>),
    (selected, width, bands): (usize, f32, &[Band]),
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let mut at = rect.min;
    if controls.fx.kind == FxKind::ConsoleEq {
        let colours: Vec<_> = (0..bands.len())
            .map(|band| band_colour(controls.fx.kind, bands, band))
            .collect();
        face::console(ui, cx, controls, rect, (&colours, selected));
        return;
    }
    if let Some(bank) = bank {
        bank_switch(ui, controls.fx.id, bank, (rect, bands.len()));
        at.x += BANK_SWITCH + blocks::GAP;
    }
    blocks::show(ui, cx, controls, blocks, (at, layout), Some(selected));
}

/// The colour of band `band` of `kind`: a high-pass or low-pass band has the
/// filter colour, the others the band colours in order.
pub(super) fn band_colour(kind: FxKind, bands: &[Band], band: usize) -> egui::Color32 {
    let filter = kind == FxKind::HpLp
        || bands
            .get(band)
            .and_then(|band| band.group)
            .is_some_and(|group| group.name == "High-pass");
    if filter {
        value_box::FILTER
    } else {
        // The filter bands do not take a band colour.
        let before = (0..band)
            .filter(|at| band_colour_is_filter(kind, bands, *at))
            .count();
        value_box::band(band - before)
    }
}

/// True for a band of `kind` that is a cutting filter.
fn band_colour_is_filter(kind: FxKind, bands: &[Band], band: usize) -> bool {
    kind == FxKind::HpLp
        || bands
            .get(band)
            .and_then(|band| band.group)
            .is_some_and(|group| group.name == "High-pass")
}

/// The blocks of an EQ: one per band, in its colour, with its In switch
/// and its controls (the shape first, then the frequency, gain and Q, then
/// a dynamic band's dynamics), and a block for the controls of every band.
fn band_blocks(kind: FxKind, bands: &[Band]) -> Vec<Block> {
    let title = |band: &Band| match band.group {
        Some(group) => group.name,
        None if kind == FxKind::HpLp => "Filter",
        None => "Band",
    };
    let mut blocks: Vec<Block> = (bands.iter().enumerate())
        .map(|(index, band)| {
            let switch = band.enabled.map(|enabled| (enabled, Switch::In));
            let cells: Vec<_> = in_group(kind, band.group)
                .filter(|desc| Some(desc.id) != band.enabled.map(|enabled| enabled.id))
                .collect();
            Block {
                title: title(band).into(),
                short: if band.group.is_some() {
                    (index + 1).to_string().into()
                } else {
                    title(band).into()
                },
                colour: Some(band_colour(kind, bands, index)),
                part: Some(index),
                switch,
                cells,
                change: band.change,
            }
        })
        .collect();
    if bands.len() > 1 {
        let shared: Vec<_> = in_group(kind, None).collect();
        if !shared.is_empty() {
            blocks.push(Block::section("Output", shared));
        }
    }
    blocks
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
    analyser(ui, cx, fx, &graph, true);
    let curve = |points: &[f32]| {
        points
            .iter()
            .enumerate()
            .map(|(index, db)| (point_place(index), GAIN.fraction(*db)))
            .collect::<Vec<_>>()
    };
    let colours: Vec<Color32> = (0..count)
        .map(|band| band_colour(fx.kind, bands, band))
        .collect();
    let lit = blocks::hovered(ui, fx.id);
    ui.painter().with_clip_rect(graph.rect).add(fills(
        ui,
        fx.id,
        curves,
        &graph,
        (&colours, selected),
    ));
    for (band, points) in curves.bands.iter().enumerate() {
        let strong = band == selected || Some(band) == lit;
        let colour = colours[band].gamma_multiply(if strong { 1.0 } else { 0.55 });
        graph.paint_curve(ui, curve(points).into_iter(), Stroke::new(1.0, colour));
    }
    if let Some(full) = &curves.full_range {
        graph.paint_curve(ui, curve(full).into_iter(), Token::Dim.hairline());
    }
    let live = live_response(ui, cx, fx, (bands, values, rate));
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
    let handles: Vec<BandHandle<'_>> = (bands.iter().enumerate())
        .map(|(index, band)| BandHandle {
            fx,
            graph: &graph,
            curves,
            values,
            index,
            band,
            look: (colours[index], index == selected, Some(index) == lit),
            editable,
            rate,
        })
        .collect();
    let centers: Vec<Pos2> = handles.iter().map(BandHandle::center).collect();
    for handle in &handles {
        if handle.show(ui, cx, &centers) {
            selected = handle.index;
            select_part(ui, fx.id, handle.index);
        }
    }
    selected
}

/// The live whole response of a dynamic EQ: each band's gain plus the gain
/// change that the engine meters for it now, to 0.1 dB, kept while that
/// stays. `None` when no band changes (by 0.05 dB or more) or the kind has
/// no such meters.
fn live_response(
    ui: &Ui,
    cx: &Cx<'_>,
    fx: &FxInstance,
    (bands, values, rate): (&[Band], &[(ParamId, f32)], SampleRate),
) -> Option<Vec<f32>> {
    let levels = super::levels(cx, fx)?;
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
    // Kept while the changes stay within 0.1 dB, so a meter frame does not
    // compute the response again.
    let quantised: Vec<(ParamId, f32)> = (live.iter())
        .map(|&(id, value)| (id, (value * 10.0).round() / 10.0))
        .collect();
    let key = curve_key(fx.kind, rate, quantised.iter().copied());
    let id = Id::new(("fx-eq-live", fx.id));
    if let Some((_, kept)) = ui
        .data(|data| data.get_temp::<(u64, Vec<f32>)>(id))
        .filter(|(at, _)| *at == key)
    {
        return Some(kept);
    }
    let response = Response::new(fx.kind, quantised.iter().copied(), rate)?;
    let points: Vec<f32> = (0..POINTS)
        .map(|index| response.db(point_hz(index)))
        .collect();
    ui.data_mut(|data| data.insert_temp(id, (key, points.clone())));
    Some(points)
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
/// each band's held peak (1.5 s, then falling) as a tick; with `legend`,
/// its dBFS scale at the graph's right and its legend in words (else the
/// caller draws them outside the graph). Each reading falls at 20 dB a
/// second. A refused tap shows as a quiet word.
#[allow(
    clippy::too_many_lines,
    reason = "the spectra, their scale, held peaks and legend"
)]
pub(super) fn analyser(ui: &Ui, cx: &Cx<'_>, fx: &FxInstance, graph: &Graph, legend: bool) {
    if !super::analyser_on(ui, fx) {
        return;
    }
    // A disabled effect does not run: no spectrum of it shows.
    let tap = |side| {
        (!fx.disabled)
            .then(|| cx.mirror.spectrum(SpectrumTap::Fx(fx.id, side)))
            .flatten()
    };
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
    // Fainter than every EQ curve, so a flat EQ never reads as the
    // spectrum.
    let shade = Token::SegmentOff.color().gamma_multiply(0.3);
    let painter = ui.painter().with_clip_rect(graph.rect);
    // Its own scale, in dBFS, at the right: the spectrum is not on the
    // EQ's gain grid. (The graphic EQ has it in a margin of its own.)
    for db in ANALYSER_MARKS.into_iter().filter(|_| legend) {
        let y = graph.at(0.0, ANALYSER.fraction(db)).y;
        painter.hline(
            (graph.rect.right() - 6.0)..=graph.rect.right(),
            y,
            Stroke::new(1.0, Token::Faint.color()),
        );
        paint_text(
            ui,
            Pos2::new(graph.rect.right() - 8.0, y),
            Align2::RIGHT_CENTER,
            format!("{db:.0}"),
            Role::MonoSmall,
            Token::Faint,
            40.0,
        );
    }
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
    graph.paint_curve(ui, line, Stroke::new(1.0, Token::Faint.color()));
    if let Some(after) = after {
        for (band, peak) in after.bands.iter().enumerate() {
            let held = peak.held(cx.now);
            if held <= ANALYSER.min {
                continue;
            }
            // A short tick at the band's centre.
            let (_, _, centre) = place(band);
            let y = graph.at(0.0, ANALYSER.fraction(held)).y;
            let x = graph.at(centre, 0.0).x;
            painter.hline(
                (x - 2.0)..=(x + 2.0),
                y,
                Stroke::new(1.0, Token::Faint.color()),
            );
        }
    }
    // A short legend where the long one does not fit half the graph.
    if legend {
        let at = graph.rect.right_top() + Vec2::new(-space::S6, space::S4);
        analyser_legend(ui, fx, at, graph.rect.width() / 2.0);
    }
}

/// The analyser legend where the whole one does not fit its room.
pub(super) const ANALYSER_SHORT: &str = "Spectrum dBFS: in shaded · out line";

/// The analyser's legend, its right top at `at`, in `room`: a short one
/// where the whole one does not fit. Nothing while the analyser is off.
pub(super) fn analyser_legend(ui: &Ui, fx: &FxInstance, at: Pos2, room: f32) {
    if !super::analyser_on(ui, fx) {
        return;
    }
    let long = "Spectrum (dBFS, right scale): in shaded · out line · held peaks ticks";
    let words = if text_width(ui, long, Role::Label) <= room {
        long
    } else {
        ANALYSER_SHORT
    };
    paint_text(
        ui,
        at,
        Align2::RIGHT_TOP,
        words,
        Role::Label,
        Token::Dim,
        room.max(text_width(ui, words, Role::Label)),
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
    /// The band's colour, whether it is selected, and whether its block
    /// has the pointer.
    look: (Color32, bool, bool),
    editable: bool,
    rate: SampleRate,
}

impl BandHandle<'_> {
    /// The node's place on the graph: at its frequency and gain (on its
    /// curve for a band with no gain), kept in the graph.
    fn center(&self) -> Pos2 {
        let hz = self.curves.band_hz[self.index];
        let db = self.band.gain.map_or_else(
            || level_at(&self.curves.bands[self.index], hz),
            |gain| value_of(self.values, gain),
        );
        let center = self.graph.point(hz, db);
        Pos2::new(
            center
                .x
                .clamp(self.graph.rect.left(), self.graph.rect.right()),
            center
                .y
                .clamp(self.graph.rect.top(), self.graph.rect.bottom()),
        )
    }

    /// Draws the node and acts on its drag; the nodes at `centers` share
    /// the touch ([`handle_area`]). Returns true when the operator selects
    /// the band.
    #[allow(
        clippy::too_many_lines,
        reason = "one node: its look, its drag, its wheel and its pinch"
    )]
    fn show(&self, ui: &Ui, cx: &mut Cx<'_>, centers: &[Pos2]) -> bool {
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
        let center = self.center();
        if let Some(change) = band
            .change
            .and_then(|id| super::levels(cx, fx)?.value(id, cx.now))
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
            handle_area(ui, center, Vec2::splat(HANDLE * 2.0 + 4.0), centers),
            Id::new(("fx-eq-handle", fx.id, self.index)),
            sense,
        );
        if response.drag_started() {
            ui.data_mut(|data| data.remove::<f32>(self.choice_id()));
        }
        let (colour, selected, lit) = self.look;
        // A band's in or out is true also when the view takes no input.
        let out = band.out(values);
        let hovered = self.editable && (response.hovered() || response.dragged());
        if hovered {
            blocks::hover(ui, fx.id, self.index);
        }
        paint_node(
            ui,
            center,
            &(self.index + 1).to_string(),
            colour,
            (selected, out, hovered || lit),
        );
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
                .filter(|_| selected && (pinch.zoom_delta - 1.0).abs() > f32::EPSILON)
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
            reset(ui, cx, fx.id, &params);
        } else if command && response.clicked() {
            let params: Vec<&ParamDesc> = [band.freq, band.gain].into_iter().flatten().collect();
            reset(ui, cx, fx.id, &params);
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
        // The wheel sets the Q here, as on a value box: its travel holds
        // until the engine answers, and the popout does not scroll.
        let notches = band
            .q
            .map_or(0.0, |_| wheel_notches(ui, response.hovered()));
        if let Some(q) = band.q.filter(|_| notches != 0.0) {
            let scale = Scale::fx(q);
            let place =
                (scale.position(value_of(values, q)) + notches / 50.0 * fine).clamp(0.0, 1.0);
            drag_set(ui, cx, fx.id, q, scale.value(place));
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

/// A band's node at `center` in `colour` with its `label`: filled when its
/// band is in, a ring when it is out; larger with a light ring when
/// selected; a wider ring when the pointer is on it or on its block.
fn paint_node(
    ui: &Ui,
    center: Pos2,
    label: &str,
    colour: Color32,
    (selected, out, lit): (bool, bool, bool),
) {
    let painter = ui.painter();
    let radius = if selected { HANDLE + 2.0 } else { HANDLE };
    if out {
        painter.circle_filled(center, radius, Token::Surface.color());
        painter.circle_stroke(center, radius, Stroke::new(1.0, colour.gamma_multiply(0.6)));
    } else {
        painter.circle_filled(center, radius, colour);
    }
    if selected || lit {
        let ring = if selected {
            Token::Text.color()
        } else {
            colour
        };
        painter.circle_stroke(
            center,
            radius + 2.0,
            Stroke::new(if selected { 2.0 } else { 1.5 }, ring),
        );
    }
    let ink = if out { colour } else { Token::Base.color() };
    let words =
        crate::theme::widgets::galley(ui, label, Role::MonoSmall, Token::Text, radius * 2.0);
    let at = Align2::CENTER_CENTER.anchor_size(center, words.size()).min;
    painter.galley(at, words, ink);
}

/// The fills under each band's part of the curve, between its own
/// response and 0 dB, in its colour; the selected band's stronger. Cached
/// as one mesh while the curves, the graph and the selection stay.
fn fills(
    ui: &Ui,
    fx: FxId,
    curves: &Curves,
    graph: &Graph,
    (colours, selected): (&[Color32], usize),
) -> Shape {
    type Cached = ((u64, Rect, usize, Vec<Color32>), Arc<Mesh>);
    let id = Id::new(("fx-eq-fills", fx));
    let key = (curves.key, graph.rect, selected, colours.to_vec());
    if let Some((_, mesh)) = ui
        .data(|data| data.get_temp::<Cached>(id))
        .filter(|(at, _)| *at == key)
    {
        return Shape::Mesh(mesh);
    }
    let mut mesh = Mesh::default();
    let zero = graph.at(0.0, GAIN.fraction(0.0)).y;
    let clamp = |y: f32| y.clamp(graph.rect.top(), graph.rect.bottom());
    for (band, points) in curves.bands.iter().enumerate() {
        let share = if band == selected { FILL.1 } else { FILL.0 };
        let colour = colours[band].gamma_multiply(share);
        for (index, db) in points.iter().enumerate() {
            let at = graph.at(point_place(index), GAIN.fraction(*db));
            let base = u32::try_from(mesh.vertices.len()).unwrap_or(u32::MAX);
            mesh.colored_vertex(Pos2::new(at.x, clamp(at.y)), colour);
            mesh.colored_vertex(Pos2::new(at.x, zero), colour);
            if index > 0 {
                mesh.add_triangle(base - 2, base - 1, base);
                mesh.add_triangle(base - 1, base, base + 1);
            }
        }
    }
    let mesh = Arc::new(mesh);
    ui.data_mut(|data| data.insert_temp::<Cached>(id, (key, Arc::clone(&mesh))));
    Shape::Mesh(mesh)
}
