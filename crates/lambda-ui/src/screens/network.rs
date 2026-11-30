//! Network: the engine's Tunnel device, the system's devices, and routes
//! into "Lambda inputs" and from "Lambda outputs".
//!
//! The Lambda patch maps endpoint channels to channels and buses; this
//! screen connects those endpoint channels to the rest of the system. It
//! shows only when the desktop app gives a [`NetworkLink`].

use std::num::NonZeroU16;

use egui::Ui;

use crate::app::{Armed, Cx};
use crate::network::{
    Direction, EndpointKey, NetChannel, NetworkLink, NetworkState, RouteOp, RouteRequest, RouteRun,
};
use crate::theme::widgets::{action, cell, list_row, note, number, section, text, two_step};
use crate::theme::{ROW, Role, Token, space};

/// The width of each column.
const COLUMN: f32 = 340.0;
/// The width of a status label.
const LABEL: f32 = 128.0;

/// The form for new routes. Channels count from 1, as operators count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteForm {
    /// The other endpoint: a source for routes in, a sink for routes out.
    pub endpoint: Option<EndpointKey>,
    /// The first channel of the other endpoint.
    pub channel: u16,
    /// The first channel of the Lambda endpoint.
    pub lambda: u16,
    /// The number of routes.
    pub count: u16,
}

impl Default for RouteForm {
    fn default() -> Self {
        Self {
            endpoint: None,
            channel: 1,
            lambda: 1,
            count: 1,
        }
    }
}

/// The state of the Network screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkView {
    /// True once the screen asked the master for the system.
    pub refreshed: bool,
    /// The form for routes into the engine.
    pub into: RouteForm,
    /// The form for routes from the engine.
    pub from: RouteForm,
}

/// Which way routes go, relative to the engine.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Into,
    From,
}

/// A channel range as operators count it: `3` or `1–8`.
fn range(first: u16, count: NonZeroU16) -> String {
    let first = u32::from(first) + 1;
    match count.get() {
        1 => first.to_string(),
        n => format!("{first}–{}", first + u32::from(n) - 1),
    }
}

/// Draws the Network screen.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>, network: &mut dyn NetworkLink) {
    if !cx.view.network.refreshed {
        network.refresh();
        cx.view.network.refreshed = true;
    }
    let mut requests = Vec::new();
    let mut refresh = false;
    {
        let state = network.state();
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.add_space(space::S16);
                    ui.spacing_mut().item_spacing.x = space::S24;
                    ui.vertical(|ui| {
                        ui.set_width(COLUMN);
                        refresh = device(ui, cx, state);
                    });
                    for way in [Way::Into, Way::From] {
                        ui.vertical(|ui| {
                            ui.set_width(COLUMN);
                            routes(ui, cx, state, way, &mut requests);
                        });
                    }
                });
                ui.add_space(space::S24);
            });
    }
    if refresh {
        network.refresh();
    }
    for (op, request, count) in requests {
        network.route(op, request, count);
    }
}

/// A status row: a dim label and a value.
fn status(ui: &mut Ui, label: &str, value: &str, token: Token) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        cell(ui, label, LABEL, Role::Body, Token::Dim);
        cell(ui, value, COLUMN - LABEL - space::S8, Role::Body, token);
    });
}

/// The engine's Tunnel device and the system's devices. Returns true when
/// the operator asks to refresh.
fn device(ui: &mut Ui, cx: &Cx<'_>, state: &NetworkState) -> bool {
    section(ui, "Tunnel device");
    let yes_no = |on: bool| if on { "Yes" } else { "No" };
    match state.status {
        Some(status) => {
            let warn = |on: bool| if on { Token::Text } else { Token::Warn };
            status_rows(
                ui,
                &[
                    ("In a system", yes_no(status.adopted), warn(status.adopted)),
                    (
                        "Registered",
                        yes_no(status.registered),
                        warn(status.registered),
                    ),
                    ("Clock locked", yes_no(status.locked), warn(status.locked)),
                    ("Master", yes_no(status.master), Token::Text),
                ],
            );
        }
        None => text(
            ui,
            "The Tunnel device does not run.",
            Role::Body,
            Token::Warn,
        ),
    }
    if let Some(tunnel) = cx.mirror.telemetry().and_then(|telemetry| telemetry.tunnel) {
        let count = |n: u64| if n > 0 { Token::Warn } else { Token::Text };
        status(
            ui,
            "Late packets",
            &tunnel.late.to_string(),
            count(tunnel.late),
        );
        status(
            ui,
            "Lost packets",
            &tunnel.lost.to_string(),
            count(tunnel.lost),
        );
    }
    ui.add_space(space::S8);
    if state.busy {
        text(ui, "Waiting for the master.", Role::Body, Token::Warn);
    }
    if let Some(error) = &state.error {
        note(ui, error, Token::Fault);
    }
    let refresh = action(ui, "Refresh", !state.busy, false).clicked();
    section(ui, "Devices");
    if state.devices.is_empty() {
        text(ui, "No devices known.", Role::Body, Token::Dim);
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    for device in &state.devices {
        let detail = if device.online {
            device.model.clone()
        } else {
            format!("{}, offline", device.model)
        };
        list_row(ui, &device.name, &detail, false, device.online);
    }
    refresh
}

fn status_rows(ui: &mut Ui, rows: &[(&str, &str, Token)]) {
    for (label, value, token) in rows {
        status(ui, label, value, *token);
    }
}

/// The routes of one way, as runs with Remove, then the form for new ones.
fn routes(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    state: &NetworkState,
    way: Way,
    requests: &mut Vec<(RouteOp, RouteRequest, NonZeroU16)>,
) {
    let (title, runs) = match way {
        Way::Into => ("Into Lambda", state.into_lambda()),
        Way::From => ("From Lambda", state.from_lambda()),
    };
    section(ui, title);
    if runs.is_empty() {
        text(ui, "No routes.", Role::Body, Token::Dim);
    }
    let label = |channel: NetChannel, count| {
        let endpoint = state
            .endpoint(channel.endpoint)
            .map_or("Unknown endpoint", |endpoint| endpoint.label.as_str());
        format!("{endpoint} {}", range(channel.channel, count))
    };
    for run in runs {
        let RouteRun {
            source,
            sink,
            count,
        } = run;
        let (other, lambda) = match way {
            Way::Into => (
                label(source, count),
                format!("In {}", range(sink.channel, count)),
            ),
            Way::From => (
                label(sink, count),
                format!("Out {}", range(source.channel, count)),
            ),
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            let text = match way {
                Way::Into => format!("{other}  to  {lambda}"),
                Way::From => format!("{lambda}  to  {other}"),
            };
            cell(ui, &text, COLUMN - 72.0, Role::Body, Token::Text);
            if two_step(
                ui,
                &mut cx.view.armed,
                Armed::RemoveRoute(text.clone()),
                "Remove",
                "Confirm remove",
                !state.busy,
            ) {
                let request = match way {
                    Way::Into => RouteRequest::Into {
                        source,
                        input: sink.channel,
                    },
                    Way::From => RouteRequest::From {
                        output: source.channel,
                        sink,
                    },
                };
                requests.push((RouteOp::Remove, request, count));
            }
        });
        ui.add_space(space::S4);
    }
    form(ui, cx, state, way, requests);
}

/// The endpoints of `direction` other than the engine's, to pick one.
fn endpoints(
    ui: &mut Ui,
    state: &NetworkState,
    direction: Direction,
    lambda: EndpointKey,
    picked: &mut Option<EndpointKey>,
) {
    egui::ScrollArea::vertical()
        .id_salt(("endpoints", lambda))
        .max_height(ROW * 5.0)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let endpoints = state
                .endpoints
                .iter()
                .filter(|endpoint| endpoint.direction == direction && endpoint.id != lambda);
            let mut any = false;
            for endpoint in endpoints {
                any = true;
                let detail = format!(
                    "{}, {} ch",
                    endpoint.device.as_deref().unwrap_or("no host"),
                    endpoint.channels
                );
                let current = *picked == Some(endpoint.id);
                if list_row(ui, &endpoint.label, &detail, current, true).clicked() {
                    *picked = Some(endpoint.id);
                }
            }
            if !any {
                text(ui, "No endpoints known.", Role::Body, Token::Dim);
            }
        });
}

/// The form for new routes of one way.
fn form(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    state: &NetworkState,
    way: Way,
    requests: &mut Vec<(RouteOp, RouteRequest, NonZeroU16)>,
) {
    let (direction, lambda_key, lambda_name, form) = match way {
        Way::Into => (
            Direction::Source,
            state.inputs,
            "Lambda input",
            &mut cx.view.network.into,
        ),
        Way::From => (
            Direction::Sink,
            state.outputs,
            "Lambda output",
            &mut cx.view.network.from,
        ),
    };
    ui.add_space(space::S12);
    text(
        ui,
        match way {
            Way::Into => "New routes from a source",
            Way::From => "New routes to a sink",
        },
        Role::Label,
        Token::Dim,
    );
    endpoints(ui, state, direction, lambda_key, &mut form.endpoint);
    ui.add_space(space::S8);
    let other_channels = form
        .endpoint
        .and_then(|key| state.endpoint(key))
        .map_or(1, |endpoint| endpoint.channels.max(1));
    let lambda_channels = state
        .endpoint(lambda_key)
        .map_or(u16::MAX, |endpoint| endpoint.channels.max(1));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        text(ui, "Channel", Role::Body, Token::Dim);
        number(
            ui,
            "Channel",
            &mut form.channel,
            1..=other_channels,
            1.0,
            48.0,
        );
        ui.add_space(space::S8);
        text(ui, lambda_name, Role::Body, Token::Dim);
        number(
            ui,
            lambda_name,
            &mut form.lambda,
            1..=lambda_channels,
            1.0,
            48.0,
        );
        ui.add_space(space::S8);
        text(ui, "Count", Role::Body, Token::Dim);
        number(ui, "Count", &mut form.count, 1..=lambda_channels, 1.0, 48.0);
    });
    ui.add_space(space::S4);
    let fits = u32::from(form.channel) + u32::from(form.count) - 1 <= u32::from(other_channels)
        && u32::from(form.lambda) + u32::from(form.count) - 1 <= u32::from(lambda_channels);
    let request = form.endpoint.map(|endpoint| {
        let other = NetChannel {
            endpoint,
            channel: form.channel.saturating_sub(1),
        };
        let lambda = form.lambda.saturating_sub(1);
        match way {
            Way::Into => RouteRequest::Into {
                source: other,
                input: lambda,
            },
            Way::From => RouteRequest::From {
                output: lambda,
                sink: other,
            },
        }
    });
    let count = NonZeroU16::new(form.count);
    let ready = fits && !state.busy;
    if action(ui, "Route", ready && request.is_some(), false).clicked()
        && let (Some(request), Some(count)) = (request, count)
    {
        requests.push((RouteOp::Add, request, count));
    }
    if form.endpoint.is_some() && !fits {
        text(
            ui,
            "The range passes the last channel.",
            Role::Body,
            Token::Warn,
        );
    }
}
