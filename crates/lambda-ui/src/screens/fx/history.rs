//! The live level history of an open dynamics view: the input level, the
//! output level, the gain reduction and a gate's state over the last
//! [`SPAN`] seconds, built in the UI from the meter frames that the view
//! gets (`Mirror::fx_levels`, `Mirror::reduction`). Nothing new comes
//! from the engine.
//!
//! The history lives only while the view is open: a view that has not
//! drawn for [`GAP`] seconds starts a new one, and a closed view costs
//! nothing (it lives in the egui memory of the frame that drew it last).
//! It takes at most one sample each [`STEP`] seconds, about the rate of
//! the meter frames.

use std::collections::VecDeque;

use egui::{Id, Ui};
use lambda_model::FxId;

/// The seconds that a history holds.
pub const SPAN: f64 = 5.0;
/// The least time between two samples, in seconds.
const STEP: f64 = 1.0 / 30.0;
/// A view that did not draw for this long starts a new history.
const GAP: f64 = 0.5;
/// How long the reduction's peak holds, in seconds.
pub const HOLD: f64 = 2.0;

/// One moment of a history.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// When, on the UI clock, in seconds.
    pub time: f64,
    /// The highest input peak of the channels, in dBFS.
    pub input: f32,
    /// The highest output peak of the channels, in dBFS.
    pub output: f32,
    /// The gain reduction, in positive dB.
    pub reduction: f32,
    /// A gate's state; `None` for a kind without one.
    pub open: Option<bool>,
}

/// The samples of one view, oldest first, and when it drew last.
#[derive(Clone, Debug, Default)]
struct History {
    samples: VecDeque<Sample>,
    drawn: f64,
}

fn id(fx: FxId) -> Id {
    Id::new(("fx-history", fx))
}

/// Adds `sample` to the history of the view of `fx` (when a step has
/// passed since the last one) and returns the history, oldest first.
pub fn record(ui: &Ui, fx: FxId, sample: Sample) -> Vec<Sample> {
    ui.data_mut(|data| {
        let history = data.get_temp_mut_or_default::<History>(id(fx));
        if sample.time - history.drawn > GAP || sample.time < history.drawn {
            history.samples.clear();
        }
        history.drawn = sample.time;
        let due = (history.samples.back()).is_none_or(|last| sample.time - last.time >= STEP);
        if due {
            history.samples.push_back(sample);
        }
        while (history.samples.front()).is_some_and(|first| sample.time - first.time > SPAN) {
            history.samples.pop_front();
        }
        history.samples.iter().copied().collect()
    })
}

/// The history that the view of `fx` drew last, oldest first.
pub fn drawn(ctx: &egui::Context, fx: FxId) -> Vec<Sample> {
    ctx.data(|data| data.get_temp::<History>(id(fx)))
        .map(|history| history.samples.into_iter().collect())
        .unwrap_or_default()
}

/// The largest reduction of the last [`HOLD`] seconds of `samples`.
pub fn held_reduction(samples: &[Sample], now: f64) -> f32 {
    (samples.iter())
        .filter(|sample| now - sample.time <= HOLD)
        .map(|sample| sample.reduction)
        .fold(0.0, f32::max)
}
