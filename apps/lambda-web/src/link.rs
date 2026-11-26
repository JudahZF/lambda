//! The engine link in a browser: a WebSocket to `wss://ADDRESS/pair` or
//! `/control`. It pairs, inserts the saved token in the hello, and opens
//! again after a link loss, as `lambda-client`'s `Connection` does. On
//! `/control` it pings the engine and takes the link as lost when nothing
//! comes for [`SILENCE_LIMIT_MS`] ([`Heartbeat`]): a browser closes a dead
//! socket only after minutes.
//!
//! The socket's handlers run from the browser's event loop. They only
//! change the shared state; [`EngineLink::poll`], on the UI frame, drops a
//! closed socket and opens the next one, so no handler frees itself.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use lambda_model::cbor;
use lambda_protocol::{ClientMessage, EngineMessage};
use lambda_ui::{ConnectError, EngineLink, LinkClosed, LinkState, PairingCode};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{BinaryType, MessageEvent, WebSocket};

use crate::heartbeat::{Beat, Heartbeat, SILENCE_LIMIT_MS};
use crate::pairing::{self, Reply};
use crate::store;

/// The first wait before the link opens again; it doubles to the maximum.
const RECONNECT_FIRST_MS: f64 = 500.0;
const RECONNECT_MAX_MS: f64 = 5_000.0;
/// The most engine messages that wait for the UI.
const INBOX: usize = 4096;
/// The client name that the engine shows in its pairing prompt.
const CLIENT_NAME: &str = "Lambda web";

enum Phase {
    /// On `/pair`, with the code to send when the engine is ready.
    Pair(Option<PairingCode>),
    /// On `/control`, with the saved token.
    Control,
}

/// An open WebSocket and its handlers. Dropping it detaches the handlers
/// and closes the socket; only [`EngineLink::poll`] and `Drop` do that.
struct Socket {
    ws: WebSocket,
    _open: Closure<dyn FnMut()>,
    _message: Closure<dyn FnMut(MessageEvent)>,
    _close: Closure<dyn FnMut()>,
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.ws.set_onopen(None);
        self.ws.set_onmessage(None);
        self.ws.set_onclose(None);
        let _ = self.ws.close();
    }
}

struct Shared {
    address: String,
    phase: Phase,
    state: LinkState,
    failure: Option<ConnectError>,
    inbox: VecDeque<EngineMessage>,
    /// The link was connected once, so a loss opens it again.
    connected: bool,
    /// The socket closed; `poll` drops it.
    closed: bool,
    retry_at: Option<f64>,
    backoff: f64,
    socket: Option<Socket>,
    /// The link check, while the link is connected on `/control`.
    heartbeat: Option<Heartbeat>,
    ctx: egui::Context,
}

impl Shared {
    /// Ends the link with `error`; it does not open again.
    fn fail(&mut self, error: ConnectError) {
        self.failure = Some(error);
        self.state = LinkState::Disconnected;
        self.retry_at = None;
        if let Some(socket) = &self.socket {
            let _ = socket.ws.close();
        }
    }

    fn send(&self, bytes: &[u8]) -> Result<(), LinkClosed> {
        let socket = self.socket.as_ref().ok_or(LinkClosed)?;
        socket.ws.send_with_u8_array(bytes).map_err(|_| LinkClosed)
    }

    /// The link closed or went silent: it opens again after the backoff.
    /// Before it ever connected, it fails.
    fn lost(&mut self) {
        self.closed = true;
        self.heartbeat = None;
        if self.failure.is_some() {
            self.state = LinkState::Disconnected;
        } else if self.connected {
            self.state = LinkState::Connecting;
            self.retry_at = Some(js_sys::Date::now() + self.backoff);
            // The UI frame opens the link again; make sure one comes.
            self.ctx
                .request_repaint_after(std::time::Duration::from_secs_f64(self.backoff / 1000.0));
            self.backoff = (self.backoff * 2.0).min(RECONNECT_MAX_MS);
        } else {
            // The browser gives no reason: no engine, or a certificate that
            // the browser does not trust.
            self.fail(ConnectError::Unreachable);
        }
        self.ctx.request_repaint();
    }
}

/// A link to the engine at `address` (`host:port`).
pub struct WebLink(Rc<RefCell<Shared>>);

impl WebLink {
    /// Opens the link: on `/pair` with `code`, or without a saved token;
    /// else on `/control`.
    pub fn open(ctx: &egui::Context, address: &str, code: Option<PairingCode>) -> Self {
        let phase = if code.is_some() || store::load(address).is_none() {
            Phase::Pair(code)
        } else {
            Phase::Control
        };
        let shared = Rc::new(RefCell::new(Shared {
            address: address.to_owned(),
            phase,
            state: LinkState::Connecting,
            failure: None,
            inbox: VecDeque::new(),
            connected: false,
            closed: false,
            retry_at: None,
            backoff: RECONNECT_FIRST_MS,
            socket: None,
            heartbeat: None,
            ctx: ctx.clone(),
        }));
        connect(&shared);
        Self(shared)
    }
}

/// Opens a socket for the current phase.
fn connect(shared: &Rc<RefCell<Shared>>) {
    let mut this = shared.borrow_mut();
    let path = match this.phase {
        Phase::Pair(_) => "pair",
        Phase::Control => "control",
    };
    let Ok(ws) = WebSocket::new(&format!("wss://{}/{path}", this.address)) else {
        this.fail(ConnectError::InvalidAddress);
        return;
    };
    ws.set_binary_type(BinaryType::Arraybuffer);
    let open = {
        let shared = Rc::clone(shared);
        Closure::<dyn FnMut()>::new(move || opened(&mut shared.borrow_mut()))
    };
    let message = {
        let shared = Rc::clone(shared);
        Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
            received(&mut shared.borrow_mut(), &event);
        })
    };
    let close = {
        let shared = Rc::clone(shared);
        Closure::<dyn FnMut()>::new(move || shared.borrow_mut().lost())
    };
    ws.set_onopen(Some(open.as_ref().unchecked_ref()));
    ws.set_onmessage(Some(message.as_ref().unchecked_ref()));
    ws.set_onclose(Some(close.as_ref().unchecked_ref()));
    this.state = LinkState::Connecting;
    this.closed = false;
    this.socket = Some(Socket {
        ws,
        _open: open,
        _message: message,
        _close: close,
    });
}

fn opened(this: &mut Shared) {
    match this.phase {
        Phase::Pair(_) => {
            if this.send(&pairing::request(CLIENT_NAME)).is_err() {
                this.fail(ConnectError::Closed);
            }
        }
        Phase::Control => {
            this.state = LinkState::Connected;
            this.connected = true;
            this.backoff = RECONNECT_FIRST_MS;
            this.heartbeat = Some(Heartbeat::new(js_sys::Date::now()));
        }
    }
    this.ctx.request_repaint();
}

fn received(this: &mut Shared, event: &MessageEvent) {
    let Ok(buffer) = event.data().dyn_into::<js_sys::ArrayBuffer>() else {
        this.fail(ConnectError::Protocol);
        return;
    };
    let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
    match this.phase {
        Phase::Pair(code) => match pairing::reply(&bytes) {
            Ok(Reply::Ready) => match code {
                Some(code) => {
                    if this.send(&pairing::code(code)).is_err() {
                        this.fail(ConnectError::Closed);
                    }
                }
                // The engine now shows a code; the operator enters it.
                None => this.fail(ConnectError::PairingRequired),
            },
            Ok(Reply::Paired(token)) => {
                if store::save(&this.address, &token).is_err() {
                    this.fail(ConnectError::Storage);
                } else {
                    // The UI's hello goes on this socket.
                    this.phase = Phase::Control;
                    this.state = LinkState::Connected;
                    this.connected = true;
                    this.heartbeat = Some(Heartbeat::new(js_sys::Date::now()));
                }
            }
            Ok(Reply::Failed(error)) | Err(error) => this.fail(error),
        },
        Phase::Control => match cbor::decode::<EngineMessage>(&bytes) {
            Ok(message) if this.inbox.len() < INBOX => {
                if let Some(heartbeat) = &mut this.heartbeat {
                    heartbeat.heard(js_sys::Date::now());
                }
                // A pong only shows that the link lives.
                if !matches!(message, EngineMessage::Pong) {
                    this.inbox.push_back(message);
                }
            }
            Ok(_) => this.fail(ConnectError::Closed),
            Err(_) => this.fail(ConnectError::Protocol),
        },
    }
    this.ctx.request_repaint();
}

impl EngineLink for WebLink {
    fn send(&mut self, mut message: ClientMessage) -> Result<(), LinkClosed> {
        let this = self.0.borrow();
        if this.state != LinkState::Connected {
            return Err(LinkClosed);
        }
        if let ClientMessage::Hello(hello) = &mut message {
            hello.token = store::load(&this.address);
        }
        this.send(&cbor::encode(&message))
    }

    fn poll(&mut self) -> Option<EngineMessage> {
        let reopen = {
            let mut this = self.0.borrow_mut();
            let now = js_sys::Date::now();
            match this.heartbeat.as_mut().map(|heartbeat| heartbeat.beat(now)) {
                Some(Beat::Ping) => {
                    if this.send(&cbor::encode(&ClientMessage::Ping)).is_err() {
                        this.lost();
                    }
                }
                Some(Beat::Lost) => this.lost(),
                Some(Beat::Wait) | None => {}
            }
            if this.heartbeat.is_some() {
                // The check runs on the UI frame: one must come before the
                // limit, also while the UI is idle.
                this.ctx
                    .request_repaint_after(std::time::Duration::from_secs_f64(
                        SILENCE_LIMIT_MS / 4_000.0,
                    ));
            }
            if this.closed {
                this.socket = None;
                this.closed = false;
            }
            let due = this.retry_at.is_some_and(|at| js_sys::Date::now() >= at);
            if due {
                this.retry_at = None;
            }
            due
        };
        if reopen {
            connect(&self.0);
        }
        self.0.borrow_mut().inbox.pop_front()
    }

    fn state(&self) -> LinkState {
        self.0.borrow().state
    }

    fn failure(&self) -> Option<ConnectError> {
        self.0.borrow().failure
    }
}

impl Drop for WebLink {
    fn drop(&mut self) {
        // Breaks the cycle from the handlers to the shared state.
        self.0.borrow_mut().socket = None;
    }
}

/// The link of a page that is not connected yet.
pub struct NoEngine;

impl EngineLink for NoEngine {
    fn send(&mut self, _: ClientMessage) -> Result<(), LinkClosed> {
        Err(LinkClosed)
    }

    fn poll(&mut self) -> Option<EngineMessage> {
        None
    }

    fn state(&self) -> LinkState {
        LinkState::Disconnected
    }
}
