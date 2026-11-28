//! The dynamics view, in the layout of a console's dynamics screen: in one
//! row, the transfer curve (output level against detector level) with the
//! unity line, the threshold as a line across the graph, the knee as a
//! band around it, handles for the threshold and the depth, and the
//! detector level as a moving dot; then the input, gain reduction and
//! output meters; then the controls in blocks ([`blocks`](super::blocks)):
//! the modes, the levels (threshold, ratio, knee, range), the times, the
//! output (make-up, mix) and the key filter. The character compressor has
//! a hardware face in place of the curve and the blocks
//! ([`face`](super::face)). States read in words in the graph's corner: a
//! gate's `Open` or `Closed`, the detector level, a limiter's detected
//! peak. The transient shaper has no static curve: it gets the meters and
//! the controls.
//!
//! The threshold handles are the parameters whose keys end in
//! `threshold_db`; a handle, or the threshold's line, drags across. A kind
//! with one threshold also has a depth handle on the curve between the
//! threshold and the end that the curve moves: the ratio that pairs with
//! the threshold (`ratio`, `band2_ratio`), else the `range_db` or
//! `amount_db` parameter. It drags up and down: down is deeper. A double
//! click, or Ctrl or Cmd and a click, resets a handle's parameter.
//!
//! A kind that takes a side-chain key ([`FxKind::takes_key`]) has its Key
//! source in the view's first row: the source in words (`Self`, or `Kick ·
//! Pre-fader`), a picker (a strip, then one of its taps) and Listen.
//! Listen stays on while the view is open and goes off when the view
//! closes; while it is on, the cue bus plays the key after the key filter.
//! A key that the engine uses late shows by how much.

use std::sync::Arc;

use egui::{Align2, Id, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use lambda_dsp::{ParamGroup, Transfer};
use lambda_model::{
    DirectTap, Edit, FxId, FxInstance, FxKind, KeySource, ParamDesc, ParamId, SampleRate, Show,
    StripRef,
};

use super::blocks;
use super::history::{self, Sample};
use super::{
    Controls, STACK, curve_key, drag_by, drag_set, face, find, in_group, keep_graph, level_text,
    meter_column, meter_width, modifiers, rate, reset, value_of, values,
};
use crate::app::Cx;
use crate::screens::notice::object_name;
use crate::screens::patch::tap_name;
use crate::theme::graph::{Axis, Graph, HANDLE, HandleLook, handle_area, paint_handle};
use crate::theme::widgets::{
    galley, list_row, note, paint_text, picker_at, popover, popover_title, toggle, toggle_width,
};
use crate::theme::{LINE, ROW, Role, Token, radius, space};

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
/// The smallest side of the graph.
const LEAST: f32 = 150.0;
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

/// The dynamics view of a running instance: the live part on top (the
/// transfer curve and the history strip of its levels), the meters at its
/// right, the blocks under them. The character compressor has its face,
/// with the live part under or beside it.
pub(super) fn view(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) {
    let values = values(ui, fx);
    let meter = |key: &str| {
        let id = fx.kind.meters().iter().find(|meter| meter.key == key)?.id.0;
        super::levels(cx, fx)?.value(id, cx.now)
    };
    let detector = meter("detector_db");
    let mut words = Vec::new();
    if let Some(open) = meter("open") {
        words.push(if open >= 0.5 {
            (Token::Success, "Open".to_owned())
        } else {
            (Token::Faint, "Closed".to_owned())
        });
    }
    if let Some(db) = detector {
        words.push((Token::Info, format!("Detector {}", level_text(db))));
    }
    if let Some((name, db)) = detected_peak(fx, &values, meter("detected_peak_db")) {
        words.push((Token::Warn, format!("{name} {}", level_text(db))));
    }
    let controls = Controls {
        fx,
        values: &values,
        editable,
    };
    let samples = history::record_levels(ui, cx, fx);
    let curve = cached(ui, (fx.id, 0), fx.kind, 0, &values, rate(cx));
    let graph = curve.as_ref().map(|curve| TransferGraph {
        fx,
        values: &values,
        curve,
        group: None,
        part: 0,
        detector,
        editable,
        colour: None,
    });
    let live = (graph.as_ref(), samples.as_slice(), words.as_slice());
    if fx.kind == FxKind::CharacterCompressor {
        character_view(ui, cx, &controls, live);
        return;
    }
    if graph.is_none() {
        super::sections_view(ui, cx, &controls, (&samples, &words));
        return;
    }
    let blocks = blocks::sections(fx.kind);
    let mut top = |ui: &mut Ui, cx: &mut Cx<'_>, rect: Rect| live_part(ui, cx, rect, live);
    // A disabled effect has no live part, and its view has the notice over
    // it: its display may be lower.
    let least = if fx.disabled { 90.0 } else { LEAST };
    super::frame(ui, cx, &controls, (&blocks, None), (least, &mut top));
}

/// The live part of a dynamics view in `rect`: the transfer curve, square,
/// and the history strip of the levels beside it (under it where `rect`
/// is narrow).
fn live_part(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    rect: Rect,
    (graph, samples, words): (Option<&TransferGraph<'_>>, &[Sample], &[(Token, String)]),
) {
    let now = cx.now;
    let wide = rect.width() >= rect.height() * 1.5;
    let side = if wide {
        rect.height().min(rect.width() * 0.5)
    } else {
        rect.width().min(rect.height() * 0.62)
    };
    // The history always shows; a transfer curve too small to read goes.
    let Some(graph) = graph.filter(|_| side >= LEAST_CURVE) else {
        history::strip(ui, rect, (samples, now), words);
        return;
    };
    if wide {
        let curve = Rect::from_min_size(rect.min, Vec2::splat(side));
        graph.show(ui, cx, curve);
        let strip = Rect::from_min_max(Pos2::new(curve.right() + space::S16, rect.top()), rect.max);
        history::strip(ui, strip, (samples, now), words);
    } else {
        let curve = Rect::from_center_size(
            Pos2::new(rect.center().x, rect.top() + side / 2.0),
            Vec2::splat(side),
        );
        graph.show(ui, cx, curve);
        let strip =
            Rect::from_min_max(Pos2::new(rect.left(), curve.bottom() + space::S8), rect.max);
        history::strip(ui, strip, (samples, now), words);
    }
}

/// The least transfer curve beside a face's history.
const LEAST_CURVE: f32 = 110.0;
/// The least live part of a face: a history plot of 100 px that reads,
/// with its rows under it.
pub(super) const LEAST_LIVE: f32 = 100.0 + history::CHROME;

/// The character compressor's view: its model's face; under it (or beside
/// it, where the face is narrow) the live part; the meters at the right.
fn character_view(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    live: (Option<&TransferGraph<'_>>, &[Sample], &[(Token, String)]),
) {
    let width = ui.available_width();
    let room = ui.available_height();
    let meters = meter_width(ui, controls.fx);
    if width < STACK {
        let size = face::character_size(ui, controls, (width, f32::INFINITY));
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        face::character(ui, cx, controls, rect);
        ui.add_space(space::S12);
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(width, super::PHONE_DISPLAY), Sense::hover());
        live_part(ui, cx, rect, live);
        ui.add_space(space::S12);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, 150.0), Sense::hover());
        meter_column(ui, cx, controls, rect);
        return;
    }
    let face_width = width - meters - space::S16;
    // A face that leaves 240 px of width at the whole height has the live
    // part beside it. Else the live part is under it: 40 % of the height
    // (160 px at least); a face that is roomy only with less takes it, as
    // long as the live part keeps [`LEAST_LIVE`]; the face never goes under
    // its least. A face that is narrow there (a tall model) has the live
    // part beside it, 360 px wide, where that gives the face more room.
    let size_in = |ui: &Ui, room: (f32, f32)| face::character_size(ui, controls, room);
    let whole = size_in(ui, (face_width, room));
    let wanted = (room * 0.4).max(160.0);
    let mut face_room = room - wanted - space::S12;
    if let Some(roomy) = face::roomy_height(ui, controls, face_width)
        && face_room < roomy
        && room - roomy - space::S12 >= LEAST_LIVE
    {
        face_room = roomy;
    }
    let mut under = size_in(ui, (face_width, face_room));
    if room - under.y - space::S12 < LEAST_LIVE {
        under = size_in(ui, (face_width, room - LEAST_LIVE - space::S12));
    }
    let side_width = face_width - 360.0 - space::S16;
    // A face goes beside its live part only where it stays roomy there:
    // never compact in a column, when a roomy face fits under.
    let narrow = (face_width - under.x >= 240.0 && side_width >= 520.0)
        .then(|| size_in(ui, (side_width, room)))
        .filter(|narrow| narrow.x * narrow.y > under.x * under.y)
        .filter(|narrow| face::roomy_at(ui, controls, *narrow));
    let (size, beside) = if face_width - whole.x >= 240.0 && face::roomy_at(ui, controls, whole) {
        (whole, true)
    } else if let Some(narrow) = narrow {
        (narrow, true)
    } else {
        (under, false)
    };
    // A face beside its live part takes the whole height: its plate and
    // knobs grow, and no room is left under it.
    let size = if beside {
        Vec2::new(size.x, room.max(size.y))
    } else {
        size
    };
    let height = room.max(size.y);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let (area, _) = ui.allocate_exact_size(Vec2::new(face_width, height), Sense::hover());
        let face_rect = Rect::from_min_size(area.min, size);
        face::character(ui, cx, controls, face_rect);
        let live_rect = if beside {
            Rect::from_min_max(
                Pos2::new(face_rect.right() + space::S16, area.top()),
                area.max,
            )
        } else {
            Rect::from_min_max(
                Pos2::new(area.left(), face_rect.bottom() + space::S12),
                area.max,
            )
        };
        // Where the face leaves less than a readable history (a tall face
        // on a tablet), the meter column shows the gain reduction alone.
        if live_rect.height() >= 60.0 {
            live_part(ui, cx, live_rect, live);
        }
        ui.add_space(space::S16);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, height), Sense::hover());
        meter_column(ui, cx, controls, rect);
    });
}

/// A transfer plot lower than this has no words at its current point.
const SMALL_PLOT: f32 = 130.0;

/// Words on a graph at `at`, over a box of the graph's base colour so a
/// trace under them does not cross them.
/// Returns the rectangle of the box.
fn boxed(ui: &Ui, at: Pos2, align: Align2, words: &str, token: Token, width: f32) -> Rect {
    let galley = galley(ui, words, Role::Label, token, width);
    let rect = align
        .anchor_size(at, galley.size())
        .expand2(Vec2::new(space::S4, 1.0));
    ui.painter().rect_filled(
        rect,
        radius::SMALL,
        Token::Base.color().gamma_multiply(0.85),
    );
    paint_text(ui, at, align, words, Role::Label, token, width);
    rect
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

/// The width of the key picker.
const KEY_PICKER: f32 = 150.0;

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

/// The IDs of the key picker and of Listen of `fx`.
fn key_ids(fx: &FxInstance) -> (Id, Id) {
    (
        Id::new(("fx-key-pick", fx.id)),
        Id::new(("fx-key-listen", fx.id)),
    )
}

/// The key source of a kind that takes a side-chain key, in a row: `Key`,
/// the source in a picker and Listen. Listen holds while the view shows;
/// a closed view turns it off. Returns where the picker's card opens.
pub(super) fn key_source(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    fx: &FxInstance,
    editable: bool,
) -> Option<Pos2> {
    let mirror = cx.mirror;
    let show = mirror.show()?;
    let (pick_id, listen_id) = key_ids(fx);
    let pass = ui.ctx().cumulative_pass_nr();
    let mut listening = ui
        .data(|data| data.get_temp::<u64>(listen_id))
        .is_some_and(|last| last + 1 >= pass);
    // One unit: when the title row wraps, `Key` stays with its picker and
    // Listen.
    let spacing = ui.spacing().item_spacing.x;
    let row = crate::theme::Density::of(ui.ctx()).row();
    let words = key_words(show, fx.key);
    let picker = (galley(ui, &words, Role::Body, Token::Text, f32::INFINITY)
        .size()
        .x
        + space::S16 * 2.0)
        .clamp(72.0, KEY_PICKER);
    let width = 28.0 + picker + toggle_width(ui, "Listen") + 2.0 * spacing;
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    let anchor = ui
        .allocate_ui_with_layout(Vec2::new(width, row), layout, |ui| {
            let (label, _) = ui.allocate_exact_size(Vec2::new(28.0, ROW), Sense::hover());
            paint_text(
                ui,
                label.left_center(),
                Align2::LEFT_CENTER,
                "Key",
                Role::Body,
                Token::Dim,
                label.width(),
            );
            let (id, place) = ui.allocate_space(Vec2::new(picker, row));
            let field = picker_at(ui, place, id, &words, Token::Text, editable)
                .on_hover_text("The signal that the detector reads");
            let anchor = field.rect.left_bottom() + Vec2::new(0.0, space::S6);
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
            let listen = toggle(ui, "Listen", editable, listening, Token::Warn, None)
                .on_hover_text(
                    "Hear the key after its key filter on the cue bus while this view is open",
                );
            if listen.clicked() {
                listening = !listening;
            }
            anchor
        })
        .inner;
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
    Some(anchor)
}

/// Under the first row: the lag of a late key, and the open key picker
/// card at `anchor`.
pub(super) fn key_after(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    fx: &FxInstance,
    editable: bool,
    anchor: Pos2,
) {
    let mirror = cx.mirror;
    let Some(show) = mirror.show() else {
        return;
    };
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
    let (pick_id, _) = key_ids(fx);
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
    /// The curve's colour: a multiband band's; `None`: the text colour.
    pub(super) colour: Option<egui::Color32>,
}

impl TransferGraph<'_> {
    /// Draws the graph in `rect` (a square), and acts on its handles and
    /// threshold lines.
    pub(super) fn show(&self, ui: &mut Ui, cx: &mut Cx<'_>, rect: Rect) {
        let fx = self.fx;
        let graph = Graph {
            rect,
            x: LEVEL,
            y: LEVEL,
        };
        keep_graph(ui, fx.id, self.part, graph);
        graph.paint_frame(ui, &LEVEL_MARKS, &LEVEL_MARKS, None);
        let curve = self.curve;
        self.knee(ui, &graph);
        ui.painter().with_clip_rect(rect).add(Shape::dashed_line(
            &[
                graph.point(LEVEL.min, LEVEL.min),
                graph.point(LEVEL.max, LEVEL.max),
            ],
            Token::Faint.hairline(),
            4.0,
            4.0,
        ));
        let colour = match (fx.bypass, self.colour) {
            (true, _) => Token::Dim.color(),
            (false, Some(colour)) => colour,
            (false, None) => Token::Text.color(),
        };
        graph.paint_curve(
            ui,
            curve
                .output
                .iter()
                .enumerate()
                .map(|(index, db)| (LEVEL.fraction(point_db(index)), LEVEL.fraction(*db))),
            Stroke::new(2.0, colour),
        );
        let thresholds: Vec<&ParamDesc> = in_group(fx.kind, self.group)
            .filter(|desc| desc.key.ends_with("threshold_db"))
            .collect();
        for threshold in &thresholds {
            self.threshold_line(ui, cx, &graph, threshold);
        }
        // Every handle's place first, so they share the touch
        // ([`handle_area`]).
        let mut handles: Vec<(&ParamDesc, String, Pos2)> = (thresholds.iter())
            .map(|threshold| {
                let db = value_of(self.values, threshold);
                let label = match threshold.key.strip_suffix("threshold_db") {
                    Some(prefix) if thresholds.len() > 1 => prefix
                        .chars()
                        .next()
                        .map_or_else(|| "T".to_owned(), |c| c.to_uppercase().collect()),
                    _ => "T".to_owned(),
                };
                (*threshold, label, graph.point(db, curve.at(db)))
            })
            .collect();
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
            // On a small plot the depth handle would sit on the
            // threshold's: it goes (its value box stays).
            let apart =
                (handles.iter()).all(|(_, _, other)| other.distance(center) > 2.0 * HANDLE + 4.0);
            // The last word of the key before its unit: `amount_db` reads
            // `A`, `band2_ratio` reads `R`.
            let key = depth.key.strip_suffix("_db").unwrap_or(depth.key);
            let label: String = key[key.rfind('_').map_or(0, |at| at + 1)..]
                .chars()
                .take(1)
                .flat_map(char::to_uppercase)
                .collect();
            if apart {
                handles.push((depth, label, center));
            }
        }
        let centers: Vec<Pos2> = handles.iter().map(|(_, _, center)| *center).collect();
        for (desc, label, center) in &handles {
            let Some(travel) = self.handle(ui, cx, &graph, (*center, &centers), desc, label) else {
                continue;
            };
            if desc.key.ends_with("threshold_db") {
                let place = LEVEL.fraction(value_of(self.values, desc)) + travel.0;
                drag_set(ui, cx, fx.id, desc, LEVEL.value(place));
            } else {
                drag_by(ui, cx, fx.id, self.values, desc, -travel.1);
            }
        }
        if let Some(db) = self.detector.filter(|db| *db >= LEVEL.min) {
            self.paint_point(ui, &graph, db.min(LEVEL.max));
        }
    }

    /// The current point of the curve at input `db`: the curve up to it in
    /// the accent, the dot, lines to both axes and its levels in words.
    fn paint_point(&self, ui: &Ui, graph: &Graph, db: f32) {
        let rect = graph.rect;
        let output = self.curve.at(db);
        let center = graph.point(db, output);
        let painter = ui.painter().with_clip_rect(rect);
        let lit = (0..POINTS)
            .map(|index| (point_db(index), self.curve.output[index]))
            .take_while(|(input, _)| *input <= db)
            .map(|(input, out)| (LEVEL.fraction(input), LEVEL.fraction(out)));
        graph.paint_curve(ui, lit, Stroke::new(2.5, Token::Accent.color()));
        for line in [
            [center, Pos2::new(center.x, rect.bottom())],
            [center, Pos2::new(rect.left(), center.y)],
        ] {
            painter.add(Shape::dashed_line(
                &line,
                Token::Accent.hairline(),
                3.0,
                3.0,
            ));
        }
        painter.circle_filled(center, DOT, Token::Text.color());
        painter.circle_stroke(center, DOT, Token::Base.hairline());
        // A small plot has no room for its words: the meters read them.
        if rect.height() < SMALL_PLOT {
            return;
        }
        let words = format!("In {db:.1} · Out {}", level_text(output));
        let width = crate::theme::hardware::text_width(ui, &words, Role::Label) + space::S4 * 2.0;
        // Beside the dot on the side with more room, where it fits whole;
        // else in the plot's top left corner, where it fits; else none.
        let (align, offset, room) = if center.x > rect.center().x {
            (Align2::RIGHT_BOTTOM, -space::S6, center.x - rect.left())
        } else {
            (Align2::LEFT_BOTTOM, space::S6, rect.right() - center.x)
        };
        let above = center.y - rect.top() >= LINE + space::S6 * 2.0;
        if width + space::S6 * 2.0 <= room && above {
            boxed(
                ui,
                center + Vec2::new(offset, -space::S6),
                align,
                &words,
                Token::Text,
                width,
            );
        } else if width + space::S6 * 2.0 <= rect.width() {
            boxed(
                ui,
                rect.left_top() + Vec2::new(space::S6, space::S6),
                Align2::LEFT_TOP,
                &words,
                Token::Text,
                width,
            );
        }
    }

    /// The knee as a band around the threshold: the levels where the curve
    /// bends, `knee_db` wide.
    fn knee(&self, ui: &Ui, graph: &Graph) {
        let (Some(knee), Some(threshold)) = (
            find(self.fx.kind, self.group, "knee_db"),
            find(self.fx.kind, self.group, "threshold_db"),
        ) else {
            return;
        };
        let db = value_of(self.values, threshold);
        let half = value_of(self.values, knee) / 2.0;
        if half <= 0.0 {
            return;
        }
        let band = Rect::from_x_y_ranges(
            graph.point(db - half, 0.0).x..=graph.point(db + half, 0.0).x,
            graph.rect.y_range(),
        )
        .intersect(graph.rect);
        ui.painter()
            .rect_filled(band, 0.0, Token::Accent.color().gamma_multiply(0.10));
    }

    /// The line of `threshold` across the graph, which drags across as its
    /// handle does; a double click resets it.
    fn threshold_line(&self, ui: &Ui, cx: &mut Cx<'_>, graph: &Graph, threshold: &ParamDesc) {
        let db = value_of(self.values, threshold);
        let x = graph.point(db, 0.0).x;
        if !graph.rect.x_range().contains(x) {
            return;
        }
        let sense = if self.editable {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let line = Rect::from_x_y_ranges((x - 5.0)..=(x + 5.0), graph.rect.y_range());
        let response = ui
            .interact(
                line,
                Id::new(("fx-threshold-line", self.fx.id, self.part, threshold.id)),
                sense,
            )
            .on_hover_text(threshold.name);
        let token = if response.hovered() || response.dragged() {
            Token::Accent
        } else {
            Token::Dim
        };
        ui.painter()
            .with_clip_rect(graph.rect)
            .add(Shape::dashed_line(
                // It stops over the axis words, so it hides none.
                &[
                    Pos2::new(x, graph.rect.top()),
                    Pos2::new(x, graph.rect.bottom() - LINE),
                ],
                Stroke::new(1.0, token.color()),
                3.0,
                3.0,
            ));
        if !self.editable {
            return;
        }
        let (command, fine, _) = modifiers(ui);
        if response.double_clicked() || (command && response.clicked()) {
            reset(ui, cx, self.fx.id, &[threshold]);
        } else if response.dragged() {
            let (across, _) = graph.travel(response.drag_delta() * fine);
            drag_set(
                ui,
                cx,
                self.fx.id,
                threshold,
                LEVEL.value(LEVEL.fraction(db) + across),
            );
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
        (center, others): (Pos2, &[Pos2]),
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
            handle_area(ui, center, Vec2::splat(HANDLE * 2.0 + 4.0), others),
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
        if response.double_clicked() || (command && response.clicked()) {
            reset(ui, cx, self.fx.id, &[desc]);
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
