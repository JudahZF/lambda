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

use egui::{
    Align2, Id, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, WidgetType,
};
use lambda_dsp::fx::pitch_detect::{
    CHROMATIC, MAJOR, ROOTS, nearest_note, scale_named, scale_step,
};
use lambda_model::{FxKind, ParamDesc, ParamKind, ParamRef, ParamValue};

use super::history::{self, Sample};
use super::{Controls, drag_set, highest, keep_graph, modifiers, reset, value_of};
use crate::app::Cx;
use crate::scale::Scale;
use crate::theme::graph::{Axis, Graph, HANDLE, HandleLook, handle_area, paint_handle};
use crate::theme::widgets::{paint_text, toggle_at};
use crate::theme::{LINE, Role, Token, radius, space};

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
            | FxKind::Rotary
            | FxKind::BassEnhancer
            | FxKind::TransientShaper
            | FxKind::VocalTuner
            | FxKind::Harmoniser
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
        FxKind::Rotary => view.rotary(ui, cx),
        FxKind::BassEnhancer => view.bass(ui, cx),
        FxKind::TransientShaper => view.transient(ui, cx),
        FxKind::VocalTuner => view.tuner(ui, cx),
        FxKind::Harmoniser => view.harmoniser(ui, cx),
        _ => {}
    }
}

/// The level axis of the decays, in dB.
const LEVEL: Axis = Axis::linear(-72.0, 6.0);
/// Its grid lines.
/// The 0 dB line has no words: the pre-delay's handle stands on it.
const LEVEL_MARKS: [(f32, &str); 4] =
    [(0.0, ""), (-20.0, "-20 dB"), (-40.0, "-40"), (-60.0, "-60")];
/// The reverb's eight early-reflection taps: their base delay in frames at
/// 48 kHz (at size 100 %) and their gain (`spec/dsp/reverb.md`, "Ambience
/// early reflections and late gain"; the left side's magnitudes).
const EARLY_TAPS: [(f32, f32); 8] = [
    (149.0, 0.17),
    (251.0, 0.145),
    (379.0, 0.125),
    (509.0, 0.105),
    (661.0, 0.09),
    (829.0, 0.075),
    (1_013.0, 0.065),
    (1_231.0, 0.055),
];
/// The sub synth's frequency axis, in Hz: from under the lowest sub to
/// over the highest 4th harmonic.
const SUB_FREQ: Axis = Axis {
    min: 12.0,
    max: 1_500.0,
    log: true,
};
/// The sub synth's level axis, in dB.
const SUB_LEVEL: Axis = Axis::linear(-36.0, 18.0);
/// The level of a sub synth handle whose level is off, a little over the
/// floor so it stays whole; a drag down to it turns the level off.
const SUB_OFF: f32 = -32.0;
/// The harmonics of the sub synth: their order, their share of the
/// harmonics level and their name (`spec/dsp/enhancer.md`).
const HARMONICS: [(f32, f32, &str); 3] =
    [(2.0, 0.5, "2nd"), (3.0, 0.35, "3rd"), (4.0, 0.15, "4th")];
/// The transient display's level axis, in dB.
const TRANSIENT_LEVEL: Axis = Axis::linear(-60.0, 30.0);
/// The time in which the transient display's hit falls by 60 dB, in ms.
const PULSE_MS: f32 = 400.0;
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

    /// The reverb's decay: the gap, the early reflections, the fall, the
    /// highs' and the lows' falls, and the wet cuts in words.
    #[allow(
        clippy::too_many_lines,
        reason = "one display: its words, its traces and its two handles"
    )]
    fn reverb(&self, ui: &Ui, cx: &mut Cx<'_>) {
        let (Some(predelay), Some(decay)) = (self.param("predelay_ms"), self.param("decay_ms"))
        else {
            return;
        };
        let pre = value_of(self.controls.values, predelay);
        let time = value_of(self.controls.values, decay);
        let damping = self.value("damping_percent", 0.0) / 100.0;
        // Hall 224 is brighter: its damping has half the effect.
        let scale = if (self.value("mode", 1.0) - 3.0).abs() < 0.5 {
            0.5
        } else {
            1.0
        };
        let highs = time * (1.0 - 0.9 * damping * scale);
        let bass = self.value("bass_decay", 1.0);
        let lows = time * bass;
        let early = self.value("early_percent", 0.0);
        let ambience = (self.value("mode", 1.0) - 4.0).abs() < 0.5;
        // Ambience has its tap bank at full level, and the early level adds
        // to it; another mode has the taps at the early level alone.
        let tap_gain = if ambience {
            1.0 + early / 100.0
        } else {
            early / 100.0
        };
        let size = self.value("size_percent", 100.0) / 100.0;
        let taps: Vec<(f32, f32)> = if tap_gain > 0.0 {
            (EARLY_TAPS.iter())
                .map(|(frames, gain)| {
                    (pre + frames / 48.0 * size, 20.0 * (gain * tap_gain).log10())
                })
                .collect()
        } else {
            Vec::new()
        };
        let damping_words = self
            .param("damping_percent")
            .map_or_else(String::new, |desc| {
                format!(" (damping {})", reading(desc, damping * 100.0))
            });
        let lows_words = match self.param("bass_decay") {
            Some(desc) if (bass - 1.0).abs() > 0.005 => format!(
                "; the lows fall to -60 dB in {} (bass decay {})",
                reading(decay, lows),
                reading(desc, bass)
            ),
            _ => String::new(),
        };
        let early_words = match (taps.first(), taps.last(), self.param("early_percent")) {
            (Some((first, _)), Some((last, _)), Some(desc)) => format!(
                "; early reflections from {} to {} after the pre-delay ({})",
                time_words(first - pre),
                time_words(last - pre),
                if ambience && early <= 0.0 {
                    "Ambience".to_owned()
                } else {
                    reading(desc, early)
                },
            ),
            _ => String::new(),
        };
        let mut cuts = Vec::new();
        if let Some(desc) = self.param("low_cut_hz") {
            let hz = value_of(self.controls.values, desc);
            if hz > 0.0 {
                cuts.push(format!("low cut {}", reading(desc, hz)));
            }
        }
        if let Some(desc) = self.param("high_cut_hz") {
            let hz = value_of(self.controls.values, desc);
            if hz < desc.max - 0.5 {
                cuts.push(format!("high cut {}", reading(desc, hz)));
            }
        }
        let cut_words = if cuts.is_empty() {
            String::new()
        } else {
            format!("; wet {}", cuts.join(", "))
        };
        self.describe(
            ui,
            &format!(
                "Reverb decay: level over time: a pre-delay of {}, then a fall to -60 dB at {} after it; the highs fall to -60 dB in {}{damping_words}{lows_words}{early_words}{cut_words}.",
                reading(predelay, pre),
                reading(decay, time),
                reading(decay, highs),
            ),
        );
        let x = self.time_axis(ui, pre + time.max(lows) * 72.0 / 60.0);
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
        let dashed = |length: f32, token: Token| {
            let line: Vec<Pos2> = fall(length)
                .into_iter()
                .map(|(across, up)| graph.at(across, up))
                .collect();
            painter.add(Shape::dashed_line(
                &line,
                Stroke::new(1.5, token.color()),
                5.0,
                3.0,
            ));
        };
        dashed(highs, Token::Info);
        if !lows_words.is_empty() {
            dashed(lows, Token::Warn);
        }
        // Each early reflection is a tick from the floor to its level.
        for (at, db) in &taps {
            let top = graph.point(*at, db.max(LEVEL.min));
            painter.vline(
                top.x,
                top.y..=graph.rect.bottom(),
                Stroke::new(1.5, Token::Accent.color()),
            );
        }
        graph.paint_curve(ui, fall(time).into_iter(), self.stroke());
        Self::word(
            ui,
            &graph,
            graph.point(pre + highs, -60.0) + Vec2::new(-space::S4, space::S4),
            Align2::RIGHT_TOP,
            "highs",
        );
        if !lows_words.is_empty() {
            Self::word(
                ui,
                &graph,
                graph.point(pre + lows, -60.0) + Vec2::new(space::S4, space::S4),
                Align2::LEFT_TOP,
                "lows",
            );
        }
        if let Some((at, db)) = (taps.iter()).max_by(|a, b| a.1.total_cmp(&b.1)) {
            Self::word(
                ui,
                &graph,
                graph.point(*at, *db) + Vec2::new(space::S6, 0.0),
                Align2::LEFT_BOTTOM,
                "early",
            );
        }
        if !cuts.is_empty() {
            Self::word(
                ui,
                &graph,
                graph.rect.right_top() + Vec2::new(-space::S6, space::S4),
                Align2::RIGHT_TOP,
                &format!("Wet {}", cuts.join(" · ")),
            );
        }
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

    /// The value of the live detail meter `key` of the effect: none while
    /// the effect is disabled, the engine sends none, or it is not a number.
    fn meter(&self, cx: &Cx<'_>, key: &str) -> Option<f32> {
        let fx = self.controls.fx;
        let id = (fx.kind.meters().iter())
            .find(|meter| meter.key == key)?
            .id
            .0;
        super::levels(cx, fx)?
            .value(id, cx.now)
            .filter(|value| value.is_finite())
    }

    /// The index and the label of the choice `key` at its value.
    fn choice(&self, key: &str) -> (usize, &'static str) {
        let Some(desc) = self.param(key) else {
            return (0, "");
        };
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a choice index"
        )]
        let index = value_of(self.controls.values, desc).round().max(0.0) as usize;
        match desc.kind {
            ParamKind::Choice(labels) if !labels.is_empty() => {
                let index = index.min(labels.len() - 1);
                (index, labels[index])
            }
            _ => (index, ""),
        }
    }

    /// The display's ground: the base fill and a hairline border.
    fn ground(&self, ui: &Ui) {
        let painter = ui.painter();
        painter.rect_filled(self.rect, radius::SMALL, Token::Base.color());
        painter.rect_stroke(
            self.rect,
            radius::SMALL,
            Token::Hairline.hairline(),
            StrokeKind::Inside,
        );
    }

    /// The rotary speaker seen from above: the horn (small, top) and the
    /// drum (large, under it) with their speed, the two mics at their
    /// spread, and at the right the speed buttons and the balance (`B`)
    /// and spread (`S`) bars.
    #[allow(
        clippy::too_many_lines,
        reason = "one display: its words, two rotors, the speed buttons and two bars"
    )]
    fn rotary(&self, ui: &Ui, cx: &mut Cx<'_>) {
        let (Some(speed_desc), Some(balance_desc), Some(spread_desc)) = (
            self.param("speed"),
            self.param("balance_percent"),
            self.param("spread_percent"),
        ) else {
            return;
        };
        let values = self.controls.values;
        let (speed, speed_word) = self.choice("speed");
        let speed = speed.min(2);
        let balance = value_of(values, balance_desc);
        let spread = value_of(values, spread_desc);
        let b = (balance / 100.0).clamp(-1.0, 1.0);
        let gains = [(1.0 + b).min(1.0), (1.0 - b).min(1.0)];
        let rates = [ROTOR_HZ[0][speed], ROTOR_HZ[1][speed]];
        let apart = 180.0 * (spread / 100.0).clamp(0.0, 1.0);
        self.describe(
            ui,
            &format!(
                "Rotary: speed {speed_word}: the horn turns at {:.1} Hz and the drum at {:.1} Hz; the mics {apart:.0}° apart (spread {}); balance {}: the horn at {:.0}%, the drum at {:.0}%.",
                rates[0],
                rates[1],
                reading(spread_desc, spread),
                reading(balance_desc, balance),
                gains[0] * 100.0,
                gains[1] * 100.0,
            ),
        );
        self.ground(ui);
        let rect = self.rect;
        let panel_width = (rect.width() * 0.42).clamp(150.0, 300.0);
        let rotors = Rect::from_min_max(
            rect.min,
            Pos2::new(rect.right() - panel_width, rect.bottom()),
        )
        .shrink(space::S8);
        let panel = Rect::from_min_max(Pos2::new(rect.right() - panel_width, rect.top()), rect.max)
            .shrink(space::S8);
        // The horn over the drum, each with its arrows over it and its
        // mics and their words under it: the two take 3.4 drum radii and
        // 56 px of rings.
        let drum_radius = ((rotors.height() - 56.0) / 3.4)
            .min(rotors.width() * 0.22)
            .max(8.0);
        let horn_radius = drum_radius * 0.7;
        let x = rotors.left() + drum_radius + 22.0;
        let horn = Pos2::new(x, rotors.top() + horn_radius + 6.0);
        let drum = Pos2::new(x, rotors.bottom() - drum_radius - 22.0);
        let live = !self.controls.fx.bypass && !self.controls.fx.disabled;
        for (index, (centre, radius)) in [(horn, horn_radius), (drum, drum_radius)]
            .into_iter()
            .enumerate()
        {
            paint_rotor(
                ui,
                (centre, radius),
                (index == 0, gains[index]),
                (speed, live),
                spread,
            );
            let name = if index == 0 { "Horn" } else { "Drum" };
            let words = if rates[index] > 0.0 {
                format!("{name} · {:.1} Hz", rates[index])
            } else {
                format!("{name} · stopped")
            };
            paint_text(
                ui,
                centre + Vec2::new(radius + 24.0, 0.0),
                Align2::LEFT_CENTER,
                words,
                Role::Label,
                Token::Text,
                rotors.right() - centre.x - radius - 24.0,
            );
        }
        // The speed: one lit button each.
        let row = crate::theme::Density::of(ui.ctx()).row();
        let gap = space::S4;
        paint_text(
            ui,
            panel.left_top(),
            Align2::LEFT_TOP,
            "Speed",
            Role::Label,
            Token::Dim,
            panel.width(),
        );
        let top = panel.top() + LINE;
        let width = (panel.width() - 2.0 * gap) / 3.0;
        for (index, label) in ["Slow", "Fast", "Stop"].into_iter().enumerate() {
            #[allow(clippy::cast_precision_loss, reason = "three buttons")]
            let left = panel.left() + (width + gap) * index as f32;
            let button = Rect::from_min_size(Pos2::new(left, top), Vec2::new(width, row));
            let on = speed == index;
            let response = toggle_at(
                ui,
                button,
                Id::new(("fx-display-speed", self.controls.fx.id, index)),
                label,
                self.controls.editable,
                on,
                Token::Accent,
            )
            .on_hover_text(format!("Speed: {label}"));
            if response.clicked() && !on {
                #[allow(clippy::cast_precision_loss, reason = "a choice index")]
                let value = index as f32;
                cx.set(
                    ParamRef::Fx(self.controls.fx.id, speed_desc.id),
                    ParamValue::Number(value),
                );
                super::sent(ui, self.controls.fx.id, speed_desc, value);
            }
        }
        // The balance and the spread: a bar each, with its handle.
        let bars = Rect::from_min_max(Pos2::new(panel.left(), top + row + gap), panel.max);
        let pitch = (bars.height() / 2.0).min(3.0 * LINE + 12.0);
        let id = self.controls.fx.id;
        let mut first = None;
        for (index, (desc, value, label, ends, axis)) in [
            (
                balance_desc,
                balance,
                "B",
                ["Drum", "Horn"],
                Axis::linear(-100.0, 100.0),
            ),
            (
                spread_desc,
                spread,
                "S",
                ["Together", "180°"],
                Axis::linear(0.0, 100.0),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            #[allow(clippy::cast_precision_loss, reason = "two bars")]
            let top = bars.top() + pitch * index as f32;
            let name = if index == 0 { "Balance" } else { "Mic spread" };
            paint_text(
                ui,
                Pos2::new(bars.left(), top),
                Align2::LEFT_TOP,
                name,
                Role::Label,
                Token::Dim,
                bars.width() / 2.0,
            );
            paint_text(
                ui,
                Pos2::new(bars.right(), top),
                Align2::RIGHT_TOP,
                reading(desc, value),
                Role::Mono,
                Token::Text,
                bars.width() / 2.0,
            );
            let track = Rect::from_min_size(
                Pos2::new(bars.left() + HANDLE, top + LINE + 2.0),
                Vec2::new(bars.width() - 2.0 * HANDLE, 2.0 * HANDLE + 2.0),
            );
            let graph = Graph {
                rect: track,
                x: axis,
                y: Axis::linear(0.0, 1.0),
            };
            let rail = Rect::from_center_size(track.center(), Vec2::new(track.width(), 3.0));
            ui.painter()
                .rect_filled(rail, radius::SMALL, Token::SegmentOff.color());
            let middle = graph.point(f32::midpoint(axis.min, axis.max), 0.5).x;
            ui.painter().vline(
                middle,
                (track.top() + 3.0)..=(track.bottom() - 3.0),
                Token::Faint.hairline(),
            );
            for (end, align) in ends.into_iter().zip([Align2::LEFT_TOP, Align2::RIGHT_TOP]) {
                let at = if align == Align2::LEFT_TOP {
                    track.left_bottom()
                } else {
                    track.right_bottom()
                };
                paint_text(
                    ui,
                    at,
                    align,
                    end,
                    Role::MonoSmall,
                    Token::Dim,
                    track.width() / 2.0,
                );
            }
            let center = graph.point(value, 0.5);
            if let Some((across, _)) = self.handle(ui, cx, &graph, (center, label, &[]), desc, true)
            {
                drag_set(ui, cx, id, desc, axis.value(axis.fraction(value) + across));
            }
            if index == 0 {
                first = Some(graph);
            }
        }
        if let Some(graph) = first {
            keep_graph(ui, id, 0, graph);
        }
    }

    /// The sub synth's band map: the bass band up to the frequency (`F`),
    /// the sub an octave under it, the 2nd to 4th harmonics over it, each a
    /// bar at its level (`S`, `H`), and the dry level as a dashed line
    /// (`D`). A level that is off has no bar.
    #[allow(
        clippy::too_many_lines,
        reason = "one display: its words, its bars and its four handles"
    )]
    fn bass(&self, ui: &Ui, cx: &mut Cx<'_>) {
        let (Some(freq), Some(sub), Some(harmonics), Some(dry)) = (
            self.param("freq_hz"),
            self.param("sub_db"),
            self.param("harmonics_db"),
            self.param("dry_db"),
        ) else {
            return;
        };
        let values = self.controls.values;
        let (hz, sub_db, harm_db, dry_db) = (
            value_of(values, freq),
            value_of(values, sub),
            value_of(values, harmonics),
            value_of(values, dry),
        );
        let harmonic_words: Vec<String> = HARMONICS
            .iter()
            .map(|(order, _, name)| format!("{name} {:.0} Hz", hz * order))
            .collect();
        self.describe(
            ui,
            &format!(
                "Sub Synth: the bass band up to {}; the sub an octave under it, at {:.0} Hz, at {}; the harmonics ({}) from {}; the dry signal at {}.",
                reading(freq, hz),
                hz / 2.0,
                reading(sub, sub_db),
                harmonic_words.join(", "),
                reading(harmonics, harm_db),
                reading(dry, dry_db),
            ),
        );
        let graph = Graph {
            rect: self.rect,
            x: SUB_FREQ,
            y: SUB_LEVEL,
        };
        graph.paint_frame(
            ui,
            &[
                (20.0, "20 Hz"),
                (50.0, "50"),
                (100.0, "100"),
                (200.0, "200"),
                (500.0, "500"),
                (1_000.0, "1k"),
            ],
            &[(12.0, "+12"), (0.0, "0 dB"), (-12.0, "-12"), (-24.0, "-24")],
            Some(0.0),
        );
        keep_graph(ui, self.controls.fx.id, 0, graph);
        let painter = ui.painter().with_clip_rect(graph.rect);
        let cutoff = graph.point(hz, 0.0).x;
        painter.rect_filled(
            Rect::from_min_max(
                graph.rect.left_top(),
                Pos2::new(cutoff, graph.rect.bottom()),
            ),
            0.0,
            Token::HoverFill.color().gamma_multiply(0.35),
        );
        painter.vline(
            cutoff,
            graph.rect.y_range(),
            Stroke::new(1.5, Token::Accent.color()),
        );
        Self::word(
            ui,
            &graph,
            Pos2::new(cutoff - space::S4, graph.rect.bottom() - space::S16),
            Align2::RIGHT_BOTTOM,
            "band",
        );
        if dry_db.is_finite() {
            let y = graph.point(hz, dry_db).y;
            painter.add(Shape::dashed_line(
                &[
                    Pos2::new(graph.rect.left(), y),
                    Pos2::new(graph.rect.right(), y),
                ],
                Stroke::new(1.5, Token::Dim.color()),
                5.0,
                3.0,
            ));
        }
        Self::word(
            ui,
            &graph,
            Pos2::new(
                graph.rect.right() - 3.0 * HANDLE,
                graph.point(hz, dry_db.max(SUB_LEVEL.min)).y - space::S4,
            ),
            Align2::RIGHT_BOTTOM,
            &format!("Dry {}", reading(dry, dry_db)),
        );
        let token = if self.controls.fx.bypass {
            Token::Dim
        } else {
            Token::Text
        };
        // One bar at `at` Hz up to `db`, its name over it; an outline at
        // the floor where the level is off.
        let bar = |at: f32, db: f32, name: &str, colour: Token| {
            let x = graph.point(at, 0.0).x;
            if db.is_finite() {
                let top = graph
                    .point(at, db)
                    .y
                    .clamp(graph.rect.top(), graph.rect.bottom());
                let bar = Rect::from_min_max(
                    Pos2::new(x - 5.0, top),
                    Pos2::new(x + 5.0, graph.rect.bottom()),
                );
                painter.rect_filled(bar, 1.0, colour.color());
                Self::word(
                    ui,
                    &graph,
                    Pos2::new(x, top - space::S2),
                    Align2::CENTER_BOTTOM,
                    name,
                );
            } else {
                let rest = Rect::from_min_max(
                    Pos2::new(x - 5.0, graph.rect.bottom() - 8.0),
                    Pos2::new(x + 5.0, graph.rect.bottom()),
                );
                painter.rect_stroke(rest, 1.0, Token::Faint.hairline(), StrokeKind::Inside);
                Self::word(
                    ui,
                    &graph,
                    Pos2::new(x, rest.top() - space::S2),
                    Align2::CENTER_BOTTOM,
                    &format!("{name} off"),
                );
            }
        };
        bar(hz / 2.0, sub_db, "Sub", Token::Info);
        for (order, share, name) in HARMONICS {
            bar(hz * order, harm_db + 20.0 * share.log10(), name, token);
        }
        // `H` stands on the 2nd harmonic: its bar is the harmonics level
        // less 6 dB.
        let second = 20.0 * HARMONICS[0].1.log10();
        let floor = SUB_OFF;
        let id = self.controls.fx.id;
        let centers = [
            graph.point(hz, 15.0),
            graph.point(hz / 2.0, sub_db.max(floor)),
            graph.point(hz * 2.0, (harm_db + second).max(floor)),
            graph.point(1_250.0, dry_db.max(floor)),
        ];
        if let Some((across, _)) =
            self.handle(ui, cx, &graph, (centers[0], "F", &centers), freq, true)
        {
            drag_set(
                ui,
                cx,
                id,
                freq,
                SUB_FREQ.value(SUB_FREQ.fraction(hz) + across),
            );
        }
        for (center, label, desc, value, offset) in [
            (centers[1], "S", sub, sub_db, 0.0),
            (centers[2], "H", harmonics, harm_db, second),
            (centers[3], "D", dry, dry_db, 0.0),
        ] {
            if let Some((_, up)) =
                self.handle(ui, cx, &graph, (center, label, &centers), desc, true)
            {
                let start = SUB_LEVEL.fraction((value + offset).max(floor));
                let moved = SUB_LEVEL.value(start + up);
                // Down to the floor is off.
                let new = if moved <= floor + 0.5 {
                    desc.min
                } else {
                    moved - offset
                };
                drag_set(ui, cx, id, desc, new);
            }
        }
    }

    /// The transient shaper's envelope: a drum hit as it comes in (dashed)
    /// and as it goes out (solid). The attack gain starts at the attack and
    /// falls with the attack time (`A`, one attack time after the onset);
    /// the sustain gain grows on the tail (`S`). The live gain change is in
    /// words at the top right.
    #[allow(
        clippy::too_many_lines,
        reason = "one display: its words, two traces and two handles"
    )]
    fn transient(&self, ui: &Ui, cx: &mut Cx<'_>) {
        let (Some(attack), Some(sustain), Some(time)) = (
            self.param("attack_db"),
            self.param("sustain_db"),
            self.param("attack_time_ms"),
        ) else {
            return;
        };
        let values = self.controls.values;
        let (a, s, t) = (
            value_of(values, attack),
            value_of(values, sustain),
            value_of(values, time).max(0.1),
        );
        // The sustain's growth time: the illustration's, slower than the
        // attack's fall.
        let grow = (4.0 * t).max(40.0);
        let pulse = |ms: f32| -60.0 * ms / PULSE_MS;
        let gain = |ms: f32| a * (-ms / t).exp() + s * (1.0 - (-ms / grow).exp());
        self.describe(
            ui,
            &format!(
                "Transient shaper: a hit's level over time, dashed as it comes in and solid as it goes out: the attack {} falls with the attack time {} (to {:+.1} dB after one attack time); the sustain {} grows on the tail.",
                reading(attack, a),
                reading(time, t),
                a / std::f32::consts::E,
                reading(sustain, s),
            ),
        );
        let x = self.time_axis(ui, (8.0 * t).max(300.0));
        let graph = Graph {
            rect: self.rect,
            x,
            y: TRANSIENT_LEVEL,
        };
        self.frame(
            ui,
            &graph,
            &[
                (24.0, "+24"),
                (12.0, "+12"),
                (0.0, "0 dB"),
                (-24.0, "-24"),
                (-48.0, "-48"),
            ],
        );
        let points = |shaped: bool| {
            let mut line = vec![(0.0, 0.0)];
            line.extend((0..=96u8).map(|step| {
                let ms = x.max * f32::from(step) / 96.0;
                let db = pulse(ms) + if shaped { gain(ms) } else { 0.0 };
                (x.fraction(ms), TRANSIENT_LEVEL.fraction(db))
            }));
            line
        };
        let original: Vec<Pos2> = points(false)
            .into_iter()
            .map(|(across, up)| graph.at(across, up))
            .collect();
        ui.painter()
            .with_clip_rect(graph.rect)
            .add(Shape::dashed_line(
                &original,
                Stroke::new(1.5, Token::Info.color()),
                5.0,
                3.0,
            ));
        graph.paint_curve(ui, points(true).into_iter(), self.stroke());
        Self::word(
            ui,
            &graph,
            graph.rect.left_bottom() + Vec2::new(space::S4, -space::S16),
            Align2::LEFT_BOTTOM,
            "in dashed · out solid",
        );
        // The live gain change, from the engine's reduction meter.
        if super::levels(cx, self.controls.fx).is_some() {
            let cut = super::reduction(cx, self.controls.fx);
            Self::word(
                ui,
                &graph,
                graph.rect.right_top() + Vec2::new(-space::S6, space::S4),
                Align2::RIGHT_TOP,
                &format!("Live cut {cut:.1} dB"),
            );
        }
        let id = self.controls.fx.id;
        let tail = x.max * 0.7;
        let a_at = pulse(t) + gain(t);
        let s_at = pulse(tail) + gain(tail);
        let centers = [graph.point(t, a_at), graph.point(tail, s_at)];
        if let Some((across, up)) =
            self.handle(ui, cx, &graph, (centers[0], "A", &centers), attack, true)
        {
            let lifted = TRANSIENT_LEVEL.value(TRANSIENT_LEVEL.fraction(a_at) + up) - a_at;
            let mut moves = Vec::new();
            if up.abs() > f32::EPSILON {
                moves.push((attack, a + lifted * std::f32::consts::E));
            }
            if across.abs() > f32::EPSILON {
                moves.push((time, x.value(x.fraction(t) + across)));
            }
            super::drag_set_all(ui, cx, id, &moves);
        }
        if let Some((_, up)) =
            self.handle(ui, cx, &graph, (centers[1], "S", &centers), sustain, true)
        {
            let lifted = TRANSIENT_LEVEL.value(TRANSIENT_LEVEL.fraction(s_at) + up) - s_at;
            let share = (1.0 - (-tail / grow).exp()).max(0.1);
            drag_set(ui, cx, id, sustain, s + lifted / share);
        }
    }

    /// The vocal tuner's live pitch: the detected note and the target note
    /// in large words, the correction on a meter from -50 to +50 cents,
    /// and an octave of keys with the root's scale tinted and the target
    /// note lit. With no voice (or no live value) it rests.
    #[allow(
        clippy::too_many_lines,
        reason = "one display: its words, the readout, the meter and the keys"
    )]
    fn tuner(&self, ui: &Ui, cx: &Cx<'_>) {
        let (_, mode) = self.choice("mode");
        let (root, root_word) = self.choice("root");
        let (_, scale_word) = self.choice("scale");
        let classes = scale_named(scale_word).unwrap_or(CHROMATIC);
        let live = super::levels(cx, self.controls.fx).is_some();
        let detected = self.meter(cx, "detected_midi").filter(|midi| *midi > 0.5);
        let target = detected.and(self.meter(cx, "target_midi").filter(|midi| *midi > 0.5));
        let cents = detected.and(self.meter(cx, "correction_cents"));
        #[allow(clippy::cast_possible_truncation, reason = "a MIDI note")]
        let note = |midi: f32| midi.round() as i32;
        let readout = match detected {
            Some(midi) => format!(
                "{} \u{2192} {}",
                note_name(note(midi)),
                target.map_or_else(|| "\u{2014}".to_owned(), |midi| note_name(note(midi)))
            ),
            None if live => "Unvoiced".to_owned(),
            None => "\u{2014}".to_owned(),
        };
        let cents_words = cents.map_or_else(String::new, |cents| format!("{cents:+.0}\u{a2}"));
        let live_words = match (detected, cents) {
            (Some(_), Some(cents)) => format!("{readout}, a correction of {cents:+.0} cents"),
            (Some(_), None) => readout.clone(),
            (None, _) if live => "no voice".to_owned(),
            (None, _) => "no live pitch".to_owned(),
        };
        self.describe(
            ui,
            &format!("Vocal Tuner: {mode} mode, {root_word} {scale_word}; now {live_words}."),
        );
        self.ground(ui);
        let rect = self.rect.shrink(space::S8);
        let token = if detected.is_some() {
            Token::Text
        } else {
            Token::Dim
        };
        // The readout, large, with the key under it.
        let mut font = Role::Wordmark.font();
        font.size = (rect.height() * 0.2).clamp(16.0, 30.0);
        let readout_rect = ui.painter().text(
            Pos2::new(rect.center().x, rect.top()),
            Align2::CENTER_TOP,
            &readout,
            font,
            token.color(),
        );
        paint_text(
            ui,
            rect.left_top(),
            Align2::LEFT_TOP,
            format!("{mode} · {root_word} {scale_word}"),
            Role::Label,
            Token::Dim,
            rect.width() / 3.0,
        );
        // The cents meter: -50 to +50, the bar from 0 to the correction.
        let meter = Rect::from_min_size(
            Pos2::new(rect.left() + 40.0, readout_rect.bottom() + space::S8),
            Vec2::new((rect.width() - 80.0).max(40.0), 10.0),
        );
        let cents_axis = Axis::linear(-50.0, 50.0);
        let at = |value: f32| {
            meter.left() + meter.width() * cents_axis.fraction(value.clamp(-50.0, 50.0))
        };
        let painter = ui.painter();
        painter.rect_filled(meter, radius::SMALL, Token::SegmentOff.color());
        for (value, words) in [
            (-50.0, "-50\u{a2}"),
            (-25.0, ""),
            (0.0, "0"),
            (25.0, ""),
            (50.0, "+50\u{a2}"),
        ] {
            painter.vline(
                at(value),
                (meter.bottom())..=(meter.bottom() + 4.0),
                Token::Dim.hairline(),
            );
            if !words.is_empty() {
                paint_text(
                    ui,
                    Pos2::new(at(value), meter.bottom() + 4.0),
                    Align2::CENTER_TOP,
                    words,
                    Role::MonoSmall,
                    Token::Dim,
                    60.0,
                );
            }
        }
        if let Some(cents) = cents {
            let (from, to) = (at(0.0), at(cents));
            painter.rect_filled(
                Rect::from_x_y_ranges(from.min(to)..=from.max(to), meter.y_range()),
                radius::SMALL,
                Token::Accent.color(),
            );
            painter.vline(
                to,
                (meter.top() - 3.0)..=(meter.bottom() + 3.0),
                Stroke::new(2.0, Token::Text.color()),
            );
            paint_text(
                ui,
                Pos2::new(meter.right() + space::S6, meter.center().y),
                Align2::LEFT_CENTER,
                &cents_words,
                Role::Mono,
                Token::Text,
                40.0,
            );
        }
        // The keys of one octave from C.
        let keys_top = meter.bottom() + LINE + space::S8;
        let keys = Rect::from_min_max(
            Pos2::new(rect.left(), keys_top),
            Pos2::new(rect.right(), rect.bottom() - LINE),
        );
        if keys.height() >= 16.0 {
            let lit = target.map(|midi| note(midi).rem_euclid(12));
            paint_keys(ui, keys, (classes, root), lit);
            paint_text(
                ui,
                Pos2::new(keys.left(), rect.bottom()),
                Align2::LEFT_BOTTOM,
                format!(
                    "{root_word} {scale_word}: the scale's keys tinted, the root marked, the target note lit"
                ),
                Role::Label,
                Token::Dim,
                keys.width(),
            );
        }
    }

    /// The harmoniser's voices at their interval (up: scale steps in
    /// `AutoKey`, semitones in `Fixed`) and their pan (across), dim when a
    /// voice is off, with the note that each one sings while the input is
    /// voiced; the mode, the key and the input note at the top right.
    #[allow(
        clippy::too_many_lines,
        reason = "one display: its words, its frame and four voices"
    )]
    fn harmoniser(&self, ui: &Ui, cx: &Cx<'_>) {
        let (mode, mode_word) = self.choice("mode");
        let auto = mode == 0;
        let (root, root_word) = self.choice("root");
        let (_, scale_word) = self.choice("scale");
        let classes = scale_named(scale_word).unwrap_or(MAJOR);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_possible_wrap,
            reason = "a pitch class and a MIDI note"
        )]
        let (root, rounded) = (root as i32, |midi: f32| midi.round() as i32);
        let detected = self.meter(cx, "detected_midi").filter(|midi| *midi > 0.5);
        // The input note that the voices move from (`spec/dsp/harmoniser.md`).
        let held = detected.map(|midi| {
            if auto {
                nearest_note(classes, root, midi)
            } else {
                rounded(midi)
            }
        });
        let unit = if auto { "steps" } else { "st" };
        let voices: Vec<(usize, i32, f32, bool)> = (1..=4usize)
            .map(|n| {
                let interval = rounded(self.value(&format!("voice{n}_interval"), 0.0));
                let pan = self.value(&format!("voice{n}_pan_percent"), 0.0);
                let on = self.value(&format!("voice{n}_level_db"), 0.0).is_finite();
                (n, interval, pan, on)
            })
            .collect();
        let sung = |interval: i32| {
            held.map(|note| {
                if auto {
                    scale_step(classes, root, note, interval)
                } else {
                    note + interval
                }
            })
        };
        let key_words = if auto {
            format!("{mode_word} in {root_word} {scale_word}")
        } else {
            mode_word.to_owned()
        };
        let input_words =
            detected.map_or_else(|| "\u{2014}".to_owned(), |midi| note_name(rounded(midi)));
        let voice_words: Vec<String> = voices
            .iter()
            .map(|(n, interval, pan, on)| {
                if !on {
                    return format!("voice {n} off");
                }
                let side = match pan {
                    pan if *pan < -0.5 => format!("{:.0}% left", -pan),
                    pan if *pan > 0.5 => format!("{pan:.0}% right"),
                    _ => "centre".to_owned(),
                };
                let note = sung(*interval)
                    .map_or_else(String::new, |note| format!(" ({})", note_name(note)));
                format!("voice {n} {interval:+} {unit}{note} at {side}")
            })
            .collect();
        self.describe(
            ui,
            &format!(
                "Harmoniser: {key_words}, input {input_words}: {}.",
                voice_words.join("; ")
            ),
        );
        let graph = Graph {
            rect: self.rect,
            x: Axis::linear(-110.0, 110.0),
            y: Axis::linear(-14.5, 14.5),
        };
        let top_words = format!("+12 {unit}");
        let low_words = format!("-12 {unit}");
        graph.paint_frame(
            ui,
            &[(-100.0, "L"), (0.0, "C"), (100.0, "R")],
            &[
                (12.0, top_words.as_str()),
                (7.0, "+7"),
                (0.0, "0"),
                (-7.0, "-7"),
                (-12.0, low_words.as_str()),
            ],
            Some(0.0),
        );
        keep_graph(ui, self.controls.fx.id, 0, graph);
        Self::word(
            ui,
            &graph,
            graph.rect.right_top() + Vec2::new(-space::S6, space::S4),
            Align2::RIGHT_TOP,
            &format!("{key_words} · In {input_words}"),
        );
        #[allow(clippy::cast_precision_loss, reason = "an interval of at most 12")]
        for (n, interval, pan, on) in voices {
            let center = graph.point(pan, (interval as f32).clamp(-12.5, 12.5));
            let look = if on { HandleLook::On } else { HandleLook::Out };
            paint_handle(ui, center, &n.to_string(), look, false);
            let note = sung(interval)
                .map_or_else(String::new, |note| format!(" \u{2192} {}", note_name(note)));
            paint_text(
                ui,
                center + Vec2::new(HANDLE + space::S4, 0.0),
                Align2::LEFT_CENTER,
                format!("V{n} {interval:+}{note}"),
                Role::MonoSmall,
                if on { Token::Text } else { Token::Faint },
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

/// The rotor rates of the rotary speaker at Slow, Fast and Stop, in Hz:
/// the horn's, then the drum's (`spec/dsp/rotary.md`).
const ROTOR_HZ: [[f32; 3]; 2] = [[0.8, 6.7, 0.0], [0.7, 5.9, 0.0]];

/// A rotor of the rotary speaker seen from above at `centre`, `radius`
/// across: its housing, its body at the angle after a reset (the horn's
/// two bells, the drum's baffle), bright by its `gain` in the balance;
/// arrows round it for its speed (one at Slow, three at Fast, none at
/// Stop; dim while the effect does not act); and the two mics in front of
/// it at their `spread` (in %), the arc between them in the info colour.
fn paint_rotor(
    ui: &Ui,
    (centre, radius): (Pos2, f32),
    (horn, gain): (bool, f32),
    (speed, live): (usize, bool),
    spread: f32,
) {
    use std::f32::consts::{FRAC_PI_2, PI, TAU};
    let painter = ui.painter();
    painter.circle_stroke(centre, radius, Token::Faint.hairline());
    let body = Token::Text
        .color()
        .gamma_multiply(0.2 + 0.6 * gain.clamp(0.0, 1.0));
    if horn {
        // The horn: a tube across with a bell at each end (one is the
        // dummy that balances it).
        let along = Vec2::X * radius;
        let across = Vec2::Y * radius;
        painter.line_segment(
            [centre - along * 0.7, centre + along * 0.7],
            Stroke::new(3.0, body),
        );
        for (end, size) in [(1.0, 0.32), (-1.0, 0.2)] {
            let tip = centre + along * 0.95 * end;
            painter.add(Shape::convex_polygon(
                vec![
                    tip + across * size,
                    tip - across * size,
                    centre + along * 0.55 * end,
                ],
                body,
                Stroke::NONE,
            ));
        }
    } else {
        // The drum: a half disc, its baffle, at a quarter turn.
        let points: Vec<Pos2> = (0..=16u8)
            .map(|step| {
                let angle = PI * f32::from(step) / 16.0;
                centre + radius * 0.85 * Vec2::angled(angle)
            })
            .collect();
        painter.add(Shape::convex_polygon(points, body, Stroke::NONE));
    }
    let arrows = [1usize, 3, 0][speed.min(2)];
    let colour = if live {
        Token::Accent.color()
    } else {
        Token::Dim.color()
    };
    for arrow in 0..arrows {
        #[allow(clippy::cast_precision_loss, reason = "three arrows")]
        let start = -FRAC_PI_2 + TAU * arrow as f32 / 3.0;
        let ring = radius + 5.0;
        let arc: Vec<Pos2> = (0..=10u8)
            .map(|step| centre + ring * Vec2::angled(start + 0.9 * f32::from(step) / 10.0))
            .collect();
        let end = start + 0.9;
        let tip = centre + ring * Vec2::angled(end);
        let ahead = Vec2::angled(end + FRAC_PI_2);
        let out = Vec2::angled(end);
        painter.add(Shape::line(arc, Stroke::new(1.5, colour)));
        painter.add(Shape::convex_polygon(
            vec![tip + ahead * 5.0, tip + out * 3.5, tip - out * 3.5],
            colour,
            Stroke::NONE,
        ));
    }
    // The mics in front (down): left at +phi, right at -phi from the
    // front, phi a quarter turn at 100 %.
    let phi = FRAC_PI_2 * (spread / 100.0).clamp(0.0, 1.0);
    let ring = radius + 12.0;
    let arc: Vec<Pos2> = (0..=16u8)
        .map(|step| {
            let angle = FRAC_PI_2 - phi + 2.0 * phi * f32::from(step) / 16.0;
            centre + ring * Vec2::angled(angle)
        })
        .collect();
    painter.add(Shape::line(arc, Stroke::new(1.5, Token::Info.color())));
    for (side, angle) in [("L", FRAC_PI_2 + phi), ("R", FRAC_PI_2 - phi)] {
        let mic = centre + ring * Vec2::angled(angle);
        painter.circle_filled(mic, 3.5, Token::Info.color());
        paint_text(
            ui,
            centre + (ring + 9.0) * Vec2::angled(angle),
            Align2::CENTER_CENTER,
            side,
            Role::MonoSmall,
            Token::Info,
            20.0,
        );
    }
}

/// The name of the MIDI note `note`: `A4` for 69.
fn note_name(note: i32) -> String {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a pitch class"
    )]
    let class = ROOTS[note.rem_euclid(12) as usize];
    format!("{class}{}", note.div_euclid(12) - 1)
}

/// One octave of keys from C in `rect`: the notes of `scale` on `root`
/// tinted, the root marked with a dot, and the pitch class `lit` filled
/// with the accent.
fn paint_keys(ui: &Ui, rect: Rect, (scale, root): (&[i32], usize), lit: Option<i32>) {
    // The white keys' classes, and each black key's class with the white
    // key that it stands after.
    const WHITE: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];
    const BLACK: [(i32, f32); 5] = [(1, 1.0), (3, 2.0), (6, 4.0), (8, 5.0), (10, 6.0)];
    #[allow(
        clippy::cast_possible_wrap,
        clippy::cast_possible_truncation,
        reason = "a pitch class"
    )]
    let root = root as i32;
    let in_scale = |class: i32| (scale.iter()).any(|step| (root + step).rem_euclid(12) == class);
    let painter = ui.painter();
    let width = rect.width() / 7.0;
    let fill = |class: i32, black: bool| {
        if lit == Some(class) {
            Token::Accent.color()
        } else if in_scale(class) {
            Token::Info
                .color()
                .gamma_multiply(if black { 0.7 } else { 0.45 })
        } else if black {
            Token::Base.color()
        } else {
            Token::SegmentOff.color()
        }
    };
    let mut places = Vec::new();
    for (index, class) in WHITE.iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "seven keys")]
        let key = Rect::from_min_size(
            Pos2::new(rect.left() + width * index as f32, rect.top()),
            Vec2::new(width - 1.0, rect.height()),
        );
        painter.rect_filled(key, radius::SMALL, fill(*class, false));
        painter.rect_stroke(
            key,
            radius::SMALL,
            Token::Hairline.hairline(),
            StrokeKind::Inside,
        );
        places.push((*class, Pos2::new(key.center().x, key.bottom() - 7.0)));
    }
    for (class, after) in BLACK {
        let key = Rect::from_center_size(
            Pos2::new(
                rect.left() + width * after,
                rect.top() + rect.height() * 0.3,
            ),
            Vec2::new(width * 0.6, rect.height() * 0.6),
        );
        painter.rect_filled(key, radius::SMALL, fill(class, true));
        painter.rect_stroke(
            key,
            radius::SMALL,
            Token::Faint.hairline(),
            StrokeKind::Inside,
        );
        places.push((class, Pos2::new(key.center().x, key.bottom() - 6.0)));
    }
    if let Some((_, at)) = places.iter().find(|(class, _)| *class == root) {
        painter.circle_filled(*at, 3.0, Token::Text.color());
        painter.circle_stroke(*at, 3.0, Stroke::new(1.0, Token::Base.color()));
    }
}
