//! Connect: the engine that this UI talks to and this client's access in
//! it, the surface lock, engines on the network, saved engines, an address
//! and a pairing code.
//!
//! A new link replaces the session. It opens in the background; the screen
//! shows its state and, if it fails, the reason in plain words. It shows
//! only when the app gives a [`Connector`].

use egui::Ui;

use crate::app::{Armed, Cx};
use crate::connect::{ConnectError, Connector, PairingCode};
use crate::link::{EngineLink, LinkState};
use crate::theme::widgets::{action, list_row, note, section, text, text_field, two_step};
use crate::theme::{Role, Token, space};

/// The width of each column.
const COLUMN: f32 = 340.0;

/// The state of the Connect screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConnectView {
    /// The address draft.
    pub address: String,
    /// The pairing code draft.
    pub code: String,
    /// The address of the engine that the session talks to; `None` for
    /// this machine.
    pub current: Option<String>,
}

/// The engine that the operator asks to connect to.
enum Target {
    /// The engine in this process.
    Local,
    /// The engine at an address, with a pairing code if one is given.
    Remote(String, Option<PairingCode>),
}

/// Draws the Connect screen. Returns a new link when the operator opens
/// one.
pub fn show(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    connector: &mut dyn Connector,
    link: LinkState,
    failure: Option<ConnectError>,
) -> Option<Box<dyn EngineLink>> {
    let found = connector.found();
    let saved = connector.saved();
    let has_local = connector.has_local();
    let mut target: Option<Target> = None;
    let mut forget = None;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.add_space(space::S16);
                // Three columns side by side; in a window narrower than
                // them, one under the other, so "Connect to an engine" is in
                // view, not off to the right.
                let narrow = ui.available_width() < 3.0 * COLUMN + 2.0 * space::S24;
                let width = COLUMN.min(ui.available_width() - space::S16);
                let (layout, gap) = if narrow {
                    (
                        egui::Layout::top_down(egui::Align::Min),
                        egui::vec2(0.0, space::S16),
                    )
                } else {
                    (
                        egui::Layout::left_to_right(egui::Align::Min),
                        egui::vec2(space::S24, 0.0),
                    )
                };
                let normal = ui.spacing().item_spacing;
                ui.with_layout(layout, |ui| {
                    ui.spacing_mut().item_spacing = gap;
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = normal;
                        current(ui, cx, link, failure, has_local, &mut target);
                        crate::screens::access::lock_section(ui, &mut cx.view.surface);
                    });
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = normal;
                        address(ui, cx, &mut target);
                    });
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = normal;
                        section(ui, "On the network");
                        if found.is_empty() {
                            text(ui, "No engines found yet.", Role::Body, Token::Dim);
                        }
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for engine in &found {
                            let picked = cx.view.connect.address == engine.address;
                            if list_row(ui, &engine.name, &engine.address, picked, true).clicked() {
                                cx.view.connect.address.clone_from(&engine.address);
                            }
                        }
                        ui.spacing_mut().item_spacing.y = space::S4;
                        section(ui, "Saved engines");
                        if saved.is_empty() {
                            text(ui, "No engines paired yet.", Role::Body, Token::Dim);
                        }
                        for engine in &saved {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = space::S4;
                                ui.vertical(|ui| {
                                    ui.set_width(width - 136.0);
                                    text(ui, &engine.name, Role::Title, Token::Text);
                                    text(ui, &engine.address, Role::Body, Token::Dim);
                                });
                                if action(ui, "Connect", true, false).clicked() {
                                    target = Some(Target::Remote(engine.address.clone(), None));
                                }
                                if two_step(
                                    ui,
                                    &mut cx.view.armed,
                                    Armed::ForgetEngine(engine.address.clone()),
                                    "Forget",
                                    "Confirm forget",
                                    true,
                                ) {
                                    forget = Some(engine.address.clone());
                                }
                            });
                            ui.add_space(space::S8);
                        }
                    });
                });
            });
        });
    if let Some(address) = forget {
        connector.forget(&address);
    }
    let link = match target? {
        Target::Remote(address, code) => {
            let link = connector.connect(&address, code);
            cx.view.connect.current = Some(address);
            link
        }
        Target::Local => {
            cx.view.connect.current = None;
            connector.local()
        }
    };
    cx.view.connect.code.clear();
    Some(link)
}

/// The engine that the session talks to, its state, and why it failed.
fn current(
    ui: &mut Ui,
    cx: &Cx<'_>,
    link: LinkState,
    failure: Option<ConnectError>,
    has_local: bool,
    target: &mut Option<Target>,
) {
    section(ui, "Engine");
    let name = cx.view.connect.current.as_deref().unwrap_or("This machine");
    text(ui, name, Role::Title, Token::Text);
    let (state, token) = match link {
        LinkState::Connected if cx.mirror.hello().is_some() => ("Connected", Token::Text),
        LinkState::Connected | LinkState::Connecting => ("Connecting", Token::Warn),
        LinkState::Disconnected => ("Not connected", Token::Warn),
    };
    text(ui, state, Role::Body, token);
    let access = crate::screens::access::words(cx.mirror.access(), cx.mirror.show());
    text(ui, format!("Access: {access}"), Role::Body, Token::Dim);
    if let Some(failure) = failure {
        ui.add_space(space::S4);
        note(ui, failure.text(), Token::Fault);
    }
    ui.add_space(space::S8);
    if has_local
        && cx.view.connect.current.is_some()
        && action(ui, "Use this machine", true, false).clicked()
    {
        *target = Some(Target::Local);
    }
}

/// The address and pairing-code fields, and Connect.
fn address(ui: &mut Ui, cx: &mut Cx<'_>, target: &mut Option<Target>) {
    section(ui, "Connect to an engine");
    text(ui, "Address", Role::Label, Token::Dim);
    text_field(
        ui,
        &mut cx.view.connect.address,
        "host or host:port",
        COLUMN,
    );
    ui.add_space(space::S8);
    text(ui, "Pairing code", Role::Label, Token::Dim);
    text_field(ui, &mut cx.view.connect.code, "six digits", 120.0);
    let code = cx.view.connect.code.trim();
    let parsed: Option<Result<PairingCode, _>> = (!code.is_empty()).then(|| code.parse());
    let address = cx.view.connect.address.trim().to_owned();
    ui.add_space(space::S8);
    let ready = !address.is_empty() && !matches!(parsed, Some(Err(_)));
    if action(ui, "Connect", ready, false).clicked() {
        *target = Some(Target::Remote(address, parsed.and_then(Result::ok)));
    }
    ui.add_space(space::S8);
    let hint = if matches!(parsed, Some(Err(_))) {
        ("A pairing code is six digits.", Token::Warn)
    } else {
        (
            "The first time, connect without a code. The engine then shows a six-digit code: in its window, or in the terminal that runs lambda-engine serve. Enter the code here and connect again. That code lets this client only view; the engine's operator can give it more, or make a code for a mix in Setup, Clients.",
            Token::Dim,
        )
    };
    note(ui, hint.0, hint.1);
}
