//! The metered taps: the Loudness part of the Meters screen and the
//! readings on a main bus column (`docs/ui-design.md` §5a).
//!
//! The engine measures loudness (LUFS, after BS.1770 and EBU R 128), the
//! true peak (dBTP) and the correlation of up to four taps that the show
//! names. The values are the engine's, so every client reads the same
//! numbers. LUFS is loudness, not a sound level in the room.

use std::fmt::Write as _;

use egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use lambda_model::{
    BusPreset, Edit, LoudnessMarks, LoudnessTap, MAX_LOUDNESS_TAPS, MeterTap, Show, StripRef,
};
use lambda_protocol::{LoudnessAction, LoudnessMeter, LoudnessRequest, Request};

use crate::app::{Command, Cx};
use crate::mirror::Mirror;
use crate::screens::mixer::strip_label;
use crate::theme::widgets::{action, card, dot, paint_text, section, text};
use crate::theme::{LINE, Role, Token, radius, space};

/// The bottom of the loudness scales, in LUFS and dBTP.
const FLOOR: f32 = -60.0;
/// The side of the goniometer.
const GONIOMETER: f32 = 168.0;
/// The width of the name and the readings of a tap row.
const READINGS: f32 = 360.0;
/// The loudness targets that the target action steps through, in LUFS.
const TARGETS: [Option<f32>; 6] = [
    None,
    Some(-23.0),
    Some(-24.0),
    Some(-18.0),
    Some(-16.0),
    Some(-14.0),
];
/// The true-peak limits that the limit action steps through, in dBTP.
const LIMITS: [Option<f32>; 4] = [None, Some(-1.0), Some(-2.0), Some(-3.0)];

/// True if the engine meters the metered taps.
pub fn supported(mirror: &Mirror) -> bool {
    (mirror.capabilities()).is_some_and(|capabilities| capabilities.loudness.is_some())
}

/// A tap in words: `M1 Main · Post fader`.
pub fn tap_words(show: &Show, tap: LoudnessTap) -> String {
    let name = show.strip(tap.strip).map_or("", |strip| strip.name());
    let point = match tap.tap {
        MeterTap::Input => "Input",
        MeterTap::PreFader => "Pre fader",
        MeterTap::PostFader => "Post fader",
    };
    format!("{} {name} · {point}", strip_label(show, tap.strip))
}

/// A loudness value: `-23.0`, `over` when over range (`+inf`), or `--`
/// with no value.
fn number(value: f32) -> String {
    if value == f32::INFINITY {
        "over".to_owned()
    } else if value.is_finite() && value > -200.0 {
        format!("{value:.1}")
    } else {
        "--".to_owned()
    }
}

/// The largest of a set of per-side values in dB.
fn largest(values: &[f32]) -> f32 {
    values.iter().copied().fold(f32::NEG_INFINITY, f32::max)
}

/// The Loudness part of the Meters screen: the marks, then a row per
/// metered tap with its numbers, bars and actions, and the goniometer of
/// the selected tap. `tap` is the tap choice of the screen, for "Meter".
pub fn part(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, tap: MeterTap) {
    if !supported(cx.mirror) {
        return;
    }
    section(ui, "Loudness");
    marks_row(ui, cx, show, tap);
    let taps = &show.loudness.taps;
    if taps.is_empty() {
        text(
            ui,
            "No metered tap. Select a strip, pick its tap above, and meter it.",
            Role::Body,
            Token::Dim,
        );
        return;
    }
    let selected = (cx.view.meters.loudness)
        .filter(|tap| taps.contains(tap))
        .unwrap_or(taps[0]);
    cx.mirror.watch_goniometer(selected);
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            for &tap in taps {
                let meter = cx.mirror.loudness().iter().find(|meter| meter.tap == tap);
                tap_row(ui, cx, show, tap, meter, tap == selected);
            }
        });
        ui.add_space(space::S16);
        ui.vertical(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(GONIOMETER), Sense::hover());
            let pairs = cx
                .mirror
                .goniometer(selected)
                .map(|gonio| gonio.pairs.as_slice());
            goniometer(ui, rect, pairs.unwrap_or_default(), cx.online);
            paint_text(
                ui,
                Pos2::new(rect.center().x, rect.bottom() + LINE / 2.0),
                Align2::CENTER_CENTER,
                tap_words(show, selected),
                Role::Label,
                Token::Dim,
                GONIOMETER,
            );
            ui.add_space(LINE);
        });
    });
}

/// The marks of the show, and "Meter" for the selected strip.
fn marks_row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, tap: MeterTap) {
    let marks = show.loudness.marks;
    ui.horizontal(|ui| {
        let target = marks.target_lufs.map_or("Target: none".to_owned(), |lufs| {
            format!("Target: {lufs} LUFS")
        });
        if action(ui, &target, cx.online, false)
            .on_hover_text("A mark on the loudness bars. Click for the next target.")
            .clicked()
        {
            let next = next_of(&TARGETS, marks.target_lufs);
            cx.transact(vec![Edit::SetLoudnessMarks(LoudnessMarks {
                target_lufs: next,
                ..marks
            })]);
        }
        let limit = marks
            .true_peak_db
            .map_or("True-peak limit: none".to_owned(), |db| {
                format!("True-peak limit: {db} dBTP")
            });
        if action(ui, &limit, cx.online, false)
            .on_hover_text("A mark on the true-peak bars. Click for the next limit.")
            .clicked()
        {
            let next = next_of(&LIMITS, marks.true_peak_db);
            cx.transact(vec![Edit::SetLoudnessMarks(LoudnessMarks {
                true_peak_db: next,
                ..marks
            })]);
        }
        let candidate = cx.view.selected.map(|strip| LoudnessTap { strip, tap });
        let can_add = candidate.is_some_and(|tap| !show.loudness.taps.contains(&tap))
            && show.loudness.taps.len() < MAX_LOUDNESS_TAPS;
        let label = candidate.map_or("Meter the selected strip".to_owned(), |tap| {
            format!("Meter {}", tap_words(show, tap))
        });
        if action(ui, &label, cx.online && can_add, false).clicked()
            && let Some(tap) = candidate
        {
            cx.transact(vec![Edit::SetLoudnessTap { tap, on: true }]);
            cx.view.meters.loudness = Some(tap);
        }
    });
    ui.add_space(space::S4);
}

/// The value after `current` in `values`, round to the first.
fn next_of(values: &[Option<f32>], current: Option<f32>) -> Option<f32> {
    let index = values.iter().position(|value| *value == current);
    values[index.map_or(0, |index| (index + 1) % values.len())]
}

/// One metered tap: its name, state and actions; the numbers; the bars of
/// short-term loudness, true peak and correlation. A click selects it for
/// the goniometer.
fn tap_row(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    tap: LoudnessTap,
    meter: Option<&LoudnessMeter>,
    selected: bool,
) {
    let width = READINGS + 3.0 * 120.0;
    let height = LINE * 4.0 + space::S8 * 2.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    card(ui, rect, selected);
    if response.clicked() {
        cx.view.meters.loudness = Some(tap);
    }
    let inner = rect.shrink(space::S8);
    let words = tap_words(show, tap);
    paint_text(
        ui,
        inner.left_top() + Vec2::new(0.0, LINE / 2.0),
        Align2::LEFT_CENTER,
        &words,
        Role::Strong,
        Token::Text,
        READINGS,
    );
    tap_actions(ui, cx, tap, inner, meter.is_none_or(|meter| meter.running));
    match meter {
        Some(meter) => tap_readings(ui, show, meter, inner, cx.online),
        None => {
            paint_text(
                ui,
                inner.left_top() + Vec2::new(0.0, LINE * 1.5 + space::S4),
                Align2::LEFT_CENTER,
                "Waiting for the engine.",
                Role::Label,
                Token::Dim,
                READINGS,
            );
        }
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, words.clone())
    });
}

/// The state and the actions of a tap row, at the right of its first line:
/// Start or Stop, Reset and Remove.
fn tap_actions(ui: &mut Ui, cx: &mut Cx<'_>, tap: LoudnessTap, inner: Rect, running: bool) {
    let mut actions = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("loudness-actions", tap))
            .max_rect(Rect::from_min_size(
                Pos2::new(inner.left() + READINGS, inner.top()),
                Vec2::new(inner.width() - READINGS, LINE),
            ))
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let request = |action| Command::Request(Request::Loudness(LoudnessRequest { tap, action }));
    if action(&mut actions, "Remove", cx.online, false).clicked() {
        cx.transact(vec![Edit::SetLoudnessTap { tap, on: false }]);
    }
    if action(&mut actions, "Reset", cx.online, false)
        .on_hover_text("Clears the integrated loudness, the range and the held true peak")
        .clicked()
    {
        cx.commands.push(request(LoudnessAction::Reset));
    }
    let (label, next) = if running {
        ("Stop", LoudnessAction::Stop)
    } else {
        ("Start", LoudnessAction::Start)
    };
    if action(&mut actions, label, cx.online, false)
        .on_hover_text("Stop holds the integrated loudness and the range")
        .clicked()
    {
        cx.commands.push(request(next));
    }
    let state = if running { "Running" } else { "Stopped" };
    let token = if running {
        Token::Success
    } else {
        Token::Faint
    };
    let state_left = actions.min_rect().left() - space::S8 - 64.0;
    dot(ui, Pos2::new(state_left, inner.top() + LINE / 2.0), token);
    paint_text(
        ui,
        Pos2::new(state_left + space::S8, inner.top() + LINE / 2.0),
        Align2::LEFT_CENTER,
        state,
        Role::Label,
        Token::Dim,
        64.0,
    );
}

/// The numbers and bars of a tap row, on its second to fourth lines.
fn tap_readings(ui: &Ui, show: &Show, meter: &LoudnessMeter, inner: Rect, online: bool) {
    let line = |row: f32| inner.top() + LINE * (row + 0.5) + space::S4;
    let mut readings = format!(
        "M {}  S {}  I {} LUFS   LRA {} LU",
        number(meter.momentary),
        number(meter.short_term),
        number(meter.integrated),
        number(meter.range),
    );
    if meter.dropped > 0 {
        let _ = write!(readings, "   {} frames lost", meter.dropped);
    }
    paint_text(
        ui,
        Pos2::new(inner.left(), line(1.0)),
        Align2::LEFT_CENTER,
        &readings,
        Role::Mono,
        Token::Text,
        inner.width(),
    );
    let peaks = format!(
        "TP {} dBTP   max {}{}",
        (meter.true_peak.iter().map(|db| number(*db)))
            .collect::<Vec<_>>()
            .join(" / "),
        number(largest(&meter.true_peak_max)),
        meter
            .correlation
            .map_or(String::new(), |value| format!("   Corr {value:+.2}")),
    );
    paint_text(
        ui,
        Pos2::new(inner.left(), line(2.0)),
        Align2::LEFT_CENTER,
        &peaks,
        Role::Mono,
        Token::Text,
        inner.width(),
    );
    let bars = Rect::from_min_size(
        Pos2::new(inner.left(), line(3.0) - 3.0),
        Vec2::new(inner.width(), 6.0),
    );
    let third = (bars.width() - 2.0 * space::S12) / 3.0;
    let bar = |index: f32| {
        Rect::from_min_size(
            Pos2::new(bars.left() + index * (third + space::S12), bars.top()),
            Vec2::new(third, bars.height()),
        )
    };
    let marks = show.loudness.marks;
    level_bar(ui, bar(0.0), meter.short_term, marks.target_lufs, online);
    level_bar(
        ui,
        bar(1.0),
        largest(&meter.true_peak),
        marks.true_peak_db,
        online,
    );
    if let Some(value) = meter.correlation {
        correlation_bar(ui, bar(2.0), value, online);
    }
}

/// A bar from [`FLOOR`] to 0 that fills to `value`, with `mark` as an
/// accent line. Over the mark the fill is in the warn colour.
pub fn level_bar(ui: &Ui, rect: Rect, value: f32, mark: Option<f32>, online: bool) {
    let painter = ui.painter();
    painter.rect_filled(rect, radius::CONTROL, Token::SegmentOff.color());
    let at = |db: f32| rect.left() + rect.width() * ((db - FLOOR) / -FLOOR).clamp(0.0, 1.0);
    if value.is_finite() && value > FLOOR {
        let over = mark.is_some_and(|mark| value > mark);
        let token = match (online, over) {
            (false, _) => Token::Faint,
            (true, true) => Token::Warn,
            (true, false) => Token::Text,
        };
        let fill = Rect::from_min_max(rect.min, Pos2::new(at(value), rect.bottom()));
        painter.rect_filled(fill, radius::CONTROL, token.color());
    }
    if let Some(mark) = mark {
        let x = at(mark);
        painter.vline(
            x,
            (rect.top() - 2.0)..=(rect.bottom() + 2.0),
            Stroke::new(1.5, Token::Accent.color()),
        );
    }
}

/// A bar from -1 to +1 with a centre line, that fills from the centre to
/// `value`: the text colour for a positive correlation, warn for a
/// negative one.
pub fn correlation_bar(ui: &Ui, rect: Rect, value: f32, online: bool) {
    let painter = ui.painter();
    painter.rect_filled(rect, radius::CONTROL, Token::SegmentOff.color());
    let centre = rect.center().x;
    let x = centre + rect.width() / 2.0 * value.clamp(-1.0, 1.0);
    let token = match (online, value < 0.0) {
        (false, _) => Token::Faint,
        (true, true) => Token::Warn,
        (true, false) => Token::Text,
    };
    let fill = Rect::from_min_max(
        Pos2::new(centre.min(x), rect.top()),
        Pos2::new(centre.max(x), rect.bottom()),
    );
    painter.rect_filled(fill, 0.0, token.color());
    painter.vline(
        centre,
        (rect.top() - 2.0)..=(rect.bottom() + 2.0),
        Token::Dim.hairline(),
    );
}

/// The goniometer in `rect`: the (left, right) pairs as dots, rotated by
/// 45° so a mono signal is a vertical line and an inverted side a
/// horizontal one. Each byte is a signed value, 127 = full scale.
pub fn goniometer(ui: &Ui, rect: Rect, pairs: &[u8], online: bool) {
    let painter = ui.painter();
    painter.rect_filled(rect, radius::TILE, Token::Base.color());
    painter.rect_stroke(
        rect,
        radius::TILE,
        Token::Hairline.hairline(),
        egui::StrokeKind::Inside,
    );
    let centre = rect.center();
    let half = rect.width() / 2.0 - space::S4;
    for (from, to) in [
        (Vec2::new(0.0, -half), Vec2::new(0.0, half)),
        (Vec2::new(-half, 0.0), Vec2::new(half, 0.0)),
    ] {
        painter.line_segment([centre + from, centre + to], Token::Hairline.hairline());
    }
    for (label, at) in [("M", Vec2::new(0.0, -half)), ("S", Vec2::new(half, 0.0))] {
        paint_text(
            ui,
            centre + at + Vec2::new(-space::S6, space::S6),
            Align2::CENTER_CENTER,
            label,
            Role::MonoSmall,
            Token::Dim,
            16.0,
        );
    }
    let token = if online { Token::Text } else { Token::Faint };
    let colour: Color32 = token.color().gamma_multiply(0.8);
    #[allow(
        clippy::cast_possible_wrap,
        reason = "each byte is a two's complement value"
    )]
    let value = |byte: u8| f32::from(byte as i8) / 127.0;
    for pair in pairs.chunks_exact(2) {
        let (left, right) = (value(pair[0]), value(pair[1]));
        let x = (right - left) * std::f32::consts::FRAC_1_SQRT_2;
        let y = (left + right) * std::f32::consts::FRAC_1_SQRT_2;
        let point = centre + Vec2::new(x, -y) * half;
        painter.circle_filled(point, 1.2, colour);
    }
}

/// The metered tap of a main bus, if the show meters it: the post-fader
/// tap first.
fn main_tap(show: &Show, strip: StripRef) -> Option<LoudnessTap> {
    let StripRef::Bus(id) = strip else {
        return None;
    };
    show.bus(id)
        .ok()
        .filter(|bus| bus.preset == BusPreset::Main)?;
    let taps = &show.loudness.taps;
    (taps.iter())
        .filter(|tap| tap.strip == strip)
        .max_by_key(|tap| tap.tap)
        .copied()
}

/// The readings of a main bus column when the show meters the bus: the
/// short-term loudness, and a correlation bar for a stereo bus. Nothing
/// for another strip or without the meters.
pub fn column_readings(ui: &mut Ui, cx: &Cx<'_>, show: &Show, strip: StripRef) {
    if !supported(cx.mirror) {
        return;
    }
    let Some(tap) = main_tap(show, strip) else {
        return;
    };
    let meter = cx.mirror.loudness().iter().find(|meter| meter.tap == tap);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), LINE), Sense::hover());
    let short_term = meter.map_or(f32::NEG_INFINITY, |meter| meter.short_term);
    let label = paint_text(
        ui,
        rect.left_center(),
        Align2::LEFT_CENTER,
        format!("S {}", number(short_term)),
        Role::MonoSmall,
        Token::Text,
        f32::INFINITY,
    );
    if let Some(value) = meter.and_then(|meter| meter.correlation) {
        let bar = Rect::from_min_max(
            Pos2::new(label.right() + space::S6, rect.center().y - 2.0),
            Pos2::new(rect.right(), rect.center().y + 2.0),
        );
        correlation_bar(ui, bar, value, cx.online);
    }
    response.on_hover_text("Short-term loudness (LUFS, 3 s) and correlation (-1 to +1)");
}
