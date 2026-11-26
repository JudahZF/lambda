//! An engine that follows the engine in control: a snapshot, then
//! contiguous deltas, applied to its own engine. A change that names a
//! plug-in state that the engine does not have waits, with every later
//! change, until the follower has fetched the state by hash; the queue has
//! a bound ([`PENDING_BYTES`]) and a deadline ([`SYNC_TIMEOUT`] with no
//! progress). The same link carries its status and its claim of control to
//! the engine in control. After a release, the follower still applies the
//! changes up to the released revision that wait, while the other engine
//! answers. Every [`PLUGIN_CHECK`] the follower reads both plug-in
//! catalogues ([`PluginCheck`]), so it is not ready while a plug-in of the
//! show would not play here as it plays there. The recall state that comes
//! with a change (architecture section 8.8, "Recalls") waits and applies
//! with it, its times counted from when it came.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use lambda_client::{Connection, ConnectionState, FileStore, RemoteLink};
use lambda_dsp::FxKind;
use lambda_engine::EngineControl;
use lambda_engine::control::{Origin, Outgoing};
use lambda_model::{Change, PluginRef, Show, StateRef};
use lambda_protocol::{
    Capabilities, ClientHello, ClientMessage, EngineMessage, NotReady, PROTOCOL_VERSION,
    PeerRequest, PeerStatus, PluginRequest, ProtectionLimit, RackReport, RackState,
    RedundancyState, RefusalReason, Request, RequestId, Response, Revision, RunId, StateMode,
    Subscribe,
};

/// How long a follower waits before it takes a new snapshot after a change
/// did not apply, and before it opens a closed link again.
pub const RETRY: Duration = Duration::from_secs(2);

/// How long a follower waits for the engine hello or the snapshot on an
/// open link before it opens the link again.
pub const SYNC_TIMEOUT: Duration = Duration::from_secs(10);

/// How often a follower that the master selected asks again for control.
pub const CLAIM_RETRY: Duration = Duration::from_millis(100);

/// How often a follower reads its own plug-in catalogue and the other
/// engine's.
pub const PLUGIN_CHECK: Duration = Duration::from_secs(2);

/// The most bytes of the changes that wait for plug-in states, encoded:
/// 16 messages. Past it, the follower drops them and takes a new snapshot.
pub const PENDING_BYTES: usize = 16 * 1024 * 1024;

/// Why the link is down when one engine refused the other's hello for its
/// version: they are of different builds.
const OTHER_VERSION: &str =
    "the two engines are different versions; update both to the same version";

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

/// The plug-ins that the two engines can load, and why the show's
/// plug-ins would not play on this engine as they play on the engine in
/// control.
#[derive(Debug)]
struct PluginCheck {
    /// This engine's catalogue.
    own: Vec<PluginRef>,
    /// The catalogue of the engine in control on this link, once it came.
    leader: Option<Vec<PluginRef>>,
    /// The open catalogue request to the engine in control.
    request: Option<RequestId>,
    /// When to read the catalogues again.
    next: Instant,
    /// The revision of this engine at the last check, or `None`: check
    /// again at the next pass.
    checked: Option<Revision>,
    /// The reasons of the last check.
    reasons: Vec<NotReady>,
}

impl PluginCheck {
    fn new(now: Instant) -> Self {
        Self {
            own: Vec::new(),
            leader: None,
            request: None,
            next: now,
            checked: None,
            reasons: Vec::new(),
        }
    }
}

/// A plug-in state that the follower fetches in chunks.
#[derive(Debug)]
struct Fetch {
    request: RequestId,
    state: StateRef,
    bytes: Vec<u8>,
}

/// The recall state of the engine in control that came with a change, by
/// reference (fetched as a scene body), and when it came: its times count
/// from then (architecture section 8.8, "Recalls").
type Recall = (StateRef, Instant);

/// The follow state of an engine that is not in control. Control thread.
pub(crate) struct Follower {
    link: Box<dyn PeerLink>,
    phase: Phase,
    /// The open count of the link at the last hello, or `None` while down.
    session: Option<u64>,
    link_down: Option<String>,
    /// Why the other engine refused this one, or this one the other: it
    /// stays across the link losses that follow, until a hello passes.
    refusal: Option<String>,
    /// The run of the other engine on this link, from its hello.
    run: Option<RunId>,
    /// The other engine reports that it is in control.
    leader: bool,
    leader_capabilities: Option<Box<Capabilities>>,
    /// The protection limits of the other engine's last host report.
    leader_limits: Vec<ProtectionLimit>,
    /// The run and revision of the other engine's last change that applied
    /// here. It stays across a link loss.
    applied: Option<(RunId, Revision)>,
    /// The last status sent on this link.
    sent: Option<PeerStatus>,
    /// The open claim request.
    claim: Option<RequestId>,
    /// When to send the next claim.
    next_claim: Instant,
    /// The other engine released control after this revision, at this
    /// time.
    released: Option<(Revision, Instant)>,
    next_request: u32,
    /// Changes in order, from the snapshot or the deltas, that wait for
    /// their plug-in states, each with the recall state that came with it.
    pending: VecDeque<(Change, Revision, Option<Recall>)>,
    /// The encoded bytes of `pending`.
    pending_bytes: usize,
    /// The bound of `pending_bytes`: [`PENDING_BYTES`]; tests make it small.
    pending_limit: usize,
    /// When the pending changes last made progress: one came first, a
    /// chunk came, or one applied.
    progress: Instant,
    /// The state that the follower fetches now.
    fetch: Option<Fetch>,
    /// The states that the first pending change still needs.
    missing: u32,
    /// The plug-in catalogues of the two engines.
    plugins: PluginCheck,
    /// The run and the last revision of the other engine that this
    /// follower knows of: in a snapshot, a delta or a release. It stays
    /// across a link loss, as `applied` does.
    seen: Option<(RunId, Revision)>,
}

impl Follower {
    pub(crate) fn new(link: Box<dyn PeerLink>, now: Instant) -> Self {
        Self {
            link,
            phase: Phase::Hello { since: now },
            session: None,
            link_down: Some("connecting".into()),
            refusal: None,
            run: None,
            leader: false,
            leader_capabilities: None,
            leader_limits: Vec::new(),
            applied: None,
            sent: None,
            claim: None,
            next_claim: now,
            released: None,
            next_request: 0,
            pending: VecDeque::new(),
            pending_bytes: 0,
            pending_limit: PENDING_BYTES,
            progress: now,
            fetch: None,
            missing: 0,
            plugins: PluginCheck::new(now),
            seen: None,
        }
    }

    /// Sets the bound of the pending changes, for a test.
    #[cfg(test)]
    pub(crate) fn set_pending_limit(&mut self, bytes: usize) {
        self.pending_limit = bytes;
    }

    /// Reads the link and applies the snapshot and contiguous deltas of the
    /// engine in control to `control`. A gap, a new run, a new link or a
    /// timeout takes a new snapshot. After a release it takes only the
    /// changes up to the released revision, and the states that they name.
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
                self.forget_link(control, now);
                return;
            }
            LinkState::Up { session } if self.session != Some(session) => {
                self.session = Some(session);
                self.link_down = None;
                self.forget_link(control, now);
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
        self.check_plugins(control, now, out);
        if !self.pending.is_empty() && now.saturating_duration_since(self.progress) >= SYNC_TIMEOUT
        {
            self.diverge(control, "a plug-in state did not come in time".into(), now);
        }
        match &self.phase {
            Phase::Diverged { retry, .. }
                if now >= *retry && self.leader && self.released.is_none() =>
            {
                self.subscribe(now);
            }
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

    /// Forgets the state of the last link. `applied` and `seen` stay: the
    /// show did not change.
    fn forget_link(&mut self, control: &mut EngineControl, now: Instant) {
        self.phase = Phase::Hello { since: now };
        self.run = None;
        self.leader = false;
        self.leader_capabilities = None;
        self.leader_limits.clear();
        self.sent = None;
        self.claim = None;
        self.plugins = PluginCheck::new(now);
        self.drop_pending(control);
    }

    /// Drops the changes that wait for states, and the fetch. The engine
    /// stops keeping the states that they named.
    fn drop_pending(&mut self, control: &mut EngineControl) {
        if !self.pending.is_empty() || self.fetch.is_some() {
            control.release_states();
        }
        self.pending.clear();
        self.pending_bytes = 0;
        self.fetch = None;
        self.missing = 0;
    }

    /// Queues `change` at `revision`, with its `recall` state, and applies
    /// what it can. Past the bound, the queue goes and a new snapshot
    /// follows.
    fn queue(
        &mut self,
        change: Change,
        recall: Option<Recall>,
        revision: Revision,
        control: &mut EngineControl,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) {
        if self.pending.is_empty() {
            self.progress = now;
        }
        self.seen = self.run.map(|run| (run, revision));
        self.pending_bytes += lambda_model::cbor::encoded_len(&change);
        self.pending.push_back((change, revision, recall));
        if self.pending_bytes > self.pending_limit {
            return self.diverge(
                control,
                "too many changes wait for plug-in states".into(),
                now,
            );
        }
        self.drain(control, now, out);
    }

    fn receive(
        &mut self,
        message: EngineMessage,
        control: &mut EngineControl,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) {
        if let Some((released, _)) = self.released {
            // After a release only the changes up to it, and the states
            // that they name: the other engine follows this one now.
            match message {
                EngineMessage::Response(id, response) => {
                    self.response(id, *response, control, now, out);
                }
                EngineMessage::Delta(delta) if delta.revision <= released => {
                    self.delta(delta, control, now, out);
                }
                _ => {}
            }
            return;
        }
        match message {
            // An engine of another build: nothing of it applies here. One
            // from before this check accepts every hello of version 1.
            EngineMessage::Hello(hello) if !PROTOCOL_VERSION.is_compatible(hello.version) => {
                self.refusal = Some(OTHER_VERSION.into());
            }
            // A new link or a new run: revisions start again. The host
            // report follows the hello.
            EngineMessage::Hello(hello) => {
                self.refusal = None;
                self.run = Some(hello.run);
                self.leader = false;
                self.phase = Phase::Waiting;
            }
            EngineMessage::Refused(refusal) => {
                self.refusal = Some(match refusal.reason {
                    RefusalReason::UnsupportedVersion => OTHER_VERSION.into(),
                    RefusalReason::Unauthorized => {
                        "the other engine refused this engine: pair them again".into()
                    }
                });
            }
            EngineMessage::Capabilities(capabilities) => {
                self.leader_capabilities = Some(capabilities);
            }
            EngineMessage::Host(report) => {
                let redundancy = report.redundancy;
                self.leader = (redundancy.as_ref())
                    .is_some_and(|report| report.state == RedundancyState::InControl);
                self.leader_limits = (redundancy.filter(|_| self.leader))
                    .map(|report| report.limits)
                    .unwrap_or_default();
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
            EngineMessage::Delta(delta) => self.delta(delta, control, now, out),
            EngineMessage::Meters(_)
            | EngineMessage::Telemetry(_)
            | EngineMessage::Midi(_)
            | EngineMessage::Pong
            | EngineMessage::Access(_)
            | EngineMessage::Recorder(_) => {}
        }
    }

    /// Queues the next delta, or takes a new snapshot after a gap.
    fn delta(
        &mut self,
        delta: lambda_protocol::Delta,
        control: &mut EngineControl,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) {
        let Phase::Synced { revision } = self.phase else {
            return;
        };
        if delta.revision == revision.next() {
            self.phase = Phase::Synced {
                revision: delta.revision,
            };
            let recall = delta.recall.map(|state| (state, now));
            self.queue(delta.change, recall, delta.revision, control, now, out);
        } else if self.released.is_none() {
            self.subscribe(now);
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
        if self.plugins.request == Some(id) {
            self.plugins.request = None;
            if let Response::Plugins(catalog) = response {
                self.plugins.leader = Some(catalog);
                self.plugins.checked = None;
            }
            return;
        }
        if self.claim == Some(id) {
            self.claim = None;
            // Any other answer means not yet: the next claim follows at
            // its time.
            if let Response::Released(revision) = response {
                self.released = Some((revision, now));
                if let Some(run) = self.run {
                    self.seen = Some((run, revision));
                }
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
                    self.drop_pending(control);
                    self.phase = Phase::Synced {
                        revision: subscribed.revision,
                    };
                    let recall = subscribed.recall.map(|state| (state, now));
                    let revision = subscribed.revision;
                    self.queue(Change::Show(show), recall, revision, control, now, out);
                }
                None => self.diverge(control, "the other engine sent no snapshot".into(), now),
            },
            other => self.diverge(
                control,
                format!("the other engine refused the snapshot: {other:?}"),
                now,
            ),
        }
    }

    /// Applies the pending changes in order while the engine has every
    /// state that they name; else fetches the first missing state.
    fn drain(&mut self, control: &mut EngineControl, now: Instant, out: &mut Vec<Outgoing>) {
        while let Some((change, _, recall)) = self.pending.front() {
            let recall = recall.as_ref().map(|(state, _)| state);
            let missing = match control.missing_states(change, recall) {
                Ok(missing) => missing,
                Err(error) => return self.diverge(control, error.to_string(), now),
            };
            self.missing = u32::try_from(missing.len()).unwrap_or(u32::MAX);
            if let Some(&state) = missing.first() {
                if self.fetch.is_none() {
                    self.fetch_chunk(control, state, Vec::new(), now);
                }
                return;
            }
            if let Some((change, revision, recall)) = self.pending.pop_front() {
                self.pending_bytes = self
                    .pending_bytes
                    .saturating_sub(lambda_model::cbor::encoded_len(&change));
                self.progress = now;
                self.apply(change, recall.as_ref(), revision, control, now, out);
            }
        }
    }

    /// Asks for the next chunk of `state`, after the `bytes` that came.
    fn fetch_chunk(
        &mut self,
        control: &mut EngineControl,
        state: StateRef,
        bytes: Vec<u8>,
        now: Instant,
    ) {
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
            None => self.diverge(control, "the state request was not sent".into(), now),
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
                    control,
                    format!(
                        "the other engine did not send state {:?}: {other:?}",
                        state.hash
                    ),
                    now,
                );
            }
        };
        self.progress = now;
        bytes.extend_from_slice(&chunk.data);
        if (bytes.len() as u64) < chunk.total {
            return self.fetch_chunk(control, state, bytes, now);
        }
        if control.put_state(bytes) != state {
            return self.diverge(
                control,
                format!("state {:?} has another hash", state.hash),
                now,
            );
        }
        self.drain(control, now, out);
    }

    /// Applies one change of the engine in control at `revision`, with its
    /// recall state.
    fn apply(
        &mut self,
        change: Change,
        recall: Option<&Recall>,
        revision: Revision,
        control: &mut EngineControl,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) {
        match control.follow(change, recall.copied(), now, out) {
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
                    control,
                    format!("it does not fit this engine ({})", limits.join(", ")),
                    now,
                );
            }
            Response::Invalid { error, .. } => self.diverge(control, error.to_string(), now),
            other => self.diverge(control, format!("{other:?}"), now),
        }
    }

    fn diverge(&mut self, control: &mut EngineControl, reason: String, now: Instant) {
        self.drop_pending(control);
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

    /// Reads both catalogues every [`PLUGIN_CHECK`], and checks the show's
    /// plug-ins again after each change of this engine's show.
    fn check_plugins(
        &mut self,
        control: &mut EngineControl,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) {
        if now >= self.plugins.next {
            self.plugins.next = now + PLUGIN_CHECK;
            self.plugins.checked = None;
            let catalog = Request::Plugin(PluginRequest::Catalog);
            if let Response::Plugins(own) = control.handle(Origin::Local, catalog.clone(), now, out)
            {
                self.plugins.own = own;
            }
            if self.run.is_some() {
                self.plugins.request = self.request(catalog);
            }
        }
        if self.plugins.checked == Some(control.revision()) {
            return;
        }
        self.plugins.checked = Some(control.revision());
        let runs = (control.capabilities().fx.iter()).any(|fx| fx.kind == FxKind::Plugin);
        self.plugins.reasons = if runs {
            plugin_reasons(
                control.show(),
                &self.plugins.own,
                self.plugins.leader.as_deref(),
                &control.racks(),
            )
        } else {
            // No plug-in runs here: plug-in FX are placeholders, and the
            // FX inventory says if they run on the engine in control.
            Vec::new()
        };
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
        self.released.map(|(revision, _)| revision)
    }

    /// True once the follower can take control after a release: no change
    /// up to the released revision waits any more, or the wait passed
    /// [`SYNC_TIMEOUT`].
    pub(crate) fn settled(&self, now: Instant) -> bool {
        self.pending.is_empty()
            || self
                .released
                .is_some_and(|(_, at)| now.saturating_duration_since(at) >= SYNC_TIMEOUT)
    }

    /// The changes of the other engine that this follower knows of and did
    /// not apply: for the host report of an engine that takes control. A
    /// snapshot of a run that it never applied counts as one.
    pub(crate) fn lost(&self) -> u32 {
        match (self.seen, self.applied) {
            (Some((run, seen)), Some((applied_run, applied))) if run == applied_run => {
                u32::try_from(seen.0.saturating_sub(applied.0)).unwrap_or(u32::MAX)
            }
            (Some(_), _) => 1,
            (None, _) => 0,
        }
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

    /// True while the link is open and the other engine accepted this one.
    pub(crate) fn link_up(&self) -> bool {
        self.link_down.is_none() && self.refusal.is_none()
    }

    /// Why the follow state does not make the engine ready, in report
    /// order: the link, then the snapshot.
    pub(crate) fn not_ready(&self, reasons: &mut Vec<NotReady>) {
        if let Some(reason) = self.refusal.as_ref().or(self.link_down.as_ref()) {
            reasons.push(NotReady::Link(reason.clone()));
        }
        match &self.phase {
            Phase::Diverged { reason, .. } => reasons.push(NotReady::Diverged(reason.clone())),
            Phase::Synced { .. } if !self.pending.is_empty() => {
                reasons.push(NotReady::States(self.missing));
            }
            Phase::Hello { .. } | Phase::Waiting | Phase::Subscribing { .. } if self.link_up() => {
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

    /// The protection limits of the engine in control, from its last host
    /// report on this link.
    pub(crate) fn leader_limits(&self) -> &[ProtectionLimit] {
        &self.leader_limits
    }

    /// Why the show's plug-ins would not play on this engine as they play
    /// on the engine in control, at the last check.
    pub(crate) fn plugin_reasons(&self) -> &[NotReady] {
        &self.plugins.reasons
    }
}

/// Why the plug-ins that `show` uses (in an insert) would not play on this
/// engine as on the engine in control, one reason per plug-in. By the
/// catalogues, this engine's `own` and the other engine's `leader`:
///
/// - on neither: both pass dry audio, the same; no reason;
/// - only on the engine in control: `PluginMissing`;
/// - only on this engine: `PluginOnlyHere`, as the two would differ;
/// - on both at other versions: `PluginVersion`;
/// - on both at one version: this engine's rack (`racks`) must be
///   `Running`, else `PluginFallback`.
///
/// The rack state of the engine in control is no reason: when it passes
/// dry audio and this engine would not, a takeover is the repair, and
/// that engine's own report shows its fallback to its operator. Without
/// `leader` yet, a show with plug-ins is not synced.
pub(super) fn plugin_reasons(
    show: &Show,
    own: &[PluginRef],
    leader: Option<&[PluginRef]>,
    racks: &[RackReport],
) -> Vec<NotReady> {
    // The host's catalogue rule: the same reference, else a build of the
    // same class and platform.
    let find = |catalog: &'_ [PluginRef], plugin: &PluginRef| -> Option<String> {
        (catalog.iter().find(|entry| *entry == plugin))
            .or_else(|| {
                (catalog.iter()).find(|entry| {
                    entry.class_id == plugin.class_id && entry.platform == plugin.platform
                })
            })
            .map(|entry| entry.version.clone())
    };
    let mut reasons = Vec::new();
    for fx in &show.fx {
        let Some(data) = fx.plugin.as_deref() else {
            continue;
        };
        if show.fx_owner(fx.id).is_none() {
            continue;
        }
        let Some(leader) = leader else {
            return vec![NotReady::Syncing];
        };
        let name = data.plugin.name.clone();
        let running = || {
            (racks.iter())
                .any(|rack| rack.fx.contains(&fx.id) && matches!(rack.state, RackState::Running))
        };
        let reason = match (find(own, &data.plugin), find(leader, &data.plugin)) {
            (None, None) => continue,
            (None, Some(_)) => NotReady::PluginMissing(name),
            (Some(_), None) => NotReady::PluginOnlyHere(name),
            (Some(own), Some(control)) if own != control => {
                NotReady::PluginVersion { name, control, own }
            }
            _ if !running() => NotReady::PluginFallback(name),
            _ => continue,
        };
        if !reasons.contains(&reason) {
            reasons.push(reason);
        }
    }
    reasons
}
