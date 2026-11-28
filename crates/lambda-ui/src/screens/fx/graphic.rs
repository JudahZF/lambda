//! The graphic EQ view: a vertical fader for each band, with the band
//! frequency under it, the response curve behind the faders, the analyser
//! behind them and the meters beside them; Flat (two steps) over the bank,
//! which sets every band to 0 dB in one parameter request, and the Curve
//! choice beside it (the shape of every band, which the curve follows; in
//! the Output block where the row does not hold it); the output in a block
//! under the bank. The band faders stay faders: that is what a graphic EQ
//! is.
//!
//! The bank fills the width with bands from [`MIN_BAND`] (a finger's width
//! in touch mode) to [`MAX_BAND`] wide, and the height that the block
//! leaves; where the bands do not fit, it scrolls across. A fader reads as
//! a fader at every value: a track, and a thumb with a line across it,
//! painted over the curve. It acts as the editors' value boxes do: a drag
//! up and down (Shift: finely), the wheel, a double click (or Ctrl-click)
//! resets it, and with the focus the arrow keys step it; in touch mode a
//! touch brings it to the touch-and-slide fader. Its accessible name is its
//! parameter's, its value the number and the reading. A band's gain is its
//! group's dB parameter, ±12 dB (`spec/dsp/graphic_eq.md`).

use egui::{Align2, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo};
use lambda_model::{FxInstance, ParamDesc, ParamId, ParamKind, ParamRef, ParamSet, ParamValue};
use lambda_protocol::Request;

use super::blocks::Block;
use super::eq::{self, Band, point_hz};
use super::{Controls, drag_set, in_group, keep_graph, modifiers, rate, reset, value_of, values};
use crate::app::{Armed, Command, Cx};
use crate::scale::Scale;
use crate::theme::graph::{Axis, Graph};
use crate::theme::hardware::text_width;
use crate::theme::knob::key_step;
use crate::theme::rotary::wheel_notches;
use crate::theme::widgets::{action_width, choice, focus_outline, paint_text, two_step};
use crate::theme::{Density, LINE, Role, TOUCH, Token, radius, space};

/// The narrowest band before the bank scrolls, with a mouse, and the
/// widest.
const MIN_BAND: f32 = 18.0;
const MAX_BAND: f32 = 64.0;
/// The lowest bank of faders.
const LEAST: f32 = 140.0;
/// The gain axis of the faders and the curve, in dB: a band's range.
const GAIN: Axis = Axis::linear(-12.0, 12.0);
/// The grid lines of the gain axis.
const GAIN_MARKS: [(f32, &str); 7] = [
    (-9.0, "-9"),
    (-6.0, "-6"),
    (-3.0, "-3"),
    (0.0, "0"),
    (3.0, "+3"),
    (6.0, "+6"),
    (9.0, "+9"),
];
/// The gain grid lines in the bank; their words are in [`AXIS`].
const GAIN_LINES: [(f32, &str); 7] = [
    (-9.0, ""),
    (-6.0, ""),
    (-3.0, ""),
    (0.0, ""),
    (3.0, ""),
    (6.0, ""),
    (9.0, ""),
];
/// The margin at each side of the bank for the gain words (left) and the
/// analyser's dBFS words (right).
const AXIS: f32 = 24.0;
/// The notches of the wheel that move a fader over its whole range.
const NOTCHES: f32 = 48.0;

/// The graphic EQ view of a running instance.
#[allow(
    clippy::too_many_lines,
    reason = "one view: Flat, the axes in their margins, the legend and the bank"
)]
pub(super) fn view(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) {
    let values = values(ui, fx);
    let controls = Controls {
        fx,
        values: &values,
        editable,
    };
    let Some(curves) = eq::cached(ui, fx.id, fx.kind, &values, rate(cx)) else {
        let samples = super::history::record_levels(ui, cx, fx);
        super::sections_view(ui, cx, &controls, (&samples, &[]));
        return;
    };
    let count = curves.band_hz.len();
    let gains: Vec<&ParamDesc> = (0..count)
        .filter_map(|band| Band::of(fx.kind, band, count).gain)
        .collect();
    let least_band = match Density::of(ui.ctx()) {
        Density::Mouse => MIN_BAND,
        Density::Touch => TOUCH,
    };
    // The curve choice stands beside Flat where the row holds both; else
    // it is in the Output block.
    let flat_label = "Confirm flat: all bands to 0 dB";
    let top_width = if ui.available_width() < super::STACK {
        ui.available_width()
    } else {
        ui.available_width() - super::meter_width(ui, fx) - space::S16
    };
    let curve = (fx.kind.params().iter())
        .find(|desc| desc.key == "curve")
        .and_then(|desc| match desc.kind {
            ParamKind::Choice(labels) => Some((desc, labels)),
            _ => None,
        })
        .filter(|(_, labels)| {
            action_width(ui, flat_label) + space::S8 + choice_width(ui, labels) <= top_width
        });
    let cells = in_group(fx.kind, None)
        .filter(|desc| curve.is_none_or(|(curve, _)| curve.id != desc.id))
        .collect();
    let blocks = vec![Block::section("Output", cells)];
    let mut top = |ui: &mut Ui, cx: &mut Cx<'_>, rect: Rect| {
        // Flat over the bank, at its left.
        let row = Density::of(ui.ctx()).control();
        let flat_rect = Rect::from_min_size(rect.min, Vec2::new(action_width(ui, flat_label), row));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(flat_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let flat = two_step(
            &mut child,
            &mut cx.view.armed,
            Armed::FlatGraphicEq(fx.id),
            "Flat",
            flat_label,
            editable,
        );
        if flat {
            for desc in &gains {
                super::sent(ui, fx.id, desc, 0.0);
            }
            let sets = gains
                .iter()
                .map(|desc| ParamSet {
                    target: ParamRef::Fx(fx.id, desc.id),
                    value: ParamValue::Number(0.0),
                    ramp: None,
                })
                .collect();
            cx.commands.push(Command::Request(Request::Set(sets)));
        }
        // The curve beside Flat: the shape of every band's bell, which
        // the response behind the faders follows.
        let mut used = action_width(ui, flat_label);
        if let Some((desc, labels)) = curve {
            let place = Rect::from_min_max(
                Pos2::new(rect.left() + used + space::S8, rect.top()),
                Pos2::new(rect.right(), rect.top() + row),
            );
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(place)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a choice index"
            )]
            let index = value_of(&values, desc).round().max(0.0) as usize;
            if let Some(picked) = choice(&mut child, labels, Some(index), editable) {
                #[allow(clippy::cast_precision_loss, reason = "a choice index")]
                let value = picked as f32;
                cx.set(ParamRef::Fx(fx.id, desc.id), ParamValue::Number(value));
                super::sent(ui, fx.id, desc, value);
            }
            used += space::S8 + child.min_rect().width();
        }
        let labels = LINE * 2.0 + space::S4;
        // The analyser's legend at the right of the top row; under it where
        // the row has no room left for it.
        let legend_room = rect.width() - used - space::S16;
        let legend_under = super::analyser_on(ui, fx)
            && text_width(ui, eq::ANALYSER_SHORT, Role::Label) > legend_room;
        let (legend_at, legend_room, legend_line) = if legend_under {
            (
                Pos2::new(rect.right(), rect.top() + row + space::S4),
                rect.width(),
                LINE + space::S4,
            )
        } else {
            (
                Pos2::new(rect.right(), rect.top() + space::S4),
                legend_room,
                0.0,
            )
        };
        // The gain words in a margin of their own at the left, outside the
        // bank (which scrolls on a touch screen), so no fader covers one.
        // The analyser's dBFS words in a margin at the right, outside the
        // bank too.
        let area = Rect::from_min_max(
            Pos2::new(
                rect.left() + AXIS,
                rect.top() + row + space::S8 + legend_line,
            ),
            Pos2::new(rect.right() - AXIS, rect.bottom()),
        );
        let height = (area.height() - labels).max(40.0);
        for (db, words) in GAIN_MARKS {
            let y = area.top() + height * (1.0 - GAIN.fraction(db));
            paint_text(
                ui,
                Pos2::new(area.left() - space::S4, y),
                Align2::RIGHT_CENTER,
                words,
                Role::MonoSmall,
                Token::Dim,
                AXIS,
            );
        }
        if super::analyser_on(ui, fx) {
            for db in eq::ANALYSER_MARKS {
                let y = area.top() + height * (1.0 - eq::ANALYSER.fraction(db));
                paint_text(
                    ui,
                    Pos2::new(area.right() + space::S4, y),
                    Align2::LEFT_CENTER,
                    format!("{db:.0}"),
                    Role::MonoSmall,
                    Token::Faint,
                    AXIS,
                );
            }
        }
        // The analyser's legend over the bank, at its right, out of the
        // scrolled part too.
        eq::analyser_legend(ui, fx, legend_at, legend_room);
        #[allow(clippy::cast_precision_loss, reason = "31 bands")]
        let bands = count.max(1) as f32;
        let band_width = (area.width() / bands).clamp(least_band, MAX_BAND.max(least_band));
        let bank = Bank {
            fx,
            values: &values,
            curves: &curves,
            gains: &gains,
            band_width,
            height,
            editable,
        };
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        if band_width * bands > area.width() + 0.5 {
            egui::ScrollArea::horizontal()
                .id_salt(("fx-geq-scroll", fx.id))
                .show(&mut child, |ui| bank.show(ui, cx));
        } else {
            bank.show(&mut child, cx);
        }
    };
    super::frame(ui, cx, &controls, (&blocks, None), (LEAST, &mut top));
}

/// The width of a [`choice`] of `labels` in one row.
fn choice_width(ui: &Ui, labels: &[&str]) -> f32 {
    let density = Density::of(ui.ctx());
    (labels.iter())
        .map(|label| {
            let text =
                crate::theme::widgets::galley(ui, *label, Role::Body, Token::Text, f32::INFINITY)
                    .size()
                    .x;
            density
                .least(Vec2::new(text + space::S10 * 2.0, density.row()))
                .x
        })
        .sum()
}

/// The bank of faders over the curve.
struct Bank<'a> {
    fx: &'a FxInstance,
    values: &'a [(ParamId, f32)],
    curves: &'a eq::Curves,
    gains: &'a [&'static ParamDesc],
    band_width: f32,
    /// The height of the faders.
    height: f32,
    editable: bool,
}

impl Bank<'_> {
    fn show(&self, ui: &mut Ui, cx: &mut Cx<'_>) {
        let fx = self.fx;
        let hz = &self.curves.band_hz;
        #[allow(clippy::cast_precision_loss, reason = "31 bands")]
        let width = self.band_width * hz.len() as f32;
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new(width, self.height + LINE * 2.0 + space::S4),
            Sense::hover(),
        );
        let frame = Rect::from_min_size(rect.min, Vec2::new(width, self.height));
        Graph {
            rect: frame,
            x: Axis::FREQ,
            y: GAIN,
        }
        .paint_frame(ui, &[], &GAIN_LINES, Some(0.0));
        // The x axis runs from the first band's centre to the last's, so
        // each fader stands at its band on the curve.
        let (Some(&first), Some(&last)) = (hz.first(), hz.last()) else {
            return;
        };
        let graph = Graph {
            rect: frame.shrink2(Vec2::new(self.band_width / 2.0, 0.0)),
            x: Axis {
                min: first,
                max: last,
                log: true,
            },
            y: GAIN,
        };
        keep_graph(ui, fx.id, 0, graph);
        eq::analyser(ui, cx, fx, &graph, false);
        // The curve first, faint and thin: the faders are over it, and a
        // flat EQ's caps do not read as one line with it.
        let token = Token::Faint;
        let curve = self
            .curves
            .whole
            .iter()
            .enumerate()
            .map(|(index, db)| (graph.x.fraction(point_hz(index)), GAIN.fraction(*db)));
        graph.paint_curve(ui, curve, Stroke::new(1.0, token.color()));
        for (band, (&centre, gain)) in hz.iter().zip(self.gains).enumerate() {
            self.fader(ui, cx, &graph, (band, centre), gain);
        }
    }

    /// One band's fader, centred at `centre` Hz: its track, its thumb and
    /// its label under the bank (odd bands on the second line, so labels
    /// have two bands of room).
    #[allow(
        clippy::too_many_lines,
        reason = "one fader: its track, cap, label, access and input"
    )]
    fn fader(
        &self,
        ui: &Ui,
        cx: &mut Cx<'_>,
        graph: &Graph,
        (band, centre): (usize, f32),
        gain: &'static ParamDesc,
    ) {
        let fx = self.fx;
        let x = graph.point(centre, 0.0).x;
        let column = Rect::from_center_size(
            Pos2::new(x, graph.rect.center().y),
            Vec2::new(self.band_width, graph.rect.height()),
        );
        let sense = if self.editable {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let response = ui.interact(column, Id::new(("fx-geq-fader", fx.id, gain.id)), sense);
        let value = value_of(self.values, gain);
        let painter = ui.painter();
        let track = Rect::from_center_size(
            Pos2::new(x, graph.rect.center().y),
            Vec2::new(4.0, graph.rect.height() - space::S8),
        );
        painter.rect_filled(track, radius::SMALL, Token::SegmentOff.color());
        painter.rect_stroke(
            track,
            radius::SMALL,
            Token::Hairline.hairline(),
            StrokeKind::Outside,
        );
        let y = graph.point(centre, value.clamp(GAIN.min, GAIN.max)).y;
        // The part of the track from 0 dB to the value, lit.
        let zero = graph.point(centre, 0.0).y;
        if (y - zero).abs() > 0.5 {
            painter.rect_filled(
                Rect::from_x_y_ranges(track.x_range(), zero.min(y)..=zero.max(y)),
                0.0,
                Token::Accent.color().gamma_multiply(0.7),
            );
        }
        // A fader cap: taller than wide on a narrow band, with a grip line
        // across, so a row of caps at 0 dB reads as caps.
        let thumb = Rect::from_center_size(
            Pos2::new(x, y),
            Vec2::new((self.band_width - space::S4).clamp(8.0, 26.0), 20.0),
        );
        let lit =
            self.editable && (response.hovered() || response.dragged() || response.has_focus());
        let (fill, line) = match (self.editable, lit) {
            (false, _) => (Token::Faint, Token::Base),
            (true, true) => (Token::Accent, Token::AccentText),
            (true, false) => (Token::Text, Token::Base),
        };
        painter.rect_filled(
            thumb.translate(Vec2::new(0.0, 1.0)),
            radius::SMALL,
            egui::Color32::from_black_alpha(160),
        );
        painter.rect_filled(thumb, radius::SMALL, fill.color());
        painter.hline(
            thumb.x_range(),
            thumb.center().y,
            Stroke::new(1.0, line.color()),
        );
        focus_outline(ui, &response, column);
        let label = gain.name.replace(" kHz", "k").replace(" Hz", "");
        let row = if band.is_multiple_of(2) { 0.5 } else { 1.5 };
        paint_text(
            ui,
            Pos2::new(x, graph.rect.bottom() + space::S4 + LINE * row),
            Align2::CENTER_CENTER,
            label,
            Role::MonoSmall,
            Token::Dim,
            self.band_width * 2.0,
        );
        let scale = Scale::fx(gain);
        let response = response.on_hover_text(format!("{}: {}", gain.name, scale.label(value)));
        response.widget_info(|| {
            let mut info = WidgetInfo::slider(self.editable, f64::from(value), gain.name);
            info.current_text_value = Some(scale.label(value));
            info
        });
        if !self.editable {
            return;
        }
        if (response.drag_started() || response.clicked())
            && Density::of(ui.ctx()) == Density::Touch
        {
            super::touch(
                ui,
                fx.id,
                super::Touched {
                    param: gain.id,
                    face: None,
                },
            );
        }
        let (command, fine, _) = modifiers(ui);
        let place = GAIN.fraction(value);
        if response.double_clicked() || (command && response.clicked()) {
            reset(ui, cx, fx.id, &[gain]);
        } else if response.dragged() {
            let (_, up) = graph.travel(response.drag_delta() * fine);
            drag_set(ui, cx, fx.id, gain, GAIN.value(place + up));
        } else {
            // `value` holds a notch's or a key's value until the engine
            // answers, so no notch is lost.
            let notches = wheel_notches(ui, response.hovered());
            let keys = key_step(ui, &response).map_or(0.0, |step| step * 0.5);
            let moved = notches / NOTCHES * fine + keys / 24.0 * fine;
            if moved != 0.0 {
                drag_set(
                    ui,
                    cx,
                    fx.id,
                    gain,
                    GAIN.value((place + moved).clamp(0.0, 1.0)),
                );
            }
        }
    }
}
