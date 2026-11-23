//! The object renderers under OSC (plan E2): the outside devices that the
//! host sends each channel's position to. Each renderer has its address,
//! port and protocol, and the host report's counters: datagrams sent,
//! errors and the last error. "+ Add renderer" and Change open one form;
//! Remove needs a second click, and its channels name no object after it.
//!
//! An address is an IP address: the host does no name lookup. A renderer
//! that the host cannot reach stays in the show.

use std::net::IpAddr;
use std::num::NonZeroU16;

use egui::Ui;
use lambda_model::{ADM_OSC_PORT, Edit, Renderer, RendererId, RendererProtocol, Show};

use super::LABEL;
use crate::app::Cx;
use crate::theme::widgets::{
    action, cell, note, number, section, text, text_field, toggle, two_step,
};
use crate::theme::{Role, Token, space};

/// The renderer form while it is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RendererDraft {
    /// The renderer that the form changes, or `None` for a new one.
    pub editing: Option<RendererId>,
    /// The name.
    pub name: String,
    /// The address as typed.
    pub address: String,
    /// The UDP port.
    pub port: u16,
}

/// The state of the renderer list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RenderersView {
    /// The open form.
    pub draft: Option<RendererDraft>,
    /// The renderer whose Remove waits for its second click.
    pub removing: Option<RendererId>,
}

/// The protocol's name.
const fn protocol_name(protocol: RendererProtocol) -> &'static str {
    match protocol {
        RendererProtocol::AdmOsc => "ADM-OSC",
    }
}

/// Lists the renderers, the form and the counters.
pub(super) fn list(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    section(ui, "Object renderers");
    let reports = cx
        .mirror
        .host()
        .map(|(report, _)| report.renderers.clone())
        .unwrap_or_default();
    let unsent = cx
        .mirror
        .capabilities()
        .is_some_and(|caps| caps.renderers.is_empty());
    if show.renderers.is_empty() {
        note(
            ui,
            "None. A renderer gets each channel's position by OSC; the channel's audio leaves on a direct output.",
            Token::Dim,
        );
    } else if unsent {
        note(
            ui,
            "This engine's host sends no positions. The show keeps its renderers.",
            Token::Warn,
        );
    }
    for renderer in &show.renderers {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            cell(ui, &renderer.name, LABEL, Role::Body, Token::Text);
            let place = std::net::SocketAddr::new(renderer.address, renderer.port.get());
            text(
                ui,
                format!("{place} · {}", protocol_name(renderer.protocol)),
                Role::Body,
                Token::Dim,
            );
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            cell(ui, "", LABEL, Role::Body, Token::Dim);
            match reports.iter().find(|report| report.renderer == renderer.id) {
                Some(report) if report.errors > 0 => {
                    let last = report.last_error.as_deref().unwrap_or("unknown");
                    text(
                        ui,
                        format!("Sent {} · {} errors · {last}", report.sent, report.errors),
                        Role::Body,
                        Token::Warn,
                    );
                }
                Some(report) => {
                    text(ui, format!("Sent {}", report.sent), Role::Body, Token::Dim);
                }
                None => text(ui, "Nothing sent", Role::Body, Token::Dim),
            }
            if action(ui, "Change", cx.online, false).clicked() {
                cx.view.setup.renderers.draft = Some(RendererDraft {
                    editing: Some(renderer.id),
                    name: renderer.name.clone(),
                    address: renderer.address.to_string(),
                    port: renderer.port.get(),
                });
            }
            let was = cx.view.setup.renderers.removing;
            if two_step(
                ui,
                &mut cx.view.setup.renderers.removing,
                renderer.id,
                "Remove",
                "Confirm remove",
                cx.online,
            ) {
                cx.transact(vec![Edit::RemoveRenderer(renderer.id)]);
            } else if cx.view.setup.renderers.removing.is_some()
                && cx.view.setup.renderers.removing != was
            {
                cx.view.armed = None;
                cx.view.setup.host.armed = None;
            }
        });
    }
    ui.add_space(space::S4);
    match cx.view.setup.renderers.draft.take() {
        None => {
            if action(ui, "+ Add renderer", cx.online, false).clicked() {
                cx.view.setup.renderers.draft = Some(RendererDraft {
                    editing: None,
                    name: format!("Renderer {}", show.renderers.len() + 1),
                    address: String::new(),
                    port: ADM_OSC_PORT,
                });
            }
        }
        Some(mut draft) => {
            let open = form(ui, cx, show, &mut draft);
            if open {
                cx.view.setup.renderers.draft = Some(draft);
            }
        }
    }
}

/// The renderer form. False when it closes.
fn form(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, draft: &mut RendererDraft) -> bool {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        cell(ui, "Name", LABEL, Role::Body, Token::Dim);
        text_field(ui, &mut draft.name, "Renderer", 160.0);
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        cell(ui, "Address", LABEL, Role::Body, Token::Dim);
        text_field(ui, &mut draft.address, "192.168.1.50", 160.0);
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        cell(ui, "UDP port", LABEL, Role::Body, Token::Dim);
        number(ui, &mut draft.port, 1..=u16::MAX, 64.0);
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        cell(ui, "Protocol", LABEL, Role::Body, Token::Dim);
        toggle(ui, "ADM-OSC", cx.online, true, Token::Text, None);
    });
    let address = draft.address.trim().parse::<IpAddr>();
    if !draft.address.trim().is_empty() && address.is_err() {
        note(
            ui,
            "Not an IP address. The host does no name lookup.",
            Token::Warn,
        );
    }
    let name = match draft.name.trim() {
        "" => "Renderer".to_owned(),
        name => name.to_owned(),
    };
    let mut open = true;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        let label = if draft.editing.is_some() {
            "Apply"
        } else {
            "Add renderer"
        };
        let ready = cx.online && address.is_ok();
        if action(ui, label, ready, false).clicked()
            && let (Ok(address), Some(port)) = (address, NonZeroU16::new(draft.port))
        {
            let renderer = Renderer {
                id: draft.editing.unwrap_or_else(RendererId::generate),
                name: name.clone(),
                protocol: (draft.editing)
                    .and_then(|id| show.renderer(id).ok())
                    .map_or(RendererProtocol::AdmOsc, |old| old.protocol),
                address,
                port,
            };
            cx.transact(vec![if draft.editing.is_some() {
                Edit::SetRenderer(renderer)
            } else {
                Edit::AddRenderer(renderer)
            }]);
            open = false;
        }
        if action(ui, "Cancel", true, false).clicked() {
            open = false;
        }
    });
    open
}
