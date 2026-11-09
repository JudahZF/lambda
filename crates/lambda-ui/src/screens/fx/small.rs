//! Small curves for the insert slots of a mixer column and the insert
//! blocks of the strip page: the response of an EQ or graphic EQ, the
//! transfer curve of a dynamics kind. A few dozen points, cached by the
//! instance's values, so a slot costs a hash and a line when nothing
//! changes. A curve does not move; only meters do.

use std::sync::Arc;

use egui::{Id, Rect, Shape, Stroke, Ui};
use lambda_dsp::{FxFamily, Response, Transfer};
use lambda_model::{FxInstance, FxKind, SampleRate};

use super::curve_key;
use super::dynamics::LEVEL;
use crate::theme::Token;
use crate::theme::graph::{Axis, Graph};

/// The number of points of a small curve.
const POINTS: usize = 32;
/// The gain axis of a small response, in dB.
const GAIN: Axis = Axis::linear(-18.0, 18.0);

/// The points of a small curve: places of the y axis, evenly spaced
/// across.
#[derive(Clone, Debug, PartialEq)]
struct Small {
    key: u64,
    places: Vec<f32>,
}

/// True if `kind` draws a small curve: the EQ, graphic EQ and dynamics
/// families, but the transient shaper, which has no static curve.
pub fn has_curve(kind: FxKind) -> bool {
    match kind.family() {
        FxFamily::Eq | FxFamily::GraphicEq => true,
        FxFamily::Dynamics => kind != FxKind::TransientShaper,
        _ => false,
    }
}

/// Paints the small curve of `fx` in `rect`, in `token`: a dim token for
/// a bypassed or idle FX. Paints nothing for a kind without one.
pub fn paint(ui: &Ui, rect: Rect, fx: &FxInstance, rate: SampleRate, token: Token) {
    if !has_curve(fx.kind) || !ui.is_rect_visible(rect) {
        return;
    }
    let Some(small) = cached(ui, fx, rate) else {
        return;
    };
    let graph = Graph {
        rect,
        x: Axis::linear(0.0, 1.0),
        y: Axis::linear(0.0, 1.0),
    };
    #[allow(clippy::cast_precision_loss, reason = "a few dozen points")]
    let line: Vec<_> = small
        .places
        .iter()
        .enumerate()
        .map(|(index, place)| graph.at(index as f32 / (POINTS - 1) as f32, *place))
        .collect();
    ui.painter()
        .with_clip_rect(rect)
        .add(Shape::line(line, Stroke::new(1.0, token.color())));
}

/// The small curve of `fx`: the cached one while its values stay, else a
/// new one.
fn cached(ui: &Ui, fx: &FxInstance, rate: SampleRate) -> Option<Arc<Small>> {
    let id = Id::new(("fx-small", fx.id));
    let kind = fx.kind;
    let values = || {
        kind.params()
            .iter()
            .map(|desc| (desc.id, fx.params.value(desc)))
    };
    let key = curve_key(kind, rate, values());
    if let Some(small) = ui
        .data(|data| data.get_temp::<Arc<Small>>(id))
        .filter(|small| small.key == key)
    {
        return Some(small);
    }
    #[allow(clippy::cast_precision_loss, reason = "a few dozen points")]
    let across = |index: usize| index as f32 / (POINTS - 1) as f32;
    let places = if let Some(response) = Response::new(kind, values(), rate) {
        (0..POINTS)
            .map(|index| GAIN.fraction(response.db(Axis::FREQ.value(across(index)))))
            .collect()
    } else {
        let transfer = Transfer::new(kind, values(), rate)?;
        (0..POINTS)
            .map(|index| {
                let input = LEVEL.value(across(index));
                LEVEL.fraction(transfer.output_db(0, input).unwrap_or(input))
            })
            .collect()
    };
    let small = Arc::new(Small { key, places });
    ui.data_mut(|data| data.insert_temp(id, Arc::clone(&small)));
    Some(small)
}
