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

use super::blocks::{self, Block};
use super::history::{self, Sample};
use super::{
    Controls, STACK, beside_meters, curve_key, drag_by, drag_set, face, find, function, groups,
    highest, in_group, keep_graph, level_text, meter_column, meter_width, modifiers, rate,
    reduction, reset, value_of, values,
};
use crate::app::Cx;
use crate::screens::notice::object_name;
use crate::screens::patch::tap_name;
use crate::theme::graph::{Axis, Graph, HANDLE, HandleLook, paint_handle};
use crate::theme::widgets::{
    galley, list_row, note, paint_state, paint_text, picker, popover, popover_title, toggle,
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
/// The smallest and the largest side of the graph.
const LEAST: f32 = 150.0;
const MOST: f32 = 520.0;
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

/// The dynamics view of a running instance: the curve and its meters at
/// the left, the controls at the right, the curve as large as the room
/// that the controls leave. On a phone the controls go under the curve.
#[allow(
    clippy::too_many_lines,
    reason = "one view: its states, history, curve, meters and blocks"
)]
pub(super) fn view(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) {
    let values = values(ui, fx);
    let meter = |key: &str| {
        let id = fx.kind.meters().iter().find(|meter| meter.key == key)?.id.0;
        cx.mirror.fx_levels(fx.id)?.value(id, cx.now)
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
    let groups = groups(fx.kind.params().iter(), None);
    let levels = cx.mirror.fx_levels(fx.id);
    let samples = history::record(
        ui,
        fx.id,
        Sample {
            time: cx.now,
            input: highest(cx, levels.map_or(&[][..], |levels| levels.input.as_slice())),
            output: highest(
                cx,
                levels.map_or(&[][..], |levels| levels.output.as_slice()),
            ),
            reduction: reduction(cx, fx),
            open: meter("open").map(|open| open >= 0.5),
        },
    );
    if fx.kind == FxKind::CharacterCompressor {
        character_view(ui, cx, &controls);
        return;
    }
    let Some(curve) = cached(ui, (fx.id, 0), fx.kind, 0, &values, rate(cx)) else {
        beside_meters(ui, cx, &controls, &groups, &words);
        return;
    };
    let graph = TransferGraph {
        fx,
        values: &values,
        curve: &curve,
        group: None,
        part: 0,
        detector,
        editable,
        history: (&samples, cx.now),
    };
    let blocks = control_blocks(fx.kind);
    let width = ui.available_width();
    let meters = meter_width(ui, fx);
    if width < STACK {
        let side = (width - meters - space::S12).clamp(LEAST, 320.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            graph.show(ui, cx, side, &words);
            ui.add_space(space::S12);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, side), Sense::hover());
            meter_column(ui, cx, &controls, rect);
        });
        ui.add_space(space::S12);
        let layout = blocks::layout(ui, &blocks, width, f32::INFINITY);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, layout.height), Sense::hover());
        blocks::show(ui, cx, &controls, &blocks, (rect.min, &layout), None);
        return;
    }
    // The largest curve that leaves the blocks room beside it.
    let room = ui.available_height();
    let blocks_width = |side: f32| width - side - meters - space::S16 * 2.0;
    let mut side = (width * 0.4).min(room).clamp(LEAST, MOST);
    while side > LEAST && blocks::layout(ui, &blocks, blocks_width(side), room).height > room {
        side -= 10.0;
    }
    let beside = blocks::layout(ui, &blocks, blocks_width(side), room);
    if beside.height > room {
        // A short card (a tablet): the blocks go under the curve, across.
        let under = blocks::layout(ui, &blocks, width, room / 2.0);
        let side = (room - under.height - space::S12).clamp(LEAST * 0.8, MOST);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            graph.show(ui, cx, side, &words);
            ui.add_space(space::S16);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, side), Sense::hover());
            meter_column(ui, cx, &controls, rect);
        });
        ui.add_space(space::S12);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, under.height), Sense::hover());
        blocks::show(ui, cx, &controls, &blocks, (rect.min, &under), None);
        return;
    }
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        graph.show(ui, cx, side, &words);
        ui.add_space(space::S16);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, side), Sense::hover());
        meter_column(ui, cx, &controls, rect);
        ui.add_space(space::S16);
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(blocks_width(side), beside.height), Sense::hover());
        blocks::show(ui, cx, &controls, &blocks, (rect.min, &beside), None);
    });
}

/// The blocks of a dynamics kind, in the order of their function: the
/// modes, the levels, the times, the output, the filters, then each part
/// of the kind's catalogue (such as `Key filter`) under its name.
fn control_blocks(kind: FxKind) -> Vec<Block> {
    let mut keyed: Vec<(u16, Block)> = Vec::new();
    for desc in kind.params() {
        let (order, title) = function(desc, None);
        if let Some((_, block)) = keyed.iter_mut().find(|(key, _)| *key == order) {
            block.cells.push(desc);
        } else {
            let title = title.unwrap_or(match order {
                0 => "Mode",
                1 => "Level",
                2 => "Time",
                3 => "Output",
                _ => "Filter",
            });
            keyed.push((order, Block::section(title, vec![desc])));
        }
    }
    keyed.sort_by_key(|(order, _)| *order);
    // A block of one choice takes the choice's name (`Type`, `Detect`).
    for (order, block) in &mut keyed {
        if let ([desc], 0) = (block.cells.as_slice(), *order) {
            block.title = super::control_name(desc);
        }
    }
    keyed.into_iter().map(|(_, block)| block).collect()
}

/// The character compressor's view: its model's face, and the meters at
/// its right.
fn character_view(ui: &mut Ui, cx: &mut Cx<'_>, controls: &Controls<'_>) {
    let width = ui.available_width();
    let meters = meter_width(ui, controls.fx);
    let face_width = if width < STACK {
        width
    } else {
        width - meters - space::S16
    };
    let height = face::character_height(ui, controls, face_width);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(face_width, height), Sense::hover());
        face::character(ui, cx, controls, rect);
        if width >= STACK {
            ui.add_space(space::S16);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, height), Sense::hover());
            meter_column(ui, cx, controls, rect);
        }
    });
    if width < STACK {
        ui.add_space(space::S12);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, 150.0), Sense::hover());
        meter_column(ui, cx, controls, rect);
    }
}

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
    let field = picker(ui, &key_words(show, fx.key), Token::Text, KEY_PICKER)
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
        .on_hover_text("Hear the key after its key filter on the cue bus while this view is open");
    if listen.clicked() {
        listening = !listening;
    }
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
    /// The live level history behind the curve ([`history`]) and now; an
    /// empty one draws none.
    pub(super) history: (&'a [Sample], f64),
}

impl TransferGraph<'_> {
    /// Draws the graph, `size` square, with `words` (states) in its top
    /// left corner, and acts on its handles and threshold lines.
    pub(super) fn show(&self, ui: &mut Ui, cx: &mut Cx<'_>, size: f32, words: &[(Token, String)]) {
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
        self.paint_history(ui, &graph);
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
            self.threshold_line(ui, cx, &graph, threshold);
        }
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
            // The last word of the key before its unit: `amount_db` reads
            // `A`, `band2_ratio` reads `R`.
            let key = depth.key.strip_suffix("_db").unwrap_or(depth.key);
            let label: String = key[key.rfind('_').map_or(0, |at| at + 1)..]
                .chars()
                .take(1)
                .flat_map(char::to_uppercase)
                .collect();
            if let Some(travel) = self.handle(ui, cx, &graph, center, depth, &label) {
                drag_by(ui, cx, fx.id, self.values, depth, -travel.1);
            }
        }
        if let Some(db) = self.detector.filter(|db| *db >= LEVEL.min) {
            self.paint_point(ui, &graph, db.min(LEVEL.max));
        }
        let mut y = rect.top() + space::S6 + LINE / 2.0;
        for (dot, word) in words {
            let width = galley(ui, word, Role::Label, Token::Text, f32::INFINITY)
                .size()
                .x;
            let x = rect.right() - width - space::S16 - space::S6;
            let back = Rect::from_min_max(
                Pos2::new(x - space::S4, y - LINE / 2.0),
                Pos2::new(rect.right() - space::S4, y + LINE / 2.0),
            );
            ui.painter().rect_filled(
                back,
                radius::SMALL,
                Token::Base.color().gamma_multiply(0.85),
            );
            paint_state(ui, x, y, *dot, word, Token::Text, rect.width() / 2.0);
            y += LINE + space::S2;
        }
    }

    /// The level history behind the curve, on the same level scale: the
    /// input as a shaded area, the output as a line, the gain reduction as
    /// a line down from the top, a gate's open time as a bar along the
    /// foot; time runs right to left over [`history::SPAN`] seconds. A
    /// legend says which is which.
    fn paint_history(&self, ui: &Ui, graph: &Graph) {
        let (samples, now) = self.history;
        if samples.len() < 2 {
            return;
        }
        let rect = graph.rect;
        let painter = ui.painter().with_clip_rect(rect);
        #[allow(clippy::cast_possible_truncation, reason = "a few seconds")]
        let span = history::SPAN as f32;
        let x = |time: f64| {
            #[allow(clippy::cast_possible_truncation, reason = "a few seconds")]
            let ago = (now - time) as f32;
            rect.right() - rect.width() * ago / span
        };
        let y = |db: f32| graph.point(LEVEL.min, db.clamp(LEVEL.min, LEVEL.max)).y;
        // The input as an area: each sample's level to the next sample.
        let shade = Token::SegmentOff.color().gamma_multiply(0.7);
        for pair in samples.windows(2) {
            let (left, right) = (x(pair[0].time), x(pair[1].time) + 0.5);
            if pair[0].input > LEVEL.min {
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(left, y(pair[0].input)),
                        Pos2::new(right, rect.bottom()),
                    ),
                    0.0,
                    shade,
                );
            }
            if pair[0].open == Some(true) {
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(left, rect.bottom() - 4.0),
                        Pos2::new(right, rect.bottom()),
                    ),
                    0.0,
                    Token::Success.color().gamma_multiply(0.7),
                );
            }
        }
        let output: Vec<Pos2> = (samples.iter())
            .map(|sample| Pos2::new(x(sample.time), y(sample.output)))
            .collect();
        painter.add(Shape::line(output, Stroke::new(1.0, Token::Dim.color())));
        let per_db = rect.height() / (LEVEL.max - LEVEL.min);
        let reduction: Vec<Pos2> = (samples.iter())
            .map(|sample| Pos2::new(x(sample.time), rect.top() + sample.reduction * per_db))
            .collect();
        if samples.iter().any(|sample| sample.reduction > 0.05) {
            painter.add(Shape::line(
                reduction,
                Stroke::new(1.5, Token::Warn.color()),
            ));
        }
        let gate = if samples.iter().any(|sample| sample.open.is_some()) {
            "GR from the top · foot bar: open"
        } else {
            "GR from the top"
        };
        // Two short lines, so that a small graph shows them whole.
        let at = rect.left_bottom() + Vec2::new(space::S24, -space::S16 - space::S6);
        let width = rect.width() - space::S24 - space::S4;
        let line = boxed(ui, at, Align2::LEFT_BOTTOM, gate, Token::Dim, width);
        let above = Pos2::new(at.x, line.top() - 2.0);
        let words = "Last 5 s: in shaded · out line";
        boxed(ui, above, Align2::LEFT_BOTTOM, words, Token::Dim, width);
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
        let words = format!("In {db:.1} · Out {}", level_text(output));
        // On the side with more room, as wide as that room.
        let (align, offset, room) = if center.x > rect.center().x {
            (Align2::RIGHT_BOTTOM, -space::S6, center.x - rect.left())
        } else {
            (Align2::LEFT_BOTTOM, space::S6, rect.right() - center.x)
        };
        boxed(
            ui,
            center + Vec2::new(offset, -space::S6),
            align,
            &words,
            Token::Text,
            room - space::S6 * 2.0,
        );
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
                &[
                    Pos2::new(x, graph.rect.top()),
                    Pos2::new(x, graph.rect.bottom()),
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
            reset(cx, self.fx.id, &[threshold]);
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
        if response.double_clicked() || (command && response.clicked()) {
            reset(cx, self.fx.id, &[desc]);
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
