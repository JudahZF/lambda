//! Plug-ins: the state of the plug-in browser and of the generic
//! parameter page, and the page itself.
//!
//! The engine owns a plug-in's parameter list, so the UI asks for it
//! (`PluginRequest::Params`) and keeps the answer per instance. It asks
//! again when the engine's list starts to come from the running plug-in
//! (`PluginLive::params`), which gives the hidden and list flags. The
//! browser asks for the catalogue each time it opens
//! (`PluginRequest::Catalog`).
//!
//! The generic page has one row per visible parameter: the name, and the
//! plug-in's own display text with the unit ([`Mirror::plugin`]), else the
//! normalized value. A 1-step parameter is a toggle, a stepped one a slider
//! that snaps, and a read-only one a value and a bar. The plug-in's own
//! bypass parameter is not a row: the page's Bypass is the one bypass, and
//! a note says when the plug-in's own bypass is on.
//!
//! When the engine shows editors on its screen (`EditorMode::Screen`) and
//! the plug-in has one, "Open editor" opens the plug-in's own window on the
//! engine's screen; while it is open, "Show editor" brings it to the front
//! and "Close editor" closes it. When the engine streams editors
//! (`EditorMode::Stream`), the insert card docks the plug-in's window
//! ([`editor`]), with the touch-and-slide fader under it: the card opens
//! the editor when it opens and closes it when it closes
//! ([`follow_card`]); leaving the page only stops the picture. The insert
//! menu's "Parameters" shows the parameter page in place of the editor.
//! Values changed in the window come back as show values.
//!
//! The show keeps a plug-in's state only when a client asks: "Store state
//! in show" sends `PluginRequest::State`, and the engine commits the saved
//! state as `Edit::SetPluginState` when it changed. The latency reserve is a
//! number field; a new reserve recompiles the show, so it needs a second
//! click. Beside it, the latency that the rack's plug-ins report and the
//! latency that the rack declares, the rack's time for a block as a part
//! of its window, with a warning above 70 %, and the plug-in's stored
//! costs: the imported one, which admission counts, and the learned one,
//! which only warns (when the rack needs more than its window with it, or
//! when it is above the imported one). "Not measured" for a plug-in with
//! no stored cost.
//!
//! The host chooses where each rack runs. The host report gives it, and the
//! card title says it on hover ([`about`]); an insert whose rack runs
//! nowhere shows the state "No runtime" (`SlotState::NoRuntime`) and a
//! warning on the page.
//!
//! [`Mirror::plugin`]: crate::mirror::Mirror::plugin

use std::collections::HashMap;

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{
    Edit, FxId, FxInstance, FxKind, MAX_LATENCY_RESERVE, ParamRef, ParamValue, PluginFx,
    PluginParamId, PluginPlatform, PluginRef, Show,
};
use lambda_protocol::{
    EditorMode, EditorState, NoRuntime, PluginParam, PluginRequest, RackFault, RackReport,
    RackState, RequestId, Response, RuntimeKind, StateRefusal,
};

use super::notice::{model_error_text, reason_text};
use crate::app::{Armed, Command, Cx};
use crate::picture::Shown;
use crate::scale::{Curve, Format, Scale};
use crate::theme::widgets::{
    ButtonKind, action, button, note, number, paint_text, slider, text, toggle_at, two_step,
};

mod editor;

use crate::theme::{LINE, ROW, Role, Token, radius, space};
pub(super) use editor::docked;
pub use editor::holds_keys;

/// The scale of a normalized plug-in value.
const NORMALIZED: Scale = Scale {
    min: 0.0,
    max: 1.0,
    curve: Curve::Linear,
    format: Format::Plain,
};

/// What the UI knows about plug-ins on the linked engine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginView {
    /// The engine's catalogue, once it came. Empty if the engine runs no
    /// plug-ins or the request failed.
    pub catalog: Option<Vec<PluginRef>>,
    /// The parameter list of each plug-in instance, once it came. `None`
    /// if the engine has no list for it.
    pub params: HashMap<FxId, Option<Vec<PluginParam>>>,
    /// The latency reserve draft of a plug-in instance in frames, while it
    /// differs from the show.
    pub reserve: Option<(FxId, u32)>,
    /// Whether the engine's parameter list of each instance came from the
    /// running plug-in, as the page last saw it.
    pub live_params: HashMap<FxId, bool>,
    /// The instance whose editor the engine refused to open last.
    pub refused: Option<FxId>,
    /// True when a streamed editor's card shows its parameter list in
    /// place of the editor (the insert menu's "Parameters").
    pub parameters: bool,
    /// The plug-in of the open insert card on the strip page, as the last
    /// frame saw it ([`follow_card`]).
    card: Option<FxId>,
    /// True until the card of `card` has opened its editor once.
    fresh: bool,
    /// The plug-in whose streamed editor this client opened from a card,
    /// or holds: the card closes it when it closes.
    opened: Option<FxId>,
    /// The parameter touched last of each instance: in its window or on a
    /// slider of the page.
    touched: HashMap<FxId, PluginParamId>,
    /// The engine's touched parameter of each instance, as the page last
    /// saw it.
    engine_touched: HashMap<FxId, Option<PluginParamId>>,
    /// Requests that are asked for and not answered yet. `None` until the
    /// request has an ID.
    asked: Vec<(PluginRequest, Option<RequestId>)>,
}

impl PluginView {
    /// Asks for `request` unless it is asked for already.
    pub fn ask(&mut self, request: PluginRequest, commands: &mut Vec<Command>) {
        if self.asked.iter().all(|(asked, _)| *asked != request) {
            self.asked.push((request.clone(), None));
            commands.push(Command::Plugin(request));
        }
    }

    /// True while `request` waits for its answer.
    pub fn asking(&self, request: &PluginRequest) -> bool {
        self.asked.iter().any(|(asked, _)| asked == request)
    }

    /// Notes the ID of a request that went out.
    pub fn sent(&mut self, id: RequestId, request: &PluginRequest) {
        if let Some((_, slot)) =
            (self.asked.iter_mut()).find(|(asked, slot)| asked == request && slot.is_none())
        {
            *slot = Some(id);
        }
    }

    /// Drops an unnumbered pending request whose send failed, so a later
    /// frame can ask again once the link is live.
    pub fn failed(&mut self, request: &PluginRequest) {
        if let Some(index) = self
            .asked
            .iter()
            .position(|(asked, slot)| asked == request && slot.is_none())
        {
            self.asked.remove(index);
        }
    }

    /// The parameter of `fx` that the operator touched last: `engine`, the
    /// engine's newest window edit, when it is new to the page, else the
    /// last one that the page saw or moved.
    pub fn touched(&mut self, fx: FxId, engine: Option<PluginParamId>) -> Option<PluginParamId> {
        if self.engine_touched.insert(fx, engine) != Some(engine)
            && let Some(param) = engine
        {
            self.touched.insert(fx, param);
        }
        self.touched.get(&fx).copied()
    }

    /// The operator moved `param` of `fx` on the page.
    pub fn touch(&mut self, fx: FxId, param: PluginParamId) {
        self.touched.insert(fx, param);
    }

    /// The IDs of the requests that wait for an answer.
    pub fn waiting(&self) -> impl Iterator<Item = RequestId> + '_ {
        self.asked.iter().filter_map(|(_, id)| *id)
    }

    /// Takes the answer to request `id`: `None` if the link lost it.
    pub fn answered(&mut self, id: RequestId, answer: Option<&Response>) {
        let Some(index) = self.asked.iter().position(|(_, asked)| *asked == Some(id)) else {
            return;
        };
        let (request, _) = self.asked.remove(index);
        match (request, answer) {
            (PluginRequest::Catalog, Some(Response::Plugins(list))) => {
                self.catalog = Some(list.clone());
            }
            (PluginRequest::Catalog, Some(_)) => self.catalog = Some(Vec::new()),
            (PluginRequest::Params(fx), Some(Response::PluginParams(list))) => {
                self.params.insert(fx, Some(list.clone()));
            }
            (PluginRequest::Params(fx), Some(_)) => {
                self.params.insert(fx, None);
            }
            (PluginRequest::OpenEditor(fx), Some(Response::Failed(_))) => {
                self.refused = Some(fx);
            }
            (PluginRequest::OpenEditor(fx), Some(_)) if self.refused == Some(fx) => {
                self.refused = None;
            }
            // A lost answer is asked for again; a state answer comes as a
            // delta too; an editor's state comes in the detail meters; the
            // session asks for pictures and sends input itself. The UI
            // never moves state bytes: the engine has them by hash.
            (_, None)
            | (
                PluginRequest::State(_)
                | PluginRequest::OpenEditor(_)
                | PluginRequest::CloseEditor(_)
                | PluginRequest::Picture { .. }
                | PluginRequest::StopPicture
                | PluginRequest::Input(..)
                | PluginRequest::PutState(_)
                | PluginRequest::GetState { .. },
                Some(_),
            ) => {}
        }
    }
}

/// The latency reserve of plug-in `fx`, `frames` in the show: a number
/// field, then Apply and Confirm, as a new reserve recompiles the show.
fn reserve(ui: &mut Ui, cx: &mut Cx<'_>, fx: FxId, frames: u32, editable: bool) {
    let mut draft = cx
        .view
        .plugins
        .reserve
        .filter(|(id, _)| *id == fx)
        .map_or(frames, |(_, draft)| draft);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S6;
        text(ui, "Latency reserve", Role::Body, Token::Dim);
        ui.add_enabled_ui(editable, |ui| {
            number(ui, &mut draft, 0..=MAX_LATENCY_RESERVE, 72.0);
        });
        text(ui, "frames", Role::Body, Token::Dim);
        let changed = draft != frames;
        cx.view.plugins.reserve = changed.then_some((fx, draft));
        if two_step(
            ui,
            &mut cx.view.armed,
            Armed::SetReserve(fx),
            "Apply",
            "Confirm: recompiles",
            editable && cx.online && changed,
        ) {
            cx.view.plugins.reserve = None;
            cx.commands
                .push(Command::Transact(vec![Edit::SetLatencyReserve {
                    fx,
                    frames: draft,
                }]));
        }
    })
    .response
    .on_hover_text("A new reserve recompiles the show; the plug-in's rack starts again");
    ui.add_space(space::S8);
}

/// The platform as an operator reads it.
pub const fn platform_name(platform: PluginPlatform) -> &'static str {
    match platform {
        PluginPlatform::Native => "Native",
        PluginPlatform::Windows => "Windows",
    }
}

/// The detail of a catalogue row: vendor, version and platform.
pub fn plugin_detail(plugin: &PluginRef) -> String {
    format!(
        "{} {} · {}",
        plugin.vendor,
        plugin.version,
        platform_name(plugin.platform)
    )
}

/// Where a rack runs, as an operator reads it.
pub fn runtime_text(runtime: RuntimeKind) -> String {
    let reason = match runtime {
        // The host's own workers, on Linux or macOS: the client cannot tell
        // which, so the words name no system.
        RuntimeKind::Linux => return "Runs on the engine's machine.".to_owned(),
        RuntimeKind::Vm => return "Runs in the Windows plug-in VM.".to_owned(),
        RuntimeKind::None(NoRuntime::NotInstalled) => "a plug-in of the rack is not installed",
        RuntimeKind::None(NoRuntime::DeadPort) => "its VM port is dead; restart the VM",
        RuntimeKind::None(NoRuntime::VmUpdate) => "the VM needs a restart for an update",
        RuntimeKind::None(NoRuntime::NotAdmitted) => "the show would break a limit",
    };
    format!("Does not run: {reason}. The rack passes dry audio.")
}

/// How the linked engine shows plug-in editors, if it does.
fn mode(cx: &Cx<'_>) -> Option<EditorMode> {
    cx.mirror
        .capabilities()
        .and_then(|caps| caps.plugin_editors)
}

/// Why a rack is in fallback, in plain words.
pub const fn rack_fault_text(fault: RackFault) -> &'static str {
    match fault {
        RackFault::Miss => "a block missed its deadline",
        RackFault::Worker => "the plug-in worker failed",
        RackFault::Latency => "reported latency exceeds the reserve",
        RackFault::Switch => "a slot switch did not finish in time",
    }
}

/// The state of a running rack when it is not playing wet audio normally:
/// Starting, Recovering, or Fallback with its fault reason.
pub fn rack_state_text(rack: &RackReport) -> Option<(String, Token)> {
    match rack.state {
        RackState::Running => None,
        RackState::Starting => Some(("Starting worker…".to_owned(), Token::Dim)),
        RackState::Recovering => Some(("Recovering…".to_owned(), Token::Warn)),
        RackState::Fallback(fault) => Some((
            format!(
                "Fallback: {}. The rack plays dry audio.",
                rack_fault_text(fault)
            ),
            Token::Fault,
        )),
    }
}

/// The non-zero fault and recovery counters of a rack, as one compact line.
pub(super) fn rack_counters_text(rack: &RackReport) -> Option<String> {
    let mut parts = Vec::new();
    if rack.misses > 0 {
        parts.push(format!("{} misses", rack.misses));
    }
    if rack.faults > 0 {
        parts.push(format!("{} faults", rack.faults));
    }
    if rack.fallbacks > 0 {
        parts.push(format!("{} fallbacks", rack.fallbacks));
    }
    if rack.replacements > 0 {
        parts.push(format!("{} replacements", rack.replacements));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Opens (or brings to the front) the window of plug-in instance `fx`,
/// when the engine shows editors and runs the plug-in. A double-click on
/// an insert tile does it.
pub fn open_editor(cx: &mut Cx<'_>, show: &Show, fx: &FxInstance) {
    let shows = mode(cx).is_some();
    if shows && cx.online && fx.kind == FxKind::Plugin && super::strip::runs_instance(cx, show, fx)
    {
        (cx.view.plugins).ask(PluginRequest::OpenEditor(fx.id), &mut cx.commands);
    }
}

/// The plug-in's own window on the engine's screen: "Open editor", or
/// "Show editor" and "Close editor" while it is open. Nothing when the
/// engine does not show editors there or the plug-in has none.
fn editor(ui: &mut Ui, cx: &mut Cx<'_>, fx: FxId) {
    let mirror = cx.mirror;
    let shows = mode(cx) == Some(EditorMode::Screen);
    let Some(state) = mirror.plugin(fx).map(|live| &live.editor).filter(|_| shows) else {
        return;
    };
    let (label, ready) = match state {
        EditorState::None => return,
        EditorState::Opening => ("Opening editor…", false),
        EditorState::Open | EditorState::OnScreen => ("Show editor", true),
        EditorState::Closed | EditorState::Failed(_) => ("Open editor", true),
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if button(ui, label, ButtonKind::Primary, ready && cx.online)
            .on_hover_text("The plug-in's own window")
            .clicked()
        {
            (cx.view.plugins).ask(PluginRequest::OpenEditor(fx), &mut cx.commands);
        }
        if matches!(state, EditorState::Open | EditorState::OnScreen)
            && button(ui, "Close editor", ButtonKind::Outline, cx.online).clicked()
        {
            (cx.view.plugins).ask(PluginRequest::CloseEditor(fx), &mut cx.commands);
        }
    });
    if let EditorState::Failed(reason) = state {
        note(ui, reason, Token::Warn);
    } else if cx.view.plugins.refused == Some(fx) {
        note(ui, "The engine did not open the window.", Token::Warn);
    }
    if !cx.local {
        text(
            ui,
            "The window opens on the engine's screen.",
            Role::Body,
            Token::Dim,
        );
    }
    ui.add_space(space::S8);
}

/// The latency that the rack of `fx` reports now and the latency that it
/// declares (one block and its reserves), in frames and ms. In the warning
/// colour when the report is above the reserves: the rack plays its
/// fallback.
fn latency(ui: &mut Ui, cx: &Cx<'_>, show: &Show, fx: FxId) {
    let Some((report, _)) = cx.mirror.host() else {
        return;
    };
    let (Some(rack), Some(caps)) = (
        report.racks.iter().find(|rack| rack.fx.contains(&fx)),
        cx.mirror.capabilities(),
    ) else {
        return;
    };
    let reserve: u32 = (rack.fx.iter())
        .filter_map(|id| {
            show.fx(*id)
                .ok()?
                .plugin
                .as_deref()
                .map(|data| data.reserve)
        })
        .sum();
    let declared = u32::from(caps.block_frames) + reserve;
    let ms = |frames: u32| f64::from(frames) * 1000.0 / f64::from(show.rate.hz());
    let who = if rack.fx.len() == 1 {
        "Reports"
    } else {
        "Rack's plug-ins report"
    };
    let line = format!(
        "{who} {} frames ({:.2} ms) · rack declares {declared} frames ({:.2} ms)",
        rack.latency,
        ms(rack.latency),
        ms(declared),
    );
    let token = if rack.latency > reserve {
        Token::Warn
    } else {
        Token::Dim
    };
    text(ui, line, Role::Body, token);
    if rack.latency > reserve {
        note(
            ui,
            "The report is above the reserve: the rack plays its fallback. Raise the reserve.",
            Token::Warn,
        );
    }
    rack_time(ui, show, rack);
    costs(ui, rack, fx);
    if rack.unmeasured.contains(&fx) && rack.costs.iter().all(|line| line.fx != fx) {
        text(
            ui,
            "CPU cost not measured: admission does not count this plug-in's time",
            Role::Body,
            Token::Dim,
        );
    }
    ui.add_space(space::S8);
}

/// The share of its window above which a rack's time is a warning.
const RACK_TIME_WARN_PERCENT: u64 = 70;

/// The worker's time for one block of the rack, as a part of its window:
/// the 99th percentile and the peak of the last second. The lane gives one
/// time for the whole rack, so a rack of more plug-ins says so. In the
/// warning colour, with a note, when the peak is above
/// [`RACK_TIME_WARN_PERCENT`] of the window.
fn rack_time(ui: &mut Ui, show: &Show, rack: &RackReport) {
    let window = u64::from(rack.window_ns);
    if window == 0 {
        return;
    }
    let us = |ns: u32| (u64::from(ns) + 500) / 1000;
    let percent = |ns: u32| u64::from(ns) * 100 / window;
    let active = (rack.fx.iter())
        .filter(|id| !show.fx(**id).is_ok_and(|fx| fx.disabled))
        .count()
        .max(1);
    let who = if active == 1 {
        "Rack time".to_owned()
    } else {
        format!("Rack time (all {active} plug-ins)")
    };
    let Some(time) = rack.time else {
        let line = format!(
            "{who}: no block time yet · window {} µs",
            us(rack.window_ns)
        );
        text(ui, line, Role::Body, Token::Dim);
        return;
    };
    let line = format!(
        "{who} {} µs of {} µs, {} % · peak {} µs, {} %",
        us(time.p99_ns),
        us(rack.window_ns),
        percent(time.p99_ns),
        us(time.max_ns),
        percent(time.max_ns),
    );
    let warn = percent(time.max_ns) > RACK_TIME_WARN_PERCENT;
    text(
        ui,
        line,
        Role::Body,
        if warn { Token::Warn } else { Token::Dim },
    );
    if warn {
        note(
            ui,
            "The rack uses more than 70 % of its time: a slower block is a miss and the \
             rack plays its fallback. Use a larger block or fewer plug-ins in this rack.",
            Token::Warn,
        );
    }
}

/// The stored costs of plug-in `fx` in its rack: the imported one, which
/// admission counts, and the learned one, which is advisory. Warns when the
/// learned cost is above the imported one, and when the rack needs more
/// than its window with every stored cost (a learned one among them): the
/// rack may miss, although admission let it run.
fn costs(ui: &mut Ui, rack: &RackReport, fx: FxId) {
    let Some(line) = rack.costs.iter().find(|line| line.fx == fx) else {
        return;
    };
    let us = |ns: u32| (u64::from(ns) + 500) / 1000;
    if let Some(imported) = line.imported_ns {
        let (from, token) = if line.foreign {
            (" from another machine", Token::Warn)
        } else {
            ("", Token::Dim)
        };
        let words = format!(
            "Imported cost {} µs{from}: admission counts it",
            us(imported)
        );
        text(ui, words, Role::Body, token);
    }
    if let Some(learned) = line.learned_ns {
        let words = format!(
            "Learned cost {} µs: advisory, admission does not count it",
            us(learned)
        );
        text(ui, words, Role::Body, Token::Dim);
        if let Some(imported) = line.imported_ns.filter(|imported| learned > *imported) {
            note(
                ui,
                &format!(
                    "This machine measured {} µs, more than the imported {} µs. Run plugins check \
                     here and import its report.",
                    us(learned),
                    us(imported)
                ),
                Token::Warn,
            );
        }
    }
    let learned = rack.costs.iter().any(|line| line.learned_ns.is_some());
    if learned && rack.window_ns > 0 && rack.need_ns > rack.window_ns {
        let measured: u32 = (rack.costs.iter())
            .map(|line| line.imported_ns.max(line.learned_ns).unwrap_or(0))
            .fold(0, u32::saturating_add);
        note(
            ui,
            &format!(
                "Measured {} µs of a {} µs window: with the floor and the 25 % margin the rack \
                 needs {} µs, so it may miss. Use a larger block or fewer plug-ins in this rack.",
                us(measured),
                us(rack.window_ns),
                us(rack.need_ns)
            ),
            Token::Warn,
        );
    }
}

/// A plug-in's display text with its unit: `3.5 dB`. The text alone when
/// it has the unit already, or there is none.
fn with_unit(text: &str, unit: &str) -> String {
    if unit.is_empty() || text.ends_with(unit) {
        text.to_owned()
    } else {
        format!("{text} {unit}")
    }
}

/// What the card title of plug-in `fx` says on hover: vendor, version and
/// platform, and where its rack runs.
pub(super) fn about(cx: &Cx<'_>, fx: FxId, data: &PluginFx) -> String {
    let mut words = plugin_detail(&data.plugin);
    if let Some(rack) = cx.mirror.rack(fx) {
        words.push_str(". ");
        words.push_str(&runtime_text(rack.runtime));
        if rack.runtime == RuntimeKind::Vm {
            words.push_str(" Its window opens on the VM screen in Setup.");
        }
    }
    words
}

/// The streamed editor follows the strip page's insert card: `card` is the
/// plug-in of the open card, if any. When the card closes or shows another
/// insert, the editor that this client opened or holds from the card
/// closes; the next card opens its plug-in's editor ([`streamed`]). Leaving
/// the strip page keeps the card, so the editor stays open.
pub(super) fn follow_card(cx: &mut Cx<'_>, card: Option<FxId>) {
    if cx.view.plugins.card == card {
        return;
    }
    cx.view.plugins.card = card;
    cx.view.plugins.fresh = true;
    let Some(old) = cx.view.plugins.opened.take() else {
        return;
    };
    // Another client took it over: it is that client's now.
    let other = (cx.mirror.picture()).is_some_and(|picture| {
        picture.shown == Shown::Editor(old) && picture.editor().is_some() && !picture.control
    });
    let open = (cx.mirror.plugin(old)).is_some_and(|live| {
        matches!(
            live.editor,
            EditorState::Open | EditorState::OnScreen | EditorState::Opening
        )
    });
    if open && !other && cx.online {
        (cx.view.plugins).ask(PluginRequest::CloseEditor(old), &mut cx.commands);
    }
}

/// The page of a plug-in instance under its card's title row: a note when
/// its rack does not run normally, then its streamed editor or its generic
/// parameters. A placeholder (not `editable`) does not change.
pub fn page(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, data: &PluginFx, editable: bool) {
    if let Some(rack) = cx.mirror.rack(fx.id) {
        let line = match rack.runtime {
            RuntimeKind::None(_) => Some((runtime_text(rack.runtime), Token::Warn)),
            RuntimeKind::Linux | RuntimeKind::Vm => rack_state_text(rack),
        };
        if let Some((line, token)) = line {
            note(ui, &line, token);
            ui.add_space(space::S8);
        }
    }
    let state = (cx.mirror.plugin(fx.id))
        .map(|live| live.editor.clone())
        .filter(|state| *state != EditorState::None);
    match state {
        Some(state) if editable && mode(cx) == Some(EditorMode::Stream) => {
            streamed(ui, cx, fx.id, data, &state);
        }
        _ => {
            if editable {
                editor(ui, cx, fx.id);
            }
            parameters(ui, cx, fx, data, editable);
        }
    }
}

/// One button that asks the engine to open the editor of `fx` (or, while
/// it is open, to give it to this client, or to bring it to the front on
/// the engine's screen). The card then closes it when it closes.
fn open_button(ui: &mut Ui, cx: &mut Cx<'_>, fx: FxId, label: &str) {
    if button(ui, label, ButtonKind::Outline, cx.online)
        .on_hover_text("The plug-in's own window")
        .clicked()
    {
        (cx.view.plugins).ask(PluginRequest::OpenEditor(fx), &mut cx.commands);
        cx.view.plugins.opened = Some(fx);
    }
}

/// The page of a plug-in whose editor the engine streams: the docked
/// editor and the touch-and-slide fader, or the parameters when the insert
/// menu's "Parameters" is on. The card opens the editor once when it opens
/// ([`follow_card`]). A failed open, an editor that the stream cannot
/// picture (open on the engine's screen), or one whose first picture does
/// not come in [`editor::PICTURE_WAIT`], shows why and the parameters.
/// "Take over" shows only while a picture says that another client holds
/// the editor.
fn streamed(ui: &mut Ui, cx: &mut Cx<'_>, fx: FxId, data: &PluginFx, state: &EditorState) {
    // Only a picture says who holds the editor: without one, there is
    // nothing to take over.
    let held = (cx.mirror.picture())
        .filter(|picture| picture.shown == Shown::Editor(fx) && picture.editor().is_some())
        .map(|picture| picture.control);
    if held == Some(true) {
        cx.view.plugins.opened = Some(fx);
    }
    if cx.view.plugins.card == Some(fx) && cx.view.plugins.fresh {
        cx.view.plugins.fresh = false;
        if matches!(state, EditorState::Closed | EditorState::Failed(_)) && cx.online {
            (cx.view.plugins).ask(PluginRequest::OpenEditor(fx), &mut cx.commands);
            cx.view.plugins.opened = Some(fx);
        }
    }
    if cx.view.plugins.refused == Some(fx) {
        note(ui, "The engine did not open the window.", Token::Warn);
    }
    state_refusal(ui, cx, fx);
    if cx.view.plugins.parameters {
        if button(ui, "Show the editor", ButtonKind::Outline, true)
            .on_hover_text("The plug-in's own window in this card, in place of the parameters")
            .clicked()
        {
            cx.view.plugins.parameters = false;
        }
        ui.add_space(space::S8);
        let instance = cx.mirror.show().and_then(|show| show.fx(fx).ok()).cloned();
        if let Some(instance) = instance {
            parameters(ui, cx, &instance, data, true);
        }
        return;
    }
    // A failed open, or an editor that the stream cannot picture: why, and
    // the parameters.
    let reason = match state {
        EditorState::Failed(reason) => Some((reason.as_str(), "Open editor")),
        EditorState::OnScreen => Some((
            "The engine got only a blank picture of this editor, so it cannot send it here. \
             It is open on the engine's screen.",
            "Show editor",
        )),
        _ => None,
    };
    if let Some((reason, label)) = reason {
        note(ui, reason, Token::Warn);
        open_button(ui, cx, fx, label);
        ui.add_space(space::S8);
        if let Some(params) = parameter_list(ui, cx, fx) {
            rows(ui, cx, fx, data, &params, true);
        }
        return;
    }
    if held == Some(false) && *state == EditorState::Open {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            text(
                ui,
                "Another client holds this editor.",
                Role::Body,
                Token::Dim,
            );
            open_button(ui, cx, fx, "Take over");
        });
        ui.add_space(space::S4);
    }
    match state {
        EditorState::Open => match editor::docked(ui, cx, Shown::Editor(fx)) {
            // The fader works the editor's controls: it shows with the picture only.
            editor::Docked::Picture => {
                ui.add_space(space::S8);
                let params = parameter_list(ui, cx, fx).unwrap_or_default();
                editor::touch_fader(ui, cx, fx, data, &params, true);
            }
            editor::Docked::Waiting => {}
            editor::Docked::Late => {
                note(
                    ui,
                    &format!(
                        "The engine sent no picture of the editor in {} s. Close this insert \
                         and open it again; meanwhile, its parameters are here.",
                        editor::PICTURE_WAIT
                    ),
                    Token::Warn,
                );
                ui.add_space(space::S8);
                if let Some(params) = parameter_list(ui, cx, fx) {
                    rows(ui, cx, fx, data, &params, true);
                }
            }
        },
        EditorState::Opening => text(ui, "Opening the plug-in's window…", Role::Body, Token::Dim),
        _ => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S8;
                text(ui, "The editor is closed.", Role::Body, Token::Dim);
                open_button(ui, cx, fx, "Open editor");
            });
        }
    }
}

/// The generic parameters of a plug-in instance: its editor buttons on the
/// engine's screen, its latency reserve and latency, Store state in show,
/// and one row per visible parameter (under the touch-and-slide fader when
/// the engine shows editors on its screen).
fn parameters(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, data: &PluginFx, editable: bool) {
    let mirror = cx.mirror;
    reserve(ui, cx, fx.id, data.reserve, editable);
    if let Some(show) = mirror.show() {
        latency(ui, cx, show, fx.id);
    }
    let request = PluginRequest::State(fx.id);
    let storing = cx.view.plugins.asking(&request);
    let label = if storing {
        "Storing state…"
    } else {
        "Store state in show"
    };
    if action(ui, label, editable && cx.online && !storing, false)
        .on_hover_text(
            "Ask the plug-in for its current state and keep it in the show, \
             so a show save and a new worker have it",
        )
        .clicked()
    {
        cx.view.plugins.ask(request, &mut cx.commands);
    }
    state_refusal(ui, cx, fx.id);
    ui.add_space(space::S8);
    let Some(params) = parameter_list(ui, cx, fx.id) else {
        return;
    };
    if editable && mode(cx) == Some(EditorMode::Screen) {
        editor::touch_fader(ui, cx, fx.id, data, &params, editable);
        ui.add_space(space::S8);
    }
    rows(ui, cx, fx.id, data, &params, editable);
}

/// Shows the refusal notice when the engine did not store the plug-in's
/// last state, and the count of values that the engine could not read.
fn state_refusal(ui: &mut Ui, cx: &Cx<'_>, fx: FxId) {
    let mirror = cx.mirror;
    if let Some(live) = mirror.plugin(fx).filter(|live| !live.unread.is_empty()) {
        let name = (mirror.show())
            .and_then(|show| show.fx(fx).ok())
            .map_or("the plug-in", |instance| instance.name());
        let count = live.unread.len();
        let values = if count == 1 { "value" } else { "values" };
        note(
            ui,
            &format!("{count} {values} of {name} could not be read; a scene will not store them."),
            Token::Warn,
        );
    }
    let Some(refused) = mirror.plugin(fx).and_then(|live| live.refused.as_ref()) else {
        return;
    };
    let show = mirror.show();
    let reason = match refused {
        StateRefusal::Invalid(error) => model_error_text(error, show),
        StateRefusal::Rejected(reasons) => reasons
            .iter()
            .map(reason_text)
            .collect::<Vec<_>>()
            .join("; "),
    };
    note(
        ui,
        &format!(
            "The engine did not keep the plug-in's last state, so the show has the one before. {reason}"
        ),
        Token::Fault,
    );
}

/// The parameter list of plug-in `fx`, once it came: asks for it (again
/// when the engine's list starts to come from the running plug-in), with a
/// line while it is not there.
fn parameter_list(ui: &mut Ui, cx: &mut Cx<'_>, fx: FxId) -> Option<Vec<PluginParam>> {
    let from_plugin = cx.mirror.plugin(fx).is_some_and(|live| live.params);
    if cx.view.plugins.live_params.insert(fx, from_plugin) != Some(from_plugin) && from_plugin {
        cx.view.plugins.params.remove(&fx);
    }
    match cx.view.plugins.params.get(&fx) {
        None => {
            (cx.view.plugins).ask(PluginRequest::Params(fx), &mut cx.commands);
            text(ui, "Loading parameters…", Role::Body, Token::Dim);
            None
        }
        Some(None) => {
            note(
                ui,
                "The engine has no parameter list for this plug-in.",
                Token::Warn,
            );
            None
        }
        Some(Some(params)) => Some(params.clone()),
    }
}

/// The rows of the visible parameters of plug-in `fx`, with the note of
/// its own bypass.
fn rows(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    fx: FxId,
    data: &PluginFx,
    params: &[PluginParam],
    editable: bool,
) {
    let live = cx.mirror.plugin(fx);
    let value = |param: &PluginParam| {
        data.values
            .0
            .get(&param.id)
            .copied()
            .unwrap_or(param.default)
    };
    if let Some(bypass) = params.iter().find(|param| param.bypass && !param.read_only)
        && value(bypass) >= 0.5
    {
        ui.horizontal(|ui| {
            note(ui, "The plug-in's own bypass is on.", Token::Warn);
            if action(ui, "Turn off", editable && cx.online, false).clicked() {
                cx.set(ParamRef::Plugin(fx, bypass.id), ParamValue::Number(0.0));
            }
        });
    }
    ui.spacing_mut().item_spacing.y = space::S4;
    for param in params.iter().filter(|param| !param.hidden && !param.bypass) {
        let text = live.and_then(|live| live.texts.get(&param.id));
        let reading = text.map(|(_, text)| with_unit(text, &param.unit));
        let id = Id::new(("plugin-param", fx, param.id));
        if param.read_only {
            let shown = text.map_or_else(|| value(param), |(value, _)| *value);
            read_only(
                ui,
                &param.name,
                shown,
                reading.unwrap_or_else(|| NORMALIZED.label(shown)),
            );
            continue;
        }
        let value = value(param);
        let changed = if param.steps == 1 {
            switch(ui, id, &param.name, value, reading, editable)
        } else {
            slider(
                ui,
                id,
                &param.name,
                value,
                NORMALIZED,
                param.default,
                editable,
                reading.as_deref(),
            )
        };
        if let Some(new) = changed {
            let new = if param.steps == 0 {
                new
            } else {
                #[allow(clippy::cast_precision_loss, reason = "step counts are small")]
                let steps = param.steps as f32;
                (new * steps).round() / steps
            };
            cx.set(ParamRef::Plugin(fx, param.id), ParamValue::Number(new));
            cx.view.plugins.touch(fx, param.id);
        }
    }
}

/// The name at the left of a row of `width`, in up to half of it.
fn row(ui: &mut Ui, name: &str, height: f32) -> Rect {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    paint_text(
        ui,
        Pos2::new(rect.left(), rect.top() + LINE / 2.0),
        Align2::LEFT_CENTER,
        name,
        Role::Body,
        Token::Dim,
        width / 2.0,
    );
    rect
}

/// A 1-step parameter: its name and a toggle at the right, which reads the
/// plug-in's text (else On or Off). Returns the new value on a click.
fn switch(
    ui: &mut Ui,
    id: Id,
    name: &str,
    value: f32,
    reading: Option<String>,
    enabled: bool,
) -> Option<f32> {
    let on = value >= 0.5;
    let rect = row(ui, name, ROW);
    let width = (rect.width() / 2.0).min(96.0);
    let toggle = Rect::from_min_max(Pos2::new(rect.right() - width, rect.top()), rect.max);
    let label = reading.unwrap_or_else(|| if on { "On" } else { "Off" }.to_owned());
    toggle_at(ui, toggle, id, &label, enabled, on, Token::Info)
        .clicked()
        .then_some(if on { 0.0 } else { 1.0 })
}

/// A read-only parameter: its name and reading, and a bar of its
/// normalized value under them.
fn read_only(ui: &mut Ui, name: &str, value: f32, reading: String) {
    let rect = row(ui, name, LINE + space::S8);
    paint_text(
        ui,
        Pos2::new(rect.right(), rect.top() + LINE / 2.0),
        Align2::RIGHT_CENTER,
        reading,
        Role::Mono,
        Token::Dim,
        rect.width() / 2.0,
    );
    let bar = Rect::from_min_size(
        Pos2::new(rect.left(), rect.top() + LINE + space::S2),
        Vec2::new(rect.width(), 3.0),
    );
    let painter = ui.painter();
    painter.rect_filled(bar, radius::SMALL, Token::SegmentOff.color());
    let fill = Rect::from_min_size(
        bar.min,
        Vec2::new(bar.width() * value.clamp(0.0, 1.0), bar.height()),
    );
    painter.rect_filled(fill, radius::SMALL, Token::Dim.color());
}

#[cfg(test)]
mod tests {
    use lambda_protocol::RuntimeKind;

    use super::runtime_text;

    /// Found on a Mac: the plug-in page said "Runs on this machine
    /// (Linux).". The host's own workers run on Linux or macOS, and the
    /// client cannot tell which, so the words name no system.
    #[test]
    fn the_runtime_of_the_hosts_own_workers_names_no_system() {
        assert_eq!(
            runtime_text(RuntimeKind::Linux),
            "Runs on the engine's machine."
        );
    }
}
