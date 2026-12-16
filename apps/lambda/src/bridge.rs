//! The binary IPC bridge between the web UI and one engine link.
//!
//! The UI sends CBOR `ClientMessage`s and receives CBOR `EngineMessage`s in
//! order, over Tauri IPC. A pump thread moves messages from the link into a
//! bounded event queue; the UI takes them with a long poll. Each batch on
//! the IPC is a list of records:
//!
//! - UI to engine (`send`): `[u32 BE length][CBOR ClientMessage]`, repeated.
//! - Engine to UI (`poll`): `[u8 kind][u32 BE length][payload]`, repeated,
//!   with the kinds [`FRAME`], [`OPEN`] and [`CLOSED`].
//!
//! Every open of the link (also a reopen after link loss) is a new
//! generation. A send names the generation that the UI saw open, and the
//! bridge refuses a send for an older one, so a message never reaches a
//! newer link before that link's hello.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use lambda_model::cbor;
use lambda_protocol::{ClientMessage, MAX_MESSAGE_BYTES};

use crate::link::{ConnectError, EngineLink, LinkState};

/// A poll record with one CBOR `EngineMessage`.
pub const FRAME: u8 = 0;
/// A poll record for a new open: the generation, `u32` big-endian. The UI
/// sends its hello next.
pub const OPEN: u8 = 1;
/// A poll record for a close: one byte (1 when the link opens again by
/// itself, else 0), then the reason in UTF-8.
pub const CLOSED: u8 = 2;

/// Frames that wait for the UI. When the UI falls behind, the pump stops
/// taking messages, so the link's own bounded queue applies back pressure.
const QUEUE_FRAMES: usize = 256;
/// Bytes of frames that wait for the UI.
const QUEUE_BYTES: usize = 8 * MAX_MESSAGE_BYTES;
/// The bytes of one poll answer. It holds at least one record.
const BATCH_BYTES: usize = 2 * MAX_MESSAGE_BYTES;
/// The pump's wait when nothing moved.
const PUMP_IDLE: Duration = Duration::from_millis(2);

/// A refused IPC call. The text goes to the UI.
pub type BridgeError = String;

enum Event {
    Frame(Vec<u8>),
    Open(u32),
    Closed {
        retrying: bool,
        message: &'static str,
    },
}

/// Where the link is, as the UI saw it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Not open yet, or open again soon.
    Down,
    Open,
    /// A send of this generation failed: the stream lost a message, so the
    /// bridge refuses the rest of the generation.
    Broken,
    /// The link failed for good, and the pump ended.
    Ended,
}

struct Shared {
    link: Box<dyn EngineLink>,
    events: VecDeque<Event>,
    /// Frames and bytes of frames in `events`.
    frames: usize,
    bytes: usize,
    /// The generation of the last [`Event::Open`], 0 before the first.
    generation: u32,
    /// `link.opens()` at that open.
    opens: u32,
    phase: Phase,
    stopped: bool,
    polling: bool,
}

/// One engine link and its bounded event queue.
pub struct Bridge {
    shared: Mutex<Shared>,
    ready: Condvar,
}

impl Bridge {
    /// Starts the pump thread for `link`.
    ///
    /// # Errors
    /// The thread cannot start.
    pub fn start(link: Box<dyn EngineLink>) -> Result<Arc<Self>, BridgeError> {
        let bridge = Arc::new(Self {
            shared: Mutex::new(Shared {
                link,
                events: VecDeque::new(),
                frames: 0,
                bytes: 0,
                generation: 0,
                opens: 0,
                phase: Phase::Down,
                stopped: false,
                polling: false,
            }),
            ready: Condvar::new(),
        });
        let pump = Arc::clone(&bridge);
        thread::Builder::new()
            .name("lambda-ui-link".into())
            .spawn(move || pump.pump())
            .map_err(|error| format!("Cannot start the engine link: {error}"))?;
        Ok(bridge)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Shared>, BridgeError> {
        self.shared
            .lock()
            .map_err(|_| "The engine link failed.".to_owned())
    }

    fn pump(&self) {
        loop {
            let Ok(mut shared) = self.shared.lock() else {
                return;
            };
            if shared.stopped || shared.phase == Phase::Ended {
                return;
            }
            let moved = shared.step();
            if moved {
                self.ready.notify_all();
            }
            drop(shared);
            if !moved {
                thread::park_timeout(PUMP_IDLE);
            }
        }
    }

    /// Queues `batch` on the link, in order, if `generation` is the open
    /// generation. Returns how many messages the link took; it stops at the
    /// first that it refuses.
    ///
    /// # Errors
    /// The batch is not a list of length-prefixed `ClientMessage`s.
    pub fn send(&self, generation: u32, batch: &[u8]) -> Result<usize, BridgeError> {
        let mut shared = self.lock()?;
        let mut sent = 0;
        let mut rest = batch;
        while !rest.is_empty() {
            let (bytes, tail) = split_record(rest)?;
            rest = tail;
            let message: ClientMessage =
                cbor::decode(bytes).map_err(|error| format!("Invalid client message: {error}"))?;
            if !shared.accepts(generation) {
                break;
            }
            if shared.link.send(message).is_err() {
                shared.phase = Phase::Broken;
                break;
            }
            sent += 1;
        }
        Ok(sent)
    }

    /// Waits up to `wait` for events, then takes them in order. An empty
    /// answer means that nothing happened.
    ///
    /// # Errors
    /// The bridge is closed or ended and its last event is taken, or
    /// another poll waits.
    pub fn poll(&self, wait: Duration) -> Result<Vec<u8>, BridgeError> {
        let deadline = Instant::now() + wait;
        let mut shared = self.lock()?;
        if shared.polling {
            return Err("Another poll waits on this engine link.".into());
        }
        shared.polling = true;
        while shared.events.is_empty() && !shared.stopped && shared.phase != Phase::Ended {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            shared = self
                .ready
                .wait_timeout(shared, deadline - now)
                .map_err(|_| "The engine link failed.".to_owned())?
                .0;
        }
        shared.polling = false;
        if shared.stopped || (shared.phase == Phase::Ended && shared.events.is_empty()) {
            return Err("The engine link is closed.".into());
        }
        let mut batch = Vec::new();
        while let Some(event) = shared.events.front() {
            let size = match event {
                Event::Frame(bytes) => bytes.len(),
                Event::Open(_) | Event::Closed { .. } => 0,
            };
            if !batch.is_empty() && batch.len() + size > BATCH_BYTES {
                break;
            }
            let Some(event) = shared.events.pop_front() else {
                break;
            };
            match event {
                Event::Frame(bytes) => {
                    shared.frames -= 1;
                    shared.bytes -= bytes.len();
                    push_record(&mut batch, FRAME, &bytes);
                }
                Event::Open(generation) => push_record(&mut batch, OPEN, &generation.to_be_bytes()),
                Event::Closed { retrying, message } => {
                    let mut payload = vec![u8::from(retrying)];
                    payload.extend_from_slice(message.as_bytes());
                    push_record(&mut batch, CLOSED, &payload);
                }
            }
        }
        Ok(batch)
    }

    /// Stops the pump and drops the link. A waiting poll ends.
    pub fn close(&self) {
        if let Ok(mut shared) = self.shared.lock() {
            shared.stopped = true;
        }
        self.ready.notify_all();
    }
}

impl Shared {
    fn accepts(&self, generation: u32) -> bool {
        generation != 0
            && generation == self.generation
            && self.phase == Phase::Open
            && self.link.state() == LinkState::Connected
            && self.link.opens() == self.opens
    }

    /// Moves the link's news into `events`. Returns whether anything moved.
    fn step(&mut self) -> bool {
        match self.link.state() {
            LinkState::Connecting => {
                // A reopen waits at least 0.5 s, so the pump sees this
                // state between two links: what waits is from the old one.
                let mut moved = false;
                while self.link.poll().is_some() {
                    moved = true;
                }
                if matches!(self.phase, Phase::Open | Phase::Broken) {
                    self.phase = Phase::Down;
                    self.events.push_back(Event::Closed {
                        retrying: true,
                        message: "The link to the engine dropped. Reconnecting…",
                    });
                    moved = true;
                }
                moved
            }
            LinkState::Disconnected => {
                while self.link.poll().is_some() {}
                self.phase = Phase::Ended;
                self.events.push_back(Event::Closed {
                    retrying: false,
                    message: failure_text(self.link.failure()),
                });
                true
            }
            LinkState::Connected => {
                let mut moved = false;
                let opens = self.link.opens();
                let up = matches!(self.phase, Phase::Open | Phase::Broken);
                if !up || opens != self.opens {
                    if up {
                        // The pump missed the gap between two links.
                        self.events.push_back(Event::Closed {
                            retrying: true,
                            message: "The link to the engine dropped. Reconnecting…",
                        });
                    }
                    self.generation += 1;
                    self.opens = opens;
                    self.phase = Phase::Open;
                    self.events.push_back(Event::Open(self.generation));
                    moved = true;
                }
                while self.frames < QUEUE_FRAMES && self.bytes < QUEUE_BYTES {
                    let Some(message) = self.link.poll() else {
                        break;
                    };
                    let bytes = cbor::encode(&message);
                    self.frames += 1;
                    self.bytes += bytes.len();
                    self.events.push_back(Event::Frame(bytes));
                    moved = true;
                }
                moved
            }
        }
    }
}

fn failure_text(failure: Option<ConnectError>) -> &'static str {
    match failure {
        Some(ConnectError::InvalidAddress) => "The engine address is not valid.",
        Some(ConnectError::PairingRequired) => {
            "This engine needs a pairing code. Read the code on the engine."
        }
        Some(ConnectError::WrongCode) => "The pairing code is wrong.",
        Some(ConnectError::PairingLocked) => {
            "Pairing is locked after wrong codes. Reset pairing on the engine."
        }
        Some(ConnectError::PairingExpired) => "The pairing code expired.",
        Some(ConnectError::CertificateChanged) => {
            "The engine's certificate changed. Forget the engine and pair again."
        }
        Some(ConnectError::TimedOut) => "The engine did not answer in time.",
        Some(ConnectError::Tls) => "The secure connection to the engine failed.",
        Some(ConnectError::Protocol) => "The engine sent a message that is not valid.",
        Some(ConnectError::Storage) => "The saved engine credentials cannot be read or written.",
        Some(ConnectError::Unreachable) => "No engine answered at this address.",
        Some(ConnectError::Closed) | None => "The link to the engine closed.",
    }
}

fn split_record(bytes: &[u8]) -> Result<(&[u8], &[u8]), BridgeError> {
    let invalid = || "Invalid send batch.".to_owned();
    let (length, rest) = bytes.split_first_chunk::<4>().ok_or_else(invalid)?;
    let length = usize::try_from(u32::from_be_bytes(*length)).map_err(|_| invalid())?;
    if length > MAX_MESSAGE_BYTES || length > rest.len() {
        return Err(invalid());
    }
    Ok(rest.split_at(length))
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "a record holds at most one message of MAX_MESSAGE_BYTES"
)]
fn push_record(batch: &mut Vec<u8>, kind: u8, payload: &[u8]) {
    batch.push(kind);
    batch.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    batch.extend_from_slice(payload);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::LocalLink;
    use lambda_host::clients::{Inbound, Inbox};
    use lambda_protocol::{ClientHello, EngineMessage, PROTOCOL_VERSION, Refusal, RefusalReason};

    const WAIT: Duration = Duration::from_secs(2);

    #[derive(Debug, PartialEq)]
    enum Record {
        Frame(EngineMessage),
        Open(u32),
        Closed(bool),
    }

    fn records(mut batch: &[u8]) -> Vec<Record> {
        let mut out = Vec::new();
        while let Some((&kind, rest)) = batch.split_first() {
            let (payload, tail) = split_record(rest).unwrap();
            batch = tail;
            out.push(match kind {
                FRAME => Record::Frame(cbor::decode(payload).unwrap()),
                OPEN => Record::Open(u32::from_be_bytes(payload.try_into().unwrap())),
                CLOSED => Record::Closed(payload[0] == 1),
                _ => panic!("unknown record {kind}"),
            });
        }
        out
    }

    /// Polls until `count` records arrived.
    fn take(bridge: &Bridge, count: usize) -> Vec<Record> {
        let deadline = Instant::now() + WAIT;
        let mut out = Vec::new();
        while out.len() < count {
            assert!(Instant::now() < deadline, "only {out:?}");
            out.extend(records(&bridge.poll(Duration::from_millis(50)).unwrap()));
        }
        out
    }

    fn sends(messages: &[ClientMessage]) -> Vec<u8> {
        let mut batch = Vec::new();
        for message in messages {
            let bytes = cbor::encode(message);
            batch.extend_from_slice(&u32::try_from(bytes.len()).unwrap().to_be_bytes());
            batch.extend_from_slice(&bytes);
        }
        batch
    }

    fn hello() -> ClientMessage {
        ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: None,
        })
    }

    fn refused() -> EngineMessage {
        EngineMessage::Refused(Refusal {
            reason: RefusalReason::Unauthorized,
            version: PROTOCOL_VERSION,
        })
    }

    #[test]
    fn local_link_keeps_order_and_ends_with_the_hub() {
        let (hub, mut inbox) = Inbox::new();
        let handle = hub.attach();
        let id = handle.id();
        let bridge = Bridge::start(Box::new(LocalLink::new(handle))).unwrap();
        assert_eq!(take(&bridge, 1), [Record::Open(1)]);
        assert_eq!(bridge.send(0, &sends(&[hello()])), Ok(0), "no open seen");
        assert_eq!(
            bridge.send(1, &sends(&[hello(), ClientMessage::Ping])),
            Ok(2)
        );
        let received: Vec<_> = inbox
            .drain()
            .into_iter()
            .filter_map(|message| match message {
                Inbound::Message(_, message) => Some(message),
                Inbound::Detached(_) => None,
            })
            .collect();
        assert_eq!(received, [hello(), ClientMessage::Ping]);
        let replies = [refused(), EngineMessage::Pong, refused()];
        for reply in &replies {
            inbox.send(id, reply.clone());
        }
        let expected: Vec<_> = replies.iter().cloned().map(Record::Frame).collect();
        assert_eq!(take(&bridge, 3), expected);
        drop(inbox);
        assert_eq!(take(&bridge, 1), [Record::Closed(false)]);
        assert_eq!(bridge.send(1, &sends(&[hello()])), Ok(0));
        bridge.close();
        assert!(bridge.poll(Duration::ZERO).is_err());
    }

    /// A link whose state, opens and messages the test sets.
    #[derive(Default)]
    struct Script {
        state: Option<LinkState>,
        opens: u32,
        incoming: VecDeque<EngineMessage>,
        sent: Vec<ClientMessage>,
    }

    struct FakeLink(Arc<Mutex<Script>>);

    impl EngineLink for FakeLink {
        fn send(&mut self, message: ClientMessage) -> Result<(), crate::link::LinkClosed> {
            self.0.lock().unwrap().sent.push(message);
            Ok(())
        }
        fn poll(&mut self) -> Option<EngineMessage> {
            self.0.lock().unwrap().incoming.pop_front()
        }
        fn state(&self) -> LinkState {
            self.0
                .lock()
                .unwrap()
                .state
                .unwrap_or(LinkState::Connecting)
        }
        fn failure(&self) -> Option<ConnectError> {
            (self.state() == LinkState::Disconnected).then_some(ConnectError::CertificateChanged)
        }
        fn opens(&self) -> u32 {
            self.0.lock().unwrap().opens
        }
    }

    #[test]
    fn a_reopen_is_a_new_generation_without_stale_messages_or_sends() {
        let script = Arc::new(Mutex::new(Script::default()));
        let set = |state, opens| {
            let mut script = script.lock().unwrap();
            script.state = Some(state);
            script.opens = opens;
        };
        let bridge = Bridge::start(Box::new(FakeLink(Arc::clone(&script)))).unwrap();
        set(LinkState::Connected, 1);
        assert_eq!(take(&bridge, 1), [Record::Open(1)]);
        assert_eq!(bridge.send(1, &sends(&[hello()])), Ok(1));

        // The link drops with a message of the old link still queued.
        script.lock().unwrap().incoming.push_back(refused());
        set(LinkState::Connecting, 1);
        let dropped = take(&bridge, 1);
        assert!(
            dropped == [Record::Closed(true)]
                || dropped == [Record::Frame(refused()), Record::Closed(true)],
            "{dropped:?}"
        );
        assert_eq!(bridge.send(1, &sends(&[ClientMessage::Ping])), Ok(0));

        set(LinkState::Connected, 2);
        assert_eq!(take(&bridge, 1), [Record::Open(2)]);
        assert_eq!(
            bridge.send(1, &sends(&[ClientMessage::Ping])),
            Ok(0),
            "a send of the old generation never reaches the new link"
        );
        assert_eq!(bridge.send(2, &sends(&[hello()])), Ok(1));
        assert_eq!(script.lock().unwrap().sent, [hello(), hello()]);

        set(LinkState::Disconnected, 2);
        assert_eq!(take(&bridge, 1), [Record::Closed(false)]);
        bridge.close();
    }

    #[test]
    fn the_queue_is_bounded_while_the_ui_does_not_poll() {
        let script = Arc::new(Mutex::new(Script {
            state: Some(LinkState::Connected),
            opens: 1,
            incoming: (0..QUEUE_FRAMES + 10)
                .map(|_| EngineMessage::Pong)
                .collect(),
            sent: Vec::new(),
        }));
        let bridge = Bridge::start(Box::new(FakeLink(Arc::clone(&script)))).unwrap();
        let deadline = Instant::now() + WAIT;
        while script.lock().unwrap().incoming.len() > 10 {
            assert!(Instant::now() < deadline);
            thread::park_timeout(PUMP_IDLE);
        }
        thread::sleep(Duration::from_millis(20));
        assert_eq!(script.lock().unwrap().incoming.len(), 10);
        assert_eq!(take(&bridge, QUEUE_FRAMES + 11).len(), QUEUE_FRAMES + 11);
        bridge.close();
    }

    #[test]
    fn a_bad_batch_is_refused() {
        let bridge = Bridge::start(Box::new(FakeLink(Arc::default()))).unwrap();
        assert!(bridge.send(1, &[0, 0, 0, 9, 1]).is_err());
        assert!(bridge.send(1, &[0, 0]).is_err());
        bridge.close();
    }
}
