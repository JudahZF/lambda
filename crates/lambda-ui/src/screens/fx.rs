//! Effect views: one view for each family of FX kinds
//! ([`FxKind::family`]).
//!
//! - EQ ([`eq`]): the response, a node for each band, the analyser; the
//!   selected band's controls in one strip under it.
//! - Graphic EQ ([`graphic`]): a fader for each band under the response.
//! - Dynamics ([`dynamics`]): the transfer curve, its meters beside it, and
//!   the controls at its side.
//! - Multiband ([`multiband`]): the bands on the frequency axis, and the
//!   transfer curve and controls of the selected band.
//! - Every other kind and a placeholder: the meters and the controls. A
//!   plug-in shows its generic parameter page ([`plugin::page`]).
//!
//! The display is the editor: what a graph can set, a drag on it sets. The
//! controls are small and sit close to what they change: rotary controls
//! ([`rotary`]), switches and choices in rows of function groups (the
//! modes; the levels, such as threshold and ratio; the times; the output,
//! such as make-up and mix; the filters; then each part of the kind's
//! catalogue, such as `Key filter`, under its name), with a hairline
//! between groups. Rows wrap where the width ends. A view sizes its graph
//! to the room that its controls leave, so nothing scrolls on a laptop or
//! a tablet; on a phone the view stacks and the page scrolls.
//!
//! Every view starts with the same title row ([`header`]): the name, then
//! Bypass, Disable, Library (presets) and Remove, which needs a second
//! click; a kind that takes a side-chain key adds its Key source and
//! Listen, a plug-in its meters. A control or a handle sends the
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

pub mod display;
pub mod dynamics;
pub mod eq;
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
    ParamValue, PresetFx, SampleRate,
};
use lambda_protocol::{FxSide, PresetFilter, SpectrumTap};

use crate::app::{Armed, Cx, Overlay};
use crate::meters::{FLOOR_DB, Peak};
use crate::mirror::Watch;
use crate::scale::Scale;
use crate::screens::{editor, library, plugin};
use crate::theme::graph::Graph;
use crate::theme::rotary::{self, Knob};
use crate::theme::widgets::{
    action, choice, galley, horizontal_meter, list_row, paint_state, paint_text, picker,
    reduction_bar, reduction_meter, toggle, toggle_at, toggle_width, two_step, vertical_meter,
};
use crate::theme::{Density, LINE, Role, Token, space};

/// The bar width of a plug-in's meter in its title row.
const PLUGIN_METER: f32 = 56.0;
/// The reading width of a plug-in's meter in its title row: `-12.0`.
const PLUGIN_READING: f32 = 40.0;
/// The space between two rows of controls, and between a control row and
/// what is over it.
const ROW_GAP: f32 = space::S8;
/// The space between two controls of a group.
const CELL_GAP: f32 = space::S4;
/// The space between two groups, with a hairline in its middle.
fn group_gap(ui: &Ui) -> f32 {
    match Density::of(ui.ctx()) {
        Density::Mouse => space::S24,
        Density::Touch => space::S16,
    }
}
/// The width of one meter of the meter column, with its gap.
const METER: f32 = 30.0;
/// The most options of a choice that shows as one; a longer one (such as a
/// delay's divisions) is a picker that opens its list.
const SHORT_CHOICE: usize = 6;
/// The width from which a view puts its controls beside its graph; under
/// it (a phone) the view stacks.
pub const STACK: f32 = 520.0;

/// The view of one instance under its title row ([`header`]): every
/// parameter. When the engine does not run the kind (not `running`), the
/// controls are read-only.
pub(super) fn body(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, running: bool) {
    let editable = cx.online && running;
    if !running {
        let values = values(ui, fx);
        let groups = groups(fx.kind.params().iter(), None);
        flow(ui, cx, &Controls::new(ui, fx, &values, false), &groups);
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
            let controls = Controls::new(ui, fx, &values, editable);
            let groups = groups(fx.kind.params().iter(), None);
            if display::has_display(fx.kind) {
                display_view(ui, cx, &controls, &groups);
            } else {
                beside_meters(ui, cx, &controls, &groups, &[]);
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
/// ([`dynamics::key_source`]); for a kind with bands, the choice of the
/// band that the controls show; for a plug-in, its meters
/// ([`plugin_meters`]). A plug-in's vendor, version and platform are the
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
        ui.add_space(space::S16);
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
        if fx.kind.takes_key() {
            ui.add_space(space::S16);
            key = dynamics::key_source(ui, cx, fx, editable);
        }
        if has_analyser(fx.kind) {
            ui.add_space(space::S16);
            let on = analyser_on(ui, fx);
            let switch = toggle(ui, "Analyser", true, on, Token::Text, None).on_hover_text(
                "The spectrum into this insert (dim) and out of it, behind the curve",
            );
            if switch.clicked() {
                ui.data_mut(|data| data.insert_temp(analyser_id(fx.id), !on));
            }
        }
        let parts = part_count(fx.kind);
        if parts >= 2 {
            ui.add_space(space::S16);
            // One unit of its whole width: the row wraps before it, not
            // inside it.
            let labels = part_labels(fx.kind, parts);
            let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
            let width =
                34.0 + ui.spacing().item_spacing.x + choice_widths(ui, &labels).iter().sum::<f32>();
            let size = Vec2::new(width, Density::of(ui.ctx()).row());
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            ui.allocate_ui_with_layout(size, layout, |ui| band_choice(ui, fx, parts));
        }
        if fx.kind == FxKind::Plugin {
            ui.add_space(space::S16);
            plugin_meters(ui, cx, fx);
        }
    });
    if let Some(anchor) = key {
        dynamics::key_after(ui, cx, fx, editable, anchor);
    }
    remove
}

/// `Band` and the choice of the band of `fx` (of `parts`) that the view's
/// controls show. A click on a band's node or region of the graph sets it
/// too.
fn band_choice(ui: &mut Ui, fx: &FxInstance, parts: usize) {
    let (label, _) =
        ui.allocate_exact_size(Vec2::new(34.0, Density::of(ui.ctx()).row()), Sense::hover());
    paint_text(
        ui,
        label.left_center(),
        Align2::LEFT_CENTER,
        "Band",
        Role::Body,
        Token::Dim,
        label.width(),
    );
    let labels = part_labels(fx.kind, parts);
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let selected = selected_part(ui, fx.id, parts);
    if let Some(part) = choice(ui, &labels, Some(selected), true) {
        select_part(ui, fx.id, part);
    }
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
    let levels = cx.mirror.fx_levels(fx.id);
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

/// The gain reduction of `fx` now, in positive dB.
fn reduction(cx: &Cx<'_>, fx: &FxInstance) -> f32 {
    cx.mirror
        .reduction(fx.id)
        .map_or(0.0, |peak| peak.level(cx.now).max(0.0))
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
/// and in touch mode the touch-and-slide fader.
fn meter_width(ui: &Ui, fx: &FxInstance) -> f32 {
    let meters = if fx.kind.reports_gain_reduction() {
        METER * 3.0
    } else {
        METER * 2.0
    };
    if Density::of(ui.ctx()) == Density::Touch {
        meters + space::S8 + rotary::SLIDE
    } else {
        meters
    }
}

/// The meter column of a view in `rect`: the input, the gain reduction of
/// a kind that reports it, and the output, each a vertical meter with its
/// name over it (`In`, `GR`, `Out`) and its reading under it. A meter
/// that the engine does not send stays dark and reads `-inf`. In touch
/// mode the touch-and-slide fader of the control touched last stands at
/// its right ([`rotary::slide`]).
fn meter_column(ui: &mut Ui, cx: &mut Cx<'_>, controls: &Controls<'_>, rect: Rect) {
    let fx = controls.fx;
    if Density::of(ui.ctx()) == Density::Touch {
        let fader = Rect::from_min_max(
            Pos2::new(rect.right() - rotary::SLIDE, rect.top()),
            rect.max,
        );
        let touched = ui
            .data(|data| data.get_temp::<ParamId>(touched_id(fx.id)))
            .and_then(|id| fx.kind.params().iter().find(|desc| desc.id == id))
            .filter(|desc| desc.kind == ParamKind::Continuous);
        let name = touched.map(control_name).unwrap_or_default();
        let knob = touched.map(|desc| knob(controls, desc, &name));
        if let (Some(new), Some(desc)) = (rotary::slide(ui, fader, knob.as_ref()), touched) {
            cx.set(ParamRef::Fx(fx.id, desc.id), ParamValue::Number(new));
        }
    }
    let cx: &Cx<'_> = cx;
    let levels = cx.mirror.fx_levels(fx.id);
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

/// The meter column, then the control rows at its side: the view of a
/// kind with no graph. `words` are states under the meters, such as a
/// gate's `Open`.
fn beside_meters(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    groups: &[Group],
    words: &[(Token, String)],
) {
    let meters = meter_width(ui, controls.fx);
    // A phone: the meters, then the controls across under them.
    if ui.available_width() < STACK {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, 150.0), Sense::hover());
        meter_column(ui, cx, controls, rect);
        ui.add_space(ROW_GAP);
        flow(ui, cx, controls, groups);
        state_words(ui, words);
        return;
    }
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let width = ui.available_width() - meters - space::S16;
        let height = flow_height(ui, controls, groups, width).max(150.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, height), Sense::hover());
        meter_column(ui, cx, controls, rect);
        ui.add_space(space::S16);
        ui.vertical(|ui| {
            ui.set_width(width);
            flow(ui, cx, controls, groups);
            state_words(ui, words);
        });
    });
}

/// The view of a kind with a display drawn from its values
/// ([`display`]): the display and the meters, the control rows under
/// them; the display as high as the rows leave. On a phone: the display,
/// the rows, then the meters.
fn display_view(ui: &mut Ui, cx: &mut Cx<'_>, controls: &Controls<'_>, groups: &[Group]) {
    let width = ui.available_width();
    let meters = meter_width(ui, controls.fx);
    if width < STACK {
        let height = (width * 0.6).clamp(140.0, 240.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        display::show(ui, cx, controls, rect);
        ui.add_space(ROW_GAP);
        flow(ui, cx, controls, groups);
        ui.add_space(ROW_GAP);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, 150.0), Sense::hover());
        meter_column(ui, cx, controls, rect);
        return;
    }
    let display_width = width - meters - space::S16;
    let room = ui.available_height() - flow_height(ui, controls, groups, width) - ROW_GAP;
    // A kind with many controls (the pitch shifter's two voices) gives
    // its display what is left, down to a strip.
    let least = 60.0;
    let height = room.clamp(least, (display_width * 0.45).clamp(least, 420.0));
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(display_width, height), Sense::hover());
        display::show(ui, cx, controls, rect);
        ui.add_space(space::S16);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, height), Sense::hover());
        meter_column(ui, cx, controls, rect);
    });
    ui.add_space(ROW_GAP);
    flow(ui, cx, controls, groups);
}

/// States in words beside a dot, on one row, such as a gate's `Open`.
fn state_words(ui: &mut Ui, words: &[(Token, String)]) {
    if words.is_empty() {
        return;
    }
    ui.horizontal(|ui| {
        for (dot, word) in words {
            let (rect, _) = ui.allocate_exact_size(
                Vec2::new(
                    galley(ui, word, Role::Body, Token::Text, f32::INFINITY)
                        .size()
                        .x
                        + space::S16,
                    LINE,
                ),
                Sense::hover(),
            );
            paint_state(
                ui,
                rect.left(),
                rect.center().y,
                *dot,
                word,
                Token::Text,
                rect.width(),
            );
            ui.add_space(space::S12);
        }
    });
}

/// The ID under which a control keeps the position of a drag of
/// parameter `param`.
fn drag_id(fx: FxId, param: ParamId) -> Id {
    Id::new(("fx-param", fx, param))
}

/// The ID under which a graph handle keeps its drag.
fn handle_id(fx: FxId, param: ParamId) -> Id {
    Id::new(("fx-handle", fx, param))
}

/// The value of each parameter of `fx` that a view draws: the position of
/// a drag in progress, else the show's value. With no pointer down, it
/// forgets the drags of the graph handles.
fn values(ui: &Ui, fx: &FxInstance) -> Vec<(ParamId, f32)> {
    let dragging = ui.input(|input| input.pointer.any_down());
    fx.kind
        .params()
        .iter()
        .map(|desc| {
            let ids = [handle_id(fx.id, desc.id), drag_id(fx.id, desc.id)];
            if !dragging {
                ui.data_mut(|data| data.remove::<f32>(ids[0]));
                return (desc.id, fx.params.value(desc));
            }
            let dragged = ids
                .iter()
                .find_map(|id| ui.data(|data| data.get_temp::<f32>(*id)));
            let value = dragged.map_or_else(
                || fx.params.value(desc),
                |position| Scale::fx(desc).value(position),
            );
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
fn reset(cx: &mut Cx<'_>, fx: FxId, params: &[&ParamDesc]) {
    for desc in params {
        cx.set(ParamRef::Fx(fx, desc.id), ParamValue::Number(desc.default));
    }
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
    /// The step larger rotary controls ([`roomy`]).
    large: bool,
}

impl<'a> Controls<'a> {
    /// The controls of a view that starts at `ui`'s cursor.
    fn new(ui: &Ui, fx: &'a FxInstance, values: &'a [(ParamId, f32)], editable: bool) -> Self {
        Self {
            fx,
            values,
            editable,
            large: roomy(ui),
        }
    }
}

/// True when a view has the room for the step larger rotary controls: a
/// mouse, and at least [`ROOMY`] of room where the view starts. The room
/// comes from the layout, not from the knobs, so the choice holds from
/// frame to frame.
fn roomy(ui: &Ui) -> bool {
    Density::of(ui.ctx()) == Density::Mouse
        && ui.available_width() >= ROOMY.x
        && ui.available_height() >= ROOMY.y
}

/// The least room of a view for the larger rotary controls: a 1600 × 1000
/// window's popout has it, a 1280 × 800 one's does not.
const ROOMY: Vec2 = Vec2::new(900.0, 480.0);

/// A function group of controls, with a title for a part of the kind's
/// catalogue (such as `Key filter`).
#[derive(Clone, Debug)]
struct Group {
    title: Option<&'static str>,
    /// The parameters: a rotary control, a switch or a choice by kind.
    cells: Vec<&'static ParamDesc>,
}

/// The function of a parameter, for its group: the modes (choices), the
/// levels, the times, the output, the filters, then each part of the
/// catalogue other than `context` (the part that the view shows).
fn function(desc: &ParamDesc, context: Option<ParamGroup>) -> (u16, Option<&'static str>) {
    if let Some(group) = desc.group.filter(|group| Some(*group) != context) {
        return (100 + u16::from(group.index), Some(group.name));
    }
    if matches!(desc.kind, ParamKind::Choice(_)) {
        return (0, None);
    }
    let key = desc.key;
    let ends = |suffix: &str| key.ends_with(suffix);
    let starts = |prefix: &str| key.starts_with(prefix);
    let order = if ends("_ms") || ends("_bpm") || key == "sync" {
        2
    } else if ["makeup", "mix", "output", "dry", "colour", "ceiling"]
        .into_iter()
        .any(starts)
    {
        3
    } else if key.contains("cut") {
        4
    } else {
        1
    };
    (order, None)
}

/// The function groups of `params` ([`function`]), in their order, each in
/// catalogue order.
fn groups(
    params: impl Iterator<Item = &'static ParamDesc>,
    context: Option<ParamGroup>,
) -> Vec<Group> {
    let mut keyed: Vec<(u16, Group)> = Vec::new();
    for desc in params {
        let (order, title) = function(desc, context);
        match keyed.iter_mut().find(|(key, _)| *key == order) {
            Some((_, group)) => group.cells.push(desc),
            None => keyed.push((
                order,
                Group {
                    title,
                    cells: vec![desc],
                },
            )),
        }
    }
    keyed.sort_by_key(|(order, _)| *order);
    keyed.into_iter().map(|(_, group)| group).collect()
}

/// The widths of the parts of a choice of `labels`, as [`choice`] draws
/// them.
fn choice_widths(ui: &Ui, labels: &[&str]) -> Vec<f32> {
    let density = Density::of(ui.ctx());
    labels
        .iter()
        .map(|label| {
            let text = galley(ui, *label, Role::Body, Token::Text, f32::INFINITY)
                .size()
                .x;
            density
                .least(Vec2::new(text + space::S10 * 2.0, density.row()))
                .x
        })
        .collect()
}

/// The count of the parts (bands) of `kind` that its view selects one of:
/// the bands of an EQ and of a multiband; 0 for other kinds.
fn part_count(kind: FxKind) -> usize {
    if !matches!(kind.family(), FxFamily::Eq | FxFamily::Multiband) {
        return 0;
    }
    let mut indexes: Vec<u8> = (kind.params().iter())
        .filter_map(|desc| desc.group.map(|group| group.index))
        .collect();
    indexes.sort_unstable();
    indexes.dedup();
    indexes.len()
}

/// The labels of the part choice of `count` parts of `kind`: the names of
/// the parts (`Low`, `Mid`), or their numbers where they are `Band 1`,
/// `Band 2` and so on.
fn part_labels(kind: FxKind, count: usize) -> Vec<String> {
    (0..count)
        .map(|part| match part_group(kind, part, count) {
            Some(group) if !group.name.starts_with("Band") => group.name.to_owned(),
            _ => (part + 1).to_string(),
        })
        .collect()
}

/// The size of the cell of `desc` in a row `room` wide.
fn cell_size(ui: &Ui, desc: &ParamDesc, room: f32, large: bool) -> Vec2 {
    let knob = rotary::cell_size(ui, "", &Scale::fx(desc), desc.default, large);
    let row = Density::of(ui.ctx()).row();
    let words = |text: &str| {
        galley(ui, text, Role::Label, Token::Dim, f32::INFINITY)
            .size()
            .x
    };
    // A choice is as wide as its parts, in rows where the room ends.
    let choice_size = |name: &str, widths: &[f32]| {
        let mut rows = 1.0_f32;
        let mut used = 0.0;
        let mut widest: f32 = 0.0;
        for width in widths {
            if used > 0.0 && used + width > room {
                rows += 1.0;
                widest = widest.max(used);
                used = 0.0;
            }
            used += width;
        }
        widest = widest.max(used).max(words(name));
        let height = LINE + space::S2 + rows * (row + space::S4) - space::S4;
        Vec2::new(widest.min(room), height)
    };
    match desc.kind {
        ParamKind::Continuous => rotary::cell_size(
            ui,
            &control_name(desc),
            &Scale::fx(desc),
            desc.default,
            large,
        ),
        ParamKind::Toggle => Vec2::new(
            (words(&control_name(desc)) + space::S4)
                .max(toggle_width(ui, "Off"))
                .max(knob.x * 0.8),
            knob.y,
        ),
        ParamKind::Choice(labels) if labels.len() > SHORT_CHOICE => {
            let widest = choice_widths(ui, labels).into_iter().fold(0.0, f32::max);
            Vec2::new(
                (widest + space::S16).max(words(&control_name(desc))),
                LINE + space::S2 + row,
            )
        }
        ParamKind::Choice(labels) => choice_size(&control_name(desc), &choice_widths(ui, labels)),
    }
}

/// One row of a flow: the cells of each group in it, with the group's
/// title when the group starts in the row.
type Row = Vec<(Option<&'static str>, Vec<(&'static ParamDesc, Vec2)>)>;

/// The rows of `groups` in `width`: a group goes on the row where it fits
/// whole, else on a new row; a group wider than a row breaks at a cell.
fn rows(ui: &Ui, large: bool, groups: &[Group], width: f32) -> Vec<Row> {
    let mut rows: Vec<Row> = vec![Vec::new()];
    let mut used = 0.0;
    for group in groups {
        let cells: Vec<(&'static ParamDesc, Vec2)> = (group.cells.iter())
            .map(|desc| (*desc, cell_size(ui, desc, width, large)))
            .collect();
        let whole: f32 = cells.iter().map(|(_, size)| size.x + CELL_GAP).sum::<f32>() - CELL_GAP;
        let gap = if used > 0.0 { group_gap(ui) } else { 0.0 };
        if used > 0.0 && used + gap + whole > width {
            rows.push(Vec::new());
            used = 0.0;
        }
        let mut title = group.title;
        let mut part: Vec<(&'static ParamDesc, Vec2)> = Vec::new();
        for (cell, size) in cells {
            let gap = match (used > 0.0, part.is_empty()) {
                (false, _) => 0.0,
                (true, true) => group_gap(ui),
                (true, false) => CELL_GAP,
            };
            if used > 0.0 && used + gap + size.x > width {
                if let Some(row) = rows.last_mut() {
                    row.push((title.take(), std::mem::take(&mut part)));
                }
                rows.push(Vec::new());
                used = 0.0;
            }
            used += if used > 0.0 {
                if part.is_empty() {
                    group_gap(ui)
                } else {
                    CELL_GAP
                }
            } else {
                0.0
            } + size.x;
            part.push((cell, size));
        }
        if let Some(row) = rows.last_mut() {
            row.push((title, part));
        }
    }
    rows.retain(|row| row.iter().any(|(_, cells)| !cells.is_empty()));
    rows
}

/// The height of a row: its tallest cell, and a title line when a group
/// starts in it with a title.
fn row_height(row: &Row) -> f32 {
    let cells = (row.iter())
        .flat_map(|(_, cells)| cells.iter().map(|(_, size)| size.y))
        .fold(0.0, f32::max);
    let title = if row.iter().any(|(title, _)| title.is_some()) {
        LINE
    } else {
        0.0
    };
    cells + title
}

/// The height of the control rows of `groups` in `width` ([`flow`]).
fn flow_height(ui: &Ui, controls: &Controls<'_>, groups: &[Group], width: f32) -> f32 {
    let rows = rows(ui, controls.large, groups, width);
    let count = rows.len();
    #[allow(clippy::cast_precision_loss, reason = "a few rows")]
    let gaps = count.saturating_sub(1) as f32 * ROW_GAP;
    rows.iter().map(row_height).sum::<f32>() + gaps
}

/// The control rows of `groups`, as wide as the room: each group's cells
/// side by side, a hairline between groups, a group's title over it.
fn flow(ui: &mut Ui, cx: &mut Cx<'_>, controls: &Controls<'_>, groups: &[Group]) {
    let width = ui.available_width();
    for (index, row) in rows(ui, controls.large, groups, width)
        .into_iter()
        .enumerate()
    {
        if index > 0 {
            ui.add_space(ROW_GAP);
        }
        let titled = row.iter().any(|(title, _)| title.is_some());
        let height = row_height(&row);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        let mut x = rect.left();
        for (part, (title, cells)) in row.iter().enumerate() {
            if part > 0 {
                let line = x + group_gap(ui) / 2.0;
                ui.painter().vline(
                    line,
                    (rect.top() + space::S4)..=(rect.bottom() - space::S4),
                    Token::Hairline.hairline(),
                );
                x += group_gap(ui);
            }
            let top = rect.top() + if titled { LINE } else { 0.0 };
            if let Some(title) = title {
                paint_text(
                    ui,
                    Pos2::new(x, rect.top() + LINE / 2.0),
                    Align2::LEFT_CENTER,
                    *title,
                    Role::Label,
                    Token::Text,
                    width,
                );
            }
            for (at, (cell, size)) in cells.iter().enumerate() {
                if at > 0 {
                    x += CELL_GAP;
                }
                let place = Rect::from_min_size(Pos2::new(x, top), *size);
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(place)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                cell_ui(&mut child, cx, controls, cell, *size);
                x += size.x;
            }
        }
    }
}

/// The egui memory key of the control that a finger touched last in the
/// view of `fx`, for the touch-and-slide fader.
fn touched_id(fx: FxId) -> Id {
    Id::new(("fx-touched", fx))
}

/// The rotary control of `desc`.
fn knob<'a>(controls: &Controls<'_>, desc: &'static ParamDesc, name: &'a str) -> Knob<'a> {
    Knob {
        id: drag_id(controls.fx.id, desc.id),
        name,
        full: desc.name,
        value: value_of(controls.values, desc),
        scale: Scale::fx(desc),
        reset: desc.default,
        enabled: controls.editable,
        large: controls.large,
    }
}

/// One cell `size` large: a rotary control, a switch or a choice by the
/// parameter's kind.
fn cell_ui(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    desc: &'static ParamDesc,
    size: Vec2,
) {
    let fx = controls.fx;
    let editable = controls.editable;
    // A switch's name centres over it, as a rotary control's does; a
    // choice's starts at its left, as the choice does.
    let name_row = |ui: &mut Ui, name: &str, centre: bool| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(size.x, LINE), Sense::hover());
        let (at, align) = if centre {
            (rect.center(), Align2::CENTER_CENTER)
        } else {
            (rect.left_center(), Align2::LEFT_CENTER)
        };
        paint_text(ui, at, align, name, Role::Label, Token::Dim, size.x);
        ui.add_space(space::S2);
    };
    let name = control_name(desc);
    let value = value_of(controls.values, desc);
    let target = ParamRef::Fx(fx.id, desc.id);
    match desc.kind {
        ParamKind::Continuous => {
            let turned = rotary::rotary(ui, &knob(controls, desc, &name));
            if let Some(new) = turned.value {
                cx.set(target, ParamValue::Number(new));
            }
            if turned.touched && Density::of(ui.ctx()) == Density::Touch {
                ui.data_mut(|data| data.insert_temp(touched_id(fx.id), desc.id));
            }
        }
        ParamKind::Toggle => {
            name_row(ui, &name, true);
            let on = value >= 0.5;
            let row = Density::of(ui.ctx()).row();
            let width = toggle_width(ui, "Off");
            let rect = Rect::from_center_size(
                Pos2::new(
                    ui.max_rect().center().x,
                    ui.max_rect().center().y + LINE / 2.0,
                ),
                Vec2::new(width, row),
            );
            let words = if on { "On" } else { "Off" };
            let id = Id::new(("fx-switch", fx.id, desc.id));
            if toggle_at(ui, rect, id, words, editable, on, Token::Text)
                .on_hover_text(desc.name)
                .clicked()
            {
                cx.set(target, ParamValue::Number(if on { 0.0 } else { 1.0 }));
            }
        }
        ParamKind::Choice(labels) => {
            name_row(ui, &name, false);
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a choice index"
            )]
            let index = value.round().max(0.0) as usize;
            if labels.len() > SHORT_CHOICE {
                let current = labels.get(index).copied().unwrap_or_default();
                let field = picker(ui, current, Token::Text, size.x);
                let mut picked = None;
                if editable {
                    egui::Popup::menu(&field).show(|ui| {
                        for (at, label) in labels.iter().enumerate() {
                            if list_row(ui, label, "", at == index, true).clicked() {
                                picked = Some(at);
                            }
                        }
                    });
                }
                if let Some(at) = picked.filter(|at| *at != index) {
                    cx.set(
                        target,
                        ParamValue::Number(f32::from(u16::try_from(at).unwrap_or(0))),
                    );
                }
                return;
            }
            ui.scope(|ui| {
                ui.set_max_width(size.x);
                if let Some(picked) = choice(ui, labels, Some(index), editable) {
                    cx.set(
                        target,
                        ParamValue::Number(f32::from(u16::try_from(picked).unwrap_or(0))),
                    );
                }
            });
        }
    }
}
