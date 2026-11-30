//! "Remote clients" on the Setup screen: the engine's paired clients, a
//! pairing code for a new one.
//!
//! The section opens on "Show remote clients": only then does it read the
//! list (`ClientsRequest::List`), and again every 10 s while it is open.
//! The list shows each paired client with its name, its access and when it
//! was last seen, and under it its own access picker (Full, View, or the
//! mix of some buses) with Apply (`SetAccess`; the client connects again
//! with it) and Revoke (a second click). Under the list, "A new client"
//! picks an access and makes a code for it ("New code", `Pair`): the code
//! shows there, and the new client enters it on its Connect screen. Only
//! full access sees the section's list; the engine checks every request.

use egui::Ui;
use lambda_model::Show;
use lambda_protocol::{Access, ClientsRequest, HostRequest, PairedClient, PairedId, Request};

use super::host::{Group, outcome, send_request};
use crate::app::{Command, Cx};
use crate::screens::access::{pick_access, refused, words};
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{action, action_width, cell, note, text, two_step};
use crate::theme::{Role, Token, space};

/// How often the open list is read again, in ms.
const RELIST: u64 = 10_000;

/// The state of "Remote clients".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteView {
    /// True while the list shows.
    open: bool,
    /// The UI time of the last list request, in ms.
    asked: Option<u64>,
    /// The access to give a new client.
    pick: Access,
    /// The access picked for each listed client, while it differs from
    /// the one that the engine has.
    drafts: std::collections::BTreeMap<PairedId, Access>,
    /// The client whose Revoke waits for its second click. Esc ends it.
    pub(crate) revoke: Option<PairedId>,
    /// The UI time when the latest code was asked for, in ms.
    offered: Option<u64>,
    /// The client whose access picker is open ("Change…").
    editing: Option<PairedId>,
    /// True while the access picker for a new client is open.
    picking: bool,
}

impl Default for RemoteView {
    fn default() -> Self {
        Self {
            open: false,
            asked: None,
            pick: Access::View,
            drafts: std::collections::BTreeMap::new(),
            revoke: None,
            offered: None,
            editing: None,
            picking: false,
        }
    }
}

/// The UI time `now` in whole milliseconds, for a view that compares.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "UI seconds since start, never negative"
)]
const fn ms(now: f64) -> u64 {
    (now * 1000.0) as u64
}

/// The request that lists the paired clients.
const LIST: Request = Request::Host(HostRequest::Clients(ClientsRequest::List));

/// True while the paired clients show: the operator opened them, and the
/// access lets this client see them.
pub(super) fn shows_clients(cx: &Cx<'_>) -> bool {
    cx.view.setup.remote.open && refused(cx.mirror.access(), &LIST, "").is_none()
}

/// The paired clients: closed, Show remote clients; open, each client with
/// its own access picker and Apply. Only full access sees them.
pub(super) fn list(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let list = LIST;
    let denied = refused(cx.mirror.access(), &list, "see the paired clients");
    let view = &mut cx.view.setup.remote;
    let label = if view.open {
        "Hide remote clients"
    } else {
        "Show remote clients"
    };
    if action(ui, label, denied.is_none(), false)
        .hint("The clients paired with this engine and what each may change")
        .why(denied.as_deref().unwrap_or_default())
        .clicked()
    {
        view.open = !view.open;
        view.asked = None;
    }
    if view.open && denied.is_none() {
        clients(ui, cx, show, list);
    }
}

/// The open list: each client.
fn clients(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, list: Request) {
    let view = &mut cx.view.setup.remote;
    let now = ms(cx.now);
    if cx.mirror.is_live() && view.asked.is_none_or(|at| now.saturating_sub(at) > RELIST) {
        view.asked = Some(now);
        cx.commands.push(Command::Request(list));
    }
    match cx.mirror.paired() {
        None => text(ui, "Reading the list.", Role::Body, Token::Dim),
        Some([]) => text(ui, "No client is paired.", Role::Body, Token::Dim),
        Some(clients) => {
            for client in clients {
                row(ui, cx, show, client);
            }
        }
    }
    outcome(ui, cx, Group::Remote);
}

/// A code for a new client: the access to give, Change…, and New code.
pub(super) fn new_client(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let view = &mut cx.view.setup.remote;
    // One line with the access to give; Change… opens the picker.
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        let words = format!("Access: {}", words(&view.pick, Some(show)));
        // A cell, centred on the row as Change… is.
        let room = ui.available_width() - action_width(ui, "Change…") - space::S8;
        cell(ui, &words, room, Role::Body, Token::Dim);
        if action(ui, "Change…", cx.online, view.picking).clicked() {
            view.picking = !view.picking;
        }
    });
    if view.picking
        && let Some(access) = pick_access(ui, &view.pick, Some(show), cx.online)
    {
        view.pick = access;
    }
    offer(ui, cx, show);
}

/// When `client` was last seen, in words.
fn seen(client: &PairedClient) -> String {
    match (client.sessions, client.seen) {
        (1, _) => "connected".into(),
        (0, None) => "not seen since the engine started".into(),
        (0, Some(seconds)) if seconds < 120 => format!("seen {seconds} s ago"),
        (0, Some(seconds)) => format!("seen {} min ago", seconds / 60),
        (sessions, _) => format!("connected ({sessions} sessions)"),
    }
}

/// One paired client: its name, access and when it was seen, then its
/// own access picker, Apply (when the pick differs) and Revoke.
fn row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, client: &PairedClient) {
    ui.add_space(space::S8);
    let name = if client.name.is_empty() {
        "No name (paired before access)"
    } else {
        &client.name
    };
    text(ui, name, Role::Strong, Token::Text);
    let detail = format!("{}; {}", words(&client.access, Some(show)), seen(client));
    text(ui, &detail, Role::Body, Token::Dim);
    let view = &mut cx.view.setup.remote;
    let pick = (view.drafts.get(&client.id))
        .unwrap_or(&client.access)
        .clone();
    // The access picker opens on Change…, one client at a time.
    let editing = view.editing == Some(client.id);
    if editing {
        ui.push_id(("paired", client.id.0), |ui| {
            if let Some(access) = pick_access(ui, &pick, Some(show), cx.online) {
                view.drafts.insert(client.id, access);
            }
        });
    }
    let mut request = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if action(ui, "Change…", cx.online, editing)
            .hint("Pick another access for this client")
            .clicked()
        {
            view.editing = (!editing).then_some(client.id);
        }
        let changed = pick != client.access;
        if editing
            && action(ui, "Apply", cx.online && changed, false)
                .hint("Its sessions close; it connects again with the new access")
                .why("Pick another access first")
                .clicked()
        {
            request = Some(ClientsRequest::SetAccess {
                client: client.id,
                access: pick.clone(),
            });
        }
        if two_step(
            ui,
            &mut view.revoke,
            client.id,
            "Revoke",
            "Confirm revoke",
            cx.online,
        ) {
            request = Some(ClientsRequest::Revoke(client.id));
        }
    });
    if let Some(request) = request {
        cx.view.setup.remote.drafts.remove(&client.id);
        send_request(cx, Group::Remote, HostRequest::Clients(request));
    }
}

/// New code, and the latest code with its time left and its access.
fn offer(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    ui.add_space(space::S8);
    let view = &mut cx.view.setup.remote;
    let access = view.pick.clone();
    if action(ui, "New code", cx.online, false)
        .hint("A pairing code for a new client with the access picked")
        .clicked()
    {
        view.offered = Some(ms(cx.now));
        send_request(
            cx,
            Group::Remote,
            HostRequest::Clients(ClientsRequest::Pair(access)),
        );
    }
    let (Some(offer), Some(at)) = (cx.mirror.pairing_offer(), cx.view.setup.remote.offered) else {
        return;
    };
    let gone = u32::try_from(ms(cx.now).saturating_sub(at) / 1000).unwrap_or(u32::MAX);
    let left = offer.seconds.saturating_sub(gone);
    if left == 0 {
        text(ui, "The code expired.", Role::Body, Token::Dim);
        return;
    }
    text(ui, "Pairing code", Role::Label, Token::Dim);
    text(ui, &offer.code, Role::Display, Token::Text);
    let detail = format!(
        "For {}; valid for {} min {} s. Enter it on the new client's Connect screen.",
        words(&offer.access, Some(show)),
        left / 60,
        left % 60
    );
    note(ui, &detail, Token::Dim);
}
