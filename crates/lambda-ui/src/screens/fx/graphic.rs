//! The graphic EQ view: a vertical fader for each band, with the band
//! frequency under it, the response curve over the faders, the analyser
//! behind them and the meters beside them; under them the controls of
//! every band (the output) and Flat (two steps), which sets every band to
//! 0 dB in one parameter request. The band faders stay faders: that is
//! what a graphic EQ is.
//!
//! The bank fills the width with bands from `MIN_BAND` to `MAX_BAND` px
//! wide, and the height that the controls leave; where 31 bands of
//! `MIN_BAND` do not fit, it scrolls across. A fader drags up and down
//! (Shift: finely); a double click, or Ctrl or Cmd and a click, resets it
//! to its default. A band's gain is its group's dB parameter.

use egui::{Align2, Id, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use lambda_model::{FxInstance, ParamDesc, ParamId, ParamRef, ParamSet, ParamValue};
use lambda_protocol::Request;

use super::eq::{self, Band, point_hz};
use super::{
    Controls, ROW_GAP, beside_meters, drag_set, flow, flow_height, groups, in_group, keep_graph,
    meter_column, meter_width, modifiers, rate, reset, value_of, values,
};
use crate::app::{Armed, Command, Cx};
use crate::theme::graph::{Axis, Graph};
use crate::theme::widgets::{action_width, paint_text, two_step};
use crate::theme::{LINE, Role, Token, radius, space};

/// The narrowest band before the bank scrolls, and the widest.
const MIN_BAND: f32 = 18.0;
const MAX_BAND: f32 = 36.0;
/// The lowest and the highest bank of faders.
const LEAST: f32 = 120.0;
const MOST: f32 = 320.0;
/// The gain axis of the faders and the curve, in dB.
const GAIN: Axis = Axis::linear(-15.0, 15.0);
/// The grid lines of the gain axis.
const GAIN_MARKS: [(f32, &str); 5] = [
    (-12.0, "-12"),
    (-6.0, "-6"),
    (0.0, "0"),
    (6.0, "+6"),
    (12.0, "+12"),
];

/// The graphic EQ view of a running instance.
pub(super) fn view(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) {
    let values = values(ui, fx);
    let controls = Controls::new(ui, fx, &values, editable);
    let Some(curves) = eq::cached(ui, fx.id, fx.kind, &values, rate(cx)) else {
        let groups = groups(fx.kind.params().iter(), None);
        beside_meters(ui, cx, &controls, &groups, &[]);
        return;
    };
    let count = curves.band_hz.len();
    let gains: Vec<&ParamDesc> = (0..count)
        .filter_map(|band| Band::of(fx.kind, band, count).gain)
        .collect();
    let all = groups(in_group(fx.kind, None), None);
    let width = ui.available_width();
    let meters = meter_width(ui, fx);
    let flat_label = "Confirm flat: all bands to 0 dB";
    let controls_width = width - action_width(ui, flat_label) - space::S16;
    let labels = LINE * 2.0 + space::S4;
    let height = (ui.available_height()
        - labels
        - ROW_GAP
        - flow_height(ui, &controls, &all, controls_width))
    .clamp(LEAST, MOST);
    #[allow(clippy::cast_precision_loss, reason = "31 bands")]
    let bands = count.max(1) as f32;
    let room = width - meters - space::S16;
    let band_width = (room / bands).clamp(MIN_BAND, MAX_BAND);
    let bank = Bank {
        fx,
        values: &values,
        curves: &curves,
        gains: &gains,
        band_width,
        height,
        editable,
    };
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.vertical(|ui| {
            ui.set_width(room);
            if band_width * bands > room + 0.5 {
                egui::ScrollArea::horizontal()
                    .id_salt(("fx-geq-scroll", fx.id))
                    .show(ui, |ui| bank.show(ui, cx));
            } else {
                bank.show(ui, cx);
            }
        });
        ui.add_space(space::S16);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, height), Sense::hover());
        meter_column(ui, cx, &controls, rect);
    });
    ui.add_space(ROW_GAP);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let flat = two_step(
            ui,
            &mut cx.view.armed,
            Armed::FlatGraphicEq(fx.id),
            "Flat",
            flat_label,
            editable,
        );
        if flat {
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
        ui.add_space(space::S24);
        ui.vertical(|ui| {
            ui.set_width(controls_width);
            flow(ui, cx, &controls, &all);
        });
    });
}

/// The bank of faders under the curve.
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
        .paint_frame(ui, &[], &GAIN_MARKS, Some(0.0));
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
        eq::analyser(ui, cx, fx, &graph);
        for (band, (&centre, gain)) in hz.iter().zip(self.gains).enumerate() {
            self.fader(ui, cx, &graph, band, centre, gain);
        }
        let token = if fx.bypass { Token::Dim } else { Token::Text };
        let curve = self
            .curves
            .whole
            .iter()
            .enumerate()
            .map(|(index, db)| (graph.x.fraction(point_hz(index)), GAIN.fraction(*db)));
        graph.paint_curve(ui, curve, Stroke::new(2.0, token.color()));
    }

    /// One band's fader, centred at `centre` Hz, and its label under the
    /// bank: odd bands on the second line, so labels have two bands of room.
    fn fader(
        &self,
        ui: &Ui,
        cx: &mut Cx<'_>,
        graph: &Graph,
        band: usize,
        centre: f32,
        gain: &ParamDesc,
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
        painter.vline(
            x,
            (graph.rect.top() + space::S6)..=(graph.rect.bottom() - space::S6),
            Stroke::new(2.0, Token::SegmentOff.color()),
        );
        let thumb = Rect::from_center_size(
            Pos2::new(x, graph.point(centre, value.clamp(GAIN.min, GAIN.max)).y),
            Vec2::new((self.band_width - space::S6).max(8.0), 6.0),
        );
        let token = match (self.editable, response.hovered() || response.dragged()) {
            (false, _) => Token::Faint,
            (true, true) => Token::Accent,
            (true, false) => Token::Text,
        };
        painter.rect_filled(thumb, radius::SMALL, token.color());
        let label = gain.name.replace(" kHz", "k").replace(" Hz", "");
        let line = if band.is_multiple_of(2) { 0.5 } else { 1.5 };
        paint_text(
            ui,
            Pos2::new(x, graph.rect.bottom() + space::S4 + LINE * line),
            Align2::CENTER_CENTER,
            label,
            Role::MonoSmall,
            Token::Dim,
            self.band_width * 2.0,
        );
        let response = response.on_hover_text(format!("{}: {value:+.1} dB", gain.name));
        if !self.editable {
            return;
        }
        let (command, fine, _) = modifiers(ui);
        if response.double_clicked() || (command && response.clicked()) {
            reset(cx, fx.id, &[gain]);
        } else if response.dragged() {
            let (_, up) = graph.travel(response.drag_delta() * fine);
            drag_set(ui, cx, fx.id, gain, GAIN.value(GAIN.fraction(value) + up));
        }
    }
}
