//! An engine that follows the engine in control: a snapshot, then
//! contiguous deltas, applied to its own engine. A change that names a
//! plug-in state that the engine does not have waits, with every later
//! change, until the follower has fetched the state by hash. The same link
//! carries its status and its claim of control to the engine in control.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use lambda_client::{Connection, ConnectionState, FileStore, RemoteLink};
use lambda_engine::EngineControl;
use lambda_engine::control::Outgoing;
use lambda_model::{Change, StateRef};
use lambda_protocol::{
    Capabilities, ClientHello, ClientMessage, EngineMessage, NotReady, PROTOCOL_VERSION,
    PeerRequest, PeerStatus, PluginRequest, RedundancyState, Request, RequestId, Response,
    Revision, RunId, StateMode, Subscribe,
};

/// How long a follower waits before it takes a new snapshot after a change
/// did not apply, and before it opens a closed link again.
pub const RETRY: Duration = Duration::from_secs(2);

/// How long a follower waits for the engine hello or the snapshot on an
/// open link before it opens the link again.
pub const SYNC_TIMEOUT: Duration = Duration::from_secs(10);

/// How often a follower that the master selected asks again for control.
pub const CLAIM_RETRY: Duration = Duration::from_millis(100);

/// The state of the link to the other engine.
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

/// A follower's control link to the other engine of its group: the paired
/// remote-client protocol (`docs/remote-control.md`). [`RemotePeer`] is the
/// network link; tests use an in-process one.
pub trait PeerLink: Send {
    /// The state now. The link may open again here.
    fn state(&mut self) -> LinkState;
    /// Queues a message for the other engine. False if it was not queued.
    fn send(&mut self, message: ClientMessage) -> bool;
    /// The next message from the other engine, if one waits.
    fn recv(&mut self) -> Option<EngineMessage>;
}

/// The link to the other engine over the network, through `lambda-client`
/// with the stored token and pin. A [`Connection`] opens it again after a
/// loss; a connection that closes (for example, before the first open or
/// while pairing is needed) starts again after [`RETRY`].
pub struct RemotePeer {
    address: String,
    name: String,
    store: PathBuf,
    connection: Option<Connection>,
    opened: Arc<AtomicU64>,
    next_start: Instant,
}

impl RemotePeer {
    /// A link to the engine at `address` (`host[:port]`), as the client
    /// `name`, with the credentials in the directory `store`. It starts
    /// at the first [`PeerLink::state`].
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

impl PeerLink for RemotePeer {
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

/// Where the follower is in following the other engine.
#[derive(Debug)]
enum Phase {
    /// No link, or the hello is sent and the engine hello not yet here.
    Hello { since: Instant },
    /// The other engine does not report that it is in control. The
    /// follower applies nothing from it, so two engines never follow each
    /// other.
    Waiting,
    /// The snapshot request is sent.
    Subscribing { request: RequestId, since: Instant },
    /// The follower has every change of the other engine up to `revision`:
    /// applied, or waiting for a plug-in state in `pending`.
    Synced { revision: Revision },
    /// A change did not apply. A new snapshot follows at `retry`.
    Diverged { reason: String, retry: Instant },
}

/// A plug-in state that the follower fetches in chunks.
#[derive(Debug)]
struct Fetch {
    request: RequestId,
    state: StateRef,
    bytes: Vec<u8>,
}

/// The follow state of an engine that is not in control. Control thread.
pub(crate) struct Follower {
    link: Box<dyn PeerLink>,
    phase: Phase,
    /// The open count of the link at the last hello, or `None` while down.
    session: Option<u64>,
    link_down: Option<String>,
    /// The run of the other engine on this link, from its hello.
    run: Option<RunId>,
    /// The other engine reports that it is in control.
    leader: bool,
    leader_capabilities: Option<Box<Capabilities>>,
    /// The run and revision of the other engine's last change that applied
    /// here. It stays across a link loss.
    applied: Option<(RunId, Revision)>,
    /// The last status sent on this link.
    sent: Option<PeerStatus>,
    /// The open claim request.
    claim: Option<RequestId>,
    /// When to send the next claim.
    next_claim: Instant,
    /// The other engine released control after this revision.
    released: Option<Revision>,
    next_request: u32,
    /// Changes in order, from the snapshot or the deltas, that wait for
    /// their plug-in states.
    pending: VecDeque<(Change, Revision)>,
    /// The state that the follower fetches now.
    fetch: Option<Fetch>,
    /// The states that the first pending change still needs.
    missing: u32,
}

impl Follower {
    pub(crate) fn new(link: Box<dyn PeerLink>, now: Instant) -> Self {
        Self {
            link,
            phase: Phase::Hello { since: now },
            session: None,
            link_down: Some("connecting".into()),
            run: None,
            leader: false,
            leader_capabilities: None,
            applied: None,
            sent: None,
            claim: None,
            next_claim: now,
            released: None,
            next_request: 0,
            pending: VecDeque::new(),
            fetch: None,
            missing: 0,
        }
    }

    /// Reads the link and applies the snapshot and contiguous deltas of the
    /// engine in control to `control`. A gap, a new run, a new link or a
    /// timeout takes a new snapshot. Stops reading at a release.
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
                self.forget_link(now);
                return;
            }
            LinkState::Up { session } if self.session != Some(session) => {
                self.session = Some(session);
                self.link_down = None;
                self.forget_link(now);
                self.link.send(ClientMessage::Hello(ClientHello {
                    version: PROTOCOL_VERSION,
                    token: None,
                }));
            }
            LinkState::Up { .. } => {}
        }
        while self.released.is_none() {
            let Some(message) = self.link.recv() else {
                break;
            };
            self.receive(message, control, now, out);
        }
        match &self.phase {
            Phase::Diverged { retry, .. } if now >= *retry && self.leader => self.subscribe(now),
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

    /// Forgets the state of the last link. `applied` stays: the show did
    /// not change.
    fn forget_link(&mut self, now: Instant) {
        self.phase = Phase::Hello { since: now };
        self.run = None;
        self.leader = false;
        self.leader_capabilities = None;
        self.sent = None;
        self.claim = None;
        self.drop_pending();
    }

    /// Drops the changes that wait for states, and the fetch.
    fn drop_pending(&mut self) {
        self.pending.clear();
        self.fetch = None;
        self.missing = 0;
    }

    fn receive(
        &mut self,
        message: EngineMessage,
        control: &mut EngineControl,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) {
        match message {
            // A new link or a new run: revisions start again. The host
            // report follows the hello.
            EngineMessage::Hello(hello) => {
                self.run = Some(hello.run);
                self.leader = false;
                self.phase = Phase::Waiting;
            }
            EngineMessage::Refused(refusal) => {
                self.link_down = Some(format!(
                    "the other engine refused this engine: {:?}",
                    refusal.reason
                ));
            }
            EngineMessage::Capabilities(capabilities) => {
                self.leader_capabilities = Some(capabilities);
            }
            EngineMessage::Host(report) => {
                self.leader = report
                    .redundancy
                    .is_some_and(|report| report.state == RedundancyState::InControl);
                match self.phase {
                    Phase::Waiting if self.leader => self.subscribe(now),
                    Phase::Hello { .. } | Phase::Waiting => {}
                    _ if !self.leader => self.phase = Phase::Waiting,
                    _ => {}
                }
            }
            EngineMessage::Response(id, response) => {
                self.response(id, *response, control, now, out);
            }
            EngineMessage::Delta(delta) => {
                let Phase::Synced { revision } = self.phase else {
                    return;
                };
                if delta.revision == revision.next() {
                    self.phase = Phase::Synced {
                        revision: delta.revision,
                    };
                    self.pending.push_back((delta.change, delta.revision));
                    self.drain(control, now, out);
                } else {
                    self.subscribe(now);
                }
            }
            EngineMessage::Meters(_) | EngineMessage::Telemetry(_) | EngineMessage::Midi(_) => {}
        }
    }

    fn response(
        &mut self,
        id: RequestId,
        response: Response,
        control: &mut EngineControl,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) {
        if self.claim == Some(id) {
            self.claim = None;
            // Any other answer means not yet: the next claim follows at
            // its time.
            if let Response::Released(revision) = response {
                self.released = Some(revision);
            }
            return;
        }
        if self.fetch.as_ref().is_some_and(|fetch| fetch.request == id) {
            self.fetched(response, control, now, out);
            return;
        }
        let Phase::Subscribing { request, .. } = self.phase else {
            return;
        };
        if id != request {
            return;
        }
        match response {
            Response::Subscribed(subscribed) => match subscribed.snapshot {
                Some(show) => {
                    self.drop_pending();
                    self.phase = Phase::Synced {
                        revision: subscribed.revision,
                    };
                    self.pending
                        .push_back((Change::Show(show), subscribed.revision));
                    self.drain(control, now, out);
                }
                None => self.diverge("the other engine sent no snapshot".into(), now),
            },
            other => self.diverge(
                format!("the other engine refused the snapshot: {other:?}"),
                now,
            ),
        }
    }

    /// Applies the pending changes in order while the engine has every
    /// state that they name; else fetches the first missing state.
    fn drain(&mut self, control: &mut EngineControl, now: Instant, out: &mut Vec<Outgoing>) {
        while let Some((change, _)) = self.pending.front() {
            let missing = control.missing_states(change);
            self.missing = u32::try_from(missing.len()).unwrap_or(u32::MAX);
            if let Some(&state) = missing.first() {
                if self.fetch.is_none() {
                    self.fetch_chunk(state, Vec::new(), now);
                }
                return;
            }
            if let Some((change, revision)) = self.pending.pop_front() {
                self.apply(change, revision, control, now, out);
            }
        }
    }

    /// Asks for the next chunk of `state`, after the `bytes` that came.
    fn fetch_chunk(&mut self, state: StateRef, bytes: Vec<u8>, now: Instant) {
        let request = self.request(Request::Plugin(PluginRequest::GetState {
            state: state.hash,
            offset: bytes.len() as u64,
        }));
        match request {
            Some(request) => {
                self.fetch = Some(Fetch {
                    request,
                    state,
                    bytes,
                });
            }
            None => self.diverge("the state request was not sent".into(), now),
        }
    }

    /// Takes one chunk of the state that the follower fetches. The whole
    /// state goes to the engine's store if its hash is the one named.
    fn fetched(
        &mut self,
        response: Response,
        control: &mut EngineControl,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) {
        let Some(Fetch {
            state, mut bytes, ..
        }) = self.fetch.take()
        else {
            return;
        };
        let chunk = match response {
            Response::StateChunk(chunk)
                if chunk.offset == bytes.len() as u64
                    && chunk.total == u64::from(state.size)
                    && !chunk.data.is_empty() =>
            {
                chunk
            }
            other => {
                return self.diverge(
                    format!(
                        "the other engine did not send state {:?}: {other:?}",
                        state.hash
                    ),
                    now,
                );
            }
        };
        bytes.extend_from_slice(&chunk.data);
        if (bytes.len() as u64) < chunk.total {
            return self.fetch_chunk(state, bytes, now);
        }
        if control.put_state(bytes) != state {
            return self.diverge(format!("state {:?} has another hash", state.hash), now);
        }
        self.drain(control, now, out);
    }

    /// Applies one change of the engine in control at `revision`.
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
                self.applied = self.run.map(|run| (run, revision));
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
        self.drop_pending();
        self.phase = Phase::Diverged {
            reason,
            retry: now + RETRY,
        };
    }

    fn request(&mut self, request: Request) -> Option<RequestId> {
        self.next_request = self.next_request.wrapping_add(1);
        let id = RequestId(self.next_request);
        self.link
            .send(ClientMessage::Request(id, request))
            .then_some(id)
    }

    /// Asks for a snapshot. Deltas wait until it comes.
    fn subscribe(&mut self, now: Instant) {
        let request = self.request(Request::Subscribe(Subscribe {
            state: StateMode::Snapshot,
            meters: Vec::new(),
            telemetry: false,
            midi: false,
            ..Subscribe::default()
        }));
        self.phase = match request {
            Some(request) => Phase::Subscribing {
                request,
                since: now,
            },
            None => Phase::Diverged {
                reason: "the snapshot request was not sent".into(),
                retry: now + RETRY,
            },
        };
    }

    /// Sends `status` to the other engine if it changed since the last one
    /// on this link.
    pub(crate) fn report(&mut self, status: PeerStatus) {
        if self.run.is_none() || self.sent.as_ref() == Some(&status) {
            return;
        }
        if self
            .request(Request::Peer(PeerRequest::Status(status.clone())))
            .is_some()
        {
            self.sent = Some(status);
        }
    }

    /// Asks the other engine to release control, at most once per
    /// [`CLAIM_RETRY`]. The answer shows in [`Follower::released`].
    pub(crate) fn claim(&mut self, now: Instant) {
        if self.run.is_none() || now < self.next_claim {
            return;
        }
        self.next_claim = now + CLAIM_RETRY;
        self.claim = self.request(Request::Peer(PeerRequest::Claim));
    }

    /// The last revision of the other engine after it released control.
    pub(crate) fn released(&self) -> Option<Revision> {
        self.released
    }

    /// The run and revision of the other engine that this engine's show is
    /// at, while it is synced on the current link.
    pub(crate) fn synced(&self) -> Option<(RunId, Revision)> {
        match self.phase {
            Phase::Synced { revision } if self.pending.is_empty() => {
                self.run.map(|run| (run, revision))
            }
            _ => None,
        }
    }

    /// True if the show here is the other engine's at `revision` of its
    /// current run: nothing after it is missing.
    pub(crate) fn has(&self, revision: Revision) -> bool {
        self.run
            .is_some_and(|run| self.applied == Some((run, revision)))
    }

    /// True while the link is open.
    pub(crate) fn link_up(&self) -> bool {
        self.link_down.is_none()
    }

    /// Why the follow state does not make the engine ready, in report
    /// order: the link, then the snapshot.
    pub(crate) fn not_ready(&self, reasons: &mut Vec<NotReady>) {
        if let Some(reason) = &self.link_down {
            reasons.push(NotReady::Link(reason.clone()));
        }
        match &self.phase {
            Phase::Diverged { reason, .. } => reasons.push(NotReady::Diverged(reason.clone())),
            Phase::Synced { .. } if !self.pending.is_empty() => {
                reasons.push(NotReady::States(self.missing));
            }
            Phase::Hello { .. } | Phase::Waiting | Phase::Subscribing { .. }
                if self.link_down.is_none() =>
            {
                reasons.push(NotReady::Syncing);
            }
            Phase::Synced { .. }
            | Phase::Hello { .. }
            | Phase::Waiting
            | Phase::Subscribing { .. } => {}
        }
    }

    /// The capabilities of the other engine on the current link, once they
    /// came.
    pub(crate) fn leader(&self) -> Option<&Capabilities> {
        self.leader_capabilities.as_deref()
    }
}
