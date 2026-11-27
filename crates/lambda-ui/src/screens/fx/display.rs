//! Displays for the kinds whose kernel has no curve, drawn from their
//! parameter values alone, as the kernels use them:
//!
//! - **Reverb**: the level over time: the pre-delay as a gap, then a fall
//!   to -60 dB at the decay time, and the highs' faster fall (the decay
//!   times 1 − 0.9 × damping; half the effect in Classic mode). `P` drags
//!   the pre-delay across, `D` the decay.
//! - **Gated reverb**: the gap, the gate open, then the release to -60 dB.
//!   `P`, `G` (the gate time) and `R` (the release) drag across.
//! - **Delay**: the repeats as bars over time, each lower by the feedback,
//!   down to -48 dB; with ping-pong, a left input's repeats alternate
//!   sides. `T` on the first repeat drags the time across (not while Sync
//!   sets it from the tempo); `F` on the second drags the feedback up and
//!   down. Live, a bar in each repeat shows the level that it carries now:
//!   the input level of that repeat's time ago (from the view's history,
//!   so up to [`history::SPAN`]) at the repeat's level, in dBFS, the
//!   filters and the drive not counted.
//! - **Chorus, flanger, phaser**: one period of the LFO at its shape and
//!   depth, the left side solid and the right side dashed at its phase.
//!   The doubler's LFO is a random drift: it draws none.
//! - **Pitch shifter**: each voice at its interval (up) and its pan
//!   (across), dim when its level is off.
//!
//! A display says its values in words (axis labels; the value at a handle
//! while it drags) and has an accessible description: what it shows, in
//! one sentence with the values. Each handle drag sends its one parameter,
//! one request a frame; a double click, or Ctrl or Cmd and a click, resets
//! it.

use egui::{Align2, Id, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2, WidgetInfo, WidgetType};
use lambda_model::{FxKind, ParamDesc};

use super::history::{self, Sample};
use super::{Controls, drag_set, highest, keep_graph, modifiers, reset, value_of};
use crate::app::Cx;
use crate::scale::Scale;
use crate::theme::graph::{Axis, Graph, HANDLE, HandleLook, handle_area, paint_handle};
use crate::theme::widgets::paint_text;
use crate::theme::{Role, Token, space};

/// True if `kind` has a display here.
pub(super) fn has_display(kind: FxKind) -> bool {
    matches!(
        kind,
        FxKind::Reverb
            | FxKind::GatedReverb
            | FxKind::Delay
            | FxKind::Chorus
            | FxKind::Flanger
            | FxKind::Phaser
            | FxKind::PitchShift
    )
}

/// The display of the kind of `controls` in `rect`.
pub(super) fn show(ui: &mut Ui, cx: &mut Cx<'_>, controls: &Controls<'_>, rect: Rect) {
    let view = View { controls, rect };
    match controls.fx.kind {
        FxKind::Reverb => view.reverb(ui, cx),
        FxKind::GatedReverb => view.gated(ui, cx),
        FxKind::Delay => view.delay(ui, cx),
        FxKind::Chorus | FxKind::Flanger | FxKind::Phaser => view.lfo(ui),
        FxKind::PitchShift => view.pitch(ui),
        _ => {}
    }
}

/// The level axis of the decays, in dB.
const LEVEL: Axis = Axis::linear(-72.0, 6.0);
/// Its grid lines.
/// The 0 dB line has no words: the pre-delay's handle stands on it.
const LEVEL_MARKS: [(f32, &str); 4] =
    [(0.0, ""), (-20.0, "-20 dB"), (-40.0, "-40"), (-60.0, "-60")];
/// The lowest repeat that a delay display draws, in dB.
const REPEAT_FLOOR: f32 = -48.0;
/// The most repeats that a delay display draws.
const REPEATS: usize = 16;
/// The time axes' ends, in ms: the first that holds what a display shows.
const TIMES: [f32; 9] = [
    100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0, 20_000.0, 40_000.0,
];

/// A time in words: `350 ms`, `1.8 s`.
fn time_words(ms: f32) -> String {
    if ms < 1_000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.1} s", ms / 1_000.0)
    }
}

/// The reading of `desc` at `value`, as its control reads it.
fn reading(desc: &ParamDesc, value: f32) -> String {
    Scale::fx(desc).label(value)
}

/// One display: what its controls act on, and its rectangle.
struct View<'a> {
    controls: &'a Controls<'a>,
    rect: Rect,
}

impl View<'_> {
    /// The parameter of the kind whose key is `key`, in any part.
    fn param(&self, key: &str) -> Option<&'static ParamDesc> {
        (self.controls.fx.kind.params().iter()).find(|desc| desc.key == key)
    }

    /// The value of the parameter `key`, or `fallback` without one.
    fn value(&self, key: &str, fallback: f32) -> f32 {
        self.param(key)
            .map_or(fallback, |desc| value_of(self.controls.values, desc))
    }

    /// The display's accessible description and hover, registered under
    /// its handles so they keep the pointer.
    fn describe(&self, ui: &Ui, description: &str) {
        let id = Id::new(("fx-display", self.controls.fx.id));
        let response = ui
            .interact(self.rect, id, Sense::hover())
            .on_hover_text(description);
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Image, true, description));
    }

    /// A time axis from 0 that holds `needed` ms. It keeps its end while a
    /// pointer is down, so a drag does not change the scale under it.
    fn time_axis(&self, ui: &Ui, needed: f32) -> Axis {
        let id = Id::new(("fx-display-time", self.controls.fx.id));
        let held = ui.input(|input| input.pointer.any_down());
        let kept = ui.data(|data| data.get_temp::<f32>(id)).filter(|_| held);
        let end = kept.unwrap_or_else(|| {
            TIMES
                .into_iter()
                .find(|end| *end >= needed * 1.1)
                .unwrap_or(TIMES[TIMES.len() - 1])
        });
        ui.data_mut(|data| data.insert_temp(id, end));
        Axis::linear(0.0, end)
    }

    /// The grid lines of a time axis that ends at `end` ms, in words.
    fn time_marks(end: f32) -> Vec<(f32, String)> {
        let step = [
            10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0,
        ]
        .into_iter()
        .find(|step| end / step <= 6.0)
        .unwrap_or(10_000.0);
        // At most six steps fit in `end`.
        (1..=6u8)
            .map(|index| step * f32::from(index))
            .take_while(|at| *at < end)
            .map(|at| (at, time_words(at)))
            .collect()
    }

    /// The frame of a graph with a time axis and `y` marks.
    fn frame(&self, ui: &Ui, graph: &Graph, y_marks: &[(f32, &str)]) {
        let marks = Self::time_marks(graph.x.max);
        let marks: Vec<(f32, &str)> = marks
            .iter()
            .map(|(at, words)| (*at, words.as_str()))
            .collect();
        graph.paint_frame(ui, &marks, y_marks, None);
        keep_graph(ui, self.controls.fx.id, 0, *graph);
    }

    /// The main line's stroke: dim when the FX is bypassed.
    fn stroke(&self) -> Stroke {
        let token = if self.controls.fx.bypass {
            Token::Dim
        } else {
            Token::Text
        };
        Stroke::new(2.0, token.color())
    }

    /// A handle at `center` for `desc`, labelled `label`. While it drags,
    /// its value shows beside it in words. Returns the travel of its drag
    /// (across, up) as places of the axes; a double click, or Ctrl or Cmd
    /// and a click, resets the parameter.
    fn handle(
        &self,
        ui: &Ui,
        cx: &mut Cx<'_>,
        graph: &Graph,
        (center, label, others): (Pos2, &str, &[Pos2]),
        desc: &ParamDesc,
        enabled: bool,
    ) -> Option<(f32, f32)> {
        let editable = self.controls.editable && enabled;
        let center = Pos2::new(
            center.x.clamp(graph.rect.left(), graph.rect.right()),
            center.y.clamp(graph.rect.top(), graph.rect.bottom()),
        );
        let sense = if editable {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let response = ui
            .interact(
                handle_area(ui, center, Vec2::splat(HANDLE * 2.0 + 4.0), others),
                Id::new(("fx-display-handle", self.controls.fx.id, desc.id)),
                sense,
            )
            .on_hover_text(desc.name);
        let look = if editable {
            HandleLook::On
        } else {
            HandleLook::Out
        };
        paint_handle(ui, center, label, look, response.hovered());
        if response.dragged() {
            let words = format!(
                "{} {}",
                desc.name,
                reading(desc, value_of(self.controls.values, desc))
            );
            paint_text(
                ui,
                center + Vec2::new(HANDLE + space::S4, -HANDLE - space::S4),
                Align2::LEFT_BOTTOM,
                words,
                Role::Label,
                Token::Text,
                graph.rect.width(),
            );
        }
        if !editable {
            return None;
        }
        let (command, fine, _) = modifiers(ui);
        if response.double_clicked() || (command && response.clicked()) {
            reset(ui, cx, self.controls.fx.id, &[desc]);
            return None;
        }
        response
            .dragged()
            .then(|| graph.travel(response.drag_delta() * fine))
    }

    /// A word on the graph at `at`, in the dim colour.
    fn word(ui: &Ui, graph: &Graph, at: Pos2, align: Align2, words: &str) {
        paint_text(
            ui,
            at,
            align,
            words,
            Role::Label,
            Token::Dim,
            graph.rect.width() / 2.0,
        );
    }

    /// The reverb's decay: the gap, the fall, the highs' fall.
    fn reverb(&self, ui: &Ui, cx: &mut Cx<'_>) {
        let (Some(predelay), Some(decay)) = (self.param("predelay_ms"), self.param("decay_ms"))
        else {
            return;
        };
        let pre = value_of(self.controls.values, predelay);
        let time = value_of(self.controls.values, decay);
        let damping = self.value("damping_percent", 0.0) / 100.0;
        // Classic is brighter: its damping has half the effect.
        let scale = if (self.value("mode", 1.0) - 3.0).abs() < 0.5 {
            0.5
        } else {
            1.0
        };
        let highs = time * (1.0 - 0.9 * damping * scale);
        let damping_words = self
            .param("damping_percent")
            .map_or_else(String::new, |desc| {
                format!(" (damping {})", reading(desc, damping * 100.0))
            });
        self.describe(
            ui,
            &format!(
                "Reverb decay: level over time: a pre-delay of {}, then a fall to -60 dB at {} after it; the highs fall to -60 dB in {}{damping_words}.",
                reading(predelay, pre),
                reading(decay, time),
                reading(decay, highs),
            ),
        );
        let x = self.time_axis(ui, pre + time * 72.0 / 60.0);
        let graph = Graph {
            rect: self.rect,
            x,
            y: LEVEL,
        };
        self.frame(ui, &graph, &LEVEL_MARKS);
        let gap = Rect::from_min_max(
            Pos2::new(graph.rect.left(), graph.rect.top()),
            Pos2::new(graph.point(pre, 0.0).x, graph.rect.bottom()),
        );
        ui.painter()
            .rect_filled(gap, 0.0, Token::HoverFill.color().gamma_multiply(0.35));
        let fall = |length: f32| {
            [
                (x.fraction(pre), LEVEL.fraction(0.0)),
                (
                    x.fraction(pre + length * 72.0 / 60.0),
                    LEVEL.fraction(-72.0),
                ),
            ]
        };
        let painter = ui.painter().with_clip_rect(graph.rect);
        let highs_line: Vec<Pos2> = fall(highs)
            .into_iter()
            .map(|(across, up)| graph.at(across, up))
            .collect();
        painter.add(Shape::dashed_line(
            &highs_line,
            Stroke::new(1.5, Token::Info.color()),
            5.0,
            3.0,
        ));
        graph.paint_curve(ui, fall(time).into_iter(), self.stroke());
        Self::word(
            ui,
            &graph,
            graph.point(pre + highs, -60.0) + Vec2::new(-space::S4, space::S4),
            Align2::RIGHT_TOP,
            "highs",
        );
        Self::word(
            ui,
            &graph,
            graph.rect.left_bottom() + Vec2::new(space::S4, -space::S16),
            Align2::LEFT_BOTTOM,
            "pre-delay",
        );
        let end = pre + time;
        let centers = [graph.point(pre, 0.0), graph.point(end, -60.0)];
        if let Some((across, _)) =
            self.handle(ui, cx, &graph, (centers[0], "P", &centers), predelay, true)
        {
            drag_set(
                ui,
                cx,
                self.controls.fx.id,
                predelay,
                x.value(x.fraction(pre) + across),
            );
        }
        if let Some((across, _)) =
            self.handle(ui, cx, &graph, (centers[1], "D", &centers), decay, true)
        {
            let moved = x.value(x.fraction(end) + across) - pre;
            drag_set(ui, cx, self.controls.fx.id, decay, moved);
        }
    }

    /// The gated reverb: the gap, the open gate, the release.
    fn gated(&self, ui: &Ui, cx: &mut Cx<'_>) {
        let (Some(predelay), Some(gate), Some(release)) = (
            self.param("predelay_ms"),
            self.param("gate_ms"),
            self.param("release_ms"),
        ) else {
            return;
        };
        let values = self.controls.values;
        let (pre, open, fall) = (
            value_of(values, predelay),
            value_of(values, gate),
            value_of(values, release),
        );
        self.describe(
            ui,
            &format!(
                "Gated reverb: level over time: a pre-delay of {}, the gate open for {}, then a release to -60 dB in {}.",
                reading(predelay, pre),
                reading(gate, open),
                reading(release, fall),
            ),
        );
        let x = self.time_axis(ui, pre + open + fall * 72.0 / 60.0);
        let graph = Graph {
            rect: self.rect,
            x,
            y: LEVEL,
        };
        self.frame(ui, &graph, &LEVEL_MARKS);
        let gap = Rect::from_min_max(
            graph.rect.left_top(),
            Pos2::new(graph.point(pre, 0.0).x, graph.rect.bottom()),
        );
        ui.painter()
            .rect_filled(gap, 0.0, Token::HoverFill.color().gamma_multiply(0.35));
        let closes = pre + open;
        let line = [
            (x.fraction(pre), LEVEL.fraction(0.0)),
            (x.fraction(closes), LEVEL.fraction(0.0)),
            (
                x.fraction(closes + fall * 72.0 / 60.0),
                LEVEL.fraction(-72.0),
            ),
        ];
        graph.paint_curve(ui, line.into_iter(), self.stroke());
        let id = self.controls.fx.id;
        let end = closes + fall;
        let centers = [
            graph.point(pre, 0.0),
            graph.point(closes, 0.0),
            graph.point(end, -60.0),
        ];
        if let Some((across, _)) =
            self.handle(ui, cx, &graph, (centers[0], "P", &centers), predelay, true)
        {
            drag_set(ui, cx, id, predelay, x.value(x.fraction(pre) + across));
        }
        if let Some((across, _)) =
            self.handle(ui, cx, &graph, (centers[1], "G", &centers), gate, true)
        {
            drag_set(ui, cx, id, gate, x.value(x.fraction(closes) + across) - pre);
        }
        if let Some((across, _)) =
            self.handle(ui, cx, &graph, (centers[2], "R", &centers), release, true)
        {
            drag_set(
                ui,
                cx,
                id,
                release,
                x.value(x.fraction(end) + across) - closes,
            );
        }
    }

    /// The delay's time between repeats: the time, or with Sync the
    /// division at the tempo (the kernel's beats, at most 2 s).
    fn delay_time(&self) -> (f32, bool) {
        let sync = self.value("sync", 0.0) >= 0.5;
        if !sync {
            return (self.value("time_ms", 350.0), false);
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a choice index"
        )]
        let beats = match self.value("division", 2.0).round().max(0.0) as usize {
            0 => 2.0,
            1 => 1.5,
            3 => 2.0 / 3.0,
            4 => 0.75,
            5 => 0.5,
            6 => 1.0 / 3.0,
            7 => 0.375,
            8 => 0.25,
            9 => 1.0 / 6.0,
            10 => 0.125,
            _ => 1.0,
        };
        let tempo = self.value("tempo_bpm", 120.0).max(1.0);
        ((60_000.0 * beats / tempo).min(2_000.0), true)
    }

    /// The input history of the view while the engine meters the insert.
    fn input_history(&self, ui: &Ui, cx: &Cx<'_>) -> Vec<Sample> {
        let Some(levels) = super::levels(cx, self.controls.fx) else {
            return Vec::new();
        };
        let sample = Sample {
            time: cx.now,
            input: highest(cx, &levels.input),
            output: highest(cx, &levels.output),
            reduction: 0.0,
            open: None,
        };
        history::record(ui, self.controls.fx.id, sample)
    }

    /// The delay's repeats as bars over time, in one lane or, with
    /// ping-pong, two (left over right). Live, a narrow bar in each repeat
    /// is the level that it carries now (see the module).
    #[allow(
        clippy::too_many_lines,
        reason = "one display: its words, its lanes and its two handles"
    )]
    fn delay(&self, ui: &Ui, cx: &mut Cx<'_>) {
        let (Some(time_desc), Some(feedback_desc)) =
            (self.param("time_ms"), self.param("feedback_percent"))
        else {
            return;
        };
        let (time, sync) = self.delay_time();
        let feedback = value_of(self.controls.values, feedback_desc);
        let gain = (feedback / 100.0).clamp(0.0, 0.95);
        let step = if gain > 0.0 {
            20.0 * gain.log10()
        } else {
            f32::NEG_INFINITY
        };
        let ping_pong = self.value("ping_pong", 0.0) >= 0.5;
        // The repeats over the floor: the first at full level.
        let levels: Vec<f32> = (0..REPEATS)
            .map(|index| {
                #[allow(clippy::cast_precision_loss, reason = "a few repeats")]
                let db = step * index as f32;
                if index == 0 { 0.0 } else { db }
            })
            .take_while(|db| *db >= REPEAT_FLOOR)
            .collect();
        let sync_words = if sync {
            let division = self.param("division").map_or_else(String::new, |desc| {
                reading(desc, value_of(self.controls.values, desc))
            });
            format!(
                " (Sync: {division} at {:.0} BPM)",
                self.value("tempo_bpm", 120.0)
            )
        } else {
            String::new()
        };
        let pong_words = if ping_pong {
            "ping-pong on: a left input's repeats alternate sides"
        } else {
            "ping-pong off"
        };
        self.describe(
            ui,
            &format!(
                "Delay repeats: one every {}{sync_words}, each {:.1} dB lower (feedback {}): {} over -48 dB; {pong_words}.",
                time_words(time),
                -step.max(-99.0),
                reading(feedback_desc, feedback),
                levels.len(),
            ),
        );
        #[allow(clippy::cast_precision_loss, reason = "a few repeats")]
        let shown = levels.len().max(2) as f32;
        let x = self.time_axis(ui, time * shown);
        let lanes: &[(&str, Rect)] = &if ping_pong {
            let half = self.rect.height() / 2.0;
            vec![
                (
                    "L",
                    Rect::from_min_size(self.rect.min, Vec2::new(self.rect.width(), half)),
                ),
                (
                    "R",
                    Rect::from_min_size(
                        self.rect.min + Vec2::new(0.0, half),
                        Vec2::new(self.rect.width(), half),
                    ),
                ),
            ]
        } else {
            vec![("L R", self.rect)]
        };
        let level = Axis::linear(REPEAT_FLOOR, 6.0);
        let marks = Self::time_marks(x.max);
        let marks: Vec<(f32, &str)> = marks
            .iter()
            .map(|(at, words)| (*at, words.as_str()))
            .collect();
        let token = if self.controls.fx.bypass {
            Token::Dim
        } else {
            Token::Text
        };
        let samples = self.input_history(ui, cx);
        let now = cx.now;
        // The level that the repeat `index` (at `db` under the first)
        // carries now: the input of its time ago, when the history holds
        // that time and the level is over the floor.
        let carried = |index: usize, db: f32| {
            #[allow(clippy::cast_precision_loss, reason = "a few repeats")]
            let at = now - f64::from(time * (index + 1) as f32) / 1_000.0;
            if samples.first().is_none_or(|first| first.time > at) {
                return None;
            }
            (samples.iter())
                .min_by(|a, b| (a.time - at).abs().total_cmp(&(b.time - at).abs()))
                .map(|sample| sample.input + db)
                .filter(|level| *level > REPEAT_FLOOR)
        };
        let mut first = None;
        for (lane, (name, rect)) in lanes.iter().enumerate() {
            let graph = Graph {
                rect: *rect,
                x,
                y: level,
            };
            // The time words come after the repeats, so no bar covers one.
            let grid: Vec<(f32, &str)> = marks.iter().map(|(at, _)| (*at, "")).collect();
            graph.paint_frame(ui, &grid, &[(0.0, "0 dB"), (-24.0, "-24")], None);
            Self::word(
                ui,
                &graph,
                rect.right_top() + Vec2::new(-space::S6, space::S4),
                Align2::RIGHT_TOP,
                name,
            );
            for (index, db) in levels.iter().enumerate() {
                // With ping-pong a left input's repeats alternate sides.
                if ping_pong && index % 2 != lane {
                    continue;
                }
                #[allow(clippy::cast_precision_loss, reason = "a few repeats")]
                let at = time * (index + 1) as f32;
                let top = graph.point(at, *db);
                let bar = Rect::from_min_max(
                    Pos2::new(top.x - 3.0, top.y),
                    Pos2::new(top.x + 3.0, rect.bottom()),
                )
                .intersect(*rect);
                ui.painter().rect_filled(bar, 1.0, token.color());
                if let Some(level) = carried(index, *db) {
                    let top = graph.point(at, level).y.max(rect.top());
                    let now = Rect::from_min_max(
                        Pos2::new(bar.left() + 1.0, top),
                        Pos2::new(bar.right() - 1.0, rect.bottom()),
                    );
                    ui.painter().rect_filled(now, 0.0, Token::Accent.color());
                }
            }
            for (at, words) in &marks {
                let x = graph.point(*at, level.min).x;
                if x > rect.left() + 1.0 && x < rect.right() - 30.0 {
                    // On a box of the graph's colour, over any bar.
                    let width = crate::theme::hardware::text_width(ui, words, Role::MonoSmall);
                    let at = Pos2::new(x + space::S2, rect.bottom() - space::S2);
                    ui.painter().rect_filled(
                        Align2::LEFT_BOTTOM
                            .anchor_size(at, Vec2::new(width, 11.0))
                            .expand(1.0),
                        1.0,
                        Token::Base.color(),
                    );
                    paint_text(
                        ui,
                        at,
                        Align2::LEFT_BOTTOM,
                        *words,
                        Role::MonoSmall,
                        Token::Dim,
                        f32::INFINITY,
                    );
                }
            }
            if lane == 0 {
                first = Some(graph);
            }
        }
        let Some(graph) = first else {
            return;
        };
        if !samples.is_empty() {
            Self::word(
                ui,
                &graph,
                graph.rect.center_top() + Vec2::new(0.0, space::S4),
                Align2::CENTER_TOP,
                "Inner bars: the repeats now, in dBFS",
            );
        }
        keep_graph(ui, self.controls.fx.id, 0, graph);
        let id = self.controls.fx.id;
        let second = if step.is_finite() {
            step.max(REPEAT_FLOOR)
        } else {
            REPEAT_FLOOR
        };
        let centers = [graph.point(time, 0.0), graph.point(time * 2.0, second)];
        // `T` on the first repeat; with Sync the tempo sets the time.
        if let Some((across, _)) = self.handle(
            ui,
            cx,
            &graph,
            (centers[0], "T", &centers),
            time_desc,
            !sync,
        ) {
            drag_set(ui, cx, id, time_desc, x.value(x.fraction(time) + across));
        }
        // `F` on the second repeat, in the left lane: its level is the
        // feedback. With ping-pong the second repeat is on the right; the
        // handle stays in the left lane at its level.
        if let Some((_, up)) = self.handle(
            ui,
            cx,
            &graph,
            (centers[1], "F", &centers),
            feedback_desc,
            true,
        ) {
            let db = level.value(level.fraction(second) + up);
            drag_set(ui, cx, id, feedback_desc, 10.0_f32.powf(db / 20.0) * 100.0);
        }
    }

    /// One period of a chorus's, flanger's or phaser's LFO.
    #[allow(
        clippy::too_many_lines,
        reason = "one display: its words and its two traces"
    )]
    fn lfo(&self, ui: &Ui) {
        let kind = self.controls.fx.kind;
        let rate = self.value("rate_hz", 1.0).max(0.001);
        let depth = self.value("depth_percent", 50.0);
        // The chorus models have their shape and the right side's phase
        // built in; the flanger and phaser have them as parameters.
        let (shape, offset, random) = if kind == FxKind::Chorus {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a choice index"
            )]
            match self.value("model", 0.0).round().max(0.0) as usize {
                1 => (Wave::Sine, 60.0, false),
                2 => (Wave::Triangle, 180.0, false),
                3 => (Wave::Triangle, 0.0, true),
                _ => (Wave::Triangle, 90.0, false),
            }
        } else {
            let shape = if self.value("shape", 0.0) >= 0.5 {
                Wave::Triangle
            } else {
                Wave::Sine
            };
            (shape, self.value("stereo_phase_deg", 0.0), false)
        };
        let period = 1_000.0 / rate;
        let shape_words = match shape {
            Wave::Sine => "sine",
            Wave::Triangle => "triangle",
        };
        let rate_words = self
            .param("rate_hz")
            .map_or_else(|| format!("{rate:.2} Hz"), |desc| reading(desc, rate));
        let depth_words = self
            .param("depth_percent")
            .map_or_else(|| format!("{depth:.0}%"), |desc| reading(desc, depth));
        let description = if random {
            format!(
                "LFO: a random drift at {rate_words} (one cycle in {}), depth {depth_words}: no fixed shape to draw.",
                time_words(period)
            )
        } else {
            format!(
                "LFO: one period of a {shape_words} at {rate_words} ({}), depth {depth_words}; the right side {offset:.0}° behind the left.",
                time_words(period)
            )
        };
        self.describe(ui, &description);
        let graph = Graph {
            rect: self.rect,
            x: Axis::linear(0.0, period),
            y: Axis::linear(-110.0, 110.0),
        };
        let quarter: Vec<(f32, String)> = [0.25, 0.5, 0.75]
            .into_iter()
            .map(|part| (period * part, time_words(period * part)))
            .collect();
        let marks: Vec<(f32, &str)> = quarter
            .iter()
            .map(|(at, words)| (*at, words.as_str()))
            .collect();
        graph.paint_frame(
            ui,
            &marks,
            &[(100.0, "+100%"), (0.0, "0"), (-100.0, "-100%")],
            Some(0.0),
        );
        keep_graph(ui, self.controls.fx.id, 0, graph);
        if random {
            Self::word(
                ui,
                &graph,
                graph.rect.center(),
                Align2::CENTER_CENTER,
                "Doubler: a random drift, no fixed shape",
            );
            return;
        }
        let trace = |shift: f32| {
            (0..=96).map(move |step| {
                let place = f32::from(u8::try_from(step).unwrap_or(0)) / 96.0;
                let phase = (place - shift / 360.0).rem_euclid(1.0);
                (place, graph.y.fraction(shape.value(phase) * depth))
            })
        };
        graph.paint_curve(ui, trace(0.0), self.stroke());
        let right: Vec<Pos2> = trace(offset)
            .map(|(across, up)| graph.at(across, up))
            .collect();
        ui.painter()
            .with_clip_rect(graph.rect)
            .add(Shape::dashed_line(
                &right,
                Stroke::new(1.5, Token::Info.color()),
                5.0,
                3.0,
            ));
        Self::word(
            ui,
            &graph,
            graph.rect.right_top() + Vec2::new(-space::S6, space::S4),
            Align2::RIGHT_TOP,
            "L solid · R dashed",
        );
    }

    /// The pitch shifter's voices at their intervals and pans.
    fn pitch(&self, ui: &Ui) {
        let voices = [("A", "voice_a"), ("B", "voice_b")].map(|(name, key)| {
            let semitones = self.value(&format!("{key}_semitones"), 0.0)
                + self.value(&format!("{key}_fine_cents"), 0.0) / 100.0;
            let pan = self.value(&format!("{key}_pan_percent"), 0.0);
            let level = self.value(&format!("{key}_level_db"), 0.0);
            (name, semitones, pan, level)
        });
        let words: Vec<String> = voices
            .iter()
            .map(|(name, semitones, pan, level)| {
                let side = match pan {
                    pan if *pan < -0.5 => format!("{:.0}% left", -pan),
                    pan if *pan > 0.5 => format!("{pan:.0}% right"),
                    _ => "centre".to_owned(),
                };
                let off = if level.is_finite() { "" } else { ", off" };
                format!("voice {name} {semitones:+.2} st at {side}{off}")
            })
            .collect();
        self.describe(
            ui,
            &format!(
                "Pitch: each voice's interval and pan: {}.",
                words.join("; ")
            ),
        );
        let graph = Graph {
            rect: self.rect,
            x: Axis::linear(-110.0, 110.0),
            // Room over +12 st for its word.
            y: Axis::linear(-14.5, 14.5),
        };
        graph.paint_frame(
            ui,
            &[(-100.0, "L"), (0.0, "C"), (100.0, "R")],
            &[
                (12.0, "+12 st"),
                (7.0, "+7"),
                (0.0, "0"),
                (-7.0, "-7"),
                (-12.0, "-12 st"),
            ],
            Some(0.0),
        );
        keep_graph(ui, self.controls.fx.id, 0, graph);
        for (name, semitones, pan, level) in voices {
            let center = graph.point(pan, semitones.clamp(-12.5, 12.5));
            let look = if level.is_finite() {
                HandleLook::On
            } else {
                HandleLook::Out
            };
            paint_handle(ui, center, name, look, false);
            paint_text(
                ui,
                center + Vec2::new(HANDLE + space::S4, 0.0),
                Align2::LEFT_CENTER,
                format!("{semitones:+.2} st"),
                Role::MonoSmall,
                Token::Text,
                graph.rect.width(),
            );
        }
    }
}

/// The shape of an LFO, as the kernels draw it: from 0 at the start of a
/// period, up first.
#[derive(Clone, Copy)]
enum Wave {
    Sine,
    Triangle,
}

impl Wave {
    /// The value at `phase` (0 to 1) of a period, from -1 to 1.
    fn value(self, phase: f32) -> f32 {
        match self {
            Self::Sine => (phase * std::f32::consts::TAU).sin(),
            Self::Triangle => {
                if phase < 0.25 {
                    4.0 * phase
                } else if phase < 0.75 {
                    2.0 - 4.0 * phase
                } else {
                    4.0 * phase - 4.0
                }
            }
        }
    }
}
