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
use crate::theme::{LINE, Role, Token, radius, space};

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
/// Returns the history, oldest first; a disabled effect has none.
pub(super) fn record_levels(ui: &Ui, cx: &Cx<'_>, fx: &FxInstance) -> Vec<Sample> {
    // A disabled effect does not run: it has no history.
    if fx.disabled {
        ui.data_mut(|data| data.remove::<History>(id(fx.id)));
        return Vec::new();
    }
    let levels = super::levels(cx, fx);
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
/// The grid lines of the level axis, with their words at the left.
const LEVEL_MARKS: [(f32, &str); 6] = [
    (-60.0, "-60"),
    (-48.0, "-48"),
    (-36.0, "-36"),
    (-24.0, "-24"),
    (-12.0, "-12"),
    (0.0, "0"),
];
/// The gain reduction's own axis, in dB down from the top, with its words
/// at the right.
const REDUCTION: f32 = 24.0;
const REDUCTION_MARKS: [(f32, &str); 4] = [(0.0, "0"), (6.0, "6"), (12.0, "12"), (18.0, "18")];
/// The ticks of the time axis, in seconds before now.
const TIME_MARKS: [(f32, &str); 5] = [
    (-4.0, "-4 s"),
    (-3.0, "-3 s"),
    (-2.0, "-2 s"),
    (-1.0, "-1 s"),
    (0.0, "now"),
];
/// The height of a strip's rows under its plot: the time ticks and the
/// legend (with the states, in a low strip).
pub(super) const CHROME: f32 = 2.0 * LINE + space::S2;
/// A strip lower than this has its states on its legend's line.
const SHARED: f32 = 180.0;
/// The margin at each side of the plot for its axis words.
const MARGIN: f32 = 24.0;

/// The history strip in `rect`: `words` (states, such as a gate's `Open`
/// or the detector level) in a row over it; the plot of the last [`SPAN`]
/// seconds, the input as a shaded area, the output as a line, the gain
/// reduction as a warn line down from the top on its own dB scale (its
/// words at the right, in the warn colour) and a gate's open time as a bar
/// along the foot. The level words are at the left of the plot and the
/// time ticks under it, out of the traces; the legend is under them.
#[allow(
    clippy::too_many_lines,
    reason = "one strip: its states, plot, axes, traces and legend"
)]
pub(super) fn strip(
    ui: &Ui,
    rect: Rect,
    (samples, now): (&[Sample], f64),
    words: &[(Token, String)],
) {
    // A short strip has its states on its legend's line, so the plot keeps
    // the height.
    let shared = rect.height() < SHARED;
    let top = if words.is_empty() || shared {
        0.0
    } else {
        LINE + space::S4
    };
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + MARGIN, rect.top() + top),
        Pos2::new(rect.right() - MARGIN, rect.bottom() - CHROME),
    );
    if plot.height() < 20.0 || plot.width() < 40.0 {
        return;
    }
    let state_y = if shared {
        rect.bottom() - LINE / 2.0
    } else {
        rect.top() + LINE / 2.0
    };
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
        paint_state(ui, x, state_y, *dot, word, Token::Text, width);
        x += width + space::S12;
    }
    #[allow(clippy::cast_possible_truncation, reason = "a few seconds")]
    let span = SPAN as f32;
    let graph = Graph {
        rect: plot,
        x: Axis::linear(-span, 0.0),
        y: LEVEL,
    };
    let reduction = samples.iter().any(|sample| sample.reduction > 0.05);
    let gate = samples.iter().any(|sample| sample.open.is_some());
    let painter = ui.painter();
    painter.rect_filled(plot, radius::SMALL, Token::Base.color());
    let y = |db: f32| graph.point(0.0, db.clamp(LEVEL.min, LEVEL.max)).y;
    let at = |time: f64| {
        #[allow(clippy::cast_possible_truncation, reason = "a few seconds")]
        let ago = (now - time) as f32;
        plot.right() - plot.width() * ago / span
    };
    for (db, _) in LEVEL_MARKS {
        let token = if db == 0.0 {
            Token::Faint
        } else {
            Token::Hairline
        };
        painter.hline(plot.x_range(), y(db), token.hairline());
    }
    for (seconds, _) in TIME_MARKS {
        let x = graph.point(seconds, 0.0).x;
        if x > plot.left() + 1.0 && x < plot.right() - 1.0 {
            painter.vline(x, plot.y_range(), Token::Hairline.hairline());
        }
    }
    if samples.len() >= 2 {
        let painter = painter.with_clip_rect(plot);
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
            let per_db = plot.height() / REDUCTION;
            let line: Vec<Pos2> = (samples.iter())
                .map(|sample| {
                    let db = sample.reduction.clamp(0.0, REDUCTION);
                    Pos2::new(at(sample.time), plot.top() + db * per_db)
                })
                .collect();
            painter.add(Shape::line(line, Stroke::new(1.5, Token::Warn.color())));
        }
    }
    painter.rect_stroke(
        plot,
        radius::SMALL,
        Token::Hairline.hairline(),
        egui::StrokeKind::Inside,
    );
    // The words of the axes, in the margins: the level at the left, the
    // reduction at the right, the time under the plot.
    let mut last = f32::NEG_INFINITY;
    for (db, words) in LEVEL_MARKS.iter().rev() {
        let at = y(*db);
        if (at - last).abs() < 12.0 {
            continue;
        }
        last = at;
        paint_text(
            ui,
            Pos2::new(plot.left() - space::S4, at),
            Align2::RIGHT_CENTER,
            *words,
            Role::MonoSmall,
            Token::Dim,
            MARGIN,
        );
    }
    if reduction {
        let per_db = plot.height() / REDUCTION;
        let mut last = f32::NEG_INFINITY;
        for (db, words) in REDUCTION_MARKS {
            // Kept in the plot first, then spaced, so no two words meet.
            let at = (plot.top() + db * per_db).max(plot.top() + 5.0);
            if at - last < 12.0 {
                continue;
            }
            last = at;
            paint_text(
                ui,
                Pos2::new(plot.right() + space::S4, at),
                Align2::LEFT_CENTER,
                words,
                Role::MonoSmall,
                Token::Warn,
                MARGIN,
            );
        }
    }
    let mut last = f32::NEG_INFINITY;
    for (seconds, words) in TIME_MARKS {
        let x = graph.point(seconds, 0.0).x;
        let align = if seconds == 0.0 {
            Align2::RIGHT_TOP
        } else {
            Align2::CENTER_TOP
        };
        if x - last < 40.0 {
            continue;
        }
        last = x;
        paint_text(
            ui,
            Pos2::new(x, plot.bottom() + space::S2),
            align,
            words,
            Role::MonoSmall,
            Token::Dim,
            60.0,
        );
    }
    let mut legend = String::from("Last 5 s: input shaded · output line");
    if reduction {
        legend.push_str(" · GR (dB, right scale) from the top");
    }
    if gate {
        legend.push_str(" · foot bar: open");
    }
    // After the states on a shared line; a short legend where the whole
    // one does not fit.
    let left = if shared && !words.is_empty() {
        x
    } else {
        plot.left()
    };
    let room = rect.right() - left;
    if crate::theme::hardware::text_width(ui, &legend, Role::Label) > room {
        legend = String::from("5 s: in shaded · out line");
        if reduction {
            legend.push_str(" · GR right");
        }
        if gate {
            legend.push_str(" · bar open");
        }
    }
    paint_text(
        ui,
        Pos2::new(left, rect.bottom() - LINE / 2.0),
        Align2::LEFT_CENTER,
        legend,
        Role::Label,
        Token::Dim,
        room,
    );
}
