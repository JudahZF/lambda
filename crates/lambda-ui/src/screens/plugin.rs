//! Plug-ins: the state of the plug-in browser and of the generic
//! parameter page, and the page itself.
//!
//! The engine owns a plug-in's parameter list, so the UI asks for it
//! (`PluginRequest::Params`) and keeps the answer per instance. The browser
//! asks for the catalogue each time it opens (`PluginRequest::Catalog`).
//! There are no plug-in editor GUIs: the page has one slider per
//! parameter, with normalized values (0 to 1).
//!
//! The host chooses where each rack runs. The host report gives it, and an
//! insert shows it as a badge ([`runtime_badge`]).

use std::collections::HashMap;

use egui::{Id, Ui};
use lambda_model::{FxId, FxInstance, ParamRef, ParamValue, PluginFx, PluginPlatform, PluginRef};
use lambda_protocol::{NoRuntime, PluginParam, PluginRequest, RequestId, Response, RuntimeKind};

use crate::app::{Command, Cx};
use crate::scale::{Curve, Format, Scale};
use crate::theme::widgets::{note, slider, text};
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

/// The short badge of a rack's runtime and its colour. Linux, the default,
/// has none.
pub const fn runtime_badge(runtime: RuntimeKind) -> Option<(&'static str, Token)> {
    match runtime {
        RuntimeKind::Linux => None,
        RuntimeKind::Vm => Some(("VM", Token::Dim)),
        RuntimeKind::None(_) => Some(("No runtime", Token::Warn)),
    }
}

/// Where a rack runs, as an operator reads it.
pub fn runtime_text(runtime: RuntimeKind) -> String {
    let reason = match runtime {
        RuntimeKind::Linux => return "Runs on this machine (Linux).".to_owned(),
        RuntimeKind::Vm => return "Runs in the Windows plug-in VM.".to_owned(),
        RuntimeKind::None(NoRuntime::NotInstalled) => "a plug-in of the rack is not installed",
        RuntimeKind::None(NoRuntime::DeadPort) => "its VM port is dead; restart the VM",
        RuntimeKind::None(NoRuntime::VmUpdate) => "the VM needs a restart for an update",
        RuntimeKind::None(NoRuntime::NotAdmitted) => "the show would break a limit",
    };
    format!("Does not run: {reason}. The rack passes dry audio.")
}

/// The generic parameter page of a plug-in instance: the plug-in, its
/// latency reserve, and one slider per parameter that the engine lists.
/// A stepped parameter snaps to its steps. Read-only parameters and a
/// placeholder (not `editable`) do not change.
pub fn page(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, data: &PluginFx, editable: bool) {
    text(ui, data.plugin.name.clone(), Role::Body, Token::Text);
    text(ui, plugin_detail(&data.plugin), Role::Body, Token::Dim);
    if let Some(rack) = cx.mirror.rack(fx.id) {
        let token = runtime_badge(rack.runtime).map_or(Token::Dim, |(_, token)| token);
        text(ui, runtime_text(rack.runtime), Role::Body, token);
    }
    text(
        ui,
        format!("Latency reserve: {} frames", data.reserve),
        Role::Body,
        Token::Dim,
    );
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
