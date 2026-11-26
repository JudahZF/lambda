//! Effect views: one view for each family of FX kinds
//! ([`FxKind::family`]).
//!
//! - EQ ([`eq`]): the response, a handle for each band, the analyser.
//! - Graphic EQ ([`graphic`]): a fader for each band under the response.
//! - Dynamics ([`dynamics`]): the transfer curve and the meters.
//! - Multiband ([`multiband`]): the bands on the frequency axis, and the
//!   transfer curve of the selected band.
//! - Every other kind, a placeholder and a plug-in: the generic controls.
//!
//! Every view starts with the same row: Bypass, Disable, the mix (a kind
//! with a `mix_percent` parameter), Library (presets), and Remove, which
//! needs a second click. Then
//! the meters of the insert, as the engine sends them. What a graph does
//! not drag is a labelled control under it, grouped by the parameter
//! group ([`ParamGroup`]), choices first. A control or a handle sends the
//! same parameter set; a drag in progress shows over the show's value.
//!
//! While a view shows, it asks the mirror for the detail meters of its
//! instance and, for the EQ views, the spectrum of its strip after the
//! inserts ([`Mirror::watch`](crate::mirror::Mirror::watch)).
//!
//! A placeholder (an FX kind that the engine does not run) shows its
//! settings read-only: the operator cannot hear a change, so the view
//! keeps the values as the show holds them. Remove still works. A plug-in
//! shows its generic parameter page ([`plugin::page`]).

pub mod dynamics;
pub mod eq;
pub mod graphic;
pub mod multiband;
pub mod small;

use std::borrow::Cow;
use std::hash::{Hash, Hasher};

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_dsp::{FxFamily, ParamGroup};
use lambda_model::{
    Edit, FxId, FxInstance, FxKind, InsertSlot, ParamDesc, ParamId, ParamKind, ParamRef,
    ParamValue, PresetFx, SampleRate,
};
use lambda_protocol::{MeterTap, PresetFilter, SpectrumTap};

use crate::app::{Armed, Cx, Overlay};
use crate::meters::{FLOOR_DB, Peak};
use crate::mirror::Watch;
use crate::scale::Scale;
use crate::screens::{library, plugin};
use crate::theme::graph::Graph;
use crate::theme::widgets::{
    action, horizontal_meter, inline_slider, paint_state, paint_text, reduction_meter, section,
    slider, toggle, two_step,
};
use crate::theme::{Density, LINE, ROW, Role, Token, space};

/// The narrowest column of parameters.
const PARAM_COLUMN: f32 = 240.0;
/// The width of the meter rows.
const METERS: f32 = 2.0 * PARAM_COLUMN;
/// The key of the mix parameter of a kind.
const MIX_KEY: &str = "mix_percent";
/// The width from which a touch view puts its controls beside its graph.
const WIDE: f32 = 760.0;
/// The window height at or under which a mouse view does so, from
/// [`SHORT_WIDE`] wide.
const SHORT: f32 = 800.0;
/// The width from which a short window puts the controls beside the graph.
const SHORT_WIDE: f32 = 600.0;

/// True when an EQ or dynamics view puts its controls beside its graph, so
/// both show without a scroll: in touch mode with room, and in a window of
/// [`SHORT`] points or less with room. One rule for every such view.
fn controls_beside(ui: &Ui) -> bool {
    let width = ui.available_width();
    (Density::of(ui.ctx()) == Density::Touch && width >= WIDE)
        || (ui.ctx().content_rect().height() <= SHORT && width >= SHORT_WIDE)
}

/// The view of one instance, with Bypass, Remove and every parameter.
/// When the engine does not run the kind (not `running`), only Remove
/// works. Returns true when the operator confirms the removal.
pub fn panel(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, running: bool) -> bool {
    let editable = cx.online && running;
    let remove = header(ui, cx, fx, editable);
    if !running {
        grouped(ui, cx, fx, false, |_| true);
        return remove;
    }
    let strip = cx.mirror.show().and_then(|show| show.fx_owner(fx.id));
    let analyser = matches!(fx.kind.family(), FxFamily::Eq | FxFamily::GraphicEq);
    cx.mirror.watch(Watch {
        fx: fx.id,
        spectrum: strip
            .filter(|_| analyser)
            .map(|strip| SpectrumTap::Strip(strip, MeterTap::PreFader)),
    });
    match fx.kind.family() {
        FxFamily::Plugin => {
            meter_rows(ui, cx, fx, None);
            if let Some(data) = &fx.plugin {
                plugin::page(ui, cx, fx, data, editable);
            }
        }
        FxFamily::Eq => eq::view(ui, cx, fx, editable),
        FxFamily::GraphicEq => graphic::view(ui, cx, fx, editable),
        FxFamily::Dynamics => dynamics::view(ui, cx, fx, editable),
        FxFamily::Multiband => multiband::view(ui, cx, fx, editable),
        FxFamily::Time | FxFamily::Modulation | FxFamily::Colour => {
            meter_rows(ui, cx, fx, None);
            grouped(ui, cx, fx, editable, |_| true);
        }
    }
    remove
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

/// The first row of every view: Bypass, Disable (a transaction, which the
/// engine admits or refuses), the mix, Library (the presets of the kind,
/// [`library::fx_library`]) and Remove (two steps).
fn header(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) -> bool {
    let mut remove = false;
    // The row wraps in a narrow popout, so it never runs past its edge.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(space::S8, space::S4);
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
        if let Some(mix) = fx.kind.params().iter().find(|desc| desc.key == MIX_KEY) {
            // The name and its slider wrap together.
            if ui.available_size_before_wrap().x
                < space::S16 + 24.0 + space::S8 + PARAM_COLUMN - 40.0
            {
                ui.end_row();
            } else {
                ui.add_space(space::S16);
            }
            let (label, _) = ui.allocate_exact_size(Vec2::new(24.0, ROW), Sense::hover());
            paint_text(
                ui,
                label.left_center(),
                Align2::LEFT_CENTER,
                mix.name,
                Role::Body,
                Token::Dim,
                label.width(),
            );
            let value = fx.params.value(mix);
            let id = drag_id(fx.id, mix.id);
            let width = (PARAM_COLUMN - 40.0).min(ui.available_width());
            ui.allocate_ui(
                Vec2::new(width, crate::theme::Density::of(ui.ctx()).row()),
                |ui| {
                    ui.set_width(width);
                    if let Some(new) = inline_slider(
                        ui,
                        id,
                        mix.name,
                        value,
                        Scale::fx(mix),
                        mix.default,
                        editable,
                    ) {
                        cx.set(ParamRef::Fx(fx.id, mix.id), ParamValue::Number(new));
                    }
                },
            );
        }
        ui.add_space(space::S24);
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
    });
    ui.add_space(space::S8);
    remove
}

/// The meter rows of an insert, `METERS` wide: its input and output
/// peaks when the engine sends them, and the gain reduction of a kind
/// that reports it. `detector` adds the detector level row.
fn meter_rows(ui: &mut Ui, cx: &Cx<'_>, fx: &FxInstance, detector: Option<f32>) {
    let width = ui.available_width().min(METERS);
    let levels = cx.mirror.fx_levels(fx.id);
    let input = levels.map(|levels| levels.input.as_slice());
    let output = levels.map(|levels| levels.output.as_slice());
    if let Some(input) = input.filter(|peaks| !peaks.is_empty()) {
        peak_row(ui, cx, "Input", input, width);
    }
    if fx.kind.reports_gain_reduction() {
        let db = cx
            .mirror
            .reduction(fx.id)
            .map_or(0.0, |peak| peak.level(cx.now).max(0.0));
        let (bar, _) = meter_row(ui, "Gain reduction", &format!("{db:.1} dB"), width);
        reduction_meter(ui, bar, db);
    }
    if let Some(output) = output.filter(|peaks| !peaks.is_empty()) {
        peak_row(ui, cx, "Output", output, width);
    }
    if let Some(db) = detector {
        meter_row(ui, "Detector", &level_text(db), width);
    }
    ui.add_space(space::S4);
}

/// A meter row of the peaks of each channel and the highest reading.
fn peak_row(ui: &mut Ui, cx: &Cx<'_>, name: &str, peaks: &[Peak], width: f32) {
    let db = peaks
        .iter()
        .map(|peak| peak.level(cx.now))
        .fold(f32::NEG_INFINITY, f32::max);
    let (bar, _) = meter_row(ui, name, &level_text(db), width);
    horizontal_meter(
        ui,
        bar.shrink2(Vec2::new(0.0, 1.0)),
        peaks,
        cx.now,
        cx.online,
    );
}

/// A level as a meter reads it: `-12.0 dB`, or `-inf` under the floor.
fn level_text(db: f32) -> String {
    if db < FLOOR_DB {
        "-inf".to_owned()
    } else {
        format!("{db:.1} dB")
    }
}

/// One meter row: `name` at the left, `reading` at the right. Returns the
/// bar between them and the row.
fn meter_row(ui: &mut Ui, name: &str, reading: &str, width: f32) -> (Rect, Rect) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, LINE + space::S4), Sense::hover());
    let label = Rect::from_min_size(rect.min, Vec2::new(96.0, rect.height()));
    paint_text(
        ui,
        label.left_center(),
        Align2::LEFT_CENTER,
        name,
        Role::Body,
        Token::Dim,
        label.width(),
    );
    let right = Rect::from_min_max(Pos2::new(rect.right() - 64.0, rect.top()), rect.max);
    paint_text(
        ui,
        right.right_center(),
        Align2::RIGHT_CENTER,
        reading,
        Role::Mono,
        Token::Text,
        right.width(),
    );
    let bar = Rect::from_min_max(
        Pos2::new(label.right() + space::S4, rect.top() + space::S6),
        Pos2::new(right.left() - space::S8, rect.bottom() - space::S6),
    );
    (bar, rect)
}

/// A state in words beside a dot, on its own row, such as a gate's
/// `Open`.
fn state_row(ui: &mut Ui, name: &str, dot: Token, word: &str, width: f32) {
    let (_, rect) = meter_row(ui, name, "", width);
    paint_state(
        ui,
        rect.left() + 96.0 + space::S4,
        rect.center().y,
        dot,
        word,
        Token::Text,
        rect.width(),
    );
}

/// The ID under which a control or a handle keeps the position of a drag
/// of parameter `param`.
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
    let value = value.clamp(desc.min, desc.max);
    let position = Scale::fx(desc).position(value);
    ui.data_mut(|data| data.insert_temp(handle_id(fx, desc.id), position));
    cx.set(ParamRef::Fx(fx, desc.id), ParamValue::Number(value));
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

/// The controls of every parameter of `fx` that `keep` keeps, except the
/// mix (it is in the header): the whole kind's first, then each group
/// under its name, in group order.
fn grouped(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    fx: &FxInstance,
    editable: bool,
    keep: impl Fn(&ParamDesc) -> bool,
) {
    let kept = |desc: &&ParamDesc| keep(desc) && desc.key != MIX_KEY;
    let whole: Vec<&ParamDesc> = in_group(fx.kind, None).filter(kept).collect();
    controls(ui, cx, fx, &whole, editable);
    let mut groups: Vec<ParamGroup> = Vec::new();
    for group in fx.kind.params().iter().filter_map(|desc| desc.group) {
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    groups.sort_by_key(|group| group.index);
    for group in groups {
        let members: Vec<&ParamDesc> = in_group(fx.kind, Some(group)).filter(kept).collect();
        if members.is_empty() {
            continue;
        }
        section(ui, group.name);
        controls(ui, cx, fx, &members, editable);
    }
}

/// One control for each of `params`, choices first, in columns at least
/// `PARAM_COLUMN` wide.
fn controls(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, params: &[&ParamDesc], editable: bool) {
    if params.is_empty() {
        return;
    }
    let mut ordered = params.to_vec();
    ordered.sort_by_key(|desc| !matches!(desc.kind, ParamKind::Choice(_)));
    let columns = ((ui.available_width() + space::S24) / (PARAM_COLUMN + space::S24))
        .floor()
        .max(1.0);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a few columns"
    )]
    let columns = (columns as usize).min(ordered.len());
    let per_column = ordered.len().div_ceil(columns);
    ui.columns(columns, |uis| {
        for (ui, chunk) in uis.iter_mut().zip(ordered.chunks(per_column.max(1))) {
            ui.spacing_mut().item_spacing.y = space::S4;
            for desc in chunk {
                param(ui, cx, fx, desc, editable);
            }
        }
    });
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

/// One parameter control, read-only unless `editable`.
fn param(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, desc: &ParamDesc, editable: bool) {
    let value = fx.params.value(desc);
    let target = ParamRef::Fx(fx.id, desc.id);
    let label = short_name(desc);
    match desc.kind {
        // In touch mode the name, the track and the reading share one row,
        // so a band's or a compressor's controls fit under a short graph.
        ParamKind::Continuous if Density::of(ui.ctx()) == Density::Touch => {
            let id = drag_id(fx.id, desc.id);
            let scale = Scale::fx(desc);
            let moved = ui.horizontal(|ui| {
                // As high as the track, so the name sits beside it.
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(96.0, Density::of(ui.ctx()).row()),
                    Sense::hover(),
                );
                paint_text(
                    ui,
                    rect.left_center(),
                    Align2::LEFT_CENTER,
                    label.as_ref(),
                    Role::Body,
                    Token::Dim,
                    rect.width(),
                );
                inline_slider(ui, id, &label, value, scale, desc.default, editable)
            });
            if let Some(new) = moved.inner {
                cx.set(target, ParamValue::Number(new));
            }
        }
        ParamKind::Continuous => {
            if let Some(new) = slider(
                ui,
                drag_id(fx.id, desc.id),
                &label,
                value,
                Scale::fx(desc),
                desc.default,
                editable,
                None,
            ) {
                cx.set(target, ParamValue::Number(new));
            }
        }
        ParamKind::Toggle => {
            ui.horizontal(|ui| {
                name(ui, &label);
                let on = value >= 0.5;
                if toggle(
                    ui,
                    if on { "On" } else { "Off" },
                    editable,
                    on,
                    Token::Text,
                    None,
                )
                .clicked()
                {
                    cx.set(target, ParamValue::Number(if on { 0.0 } else { 1.0 }));
                }
            });
            ui.add_space(LINE - space::S4);
        }
        ParamKind::Choice(labels) => {
            name(ui, &label);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(space::S2, space::S2);
                for (index, choice_label) in (0u8..).zip(labels) {
                    let choice = f32::from(index);
                    let selected = (value - choice).abs() < 0.5;
                    if action(ui, choice_label, editable, selected).clicked() && !selected {
                        cx.set(target, ParamValue::Number(choice));
                    }
                }
            });
            ui.add_space(space::S4);
        }
    }
}

/// A dim parameter name, 96 px wide.
fn name(ui: &mut Ui, text: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(96.0, LINE), Sense::hover());
    paint_text(
        ui,
        rect.left_center(),
        Align2::LEFT_CENTER,
        text,
        Role::Body,
        Token::Dim,
        rect.width(),
    );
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

/// Tabs for the parts (bands) of a view, named by their groups. Selects a
/// clicked tab.
fn part_tabs(ui: &mut Ui, fx: FxId, groups: &[Option<ParamGroup>], selected: usize) {
    if groups.len() < 2 {
        return;
    }
    let labels: Vec<String> = groups
        .iter()
        .enumerate()
        .map(|(index, group)| {
            group.map_or_else(|| format!("Band {}", index + 1), |g| g.name.to_owned())
        })
        .collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    ui.add_space(space::S8);
    if let Some(index) = crate::theme::widgets::tabs(ui, &labels, selected) {
        select_part(ui, fx, index);
    }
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
