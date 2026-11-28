//! Effect views: one view for each family of FX kinds
//! ([`FxKind::family`]).
//!
//! The views follow a console's processing screens: the graph on top (or a
//! dynamics curve at the left), and one block per band or section, all in
//! view at once ([`blocks`]).
//!
//! - EQ ([`eq`]): the response with a node and a fill per band, the
//!   analyser, and a block per band under it; the console EQ has a
//!   hardware face under it ([`face`]).
//! - Graphic EQ ([`graphic`]): a fader for each band under the response.
//! - Dynamics ([`dynamics`]): the transfer curve, its meters and the blocks
//!   in one row; the character compressor has a face per model.
//! - Multiband ([`multiband`]): the bands on the frequency axis and the
//!   selected band's transfer curve, a block per band under them.
//! - Every other kind and a placeholder: the meters and the controls in
//!   rows of function groups (the modes; the levels; the times; the
//!   output; the filters; then each part of the kind's catalogue under its
//!   name), with a hairline between groups. A plug-in shows its generic
//!   parameter page ([`plugin::page`]).
//!
//! The display is the editor: what a graph can set, a drag on it sets.
//! Every continuous control is a value box ([`value_box`]); a face has
//! knobs ([`crate::theme::knob`]). A view sizes its graph to the room that
//! its controls leave, so nothing scrolls on a laptop or a tablet; on a
//! phone the view stacks and the page scrolls.
//!
//! Every view starts with the same title row ([`header`]): the name, then
//! Bypass, Disable, Library (presets) and Remove, which needs a second
//! click; a kind that takes a side-chain key adds its Key source and
//! Listen, the Delay its Tap button ([`tap_button`]), a plug-in its meters. A control or a handle sends the
//! same parameter set; a drag in progress shows over the show's value. In
//! touch mode the control touched last comes to a tall touch-and-slide
//! fader beside the meters ([`rotary::slide`]).
//!
//! While a view shows, it asks the mirror for the detail meters of its
//! instance and, for the EQ views, the spectrum of its strip after the
//! inserts ([`Mirror::watch`](crate::mirror::Mirror::watch)).
//!
//! A placeholder (an FX kind that the engine does not run) shows its
//! settings read-only: the operator cannot hear a change, so the view
//! keeps the values as the show holds them. Remove still works.

pub mod blocks;
pub mod display;
pub mod dynamics;
pub mod eq;
pub mod face;
pub mod graphic;
pub mod history;
pub mod multiband;
pub mod small;

use std::borrow::Cow;
use std::hash::{Hash, Hasher};

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_dsp::{FxFamily, ParamGroup};
use lambda_model::{
    Edit, FxId, FxInstance, FxKind, InsertSlot, ParamDesc, ParamId, ParamKind, ParamRef, ParamSet,
    ParamValue, PresetFx, SampleRate, TAP_TIMEOUT, TapEstimator, tempo_set,
};
use lambda_protocol::{FxSide, PresetFilter, SpectrumTap};

use crate::app::{Armed, Cx, Overlay};
use crate::meters::{FLOOR_DB, FxLevels, Peak};
use crate::mirror::Watch;
use crate::scale::Scale;
use crate::screens::{editor, library, plugin};
use crate::theme::graph::Graph;
use crate::theme::rotary::{self, Knob};
use crate::theme::widgets::{
    action, galley, horizontal_meter, paint_text, reduction_bar, reduction_meter, toggle, two_step,
    vertical_meter,
};
use crate::theme::{Density, LINE, Role, Token, space};

/// The bar width of a plug-in's meter in its title row.
const PLUGIN_METER: f32 = 56.0;
/// The reading width of a plug-in's meter in its title row: `-12.0`.
const PLUGIN_READING: f32 = 40.0;
/// The space between two rows of controls, and between a control row and
/// what is over it.
const ROW_GAP: f32 = space::S8;
/// The width of one meter of the meter column, with its gap: its reading
/// (`-11.1`) and a space from the next.
const METER: f32 = 38.0;
/// The most options of a choice that shows as one; a longer one (such as a
/// delay's divisions or a harmoniser's scales) is a picker that opens its
/// list.
const SHORT_CHOICE: usize = 5;
/// The width from which a view puts its controls beside its graph; under
/// it (a phone) the view stacks.
pub const STACK: f32 = 520.0;

/// The view of one instance under its title row ([`header`]): every
/// parameter. When the engine does not run the kind (not `running`), the
/// controls are read-only.
pub(super) fn body(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, running: bool) {
    let editable = cx.online && running;
    if !running {
        // A placeholder: its blocks, read-only; the engine sends nothing.
        let values = values(ui, fx);
        let controls = Controls {
            fx,
            values: &values,
            editable: false,
        };
        let blocks = blocks::sections(fx.kind);
        let width = ui.available_width();
        let layout = blocks::layout(ui, &blocks, width, f32::INFINITY);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, layout.height), Sense::hover());
        blocks::show(ui, cx, &controls, &blocks, (rect.min, &layout), None);
        return;
    }
    // An EQ's analyser reads the signal into the insert and out of it;
    // off, it asks the engine for nothing.
    let spectra = if analyser_on(ui, fx) {
        [FxSide::Input, FxSide::Output].map(|side| Some(SpectrumTap::Fx(fx.id, side)))
    } else {
        [None, None]
    };
    cx.mirror.watch(Watch { fx: fx.id, spectra });
    match fx.kind.family() {
        FxFamily::Plugin => {
            if let Some(data) = &fx.plugin {
                plugin::page(ui, cx, fx, data, editable);
            }
        }
        FxFamily::Eq => eq::view(ui, cx, fx, editable),
        FxFamily::GraphicEq => graphic::view(ui, cx, fx, editable),
        FxFamily::Dynamics => dynamics::view(ui, cx, fx, editable),
        FxFamily::Multiband => multiband::view(ui, cx, fx, editable),
        FxFamily::Time | FxFamily::Modulation | FxFamily::Colour => {
            let values = values(ui, fx);
            let controls = Controls {
                fx,
                values: &values,
                editable,
            };
            let samples = history::record_levels(ui, cx, fx);
            if face::has_colour_face(fx.kind) {
                face::colour_view(ui, cx, &controls, &samples);
            } else {
                sections_view(ui, cx, &controls, (&samples, &[]));
            }
        }
    }
}

/// The graph that a view drew last for `fx`, where it has one: `part` 0
/// is the main graph, 1 the transfer curve of a multiband band. Drags
/// map through it.
pub fn drawn_graph(ctx: &egui::Context, fx: FxId, part: u8) -> Option<Graph> {
    ctx.data(|data| data.get_temp(Id::new(("fx-graph", fx, part))))
}

/// Records the graph that a view draws, for [`drawn_graph`].
fn keep_graph(ui: &Ui, fx: FxId, part: u8, graph: Graph) {
    ui.data_mut(|data| data.insert_temp(Id::new(("fx-graph", fx, part)), graph));
}

/// The title row of every view ([`editor::card_title`]): after the name,
/// Bypass, Disable (a transaction, which the engine admits or refuses),
/// Library (the presets of the kind, [`library::fx_library`]), Remove (two
/// steps); for a kind that takes a side-chain key, its source and Listen
/// ([`dynamics::key_source`]); for the Delay, Tap ([`tap_button`]); for a
/// plug-in, its meters ([`plugin_meters`]). A plug-in's vendor, version and platform are the
/// name's hover text, and its rack's fault counts a warning mark beside
/// the state. The row wraps in a narrow card. Returns true when the
/// operator confirms the removal.
pub(super) fn header(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    fx: &FxInstance,
    running: bool,
    mut title: editor::CardTitle<'_>,
) -> bool {
    let editable = cx.online && running;
    if let Some(data) = &fx.plugin {
        title.about = Some(plugin::about(cx, fx.id, data));
        title.warning = (cx.mirror.rack(fx.id)).and_then(plugin::rack_counters_text);
    }
    let mut remove = false;
    let mut key = None;
    editor::card_title(ui, cx, &title, |ui, cx| {
        if toggle(ui, "Bypass", editable, fx.bypass, Token::Info, None)
            .on_hover_text("The FX stays in the chain and keeps its latency")
            .clicked()
        {
            cx.set(ParamRef::FxBypass(fx.id), ParamValue::Switch(!fx.bypass));
        }
        if toggle(ui, "Disable", cx.online, fx.disabled, Token::Text, None)
            .on_hover_text(
                "Takes the FX out of the DSP: no load, no latency. It keeps its settings",
            )
            .clicked()
        {
            cx.transact(vec![Edit::SetFxDisabled {
                fx: fx.id,
                disabled: !fx.disabled,
            }]);
        }
        // On a phone the row would take three lines: Library and Remove are
        // in the insert's menu there.
        let phone = ui.max_rect().width() < STACK;
        let gap = if Density::of(ui.ctx()) == Density::Touch {
            space::S8
        } else {
            space::S16
        };
        if !phone {
            ui.add_space(gap);
            let slot = cx.mirror.show().and_then(|show| {
                let strip = show.fx_owner(fx.id)?;
                let index = show
                    .strip(strip)
                    .ok()?
                    .inserts()
                    .iter()
                    .position(|at| *at == Some(fx.id))?;
                Some(InsertSlot {
                    strip,
                    index: u8::try_from(index).ok()?,
                })
            });
            let button = action(ui, "Library", editable && slot.is_some(), false)
                .on_hover_text("Presets of this kind: a click applies one");
            if button.clicked()
                && let Some(slot) = slot
            {
                library::open(
                    cx.view,
                    Overlay::FxLibrary(slot),
                    button.rect.left_bottom() + Vec2::new(0.0, space::S6),
                    PresetFilter::Kind(fx.kind),
                    Some(PresetFx::of(fx)),
                    None,
                );
            }
            remove = two_step(
                ui,
                &mut cx.view.armed,
                Armed::RemoveFx(fx.id),
                "Remove",
                "Confirm remove",
                cx.online,
            );
        }
        if fx.kind.takes_key() {
            ui.add_space(gap);
            key = dynamics::key_source(ui, cx, fx, editable);
        }
        if fx.kind == FxKind::Delay {
            ui.add_space(gap);
            tap_button(ui, cx, fx, editable);
        }
        // On a touch screen the face's model picker is here, so the face
        // keeps its height for its live part.
        if fx.kind == FxKind::CharacterCompressor && Density::of(ui.ctx()) == Density::Touch {
            ui.add_space(gap);
            face::model_picker(ui, cx, fx, editable);
        }
        if has_analyser(fx.kind) {
            ui.add_space(gap);
            let on = analyser_on(ui, fx);
            let switch = toggle(ui, "Analyser", true, on, Token::Text, None).on_hover_text(
                "The spectrum into this insert (dim) and out of it, behind the curve",
            );
            if switch.clicked() {
                ui.data_mut(|data| data.insert_temp(analyser_id(fx.id), !on));
            }
        }
        if fx.kind == FxKind::Plugin {
            ui.add_space(gap);
            plugin_meters(ui, cx, fx);
        }
    });
    if let Some(anchor) = key {
        dynamics::key_after(ui, cx, fx, editable, anchor);
    }
    remove
}

/// The Delay editor's Tap button. From the second tap of a count it sets
/// the tempo of `fx` ([`tempo_set`]) and, when Sync is off, turns Sync on
/// in the same request, so the delay follows the taps at once. It is lit
/// while a count goes on, and its hover gives the tapped tempo. Its
/// [`TapEstimator`] lives in the egui memory of the view.
fn tap_button(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) {
    let id = Id::new(("fx-tap", fx.id));
    let (mut tap, tapped) = ui
        .data(|data| data.get_temp::<(TapEstimator, Option<f32>)>(id))
        .unwrap_or_default();
    let counting = tap.counting(cx.now);
    let hover = tapped.map_or_else(
        || "Tap tempo: tap two or more times; Sync goes on".to_owned(),
        |bpm| format!("Tap tempo: {bpm:.1} BPM tapped"),
    );
    let response = toggle(ui, "Tap", editable, counting, Token::Accent, None).on_hover_text(hover);
    if counting {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(TAP_TIMEOUT));
    }
    if !response.clicked() {
        return;
    }
    let bpm = tap.tap(cx.now);
    ui.data_mut(|data| data.insert_temp(id, (tap, bpm.or(tapped))));
    let Some(bpm) = bpm else {
        return;
    };
    let mut sets = vec![tempo_set(fx.id, bpm)];
    let find = |key: &str| (fx.kind.params().iter()).find(|desc| desc.key == key);
    if let Some(tempo) = find("tempo_bpm") {
        sent(ui, fx.id, tempo, bpm);
    }
    if let Some(sync) = find("sync")
        && fx.params.value(sync) < 0.5
    {
        sent(ui, fx.id, sync, 1.0);
        sets.push(ParamSet {
            target: ParamRef::Fx(fx.id, sync.id),
            value: ParamValue::Number(1.0),
            ramp: None,
        });
    }
    cx.commands
        .push(crate::app::Command::Request(lambda_protocol::Request::Set(
            sets,
        )));
}

/// True for a kind whose view has an analyser: the EQ and graphic EQ
/// families.
fn has_analyser(kind: FxKind) -> bool {
    matches!(kind.family(), FxFamily::Eq | FxFamily::GraphicEq)
}

/// The egui memory key of whether the analyser of the view of `fx` is on.
fn analyser_id(fx: FxId) -> Id {
    Id::new(("fx-analyser", fx))
}

/// True while the view of `fx` shows its analyser: on until the operator
/// turns it off.
fn analyser_on(ui: &Ui, fx: &FxInstance) -> bool {
    has_analyser(fx.kind)
        && ui
            .data(|data| data.get_temp::<bool>(analyser_id(fx.id)))
            .unwrap_or(true)
}

/// The meters of a plug-in in its title row, one compact meter each: `In`
/// and `Out` (the peaks of each channel, when the engine sends them), and
/// `GR` for a kind that reports a gain reduction. Each has its reading at
/// its right and its whole name on hover.
fn plugin_meters(ui: &mut Ui, cx: &Cx<'_>, fx: &FxInstance) {
    let levels = levels(cx, fx);
    let height = Density::of(ui.ctx()).row();
    let meter = |ui: &mut Ui, name: &str, whole: &str, reading: String| {
        let size = Vec2::new(
            galley(ui, name, Role::Label, Token::Dim, f32::INFINITY)
                .size()
                .x
                + space::S4
                + PLUGIN_METER
                + space::S4
                + PLUGIN_READING,
            height,
        );
        let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
        let label = paint_text(
            ui,
            rect.left_center(),
            Align2::LEFT_CENTER,
            name,
            Role::Label,
            Token::Dim,
            rect.width(),
        );
        paint_text(
            ui,
            rect.right_center(),
            Align2::RIGHT_CENTER,
            &reading,
            Role::Mono,
            Token::Text,
            PLUGIN_READING,
        );
        response
            .on_hover_text(format!("{whole}: {reading}"))
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, whole));
        Rect::from_min_size(
            Pos2::new(label.right() + space::S4, rect.center().y - 3.0),
            Vec2::new(PLUGIN_METER, 6.0),
        )
    };
    let input = levels.map(|levels| levels.input.as_slice());
    let output = levels.map(|levels| levels.output.as_slice());
    if let Some(input) = input.filter(|peaks| !peaks.is_empty()) {
        let bar = meter(ui, "In", "Input level", short_level(highest(cx, input)));
        horizontal_meter(ui, bar, input, cx.now, cx.online);
    }
    if fx.kind.reports_gain_reduction() {
        let db = reduction(cx, fx);
        let bar = meter(ui, "GR", "Gain reduction", format!("{db:.1}"));
        reduction_meter(ui, bar, db);
    }
    if let Some(output) = output.filter(|peaks| !peaks.is_empty()) {
        let bar = meter(ui, "Out", "Output level", short_level(highest(cx, output)));
        horizontal_meter(ui, bar, output, cx.now, cx.online);
    }
}

/// The gain reduction of `fx` now, in positive dB: none for a disabled
/// effect ([`levels`]).
fn reduction(cx: &Cx<'_>, fx: &FxInstance) -> f32 {
    if fx.disabled {
        return 0.0;
    }
    cx.mirror
        .reduction(fx.id)
        .map_or(0.0, |peak| peak.level(cx.now).max(0.0))
}

/// The live levels of `fx` (its detail meters): none for a disabled
/// effect, which does not run, so its editor shows no live value at all
/// (a last frame from before it was disabled does not count).
fn levels<'c>(cx: &'c Cx<'_>, fx: &FxInstance) -> Option<&'c FxLevels> {
    cx.mirror.fx_levels(fx.id).filter(|_| !fx.disabled)
}

/// The highest level of `peaks` now.
fn highest(cx: &Cx<'_>, peaks: &[Peak]) -> f32 {
    peaks
        .iter()
        .map(|peak| peak.level(cx.now))
        .fold(f32::NEG_INFINITY, f32::max)
}

/// A level as a meter reads it: `-12.0 dB`, or `-inf` under the floor.
fn level_text(db: f32) -> String {
    if db < FLOOR_DB {
        "-inf".to_owned()
    } else {
        format!("{db:.1} dB")
    }
}

/// The width of the meter column of `fx` ([`meter_column`]): the meters,
/// and in touch mode, once a control was touched, the touch-and-slide
/// fader.
fn meter_width(ui: &Ui, fx: &FxInstance) -> f32 {
    let meters = if fx.kind.reports_gain_reduction() {
        METER * 3.0
    } else {
        METER * 2.0
    };
    if touched_control(ui, fx).is_some() {
        meters + space::S8 + rotary::SLIDE
    } else {
        meters
    }
}

/// The control that a finger touched last in a view, for the
/// touch-and-slide fader: its parameter and, for a face's knob, how the
/// knob reads it, so the fader moves as the knob does.
#[derive(Clone, Debug)]
struct Touched {
    param: ParamId,
    face: Option<FaceTouch>,
}

/// How a touched face knob reads its parameter: its travel (the model's
/// part of the range), its sense and its legend.
#[derive(Clone, Debug)]
struct FaceTouch {
    scale: Scale,
    reversed: bool,
    legend: String,
    /// The face's model when it was touched: another model has other
    /// knobs, so the fader closes.
    model: Option<f32>,
}

/// Keeps `touched` as the control that a finger touched last in the view
/// of `fx`.
fn touch(ui: &Ui, fx: FxId, touched: Touched) {
    ui.data_mut(|data| data.insert_temp(touched_id(fx), touched));
}

/// The continuous control of `fx` that a finger touched last, in touch
/// mode, and how its knob reads it: the touch-and-slide fader moves it.
fn touched_control(ui: &Ui, fx: &FxInstance) -> Option<(&'static ParamDesc, Option<FaceTouch>)> {
    if Density::of(ui.ctx()) != Density::Touch {
        return None;
    }
    let touched = ui.data(|data| data.get_temp::<Touched>(touched_id(fx.id)))?;
    let model = (fx.kind.params().iter())
        .find(|desc| desc.key == "model")
        .map(|desc| fx.params.value(desc));
    if touched
        .face
        .as_ref()
        .is_some_and(|face| face.model != model)
    {
        return None;
    }
    (fx.kind.params().iter())
        .find(|desc| desc.id == touched.param && desc.kind == ParamKind::Continuous)
        .map(|desc| (desc, touched.face))
}

/// The meter column of a view in `rect`: the input, the gain reduction of
/// a kind that reports it, and the output, each a vertical meter with its
/// name over it (`In`, `GR`, `Out`) and its reading under it. A meter
/// that the engine does not send stays dark and reads `-inf`. In touch
/// mode, once a control was touched, the touch-and-slide fader of that
/// control stands at its right ([`rotary::slide`]).
fn meter_column(ui: &mut Ui, cx: &mut Cx<'_>, controls: &Controls<'_>, rect: Rect) {
    let fx = controls.fx;
    if let Some((desc, face)) = touched_control(ui, fx) {
        let fader = Rect::from_min_max(
            Pos2::new(rect.right() - rotary::SLIDE, rect.top()),
            rect.max,
        );
        let name = face.as_ref().map_or_else(
            || control_name(desc),
            |face| Cow::Owned(face.legend.clone()),
        );
        let mut knob = knob(controls, desc, &name);
        if let Some(face) = &face {
            // The face knob's travel and sense; its own drag place, which
            // the view does not read as a place on the whole scale.
            knob.id = face_id(fx.id, desc.id);
            knob.scale = face.scale;
            knob.reversed = face.reversed;
        }
        if let Some(new) = rotary::slide(ui, fader, Some(&knob)) {
            cx.set(ParamRef::Fx(fx.id, desc.id), ParamValue::Number(new));
            // The graph follows the fader, and a kept notch gives way.
            let position = Scale::fx(desc).position(new);
            ui.data_mut(|data| data.insert_temp(handle_id(fx.id, desc.id), position));
            sent(ui, fx.id, desc, new);
        }
    }
    let cx: &Cx<'_> = cx;
    let levels = levels(cx, fx);
    let input = levels.map_or(&[][..], |levels| levels.input.as_slice());
    let output = levels.map_or(&[][..], |levels| levels.output.as_slice());
    let mut x = rect.left();
    let mut column = |name: &str, hover: &str, reading: String, draw: &dyn Fn(Rect)| {
        let cell = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(METER, rect.height()));
        x += METER;
        paint_text(
            ui,
            Pos2::new(cell.center().x, cell.top() + LINE / 2.0),
            Align2::CENTER_CENTER,
            name,
            Role::Label,
            Token::Dim,
            METER,
        );
        let bar = Rect::from_center_size(
            Pos2::new(cell.center().x, cell.center().y),
            Vec2::new(10.0, (cell.height() - 2.0 * LINE - space::S8).max(0.0)),
        );
        draw(bar);
        paint_text(
            ui,
            Pos2::new(cell.center().x, cell.bottom() - LINE / 2.0),
            Align2::CENTER_CENTER,
            reading,
            Role::MonoSmall,
            Token::Text,
            METER,
        );
        ui.interact(cell, Id::new(("fx-meter", fx.id, name)), Sense::hover())
            .on_hover_text(hover);
    };
    let silent = [Peak::default()];
    let input_peaks = if input.is_empty() { &silent[..] } else { input };
    column(
        "In",
        "Input level",
        short_level(highest(cx, input)),
        &|bar| vertical_meter(ui, bar, input_peaks, cx.now, cx.online),
    );
    if fx.kind.reports_gain_reduction() {
        let db = reduction(cx, fx);
        // The reading holds the largest reduction of the last seconds, and
        // a line on the bar marks it.
        let held = history::held_reduction(&history::drawn(ui.ctx(), fx.id), cx.now).max(db);
        column(
            "GR",
            "Gain reduction: the bar now, the line and the reading the largest of the last 2 s",
            format!("{held:.1}"),
            &|bar| {
                reduction_bar(ui, bar, db);
                if held > 0.05 {
                    let y = bar.top() + bar.height() * (held / 24.0).clamp(0.0, 1.0);
                    ui.painter().hline(
                        (bar.left() - 2.0)..=(bar.right() + 2.0),
                        y,
                        egui::Stroke::new(2.0, Token::Text.color()),
                    );
                }
            },
        );
    }
    let output_peaks = if output.is_empty() {
        &silent[..]
    } else {
        output
    };
    column(
        "Out",
        "Output level",
        short_level(highest(cx, output)),
        &|bar| vertical_meter(ui, bar, output_peaks, cx.now, cx.online),
    );
}

/// A level as a narrow meter reads it: `-12.0`, or `-inf`.
fn short_level(db: f32) -> String {
    if db < FLOOR_DB {
        "-inf".to_owned()
    } else {
        format!("{db:.1}")
    }
}

/// What draws a view's display in its rectangle ([`frame`]).
type Display<'d> = &'d mut dyn FnMut(&mut Ui, &mut Cx<'_>, Rect);

/// The height of a view's display on a phone: the graph shares the first
/// screen with the first row of blocks.
const PHONE_DISPLAY: f32 = 140.0;
/// The share of its least height that a display keeps when the blocks
/// under it do not fit.
const SHRUNK_DISPLAY: f32 = 0.8;

/// The frame of every view but a face's: the display on top, as high as
/// the blocks under it leave (at least `least`), the meter column at its
/// right, then the blocks across. `top` draws the display in its
/// rectangle.
/// On a phone: the display, the blocks, then the meters.
fn frame(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    (blocks, selected): (&[blocks::Block], Option<usize>),
    (least, top): (f32, Display<'_>),
) {
    let width = ui.available_width();
    let meters = meter_width(ui, controls.fx);
    if width < STACK {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, PHONE_DISPLAY), Sense::hover());
        top(ui, cx, rect);
        ui.add_space(ROW_GAP);
        let layout = blocks::layout(ui, blocks, width, f32::INFINITY);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, layout.height), Sense::hover());
        blocks::show(ui, cx, controls, blocks, (rect.min, &layout), selected);
        ui.add_space(ROW_GAP);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, 150.0), Sense::hover());
        meter_column(ui, cx, controls, rect);
        return;
    }
    let room = ui.available_height();
    let mut least = least;
    let mut layout = blocks::layout(ui, blocks, width, room - least - ROW_GAP);
    // Blocks that do not fit over a display of `least` take a fifth of it,
    // so a view with many parts (four harmony voices) does not scroll.
    if layout.height > room - least - ROW_GAP {
        least *= SHRUNK_DISPLAY;
        layout = blocks::layout(ui, blocks, width, room - least - ROW_GAP);
    }
    let height = (room - layout.height - ROW_GAP).max(least);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new(width - meters - space::S16, height),
            Sense::hover(),
        );
        top(ui, cx, rect);
        ui.add_space(space::S16);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, height), Sense::hover());
        meter_column(ui, cx, controls, rect);
    });
    ui.add_space(ROW_GAP);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, layout.height), Sense::hover());
    blocks::show(ui, cx, controls, blocks, (rect.min, &layout), selected);
}

/// The view of the time, modulation and colour kinds, and of a dynamics
/// kind with no curve: its display drawn from its values on top where it
/// has one ([`display`]), else the history of its levels
/// ([`history::strip`]); the meters at its right; its blocks under them.
fn sections_view(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    (samples, words): (&[history::Sample], &[(Token, String)]),
) {
    let fx = controls.fx;
    let blocks = blocks::sections(fx.kind);
    let shows = display::has_display(fx.kind);
    let mut top = |ui: &mut Ui, cx: &mut Cx<'_>, rect: Rect| {
        if shows {
            display::show(ui, cx, controls, rect);
        } else {
            history::strip(ui, rect, (samples, cx.now), words);
        }
    };
    // The display (or the history) takes all the room that the blocks
    // under it leave, to the card's foot.
    frame(ui, cx, controls, (&blocks, None), (120.0, &mut top));
}

/// The ID under which a value box keeps the position of a drag of
/// parameter `param` (on the parameter's whole scale); with `"slide"`, the
/// touch-and-slide fader's.
fn drag_id(fx: FxId, param: ParamId) -> Id {
    Id::new(("fx-param", fx, param))
}

/// The ID of a face's knob of parameter `param`. Its drag place is on the
/// knob's own travel (a model's part of the range, its steps, or reversed),
/// so the view reads the knob's value from [`handle_id`] and its pending
/// value, never from its place.
fn face_id(fx: FxId, param: ParamId) -> Id {
    drag_id(fx, param).with("face")
}

/// The ID under which a graph handle keeps its drag.
fn handle_id(fx: FxId, param: ParamId) -> Id {
    Id::new(("fx-handle", fx, param))
}

/// The value of each parameter of `fx` that a view draws: the value of a
/// drag in progress, else the value that a wheel notch or a key gave a
/// control while the engine's answer is on its way
/// ([`rotary::pending`]), else the show's value. With no pointer
/// down, it forgets the drags of the graph handles.
fn values(ui: &Ui, fx: &FxInstance) -> Vec<(ParamId, f32)> {
    let dragging = ui.input(|input| input.pointer.any_down());
    fx.kind
        .params()
        .iter()
        .map(|desc| {
            let stored = fx.params.value(desc);
            let id = drag_id(fx.id, desc.id);
            let handle = handle_id(fx.id, desc.id);
            if !dragging {
                ui.data_mut(|data| data.remove::<f32>(handle));
            }
            let dragged = [handle, id, id.with("slide")]
                .into_iter()
                .filter(|_| dragging)
                .find_map(|id| ui.data(|data| data.get_temp::<f32>(id)))
                .map(|position| Scale::fx(desc).value(position));
            let value = dragged
                .or_else(|| rotary::pending(ui, id, stored))
                .unwrap_or(stored);
            (desc.id, value)
        })
        .collect()
}

/// The value of `desc` in `values`, or its default.
fn value_of(values: &[(ParamId, f32)], desc: &ParamDesc) -> f32 {
    values
        .iter()
        .find(|(id, _)| *id == desc.id)
        .map_or(desc.default, |(_, value)| *value)
}

/// Moves `desc` of `fx` to `value` from a graph handle: the view shows it
/// at once, and the engine gets the parameter set.
fn drag_set(ui: &Ui, cx: &mut Cx<'_>, fx: FxId, desc: &ParamDesc, value: f32) {
    drag_set_all(ui, cx, fx, &[(desc, value)]);
}

/// Moves each parameter of `moves` from one graph handle, in one request:
/// the engine never has one without the others (an EQ node's frequency
/// and gain).
fn drag_set_all(ui: &Ui, cx: &mut Cx<'_>, fx: FxId, moves: &[(&ParamDesc, f32)]) {
    let sets: Vec<ParamSet> = (moves.iter())
        .map(|(desc, value)| {
            let value = value.clamp(desc.min, desc.max);
            let position = Scale::fx(desc).position(value);
            ui.data_mut(|data| data.insert_temp(handle_id(fx, desc.id), position));
            sent(ui, fx, desc, value);
            ParamSet {
                target: ParamRef::Fx(fx, desc.id),
                value: ParamValue::Number(value),
                ramp: None,
            }
        })
        .collect();
    if !sets.is_empty() {
        cx.commands
            .push(crate::app::Command::Request(lambda_protocol::Request::Set(
                sets,
            )));
    }
}

/// Moves `desc` by `travel` of its control's travel (0 to 1), from a graph
/// handle.
fn drag_by(
    ui: &Ui,
    cx: &mut Cx<'_>,
    fx: FxId,
    values: &[(ParamId, f32)],
    desc: &ParamDesc,
    travel: f32,
) {
    let scale = Scale::fx(desc);
    let position = scale.position(value_of(values, desc)) + travel;
    drag_set(ui, cx, fx, desc, scale.value(position));
}

/// The modifiers of a graph drag: Ctrl or Cmd (reset), Shift (fine) and
/// Alt (the second dimension, such as Q).
fn modifiers(ui: &Ui) -> (bool, f32, bool) {
    ui.input(|input| {
        let fine = if input.modifiers.shift { 0.1 } else { 1.0 };
        (input.modifiers.command, fine, input.modifiers.alt)
    })
}

/// Sets every one of `params` of `fx` to its default: a double click on a
/// graph handle.
fn reset(ui: &Ui, cx: &mut Cx<'_>, fx: FxId, params: &[&ParamDesc]) {
    for desc in params {
        cx.set(ParamRef::Fx(fx, desc.id), ParamValue::Number(desc.default));
        sent(ui, fx, desc, desc.default);
    }
}

/// Keeps `value`, sent for `desc` of `fx` by a graph, a fader or a
/// button, as the parameter's one pending value (its value box's and its
/// face knob's too): it replaces what any control sent before, so nothing
/// snaps back to that.
fn sent(ui: &Ui, fx: FxId, desc: &ParamDesc, value: f32) {
    rotary::keep_pending(ui, drag_id(fx, desc.id), value);
}

/// The sample rate of the show, for curves.
fn rate(cx: &Cx<'_>) -> SampleRate {
    cx.mirror
        .show()
        .map_or(SampleRate::Hz48000, |show| show.rate)
}

/// A hash of a kind, a rate and values: the key of a cached curve.
fn curve_key(
    kind: FxKind,
    rate: SampleRate,
    values: impl IntoIterator<Item = (ParamId, f32)>,
) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    u16::from(kind).hash(&mut hasher);
    rate.hz().hash(&mut hasher);
    for (id, value) in values {
        id.hash(&mut hasher);
        value.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

/// The parameters of `fx` in `group` (`None`: the whole kind's), in
/// catalogue order.
fn in_group(kind: FxKind, group: Option<ParamGroup>) -> impl Iterator<Item = &'static ParamDesc> {
    kind.params()
        .iter()
        .filter(move |desc| desc.group.map(|g| g.index) == group.map(|g| g.index))
}

/// The parameter of `group` whose key ends in `suffix`.
fn find(kind: FxKind, group: Option<ParamGroup>, suffix: &str) -> Option<&'static ParamDesc> {
    in_group(kind, group).find(|desc| desc.key.ends_with(suffix))
}

/// The selected part (band) of a view of `fx`, below `count`.
fn selected_part(ui: &Ui, fx: FxId, count: usize) -> usize {
    ui.data(|data| data.get_temp::<usize>(Id::new(("fx-part", fx))))
        .unwrap_or(0)
        .min(count.saturating_sub(1))
}

/// Selects part `part` of the view of `fx`.
fn select_part(ui: &Ui, fx: FxId, part: usize) {
    ui.data_mut(|data| data.insert_temp(Id::new(("fx-part", fx)), part));
}

/// The group of part `part` (from 0) of a kind with `count` parts, as
/// the curves count them: group index `part + 1`. A kind with one part
/// has its parameters in the whole kind (`None`).
fn part_group(kind: FxKind, part: usize, count: usize) -> Option<ParamGroup> {
    if count < 2 {
        return None;
    }
    let index = u8::try_from(part + 1).ok()?;
    kind.params()
        .iter()
        .filter_map(|desc| desc.group)
        .find(|group| group.index == index)
}

/// The name of a parameter under its group's title: without the group's
/// name, so `Band 2 frequency` reads `Frequency` under `Band 2`.
fn short_name(desc: &ParamDesc) -> Cow<'static, str> {
    let rest = desc
        .group
        .and_then(|group| desc.name.strip_prefix(group.name))
        .and_then(|rest| rest.strip_prefix(' '));
    match rest {
        Some(rest) => {
            let mut chars = rest.chars();
            chars.next().map_or(Cow::Borrowed(desc.name), |first| {
                Cow::Owned(first.to_uppercase().chain(chars).collect())
            })
        }
        None => Cow::Borrowed(desc.name),
    }
}

/// The name over a control: the short name, and shorter where a long name
/// would cut, so `Key high-pass frequency` reads `HP freq` in its group.
fn control_name(desc: &ParamDesc) -> Cow<'static, str> {
    let name = short_name(desc);
    let name = name.strip_prefix("Key ").map_or_else(
        || name.clone(),
        |rest| {
            let mut chars = rest.chars();
            Cow::Owned(
                chars
                    .next()
                    .map(|first| first.to_uppercase().chain(chars).collect())
                    .unwrap_or_default(),
            )
        },
    );
    let replaced = [
        ("High-pass frequency", "HP freq"),
        ("Low-pass frequency", "LP freq"),
        ("Key filter frequency", "Filter freq"),
        ("Make-up gain", "Make-up"),
        ("Drum/horn balance", "Balance"),
        ("Stage two drive", "Drive"),
        ("Attack time", "Att. time"),
        ("Upper threshold", "Upper thr."),
        ("Lower threshold", "Lower thr."),
        ("Dynamic range", "Range"),
        ("Acceleration", "Accel."),
        ("Early reflections", "Early"),
    ]
    .into_iter()
    .find(|(long, _)| name == *long);
    match replaced {
        Some((_, short)) => Cow::Borrowed(short),
        None => name,
    }
}

/// What the controls of a view act on, and their size.
struct Controls<'a> {
    fx: &'a FxInstance,
    values: &'a [(ParamId, f32)],
    editable: bool,
}

/// The order of the output's block: last, after the parts of the
/// catalogue (a saturation's stages, a pitch shifter's voices).
const OUTPUT: u16 = 1_000;

/// The function of a parameter, for its block: the modes (choices), the
/// levels, the times (a delay's division too), the filters (a de-esser's
/// frequency and Q too), each part of the catalogue (such as `Key
/// filter`), then the output ([`OUTPUT`]). Returns the block's order and,
/// for a part of the catalogue, its name.
fn function(desc: &ParamDesc) -> (u16, Option<&'static str>) {
    if let Some(group) = desc.group {
        return (100 + u16::from(group.index), Some(group.name));
    }
    let key = desc.key;
    // A delay's division is a time, with Sync and Tempo.
    if matches!(desc.kind, ParamKind::Choice(_)) && key != "division" {
        return (0, None);
    }
    let ends = |suffix: &str| key.ends_with(suffix);
    let starts = |prefix: &str| key.starts_with(prefix);
    let order =
        if ends("_ms") || ends("_bpm") || key == "sync" || key == "division" || key == "bass_decay"
        {
            2
        } else if ["makeup", "mix", "output", "dry", "colour", "ceiling"]
            .into_iter()
            .any(starts)
        {
            OUTPUT
        } else if key.contains("cut") || key == "freq_hz" || key == "q" {
            4
        } else {
            1
        };
    (order, None)
}

/// The egui memory key of the control that a finger touched last in the
/// view of `fx`, for the touch-and-slide fader.
fn touched_id(fx: FxId) -> Id {
    Id::new(("fx-touched", fx))
}

/// The touch-and-slide fader's view of the control of `desc`.
fn knob<'a>(controls: &Controls<'_>, desc: &'static ParamDesc, name: &'a str) -> Knob<'a> {
    Knob {
        id: drag_id(controls.fx.id, desc.id),
        name,
        full: desc.name,
        value: value_of(controls.values, desc),
        scale: Scale::fx(desc),
        reset: desc.default,
        enabled: controls.editable,
        reversed: false,
    }
}
