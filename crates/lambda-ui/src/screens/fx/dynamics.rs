//! The dynamics view: the transfer curve (output level against detector
//! level) with the unity line, handles for the threshold and the depth,
//! the detector level as a moving dot, and the input, gain reduction and
//! output meters beside it. The transient shaper has no static curve: it
//! gets the meters and the controls.
//!
//! The threshold handles are the parameters whose keys end in
//! `threshold_db`; a handle drags across. A kind with one threshold also
//! has a depth handle on the curve between the threshold and the end that
//! the curve moves: the ratio that pairs with the threshold
//! (`ratio`, `band2_ratio`), else the `range_db` or `amount_db`
//! parameter. It drags up and down: down is deeper. Ctrl or Cmd and a
//! click resets a handle's parameter.
//!
//! A kind that takes a side-chain key ([`FxKind::takes_key`]) has a Key
//! row: the source in words (`Self`, or `Kick · Pre-fader`), a picker (a
//! strip, then one of its taps) and Listen. Listen stays on while the view
//! is open and goes off when the view closes; while it is on, the cue bus
//! plays the key after the key filter. A key that the engine uses late
//! shows by how much.

use std::sync::Arc;

use egui::{Align2, Id, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use lambda_dsp::{ParamGroup, Transfer};
use lambda_model::{
    DirectTap, Edit, FxId, FxInstance, FxKind, KeySource, ParamDesc, ParamId, ParamRef, ParamValue,
    SampleRate, Show, StripRef,
};

use super::{
    METERS, controls_beside, curve_key, drag_by, drag_set, find, grouped, in_group, keep_graph,
    level_text, meter_row, meter_rows, modifiers, rate, state_row, value_of, values,
};
use crate::app::Cx;
use crate::screens::notice::object_name;
use crate::screens::patch::tap_name;
use crate::theme::graph::{Axis, Graph, HANDLE, HandleLook, paint_handle};
use crate::theme::widgets::{list_row, note, paint_text, picker, popover, popover_title, toggle};
use crate::theme::{ROW, Role, Token, space};

/// The number of points of a cached curve, 1 dB apart.
pub const POINTS: usize = 101;
/// The level axes of the graph, in dBFS: input across, output up.
pub const LEVEL: Axis = Axis::linear(-90.0, 10.0);
/// The grid lines of the level axes.
const LEVEL_MARKS: [(f32, &str); 5] = [
    (-80.0, "-80"),
    (-60.0, "-60"),
    (-40.0, "-40"),
    (-20.0, "-20"),
    (0.0, "0"),
];
/// The side of the graph and the width of the meters beside it.
const GRAPH: f32 = 240.0;
const SIDE: f32 = 280.0;
/// The radius of the detector dot.
pub const DOT: f32 = 4.0;

/// The input level of point `index` of a cached curve, in dBFS.
#[allow(clippy::cast_precision_loss, reason = "a hundred points")]
pub fn point_db(index: usize) -> f32 {
    LEVEL.value(index as f32 / (POINTS - 1) as f32)
}

/// The transfer curve of one band of an instance at one set of values.
#[derive(Clone, Debug, PartialEq)]
pub struct TransferCurve {
    key: u64,
    /// The output level at each point, in dBFS.
    pub output: Vec<f32>,
}

impl TransferCurve {
    /// The output level for input `db`, between points.
    pub fn at(&self, db: f32) -> f32 {
        #[allow(clippy::cast_precision_loss, reason = "a hundred points")]
        let place = LEVEL.fraction(db).clamp(0.0, 1.0) * (POINTS - 1) as f32;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a point index"
        )]
        let index = (place.floor() as usize).min(POINTS - 2);
        let (low, high) = (self.output[index], self.output[index + 1]);
        #[allow(clippy::cast_precision_loss, reason = "a hundred points")]
        let weight = place - index as f32;
        low + (high - low) * weight
    }
}

fn curve_id(fx: FxId, part: u8) -> Id {
    Id::new(("fx-transfer", fx, part))
}

/// The transfer curve that the view of `fx` drew last in graph `part`
/// (see [`super::drawn_graph`]).
pub fn drawn_transfer(ctx: &egui::Context, fx: FxId, part: u8) -> Option<Arc<TransferCurve>> {
    ctx.data(|data| data.get_temp(curve_id(fx, part)))
}

/// The curve of `band` of `kind` at `values` for graph `part` of `fx`:
/// the cached one while the values stay, else a new one. `None` for a
/// kind without a static curve.
pub(super) fn cached(
    ui: &Ui,
    (fx, part): (FxId, u8),
    kind: FxKind,
    band: usize,
    values: &[(ParamId, f32)],
    rate: SampleRate,
) -> Option<Arc<TransferCurve>> {
    let key = curve_key(kind, rate, values.iter().copied()).wrapping_add(band as u64);
    if let Some(curve) = ui
        .data(|data| data.get_temp::<Arc<TransferCurve>>(curve_id(fx, part)))
        .filter(|curve| curve.key == key)
    {
        return Some(curve);
    }
    let transfer = Transfer::new(kind, values.iter().copied(), rate)?;
    let output = (0..POINTS)
        .map(|index| {
            let input = point_db(index);
            transfer.output_db(band, input).unwrap_or(input)
        })
        .collect();
    let curve = Arc::new(TransferCurve { key, output });
    ui.data_mut(|data| data.insert_temp(curve_id(fx, part), Arc::clone(&curve)));
    Some(curve)
}

/// The side of the curve when the controls are beside it.
const TOUCH_GRAPH: f32 = 170.0;

/// The dynamics view of a running instance.
pub(super) fn view(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) {
    let values = values(ui, fx);
    let meter = |key: &str| {
        let id = fx.kind.meters().iter().find(|meter| meter.key == key)?.id.0;
        cx.mirror.fx_levels(fx.id)?.value(id, cx.now)
    };
    let detector = meter("detector_db");
    let open = meter("open");
    let detected = detected_peak(fx, &values, meter("detected_peak_db"));
    let Some(curve) = cached(ui, (fx.id, 0), fx.kind, 0, &values, rate(cx)) else {
        meter_rows(ui, cx, fx, detector);
        detected_row(ui, detected);
        key_row(ui, cx, fx, editable);
        grouped(ui, cx, fx, editable, |_| true);
        return;
    };
    let side_by_side = ui.available_width() >= GRAPH + SIDE + space::S24;
    let beside = |ui: &mut Ui, cx: &mut Cx<'_>| {
        meter_rows(ui, cx, fx, detector);
        if let Some(open) = open {
            let (dot, word) = if open >= 0.5 {
                (Token::Success, "Open")
            } else {
                (Token::Faint, "Closed")
            };
            state_row(ui, "Gate", dot, word, ui.available_width());
        }
        detected_row(ui, detected);
    };
    let curve = TransferGraph {
        fx,
        values: &values,
        curve: &curve,
        group: None,
        part: 0,
        detector,
        editable,
    };
    // The curve and the meters take the left and the controls the right
    // (`controls_beside`), so the gain reduction and the threshold,
    // ratio, attack and release show without a scroll.
    if controls_beside(ui) {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(TOUCH_GRAPH);
                curve.show(ui, cx, TOUCH_GRAPH);
                ui.add_space(space::S8);
                beside(ui, cx);
            });
            ui.add_space(space::S16);
            ui.vertical(|ui| {
                grouped(ui, cx, fx, editable, |_| true);
                ui.add_space(space::S8);
                key_row(ui, cx, fx, editable);
            });
        });
        return;
    }
    if side_by_side {
        ui.horizontal_top(|ui| {
            curve.show(ui, cx, GRAPH);
            ui.add_space(space::S16);
            ui.vertical(|ui| {
                ui.set_width(SIDE);
                beside(ui, cx);
            });
        });
    } else {
        curve.show(ui, cx, GRAPH.min(ui.available_width()));
        ui.add_space(space::S8);
        beside(ui, cx);
    }
    ui.add_space(space::S8);
    key_row(ui, cx, fx, editable);
    grouped(ui, cx, fx, editable, |_| true);
}

/// The limiter's detected peak (`detected_peak_db`) with its name: `True
/// peak` in true-peak mode, `Detected peak` in sample mode. `None` for other
/// kinds and with no reading.
fn detected_peak(
    fx: &FxInstance,
    values: &[(ParamId, f32)],
    db: Option<f32>,
) -> Option<(&'static str, f32)> {
    let detect = (fx.kind == FxKind::Limiter)
        .then(|| fx.kind.params().iter().find(|desc| desc.key == "detect"))
        .flatten()?;
    let name = if value_of(values, detect) >= 0.5 {
        "True peak"
    } else {
        "Detected peak"
    };
    Some((name, db?))
}

/// The row of [`detected_peak`], if any.
fn detected_row(ui: &mut Ui, detected: Option<(&'static str, f32)>) {
    if let Some((name, db)) = detected {
        let width = ui.available_width().min(METERS);
        meter_row(ui, name, &level_text(db), width);
    }
}

/// The width of the key picker.
const KEY_PICKER: f32 = 200.0;

/// The step of an open key picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyPick {
    /// The strips, and Self.
    Strips,
    /// The taps of this strip.
    Taps(StripRef),
}

/// The source of a key in words: `Self`, or the strip and its tap.
pub fn key_words(show: &Show, key: Option<KeySource>) -> String {
    key.map_or_else(
        || "Self".to_owned(),
        |key| {
            format!(
                "{} · {}",
                object_name(Some(show), &[], key.strip.into()),
                tap_name(key.tap)
            )
        },
    )
}

/// The Key row of a kind that takes a side-chain key: the source, its
/// picker and Listen, then the lag of a late key.
fn key_row(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) {
    let mirror = cx.mirror;
    let Some(show) = mirror.show().filter(|_| fx.kind.takes_key()) else {
        return;
    };
    let pick_id = Id::new(("fx-key-pick", fx.id));
    let listen_id = Id::new(("fx-key-listen", fx.id));
    // Listen holds while the view shows in every pass; a closed view
    // turns it off.
    let pass = ui.ctx().cumulative_pass_nr();
    let mut listening = ui
        .data(|data| data.get_temp::<u64>(listen_id))
        .is_some_and(|last| last + 1 >= pass);
    let mut anchor = Pos2::ZERO;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        let (label, _) = ui.allocate_exact_size(Vec2::new(32.0, ROW), Sense::hover());
        paint_text(
            ui,
            label.left_center(),
            Align2::LEFT_CENTER,
            "Key",
            Role::Body,
            Token::Dim,
            label.width(),
        );
        let field = picker(ui, &key_words(show, fx.key), Token::Text, KEY_PICKER)
            .on_hover_text("The signal that the detector reads");
        anchor = field.rect.left_bottom() + Vec2::new(0.0, space::S6);
        if editable && field.clicked() {
            let open = ui.data(|data| data.get_temp::<KeyPick>(pick_id)).is_some();
            ui.data_mut(|data| {
                if open {
                    data.remove::<KeyPick>(pick_id);
                } else {
                    data.insert_temp(pick_id, KeyPick::Strips);
                }
            });
        }
        let listen = toggle(ui, "Listen", editable, listening, Token::Warn, None).on_hover_text(
            "Hear the key after its key filter on the cue bus while this view is open",
        );
        if listen.clicked() {
            listening = !listening;
        }
    });
    ui.data_mut(|data| {
        if listening && editable {
            data.insert_temp(listen_id, pass);
        } else {
            data.remove::<u64>(listen_id);
        }
    });
    if listening && editable {
        mirror.listen(fx.id);
    }
    let lag = (mirror.capabilities().into_iter())
        .flat_map(|capabilities| capabilities.key_lags.iter())
        .find(|lag| lag.fx == fx.id);
    if let Some(lag) = lag {
        #[allow(clippy::cast_precision_loss, reason = "a lag of a few blocks")]
        let ms = lag.frames as f32 * 1_000.0 / rate(cx).hz() as f32;
        note(
            ui,
            &format!("Key late by {ms:.1} ms: its tap has more latency than this insert"),
            Token::Warn,
        );
    }
    ui.add_space(space::S8);
    let Some(step) = ui
        .data(|data| data.get_temp::<KeyPick>(pick_id))
        .filter(|_| editable)
    else {
        return;
    };
    key_card(ui, cx, fx, show, (pick_id, step), anchor);
}

/// A transfer graph of one band of an instance: the curve, its handles
/// and the detector dot.
pub(super) struct TransferGraph<'a> {
    pub(super) fx: &'a FxInstance,
    pub(super) values: &'a [(ParamId, f32)],
    /// The curve of the band, from [`cached`].
    pub(super) curve: &'a TransferCurve,
    /// The parameter group of the band; `None`: the whole kind.
    pub(super) group: Option<ParamGroup>,
    /// The graph's part for [`super::drawn_graph`].
    pub(super) part: u8,
    /// The detector level, in dBFS.
    pub(super) detector: Option<f32>,
    pub(super) editable: bool,
}

impl TransferGraph<'_> {
    /// Draws the graph, `size` square, and acts on its handles.
    pub(super) fn show(&self, ui: &mut Ui, cx: &mut Cx<'_>, size: f32) {
        let fx = self.fx;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        let graph = Graph {
            rect,
            x: LEVEL,
            y: LEVEL,
        };
        keep_graph(ui, fx.id, self.part, graph);
        graph.paint_frame(ui, &LEVEL_MARKS, &LEVEL_MARKS, None);
        let curve = self.curve;
        ui.painter().with_clip_rect(rect).add(Shape::dashed_line(
            &[
                graph.point(LEVEL.min, LEVEL.min),
                graph.point(LEVEL.max, LEVEL.max),
            ],
            Token::Faint.hairline(),
            4.0,
            4.0,
        ));
        let token = if fx.bypass { Token::Dim } else { Token::Text };
        graph.paint_curve(
            ui,
            curve
                .output
                .iter()
                .enumerate()
                .map(|(index, db)| (LEVEL.fraction(point_db(index)), LEVEL.fraction(*db))),
            Stroke::new(2.0, token.color()),
        );
        let thresholds: Vec<&ParamDesc> = in_group(fx.kind, self.group)
            .filter(|desc| desc.key.ends_with("threshold_db"))
            .collect();
        for threshold in &thresholds {
            let db = value_of(self.values, threshold);
            let label = match threshold.key.strip_suffix("threshold_db") {
                Some(prefix) if thresholds.len() > 1 => prefix
                    .chars()
                    .next()
                    .map_or_else(|| "T".to_owned(), |c| c.to_uppercase().collect()),
                _ => "T".to_owned(),
            };
            let center = graph.point(db, curve.at(db));
            if let Some(travel) = self.handle(ui, cx, &graph, center, threshold, &label) {
                let place = LEVEL.fraction(db) + travel.0;
                drag_set(ui, cx, fx.id, threshold, LEVEL.value(place));
            }
        }
        if let [threshold] = thresholds.as_slice()
            && let Some(depth) = self.depth(threshold)
        {
            let db = value_of(self.values, threshold);
            let ends = [0, POINTS - 1].map(|index| (curve.output[index] - point_db(index)).abs());
            let end = if ends[1] > ends[0] {
                LEVEL.max
            } else {
                LEVEL.min
            };
            let input = f32::midpoint(db, end);
            let center = graph.point(input, curve.at(input));
            let label: String = depth.key[depth.key.rfind('_').map_or(0, |at| at + 1)..]
                .chars()
                .take(1)
                .flat_map(char::to_uppercase)
                .collect();
            if let Some(travel) = self.handle(ui, cx, &graph, center, depth, &label) {
                drag_by(ui, cx, fx.id, self.values, depth, -travel.1);
            }
        }
        if let Some(db) = self.detector.filter(|db| *db >= LEVEL.min) {
            let db = db.min(LEVEL.max);
            let center = graph.point(db, curve.at(db));
            let painter = ui.painter().with_clip_rect(rect);
            painter.circle_filled(center, DOT, Token::Text.color());
            painter.circle_stroke(center, DOT, Token::Base.hairline());
        }
    }

    /// The depth parameter of a kind with one `threshold`: the ratio that
    /// pairs with it, else its range or amount.
    fn depth(&self, threshold: &ParamDesc) -> Option<&'static ParamDesc> {
        let prefix = threshold.key.strip_suffix("threshold_db")?;
        let ratio = format!("{prefix}ratio");
        in_group(self.fx.kind, self.group)
            .find(|desc| desc.key == ratio)
            .or_else(|| find(self.fx.kind, self.group, "range_db"))
            .or_else(|| find(self.fx.kind, self.group, "amount_db"))
    }

    /// A handle at `center` for `desc`. Returns the travel of its drag
    /// (across, up) as places of the axes; a Ctrl or Cmd click resets the
    /// parameter.
    fn handle(
        &self,
        ui: &Ui,
        cx: &mut Cx<'_>,
        graph: &Graph,
        center: Pos2,
        desc: &ParamDesc,
        label: &str,
    ) -> Option<(f32, f32)> {
        let center = Pos2::new(
            center.x.clamp(graph.rect.left(), graph.rect.right()),
            center.y.clamp(graph.rect.top(), graph.rect.bottom()),
        );
        let sense = if self.editable {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let response = ui.interact(
            Rect::from_center_size(center, Vec2::splat(HANDLE * 2.0 + 4.0)),
            Id::new(("fx-transfer-handle", self.fx.id, self.part, desc.id)),
            sense,
        );
        let look = if self.editable {
            HandleLook::On
        } else {
            HandleLook::Out
        };
        paint_handle(ui, center, label, look, response.hovered());
        let response = response.on_hover_text(desc.name);
        if !self.editable {
            return None;
        }
        let (command, fine, _) = modifiers(ui);
        if command && response.clicked() {
            cx.set(
                ParamRef::Fx(self.fx.id, desc.id),
                ParamValue::Number(desc.default),
            );
            return None;
        }
        response
            .dragged()
            .then(|| graph.travel(response.drag_delta() * fine))
    }
}

/// The open key picker card at `anchor`: the strips and Self, or the taps
/// of one strip. A choice sends `Edit::SetKey` and closes the card.
fn key_card(
    ui: &Ui,
    cx: &mut Cx<'_>,
    fx: &FxInstance,
    show: &Show,
    (pick_id, step): (Id, KeyPick),
    anchor: Pos2,
) {
    let own = show.fx_owner(fx.id);
    let mut chosen: Option<Option<KeyPick>> = None;
    let mut edit = None;
    popover(
        ui.ctx(),
        pick_id.with("card"),
        anchor,
        Align2::LEFT_TOP,
        KEY_PICKER + 80.0,
        |ui| {
            popover_title(ui, "Key from", "A strip, then its tap");
            match step {
                KeyPick::Strips => {
                    if list_row(ui, "Self", "Own input", fx.key.is_none(), true).clicked() {
                        edit = Some(None);
                    }
                    for strip in show.strips() {
                        let at = strip.strip_ref();
                        let detail = if Some(at) == own { "This strip" } else { "" };
                        let current = fx.key.is_some_and(|key| key.strip == at);
                        if list_row(ui, strip.name(), detail, current, true).clicked() {
                            chosen = Some(Some(KeyPick::Taps(at)));
                        }
                    }
                }
                KeyPick::Taps(strip) => {
                    // The taps after the inserts of the own strip come after
                    // this instance.
                    let taps: &[DirectTap] = if Some(strip) == own {
                        &[DirectTap::PreInsert]
                    } else {
                        &DirectTap::ALL
                    };
                    for &tap in taps {
                        let key = KeySource { strip, tap };
                        if list_row(ui, tap_name(tap), "", fx.key == Some(key), true).clicked() {
                            edit = Some(Some(key));
                        }
                    }
                    if list_row(ui, "Back", "", false, true).clicked() {
                        chosen = Some(Some(KeyPick::Strips));
                    }
                }
            }
        },
    );
    if let Some(key) = edit {
        if key != fx.key {
            cx.transact(vec![Edit::SetKey { fx: fx.id, key }]);
        }
        chosen = Some(None);
    }
    match chosen {
        Some(Some(next)) => ui.data_mut(|data| {
            data.insert_temp(pick_id, next);
        }),
        Some(None) => ui.data_mut(|data| data.remove::<KeyPick>(pick_id)),
        None => {}
    }
}
