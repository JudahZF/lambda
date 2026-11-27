//! The live level history of an open view: the input level, the output
//! level, the gain reduction and a gate's state over the last [`SPAN`]
//! seconds, built in the UI from the meter frames that the view gets
//! (`Mirror::fx_levels`, `Mirror::reduction`). Nothing new comes from the
//! engine. [`strip`] draws it as its own plot with its own time axis,
//! beside or under a dynamics curve, or as the display of a kind with none.
//!
//! The history lives only while the view is open: a view that has not
//! drawn for [`GAP`] seconds starts a new one, and a closed view costs
//! nothing (it lives in the egui memory of the frame that drew it last).
//! It takes at most one sample each [`STEP`] seconds, about the rate of
//! the meter frames.

use std::collections::VecDeque;

use egui::{Align2, Id, Pos2, Rect, Shape, Stroke, Ui};
use lambda_model::{FxId, FxInstance};

use crate::app::Cx;
use crate::theme::graph::{Axis, Graph};
use crate::theme::widgets::{paint_state, paint_text};
use crate::theme::{LINE, Role, Token, space};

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

/// Adds this frame's levels of `fx` to its history ([`record`]): its
/// highest input and output peaks, its gain reduction and a gate's state.
/// Returns the history, oldest first.
pub(super) fn record_levels(ui: &Ui, cx: &Cx<'_>, fx: &FxInstance) -> Vec<Sample> {
    let levels = cx.mirror.fx_levels(fx.id);
    let open = (fx.kind.meters().iter())
        .find(|meter| meter.key == "open")
        .and_then(|meter| levels?.value(meter.id.0, cx.now))
        .map(|open| open >= 0.5);
    record(
        ui,
        fx.id,
        Sample {
            time: cx.now,
            input: super::highest(cx, levels.map_or(&[][..], |levels| levels.input.as_slice())),
            output: super::highest(
                cx,
                levels.map_or(&[][..], |levels| levels.output.as_slice()),
            ),
            reduction: super::reduction(cx, fx),
            open,
        },
    )
}

/// The level axis of the history strip, in dBFS.
const LEVEL: Axis = Axis::linear(-72.0, 6.0);
/// The grid lines of the level axis.
const LEVEL_MARKS: [(f32, &str); 6] = [
    (-60.0, "-60"),
    (-48.0, "-48"),
    (-36.0, "-36"),
    (-24.0, "-24"),
    (-12.0, "-12"),
    (0.0, "0"),
];
/// The grid lines of the time axis, in seconds before now.
const TIME_MARKS: [(f32, &str); 5] = [
    (-4.0, "-4 s"),
    (-3.0, "-3 s"),
    (-2.0, "-2 s"),
    (-1.0, "-1 s"),
    (0.0, "now"),
];

/// The history strip in `rect`: `words` (states, such as a gate's `Open`
/// or the detector level) in a row over it; the plot of the last [`SPAN`]
/// seconds with its own time axis, the input as a shaded area, the output
/// as a line, the gain reduction as a warn line down from the top (on the
/// same dB scale) and a gate's open time as a bar along the foot; and its
/// legend in words under it, out of the plot.
#[allow(
    clippy::too_many_lines,
    reason = "one strip: its states, plot, traces and legend"
)]
pub(super) fn strip(
    ui: &Ui,
    rect: Rect,
    (samples, now): (&[Sample], f64),
    words: &[(Token, String)],
) {
    let top = if words.is_empty() {
        0.0
    } else {
        LINE + space::S4
    };
    let plot = Rect::from_min_max(
        Pos2::new(rect.left(), rect.top() + top),
        Pos2::new(rect.right(), rect.bottom() - LINE - space::S2),
    );
    if plot.height() < 20.0 {
        return;
    }
    let mut x = rect.left();
    for (dot, word) in words {
        let width =
            crate::theme::widgets::galley(ui, word, Role::Label, Token::Text, f32::INFINITY)
                .size()
                .x
                + space::S24;
        if x + width > rect.right() {
            break;
        }
        paint_state(
            ui,
            x,
            rect.top() + LINE / 2.0,
            *dot,
            word,
            Token::Text,
            width,
        );
        x += width + space::S12;
    }
    #[allow(clippy::cast_possible_truncation, reason = "a few seconds")]
    let span = SPAN as f32;
    let graph = Graph {
        rect: plot,
        x: Axis::linear(-span, 0.0),
        y: LEVEL,
    };
    graph.paint_frame(ui, &TIME_MARKS, &LEVEL_MARKS, Some(0.0));
    let reduction = samples.iter().any(|sample| sample.reduction > 0.05);
    let gate = samples.iter().any(|sample| sample.open.is_some());
    if samples.len() >= 2 {
        let painter = ui.painter().with_clip_rect(plot);
        let at = |time: f64| {
            #[allow(clippy::cast_possible_truncation, reason = "a few seconds")]
            let ago = (now - time) as f32;
            plot.right() - plot.width() * ago / span
        };
        let y = |db: f32| graph.point(0.0, db.clamp(LEVEL.min, LEVEL.max)).y;
        let shade = Token::SegmentOff.color().gamma_multiply(1.4);
        for pair in samples.windows(2) {
            let (left, right) = (at(pair[0].time), at(pair[1].time) + 0.5);
            if pair[0].input > LEVEL.min {
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(left, y(pair[0].input)),
                        Pos2::new(right, plot.bottom()),
                    ),
                    0.0,
                    shade,
                );
            }
            if pair[0].open == Some(true) {
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(left, plot.bottom() - 4.0),
                        Pos2::new(right, plot.bottom()),
                    ),
                    0.0,
                    Token::Success.color().gamma_multiply(0.8),
                );
            }
        }
        let output: Vec<Pos2> = (samples.iter())
            .map(|sample| Pos2::new(at(sample.time), y(sample.output)))
            .collect();
        painter.add(Shape::line(output, Stroke::new(1.5, Token::Text.color())));
        if reduction {
            let per_db = plot.height() / (LEVEL.max - LEVEL.min);
            let line: Vec<Pos2> = (samples.iter())
                .map(|sample| Pos2::new(at(sample.time), plot.top() + sample.reduction * per_db))
                .collect();
            painter.add(Shape::line(line, Stroke::new(1.5, Token::Warn.color())));
        }
    }
    let mut legend = String::from("Last 5 s: input shaded · output line");
    if reduction {
        legend.push_str(" · GR from the top");
    }
    if gate {
        legend.push_str(" · foot bar: open");
    }
    paint_text(
        ui,
        Pos2::new(plot.left(), rect.bottom() - LINE / 2.0),
        Align2::LEFT_CENTER,
        legend,
        Role::Label,
        Token::Dim,
        rect.width(),
    );
}
