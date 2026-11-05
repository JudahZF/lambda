//! A backup engine follows its main: a snapshot, then contiguous deltas,
//! applied to its own engine.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use lambda_client::{Connection, ConnectionState, FileStore, RemoteLink};
use lambda_engine::EngineControl;
use lambda_engine::control::Outgoing;
use lambda_model::Change;
use lambda_protocol::{
    Capabilities, ClientHello, ClientMessage, EngineMessage, NotReady, PROTOCOL_VERSION, Request,
    RequestId, Response, Revision, StateMode, Subscribe,
};

/// How long a backup waits before it takes a new snapshot after a change
/// of the main did not apply, and before it opens a closed link again.
pub const RETRY: Duration = Duration::from_secs(2);

/// How long a backup waits for the main's hello or snapshot on an open
/// link before it opens the link again.
pub const SYNC_TIMEOUT: Duration = Duration::from_secs(10);

/// The state of the link to the main engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkState {
    /// The link is open. `session` changes each time it opens.
    Up {
        /// The open count of the link.
        session: u64,
    },
    /// The link is not open, for this reason.
    Down(String),
}

/// A backup's control link to its main engine: the paired remote-client
/// protocol (`docs/remote-control.md`). [`RemoteMain`] is the network
/// link; tests use an in-process one.
pub trait MainLink: Send {
    /// The state now. The link may open again here.
    fn state(&mut self) -> LinkState;
    /// Queues a message for the main. False if it was not queued.
    fn send(&mut self, message: ClientMessage) -> bool;
    /// The next message from the main, if one waits.
    fn recv(&mut self) -> Option<EngineMessage>;
}

/// The link of a backup to its main over the network, through
/// `lambda-client` with the backup's stored token and pin. A
/// [`Connection`] opens it again after a loss; a connection that closes
/// (for example, before the first open or while pairing is needed) starts
/// again after [`RETRY`].
pub struct RemoteMain {
    address: String,
    name: String,
    store: PathBuf,
    connection: Option<Connection>,
    opened: Arc<AtomicU64>,
    next_start: Instant,
}

impl RemoteMain {
    /// A link to the main at `address` (`host[:port]`), as the client
    /// `name`, with the credentials in the directory `store`. It starts
    /// at the first [`MainLink::state`].
    pub fn new(address: String, name: String, store: PathBuf) -> Self {
        Self {
            address,
            name,
            store,
            connection: None,
            opened: Arc::new(AtomicU64::new(0)),
            next_start: Instant::now(),
        }
    }
}

impl MainLink for RemoteMain {
    fn state(&mut self) -> LinkState {
        let now = Instant::now();
        let closed = self
            .connection
            .as_ref()
            .is_none_or(|connection| connection.state() == ConnectionState::Closed);
        let failure = self
            .connection
            .as_ref()
            .and_then(Connection::failure)
            .map(|error| error.to_string());
        if closed && now >= self.next_start {
            self.next_start = now + RETRY;
            let (address, name) = (self.address.clone(), self.name.clone());
            let store = FileStore::new(&self.store);
            let opened = Arc::clone(&self.opened);
            self.connection = Some(Connection::start(move || {
                let link = RemoteLink::connect(&address, None, name.as_str(), &store)?;
                opened.fetch_add(1, Ordering::Relaxed);
                Ok(link)
            }));
        }
        match self.connection.as_ref().map(Connection::state) {
            Some(ConnectionState::Connected) => LinkState::Up {
                session: self.opened.load(Ordering::Relaxed),
            },
            _ => LinkState::Down(failure.unwrap_or_else(|| "connecting".into())),
        }
    }

    fn send(&mut self, message: ClientMessage) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|connection| connection.send(message).is_ok())
    }

    fn recv(&mut self) -> Option<EngineMessage> {
        self.connection.as_ref().and_then(Connection::try_recv)
    }
}

/// Where the backup is in following the main.
#[derive(Debug)]
enum Phase {
    /// No link, or the hello is sent and the engine hello not yet here.
    Hello { since: Instant },
    /// The snapshot request is sent.
    Subscribing { request: RequestId, since: Instant },
    /// The show is the main's at `revision`.
    Synced { revision: Revision },
    /// A change of the main did not apply. A new snapshot follows at
    /// `retry`.
    Diverged { reason: String, retry: Instant },
}

/// The follow state of a backup on standby. Control thread.
pub(crate) struct Follower {
    link: Box<dyn MainLink>,
    phase: Phase,
    /// The open count of the link at the last hello, or `None` while down.
    session: Option<u64>,
    link_down: Option<String>,
    main: Option<Box<Capabilities>>,
    next_request: u32,
}

impl Follower {
    pub(crate) fn new(link: Box<dyn MainLink>, now: Instant) -> Self {
        Self {
            link,
            phase: Phase::Hello { since: now },
            session: None,
            link_down: Some("connecting".into()),
            main: None,
            next_request: 0,
        }
    }

    /// Reads the link and applies the main's snapshot and contiguous
    /// deltas to `control`. A gap, a new main run, a new link or a timeout
    /// takes a new snapshot.
    pub(crate) fn poll(
        &mut self,
        control: &mut EngineControl,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) {
        match self.link.state() {
            LinkState::Down(reason) => {
                self.session = None;
                self.link_down = Some(reason);
                self.main = None;
                self.phase = Phase::Hello { since: now };
                return;
            }
            LinkState::Up { session } if self.session != Some(session) => {
                self.session = Some(session);
                self.link_down = None;
                self.main = None;
                self.phase = Phase::Hello { since: now };
                self.link.send(ClientMessage::Hello(ClientHello {
                    version: PROTOCOL_VERSION,
                    token: None,
                }));
            }
            LinkState::Up { .. } => {}
        }
        while let Some(message) = self.link.recv() {
            self.receive(message, control, now, out);
        }
        match &self.phase {
            Phase::Diverged { retry, .. } if now >= *retry => self.subscribe(now),
            // The link holds no state after a reconnect: a lost hello or
            // snapshot reply waits forever, so start over.
            Phase::Hello { since } | Phase::Subscribing { since, .. }
                if now.saturating_duration_since(*since) >= SYNC_TIMEOUT =>
            {
                self.session = None;
            }
            _ => {}
        }
    }

    fn receive(
        &mut self,
        message: EngineMessage,
        control: &mut EngineControl,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) {
        match message {
            // A new link or a new run of the main: revisions start again.
            EngineMessage::Hello(_) => self.subscribe(now),
            EngineMessage::Refused(refusal) => {
                self.link_down = Some(format!(
                    "the main refused this backup: {:?}",
                    refusal.reason
                ));
            }
            EngineMessage::Capabilities(capabilities) => self.main = Some(capabilities),
            EngineMessage::Response(id, response) => {
                let Phase::Subscribing { request, .. } = self.phase else {
                    return;
                };
                if id != request {
                    return;
                }
                match *response {
                    Response::Subscribed(subscribed) => match subscribed.snapshot {
                        Some(show) => {
                            self.apply(Change::Show(show), subscribed.revision, control, now, out);
                        }
                        None => self.diverge("the main sent no snapshot".into(), now),
                    },
                    other => self.diverge(format!("the main refused the snapshot: {other:?}"), now),
                }
            }
            EngineMessage::Delta(delta) => {
                let Phase::Synced { revision } = self.phase else {
                    return;
                };
                if delta.revision == revision.next() {
                    self.apply(delta.change, delta.revision, control, now, out);
                } else {
                    self.subscribe(now);
                }
            }
            EngineMessage::Meters(_)
            | EngineMessage::Telemetry(_)
            | EngineMessage::Host(_)
            | EngineMessage::Midi(_) => {}
        }
    }

    /// Applies one change of the main at `revision`.
    fn apply(
        &mut self,
        change: Change,
        revision: Revision,
        control: &mut EngineControl,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) {
        match control.follow(change, now, out) {
            Response::Committed(_) | Response::Accepted(_) => {
                self.phase = Phase::Synced { revision };
            }
            Response::Rejected(rejected) => {
                let limits: Vec<_> = rejected
                    .reasons
                    .iter()
                    .map(|reason| format!("{:?}", reason.limit))
                    .collect();
                self.diverge(
                    format!("it does not fit this engine ({})", limits.join(", ")),
                    now,
                );
            }
            Response::Invalid { error, .. } => self.diverge(error.to_string(), now),
            other => self.diverge(format!("{other:?}"), now),
        }
    }

    fn diverge(&mut self, reason: String, now: Instant) {
        self.phase = Phase::Diverged {
            reason,
            retry: now + RETRY,
        };
    }

    /// Asks the main for a snapshot. Deltas wait until it comes.
    fn subscribe(&mut self, now: Instant) {
        self.next_request = self.next_request.wrapping_add(1);
        let request = RequestId(self.next_request);
        let sent = self.link.send(ClientMessage::Request(
            request,
            Request::Subscribe(Subscribe {
                state: StateMode::Snapshot,
                meters: Vec::new(),
                telemetry: false,
                midi: false,
            }),
        ));
        self.phase = if sent {
            Phase::Subscribing {
                request,
                since: now,
            }
        } else {
            Phase::Diverged {
                reason: "the snapshot request was not sent".into(),
                retry: now + RETRY,
            }
        };
    }

    /// Why the follow state does not make the backup ready, in report
    /// order: the link, then the snapshot.
    pub(crate) fn not_ready(&self, reasons: &mut Vec<NotReady>) {
        if let Some(reason) = &self.link_down {
            reasons.push(NotReady::Link(reason.clone()));
        }
        match &self.phase {
            Phase::Diverged { reason, .. } => reasons.push(NotReady::Diverged(reason.clone())),
            Phase::Hello { .. } | Phase::Subscribing { .. } if self.link_down.is_none() => {
                reasons.push(NotReady::Syncing);
            }
            Phase::Synced { .. } | Phase::Hello { .. } | Phase::Subscribing { .. } => {}
        }
    }

    /// The main's capabilities on the current link, once they came.
    pub(crate) fn main(&self) -> Option<&Capabilities> {
        self.main.as_deref()
    }
}
