//! Plug-ins: the state of the plug-in browser and of the generic
//! parameter page, and the page itself.
//!
//! The engine owns a plug-in's parameter list, so the UI asks for it
//! (`PluginRequest::Params`) and keeps the answer per instance. The browser
//! asks for the catalogue each time it opens (`PluginRequest::Catalog`).
//! There are no plug-in editor GUIs: the page has one slider per
//! parameter, with normalized values (0 to 1).
//!
//! The show keeps a plug-in's state only when a client asks: "Store state
//! in show" sends `PluginRequest::State`, and the engine commits the saved
//! state as `Edit::SetPluginState` when it changed. The latency reserve is a
//! number field; a new reserve recompiles the show, so it needs a second
//! click.

use std::collections::HashMap;

use egui::{Id, Ui};
use lambda_model::{
    Edit, FxId, FxInstance, MAX_LATENCY_RESERVE, ParamRef, ParamValue, PluginFx, PluginPlatform,
    PluginRef,
};
use lambda_protocol::{PluginParam, PluginRequest, RequestId, Response};

use crate::app::{Armed, Command, Cx};
use crate::scale::{Curve, Format, Scale};
use crate::theme::widgets::{action, note, number, slider, text, two_step};
use crate::theme::{Role, Token, space};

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
    /// Requests that are asked for and not answered yet. `None` until the
    /// request has an ID.
    asked: Vec<(PluginRequest, Option<RequestId>)>,
}

impl PluginView {
    /// Asks for `request` unless it is asked for already.
    pub fn ask(&mut self, request: PluginRequest, commands: &mut Vec<Command>) {
        if self.asked.iter().all(|(asked, _)| *asked != request) {
            self.asked.push((request, None));
            commands.push(Command::Plugin(request));
        }
    }

    /// True while `request` waits for its answer.
    pub fn asking(&self, request: PluginRequest) -> bool {
        self.asked.iter().any(|(asked, _)| *asked == request)
    }

    /// Notes the ID of a request that went out.
    pub fn sent(&mut self, id: RequestId, request: PluginRequest) {
        if let Some((_, slot)) =
            (self.asked.iter_mut()).find(|(asked, slot)| *asked == request && slot.is_none())
        {
            *slot = Some(id);
        }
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
            // A lost answer is asked for again; a state answer comes as a
            // delta too.
            (_, None) | (PluginRequest::State(_), Some(_)) => {}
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

/// The generic parameter page of a plug-in instance: the plug-in, its
/// latency reserve, Store state in show, and one slider per parameter that
/// the engine lists. A stepped parameter snaps to its steps. Read-only
/// parameters and a placeholder (not `editable`) do not change.
pub fn page(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, data: &PluginFx, editable: bool) {
    text(ui, data.plugin.name.clone(), Role::Body, Token::Text);
    text(ui, plugin_detail(&data.plugin), Role::Body, Token::Dim);
    ui.add_space(space::S8);
    reserve(ui, cx, fx.id, data.reserve, editable);
    let request = PluginRequest::State(fx.id);
    let storing = cx.view.plugins.asking(request);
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
    ui.add_space(space::S8);
    let params = match cx.view.plugins.params.get(&fx.id) {
        None => {
            cx.view
                .plugins
                .ask(PluginRequest::Params(fx.id), &mut cx.commands);
            text(ui, "Loading parameters…", Role::Body, Token::Dim);
            return;
        }
        Some(None) => {
            note(
                ui,
                "The engine has no parameter list for this plug-in.",
                Token::Warn,
            );
            return;
        }
        Some(Some(params)) => params.clone(),
    };
    ui.spacing_mut().item_spacing.y = space::S4;
    for param in &params {
        let value = data
            .values
            .0
            .get(&param.id)
            .copied()
            .unwrap_or(param.default);
        let id = Id::new(("plugin-param", fx.id, param.id));
        let changed = slider(
            ui,
            id,
            &param.name,
            value,
            NORMALIZED,
            param.default,
            editable && !param.read_only,
        );
        if let Some(new) = changed {
            let new = if param.steps == 0 {
                new
            } else {
                #[allow(clippy::cast_precision_loss, reason = "step counts are small")]
                let steps = param.steps as f32;
                (new * steps).round() / steps
            };
            cx.set(ParamRef::Plugin(fx.id, param.id), ParamValue::Number(new));
        }
    }
}
