//! Connect: the engine that this UI talks to and this client's access in
//! it, an address and a pairing code; then engines on the network and
//! saved engines. Two columns of cards, as on Setup. The surface lock is
//! in the top bar's Screen panel.
//!
//! A new link replaces the session. It opens in the background; the screen
//! shows its state and, if it fails, the reason in plain words. It shows
//! only when the app gives a [`Connector`].

use egui::{Id, Pos2, Sense, Ui, Vec2};

use crate::app::{Armed, Cx};
use crate::connect::{ConnectError, Connector, FoundEngine, PairingCode, SavedEngine};
use crate::link::{EngineLink, LinkState};
use crate::theme::pad;
use crate::theme::widgets::{
    action, action_width, card_columns, galley, list_row, note, text, text_field, titled_card,
    two_step,
};
use crate::theme::{LINE, ROW, Role, Token, space};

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
            ui.add_space(space::S12);
            ui.horizontal_top(|ui| {
                ui.add_space(space::S12);
                ui.vertical(|ui| {
                    card_columns(ui, 2, |ui, column, width| {
                        if column == 0 {
                            titled_card(ui, width, "Engine", |ui| {
                                current(ui, cx, link, failure, has_local, &mut target);
                            });
                            titled_card(ui, width, "Connect to an engine", |ui| {
                                address(ui, cx, &mut target);
                            });
                        } else {
                            titled_card(ui, width, "On the network", |ui| {
                                found_list(ui, cx, &found);
                            });
                            titled_card(ui, width, "Saved engines", |ui| {
                                saved_list(ui, cx, &saved, &mut target, &mut forget);
                            });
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

/// The engines that the connector found on the network: a tap puts the
/// address in the field.
fn found_list(ui: &mut Ui, cx: &mut Cx<'_>, found: &[FoundEngine]) {
    if found.is_empty() {
        text(ui, "No engines found yet.", Role::Body, Token::Dim);
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    for engine in found {
        let picked = cx.view.connect.address == engine.address;
        if list_row(ui, &engine.name, &engine.address, picked, true).clicked() {
            cx.view.connect.address.clone_from(&engine.address);
        }
    }
}

/// The saved engines, each with Connect and Forget (two steps).
fn saved_list(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    saved: &[SavedEngine],
    target: &mut Option<Target>,
    forget: &mut Option<String>,
) {
    if saved.is_empty() {
        text(ui, "No engines paired yet.", Role::Body, Token::Dim);
    }
    for engine in saved {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            // The words take what Connect and Forget leave, so the
            // buttons stay in the card.
            let room = ui.available_width()
                - action_width(ui, "Connect")
                - action_width(ui, "Confirm forget")
                - space::S8 * 2.0;
            ui.vertical(|ui| {
                ui.set_width(room);
                ui.spacing_mut().item_spacing.y = 0.0;
                cell_line(ui, &engine.name, room, Role::Strong, Token::Text);
                cell_line(ui, &engine.address, room, Role::Body, Token::Dim);
            });
            if action(ui, "Connect", true, false).clicked() {
                *target = Some(Target::Remote(engine.address.clone(), None));
            }
            if two_step(
                ui,
                &mut cx.view.armed,
                Armed::ForgetEngine(engine.address.clone()),
                "Forget",
                "Confirm forget",
                true,
            ) {
                *forget = Some(engine.address.clone());
            }
        });
    }
}

/// One line of `words` in `width`, cut with an ellipsis.
fn cell_line(ui: &mut Ui, words: &str, width: f32, role: Role, token: Token) {
    let galley = galley(ui, words, role, token, width);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, LINE), Sense::hover());
    ui.painter().galley(
        Pos2::new(rect.left(), rect.center().y - galley.size().y / 2.0),
        galley,
        token.color(),
    );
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

/// The pairing code, `width` wide: a tap opens the number pad, which takes
/// six digits.
fn code_field(ui: &mut Ui, code: &mut String, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ROW), Sense::hover());
    let id = Id::new("pairing-code");
    let shown = if code.is_empty() {
        ("six digits", Token::Faint)
    } else {
        (code.as_str(), Token::Text)
    };
    pad::field(ui, rect, id, (shown.0, shown.1, true), true);
    let pad = pad::Pad {
        title: "Pairing code",
        limits: "6 digits",
        current: shown.0,
        keys: pad::Keys::default(),
        default: false,
    };
    let read = |text: &str| {
        text.parse::<PairingCode>()
            .map(|_| text.trim().to_owned())
            .map_err(|_| "A pairing code is six digits.".to_owned())
    };
    if let Some(pad::Entered::Value(typed)) = pad::show(ui.ctx(), id, &pad, read) {
        *code = typed;
    }
}

/// The address and pairing-code fields, and Connect.
fn address(ui: &mut Ui, cx: &mut Cx<'_>, target: &mut Option<Target>) {
    text(ui, "Address", Role::Label, Token::Dim);
    let room = ui.available_width();
    text_field(ui, &mut cx.view.connect.address, "host or host:port", room);
    text(ui, "Pairing code", Role::Label, Token::Dim);
    code_field(ui, &mut cx.view.connect.code, room);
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
