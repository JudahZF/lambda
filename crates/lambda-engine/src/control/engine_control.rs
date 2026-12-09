//! The engine control state and its request handling.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lambda_model::{
    Change, ClockSource, CueId, CueParam, DirectTap, Edit, FxId, LoudnessTap, MAX_LOUDNESS_TAPS,
    MAX_PAYLOAD_BYTES, MAX_PLUGIN_STATE_BYTES, MAX_SHOW_STATE_BYTES, MAX_STREAM_CHANNELS,
    ModelError, ObjectRef, OutputSource, PacketTime, ParamRef, ParamSet, ParamValue, PluginState,
    PreampValue, Ramp, SendParam, Show, ShowId, Solo, SourceSide, Starter, StateHash, StateRef,
    StripRef, TalkbackParam,
};
use lambda_protocol::{
    Accepted, Aes67Support, Aes67Telemetry, Backend, Budget, Capabilities, Chunk, ClientHello,
    Delta, DspTime, EngineHello, EngineId, EngineKind, EngineMessage, Failure, FxMeters, FxSupport,
    GONIOMETER_PAIRS, Limit, LoudnessSupport, MAX_CHUNK, MAX_MESSAGE_BYTES, MeterFrame,
    MeterSupport, PROTOCOL_VERSION, PluginRequest, PresetRequest, RackReport, Reason, Refusal,
    RefusalReason, Rejected, Request, Response, Revision, RunId, SPECTRUM_BANDS, ShowRequest,
    Spectrum, SpectrumTap, StateMode, StateRefusal, Subscribe, Subscribed, TapLimit, Telemetry,
    Transaction,
};

use self::scenes::RecallEnd;
use super::groups;
use super::history::History;
use super::loudness::Metered;
use super::ramp::Ramps;
use super::spectrum::Analyser;
use super::{ClientId, METER_INTERVAL, Origin, Outgoing, Restart, TELEMETRY_INTERVAL};
use crate::cost::{self, Admission, BUS_PROFILES, CostModel, Policy};
use crate::engine::{EngineConfig, FxKinds};
use crate::plan::{
    IoChannels, Layout, METER_TAPS, MeterSource, ParamRecord, ParamSlot, Plan, PlanConfig, PlanId,
    SPECTRUM_TAPS,
};
use crate::rack::RackConfig;
use crate::runtime::RuntimeLink;
use crate::store::{Autosave, PresetStore, ShowStore, States, StoreError, Upload};

/// The most bytes that a snapshot response or a delta adds around the show
/// or the edits that it carries: the message, response and delta envelopes.
const ENVELOPE_BYTES: usize = 64;

/// The most bytes that the reference to a recall state adds to a delta or a
/// subscription's answer (key and `state-ref`: a 32-byte hash and a size).
/// The state itself goes by reference, so a recall of any size adds no
/// more to a message.
pub(crate) const RECALL_REF_BYTES: usize = 48;

/// The most bytes that one new parameter key adds to the show: a plug-in
/// parameter ID and its value in single precision, with room for a longer
/// map header.
const NEW_VALUE_BYTES: usize = 16;

/// The most bytes of all partial uploads of all clients together, by their
/// declared totals: one show and two states (architecture section 6).
pub const UPLOAD_BYTES: u64 = 288 * 1024 * 1024;

/// How long an upload may wait for its next chunk. Then it expires and
/// its bytes go.
pub const UPLOAD_EXPIRY: Duration = Duration::from_secs(30);

/// The limits that the engine guards. Tests make them small.
#[derive(Clone, Copy, Debug)]
struct Limits {
    /// One message: [`MAX_MESSAGE_BYTES`].
    message: usize,
    /// All partial uploads: [`UPLOAD_BYTES`].
    uploads: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            message: MAX_MESSAGE_BYTES,
            uploads: UPLOAD_BYTES,
        }
    }
}

/// What a change makes of the show, for the message guard.
enum After<'a> {
    /// A new structure: the show after it, and the edits and sets of its
    /// delta (none for a whole show: the snapshot is the larger one).
    Structure(&'a Show, &'a [Edit], &'a [ParamSet]),
    /// Parameter sets on the running show.
    Values(&'a [ParamSet]),
}

/// Proof that a change passed the message guard ([`EngineControl::guard`]):
/// the bound on the snapshot after it. Only the guard makes one, and every
/// commit takes one, so no path commits around the guard.
struct Fits(usize);

/// Where a change of edits and sets comes from: what it checks, what it
/// adds, and how it answers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    /// A client's `Transaction` or `Changes` request: its sets fan out to
    /// gang members and take the solo rule; a scene body that it names is
    /// checked. It answers `Accepted`.
    Client,
    /// A change that the engine in control committed: it applies as it
    /// came, with no fan-out and no solo rule (they are in it), and with
    /// the checks of a client's change. It answers `Accepted`.
    Leader,
    /// The engine's own change: a recall, a saved plug-in state, a rename.
    /// It commits as it is. It answers `Committed`.
    Engine,
}

/// What one client receives.
#[derive(Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each bool is one independent subscription"
)]
struct Client {
    state: bool,
    meters: Vec<StripRef>,
    telemetry: bool,
    /// The show or the preset file that the client uploads.
    upload: Transfer,
    /// The plug-in state that the client uploads.
    state_upload: Transfer,
    /// The preset file that the client exports.
    export: Export,
    /// FX detail meters, sorted.
    fx: Vec<FxId>,
    cue: bool,
    outputs: bool,
    /// The taps whose spectra the client wants, at most
    /// [`lambda_protocol::CLIENT_SPECTRA`].
    spectra: Vec<SpectrumTap>,
    /// The instance whose key the client listens to.
    listen: Option<FxId>,
    /// The cue bus of the client: its cue meter, key listen, clear solo
    /// and talkback dim act on it.
    cue_bus: CueId,
    /// True for the meters of the metered taps.
    loudness: bool,
    /// The metered tap whose goniometer the client wants.
    goniometer: Option<LoudnessTap>,
    /// The display text mark of each subscribed plug-in instance
    /// ([`crate::rack::RackHost::live`]).
    texts: HashMap<FxId, u64>,
}

/// One upload slot of a client: a show or a plug-in state.
#[derive(Debug, Default)]
enum Transfer {
    /// No upload.
    #[default]
    Idle,
    /// An upload in progress, and when its last chunk came.
    Open { upload: Upload, last: Instant },
    /// The upload had no chunk for [`UPLOAD_EXPIRY`]; its bytes went. The
    /// next chunk fails with `UploadExpired`.
    Expired,
}

impl Transfer {
    /// The bytes that the upload declared: its share of [`UPLOAD_BYTES`].
    fn reserved(&self) -> u64 {
        match self {
            Self::Open { upload, .. } => upload.total().unwrap_or(0),
            Self::Idle | Self::Expired => 0,
        }
    }
}

/// What a client uploads. A show and a preset file share one slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UploadKind {
    Show,
    State,
    Presets,
}

/// The preset file of a client's export, built at offset 0 and read chunk
/// by chunk, so a change of the store during the export does not mix two
/// files. `None`: the whole user library.
type Export = Option<(Option<lambda_model::PresetId>, Vec<u8>)>;

impl Client {
    /// True if the client gets meter frames.
    fn wants_meters(&self) -> bool {
        !self.meters.is_empty()
            || !self.fx.is_empty()
            || self.cue
            || self.outputs
            || !self.spectra.is_empty()
            || self.loudness
            || self.goniometer.is_some()
    }
}

/// What a change holds before it runs ([`EngineControl::hold`]).
struct Held {
    /// The talkback holder before the change.
    talker: Talker,
    /// The solo switches of the change: the cue bus and strip, and true
    /// for on.
    solos: Vec<((CueId, StripRef), bool)>,
}

/// Who holds talkback on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Talker {
    /// No client: talkback is off, or the host turned it on.
    Nobody,
    /// The client whose set turned it on.
    Client(ClientId),
    /// That client detached: the next tick turns talkback off.
    Gone,
}

/// The engine's control side. It owns the show and may allocate and do storage I/O.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each bool is one independent fact: AES67, a commit, output meters, following"
)]
pub struct EngineControl {
    engine: EngineId,
    run: RunId,
    show: Show,
    revision: Revision,
    structural: Revision,
    history: History,
    plan_config: PlanConfig,
    fx: FxKinds,
    aes67: bool,
    /// The renderer protocols that the host sends object positions in.
    renderers: Vec<lambda_model::RendererProtocol>,
    policy: Policy,
    costs: CostModel,
    backends: Vec<Backend>,
    /// The clock's own channels at the start ([`cost::clock_io`]): the
    /// runtime has I/O rings for them, and admission refuses a patch below
    /// `VIRTUAL_BASE` outside them.
    clock_io: IoChannels,
    link: RuntimeLink,
    /// Keeps every plan alive until the lead returns it.
    plans: VecDeque<Arc<Plan>>,
    /// Full plan rings never lose a committed graph. Retry in order.
    pending_plans: VecDeque<Arc<Plan>>,
    /// For each plan not yet installed, oldest first, the revision that the
    /// audio side runs until it installs: the revision when it was compiled
    /// ([`EngineControl::installed_revision`]).
    plan_revisions: VecDeque<(PlanId, Revision)>,
    next_plan: PlanId,
    admission: Admission,
    /// Startup rejection while the runtime runs the silence plan.
    unadmitted: Option<Vec<Reason>>,
    /// Startup alone must not overwrite the last saved show.
    committed: bool,
    clients: HashMap<ClientId, Client>,
    local_upload: Transfer,
    local_state_upload: Transfer,
    local_export: Export,
    /// The bytes of the plug-in states that the show names, and of recent
    /// ones. The show holds them by reference.
    states: States,
    /// The bound on the encoded running show: its wide length
    /// ([`lambda_model::cbor::wide_len`]) at the last structural commit,
    /// plus [`NEW_VALUE_BYTES`] for each parameter key that a set added
    /// since.
    bound: usize,
    limits: Limits,
    ramps: Ramps,
    waiting: Vec<ParamRecord>,
    /// The index in `waiting` of the record of each plan slot: a slot has
    /// one record, so a burst of sets finds it without a search.
    waiting_at: HashMap<(PlanId, ParamSlot), usize>,
    /// Input gain records that wait to go to the lead.
    gains: input_gains::InputGains,
    /// The ends of the recall ramps that run, each at its time. An engine
    /// that follows holds the leader's and applies none of them.
    recall_ends: Vec<RecallEnd>,
    /// True around the commit of a recall or of its end: its delta names
    /// the recall state after it.
    recall_changed: bool,
    /// The members of the DCAs that the change on its way removes, from the
    /// show before it: the commit ends their glides.
    removed_members: Vec<StripRef>,
    /// The end values of the last ramped recall that did not apply, for
    /// the host report ([`EngineControl::recall_fault`]).
    recall_fault: Option<lambda_protocol::RecallFault>,
    /// The host report holds `recall_fault` as it is now.
    fault_published: bool,
    /// The strips that glide to the membership of a recall, or hold their
    /// mute for its ramp.
    glides: groups::Glides,
    /// What the last recall changed, for Undo. Not in the show; the engine
    /// in control sends it to the engine that follows.
    undo: Option<lambda_protocol::UndoRecord>,
    store: Option<ShowStore>,
    /// The presets of the store, or the factory presets alone.
    presets: PresetStore,
    autosave: Option<Autosave>,
    /// The show requests whose jobs run on the storage thread.
    jobs: show_jobs::ShowJobs,
    /// The scene captures that run on the storage thread, by ticket.
    captures: HashMap<crate::store::Ticket, scene_jobs::CaptureWait>,
    /// The sends of recalled scenes that the host has not taken yet.
    /// Each with the scene's number at the recall.
    scene_sends: Vec<(lambda_model::SceneId, u16, Vec<scene_jobs::QueuedSend>)>,
    /// The messages that a full queue dropped, by scene (with its number
    /// at the recall), for the recall fault at the next take.
    dropped_sends: Vec<(lambda_model::SceneId, u16, usize)>,
    /// The running show instance, for the late completions of jobs.
    instance: show_jobs::ShowInstance,
    storage_failures: u64,
    last_storage_attempt: Option<Instant>,
    last_meters: Option<Instant>,
    last_telemetry: Option<Instant>,
    report_blocks: u64,
    report_time: Duration,
    report_pool_blocks: u64,
    report_busy: Vec<Duration>,
    tunnel_counters: Option<lambda_protocol::TunnelCounters>,
    aes67_telemetry: Option<Aes67Telemetry>,
    racks: Option<RackConfig>,
    /// The FX detail meters that any client asks for, sorted.
    meter_fx: Vec<FxId>,
    /// True if any client asks for the output meters.
    meter_outputs: bool,
    /// The different spectrum taps that clients ask for.
    spectrum_wanted: usize,
    analyser: Analyser,
    /// The meters of the metered taps of the show.
    metered: Metered,
    /// The key listen of each cue bus, by [`CueId::index`]: that of the
    /// first client in client order on that cue bus that asks.
    listens: [Option<FxId>; 2],
    /// Who holds talkback on. The holder's disconnect turns it off.
    talker: Talker,
    /// The client that turned each solo on, by cue bus and strip.
    soloists: HashMap<(CueId, StripRef), ClientId>,
    /// The solos of clients that went while solo in place was armed on
    /// their cue bus: the next tick turns them off.
    released: Vec<(CueId, StripRef)>,
    /// Why the engine did not keep the last state of each plug-in that it
    /// refused, for the plug-in's live state.
    refused_states: HashMap<FxId, StateRefusal>,
    /// This engine follows the engine in control of its protected group
    /// ([`EngineControl::set_following`]): its show changes only by
    /// [`EngineControl::follow`].
    following: bool,
}

impl EngineControl {
    /// Makes the control side with the first plan already installed.
    #[allow(clippy::too_many_lines, reason = "one line for each field")]
    pub(crate) fn new(
        config: EngineConfig,
        mut show: Show,
        link: RuntimeLink,
        plan: Arc<Plan>,
        admission: Admission,
        unadmitted: Option<Vec<Reason>>,
        clock_io: IoChannels,
    ) -> Self {
        let (autosave, storage_failures) = match config
            .store
            .as_ref()
            .map(|store| Autosave::start(store.clone()))
        {
            Some(Ok(autosave)) => (Some(autosave), 0),
            Some(Err(_)) => (None, 1),
            None => (None, 0),
        };
        let next_plan = PlanId(plan.id().0 + 1);
        // The undo record does not survive a restart, and a start never
        // plays a tone, opens talkback (the first plan starts both off) or
        // mutes the mix for solo in place. A start returns to live inputs
        // from a virtual soundcheck: nobody may be there to hear playback.
        show.pointers.undo = false;
        show.generator.on = false;
        show.talkback.on = false;
        show.cue.solo_in_place = false;
        show.cue_b.solo_in_place = false;
        show.end_soundcheck();
        let mut states = States::default();
        for state in show.states_mut() {
            states.take(state);
        }
        for bytes in show.scene_data.take().into_values() {
            states.keep(bytes);
        }
        states.retain(&show);
        let bound = lambda_model::cbor::wide_len(&show);
        let mut control = Self {
            engine: config.engine,
            run: RunId::generate(),
            show,
            revision: Revision::default(),
            structural: Revision::default(),
            history: History::new(config.history),
            plan_config: config.plan,
            fx: config.fx,
            aes67: config.aes67,
            renderers: Vec::new(),
            policy: config.policy,
            costs: config.costs,
            backends: config.backends,
            clock_io,
            link,
            plans: VecDeque::from([plan]),
            pending_plans: VecDeque::new(),
            plan_revisions: VecDeque::new(),
            next_plan,
            admission,
            unadmitted,
            committed: false,
            clients: HashMap::new(),
            local_upload: Transfer::Idle,
            local_state_upload: Transfer::Idle,
            local_export: None,
            states,
            bound,
            limits: Limits::default(),
            ramps: Ramps::default(),
            waiting: Vec::new(),
            waiting_at: HashMap::new(),
            gains: input_gains::InputGains::default(),
            recall_ends: Vec::new(),
            recall_changed: false,
            removed_members: Vec::new(),
            recall_fault: None,
            fault_published: false,
            glides: groups::Glides::default(),
            presets: config
                .store
                .as_ref()
                .map(ShowStore::presets)
                .unwrap_or_default(),
            undo: None,
            store: config.store,
            autosave,
            jobs: show_jobs::ShowJobs::default(),
            captures: HashMap::new(),
            scene_sends: Vec::new(),
            dropped_sends: Vec::new(),
            instance: show_jobs::ShowInstance::default(),
            storage_failures,
            last_storage_attempt: None,
            last_meters: None,
            last_telemetry: None,
            report_blocks: 0,
            report_time: Duration::ZERO,
            report_pool_blocks: 0,
            report_busy: Vec::new(),
            tunnel_counters: None,
            aes67_telemetry: None,
            racks: config.racks,
            meter_fx: Vec::new(),
            meter_outputs: false,
            spectrum_wanted: 0,
            analyser: Analyser::new(config.plan.rate),
            metered: Metered::new(config.plan.rate),
            listens: [None; 2],
            talker: Talker::Nobody,
            soloists: HashMap::new(),
            released: Vec::new(),
            refused_states: HashMap::new(),
            following: false,
        };
        // The show's metered taps run from the start, with no client.
        control.sync_metered();
        control
    }

    /// The engine hello. Capabilities follow on the host's link.
    pub fn hello(&self) -> EngineHello {
        EngineHello {
            version: PROTOCOL_VERSION,
            engine: self.engine,
            run: self.run,
        }
    }

    /// Checks a hello. The host checks pairing and supplies `authorized`.
    ///
    /// # Errors
    ///
    /// The major version differs, or the host did not authorize this client.
    pub fn accept_hello(
        &self,
        hello: ClientHello,
        authorized: bool,
    ) -> Result<EngineHello, Refusal> {
        let reason = if !PROTOCOL_VERSION.is_compatible(hello.version) {
            Some(RefusalReason::UnsupportedVersion)
        } else if !authorized {
            Some(RefusalReason::Unauthorized)
        } else {
            None
        };
        match reason {
            Some(reason) => Err(Refusal {
                version: PROTOCOL_VERSION,
                reason,
            }),
            None => Ok(self.hello()),
        }
    }

    /// Sets the I/O backends of the capabilities, when the host lists its
    /// devices again. Sends new capabilities to every client if they
    /// changed.
    pub fn set_backends(&mut self, backends: Vec<Backend>, out: &mut Vec<Outgoing>) {
        if self.backends != backends {
            self.backends = backends;
            self.publish_capabilities(out);
        }
    }

    /// Current PC engine limits, admitted use and declared latency.
    pub fn capabilities(&self) -> Capabilities {
        Capabilities {
            kind: EngineKind::Pc,
            rates: vec![self.plan_config.rate],
            block_frames: self.plan_config.block.get(),
            latency: self.latency(),
            backends: self.backends.clone(),
            fx: lambda_dsp::FxKind::ALL
                .iter()
                .filter(|&&kind| self.fx.contains(kind))
                .map(|&kind| FxSupport { kind, schema: 1 })
                .collect(),
            bus_profiles: BUS_PROFILES.to_vec(),
            workers: self.policy.pool.get(),
            budget: Budget {
                basis: self.costs.basis(),
                load: self.admission.load(),
            },
            direct_taps: DirectTap::ALL.to_vec(),
            aes67: self.aes67.then(|| Aes67Support {
                packet_times: PacketTime::ALL.to_vec(),
                max_payload: MAX_PAYLOAD_BYTES,
                max_channels: MAX_STREAM_CHANNELS,
            }),
            meters: Some(MeterSupport {
                fx: true,
                cue_and_outputs: true,
                spectrum_taps: u8::try_from(SPECTRUM_TAPS).unwrap_or(u8::MAX),
            }),
            key_lags: self
                .plans
                .back()
                .map_or_else(Vec::new, |plan| plan.key_lags()),
            plugin_editors: self.racks.as_ref().and_then(|racks| racks.editors),
            max_channel_delay_ms: lambda_dsp::base::MAX_ALIGNMENT_MS,
            bus_formats: crate::cost::BUS_FORMATS.to_vec(),
            renderers: self.renderers.clone(),
            loudness: Some(LoudnessSupport {
                taps: u8::try_from(MAX_LOUDNESS_TAPS).unwrap_or(u8::MAX),
                goniometer_pairs: u16::try_from(GONIOMETER_PAIRS).unwrap_or(u16::MAX),
            }),
            groups: (self.plans.back())
                .map_or_else(Vec::new, |plan| plan.group_latencies(self.receive_delay())),
            automix: self.fx.runs_automix(),
        }
    }

    /// The show. Continuous values hold ramp targets, not intermediate DSP values.
    pub fn show(&self) -> &Show {
        &self.show
    }

    /// The show document: the show with its plug-in states' bytes attached
    /// and its scene data filled (architecture section 6), for a file or
    /// for the next engine of a new session. [`EngineControl::show`] holds
    /// the states and the scene bodies by reference.
    pub fn document(&self) -> Show {
        let mut document = self.show.clone();
        for state in document.states_mut() {
            self.states.attach(state);
        }
        for reference in self.states.scene_names(&self.show) {
            if let Some(bytes) = self.states.bytes(&reference) {
                document.scene_data.put(reference, Arc::clone(bytes));
            }
        }
        document
    }

    /// Why the startup show does not fit, while the runtime runs silence.
    /// The host can show these reasons to clients. A fitting transaction or
    /// show load clears them. The control side always keeps the real show.
    pub fn unadmitted(&self) -> Option<&[Reason]> {
        self.unadmitted.as_deref()
    }

    /// The end values of the last ramped recall that did not apply: the
    /// show changed during the ramp. It lasts until the next recall, its
    /// undo or a show load.
    pub fn recall_fault(&self) -> Option<&lambda_protocol::RecallFault> {
        self.recall_fault.as_ref()
    }

    /// Why the host must start a new engine, or `None`. A committed rate
    /// change runs on the old plan until the host starts an engine at the
    /// show's rate.
    pub fn restart(&self) -> Option<Restart> {
        (self.show.rate != self.plan_config.rate).then_some(Restart::Rate(self.show.rate))
    }

    /// The revision of the show.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// The newest revision that the audio side runs: the revision when the
    /// oldest plan that the lead has not installed yet was compiled, or
    /// [`EngineControl::revision`] if it runs the newest plan (a parameter
    /// record reaches the audio at the next block). A plan with a strip
    /// fade installs some milliseconds after its commit (architecture
    /// section 5, "Recompile"). It reads the lead's installed plan ID, an
    /// atomic, so the audio path takes no lock. No allocation.
    ///
    /// Before the lead's first block nothing plays and a plan installs at
    /// once when the lead starts, so the result is the show revision.
    pub fn installed_revision(&self) -> Revision {
        let counters = self.link.counters();
        if counters.blocks == 0 {
            return self.revision;
        }
        let installed = counters.installed;
        (self.plan_revisions.iter())
            .find(|&&(plan, _)| plan > installed)
            .map_or(self.revision, |&(_, revision)| revision)
    }

    /// The run ID, new at each engine start.
    pub fn run(&self) -> RunId {
        self.run
    }

    /// One block plus the longest compensated path of the latest committed
    /// graph: the largest latency of its alignment groups. With the AES67
    /// clock, also the receive delay D: the host reads each received
    /// sample D after its media time.
    pub fn latency(&self) -> u32 {
        u32::from(self.plan_config.block.get())
            + self.plans.back().map_or(0, |plan| plan.latency())
            + self.receive_delay()
    }

    /// The AES67 receive delay D in frames with the AES67 clock, else 0.
    fn receive_delay(&self) -> u32 {
        match self.show.clock {
            ClockSource::Aes67 { .. } if self.aes67 => {
                self.show.aes67.delay.frames(self.plan_config.rate)
            }
            _ => 0,
        }
    }

    /// The plug-in racks of the latest committed graph, in strip order: their
    /// state and counters, for the host report. Empty without racks.
    pub fn racks(&self) -> Vec<RackReport> {
        self.plans
            .back()
            .map_or_else(Vec::new, |plan| plan.rack_reports())
    }

    /// The measured block time of each rack of the latest committed graph
    /// that holds one plug-in, by that plug-in: the 99th percentile of its
    /// last [`crate::rack::MEASURE_BLOCKS`] timed blocks. The host stores
    /// it as the plug-in's cost. Empty without racks.
    pub fn rack_measurements(&self) -> Vec<(FxId, std::time::Duration)> {
        self.plans
            .back()
            .map_or_else(Vec::new, |plan| plan.rack_measurements())
    }

    /// Autosave failures, including storage-thread start failures.
    pub fn autosave_failures(&self) -> u64 {
        self.storage_failures
            .saturating_add(self.autosave.as_ref().map_or(0, Autosave::failures))
    }

    /// Sends the acting fader and mute of each strip in `strips`, which no
    /// longer glides or holds.
    fn send_acting(&mut self, strips: &[StripRef], now: Instant) {
        if strips.is_empty() {
            return;
        }
        for &strip in strips {
            let current = |show: &Show, target: &ParamRef| self.current(show, target, now);
            let fader = ParamValue::Number(groups::acting_fader(&self.show, strip, &current));
            self.queue_record(groups::gain_param(strip, true), fader, now);
        }
        self.send_mutes(strips.to_vec(), now);
    }

    /// Sends the acting mute of each strip in `strips`, whose hold ended.
    fn send_mutes(&mut self, strips: Vec<StripRef>, now: Instant) {
        if strips.is_empty() {
            return;
        }
        for strip in strips {
            let muted = ParamValue::Switch(self.show.acting_mute(strip));
            self.queue_record(groups::gain_param(strip, false), muted, now);
        }
        self.send_params();
    }

    /// Handles a request. The host sends the response before the ordered `out` list.
    pub fn handle(
        &mut self,
        from: Origin,
        request: Request,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        match request {
            Request::Subscribe(subscribe) => self.subscribe(from, subscribe, now, out),
            Request::Transaction(transaction) => {
                self.transaction(transaction, Vec::new(), now, out)
            }
            // Start switches only what its preview showed. A Start while
            // the mode is on changes nothing, so it needs no check.
            Request::Soundcheck(true, shown)
                if !self.show.soundcheck.is_on() && shown != self.show.soundcheck_preview() =>
            {
                Response::Failed(Failure::PatchChanged)
            }
            Request::Soundcheck(on, _) => {
                let change = if on {
                    self.show.soundcheck_start()
                } else {
                    self.show.soundcheck_return()
                };
                let response = match change {
                    // The engine's own change: no gang fan-out, no solo rule.
                    Some((edits, sets)) => self.change(edits, sets, now, out, Source::Engine),
                    None => Response::Committed(self.revision),
                };
                if self.show.soundcheck.is_on() {
                    self.drop_waiting_sources(now, out);
                }
                // The answer names the last revision: the drop may commit
                // one more.
                match response {
                    Response::Committed(_) => Response::Committed(self.revision),
                    other => other,
                }
            }
            Request::AllSources(side) => self.all_sources(side, now, out),
            Request::Changes { transaction, sets } => {
                let held = self.hold(from, &sets);
                let response = self.transaction(transaction, sets, now, out);
                self.follow_holders(from, held, &response);
                response
            }
            Request::Set(mut sets) => {
                let held = self.hold(from, &sets);
                // Only a request fans out to gang members: a recall, its
                // undo and the engine's own sets do not.
                let linked = self.show.gang_sets(&sets);
                sets.extend(linked);
                let response = self.sets(sets, now, out);
                self.follow_holders(from, held, &response);
                response
            }
            Request::Show(request) => self.show_request(from, request, now, out),
            Request::Scene(request) => self.scene_request(request, now, out),
            Request::Plugin(request) => self.plugin_request(from, request, now, out),
            // The host's redundancy role answers these; an engine alone has
            // no role.
            Request::HandOver | Request::Peer(_) => Response::Failed(Failure::NotProtected),
            // The host answers these; an engine alone has no host.
            Request::Host(_) => Response::Failed(Failure::Unsupported),
            Request::Preset(request) => self.preset_request(from, request, now),
            Request::ClearSolo => {
                let sets = self.show.clear_solo(self.cue_of(from));
                if sets.is_empty() {
                    Response::Committed(self.revision)
                } else {
                    self.sets(sets, now, out)
                }
            }
            Request::Loudness(request) => {
                if self.metered.act(request.tap, request.action) {
                    // The new mark fences the action in the tap's frames.
                    for plan in &self.plans {
                        self.request_plan_meters(plan);
                    }
                    Response::Done
                } else {
                    Response::Failed(Failure::Unsupported)
                }
            }
        }
    }

    /// Applies a change that another engine committed: an engine of a
    /// protected group follows the engine in control this way
    /// (architecture section 8.8). Edits and a show need admission here; a
    /// show replaces the running show as a show load does. The change
    /// applies as it came, with no gang fan-out and no solo rule (the
    /// engine in control put them in it), and commits as one new revision
    /// of this engine, which goes to its own subscribers: a combined
    /// change stays one step.
    ///
    /// `recall` names the recall state that came with the change, in this
    /// engine's store (the follower fetched it as it fetches a scene
    /// body), and when it came: it takes the place of this engine's own
    /// (section 8.8, "Recalls"). A whole show installs with it as one value
    /// ([`EngineControl::install_show`]). Another change meets it before
    /// it applies, so the change's gains meet its glides and holds and the
    /// commit gives a new hold its basis as on the engine in control; a
    /// refused change puts this engine's state back. After a commit, each
    /// strip that held or glided before and does not now, or no longer
    /// holds as it did, gets its acting values, and a change that cleared
    /// the undo flag drops the undo record.
    pub fn follow(
        &mut self,
        change: Change,
        recall: Option<(StateRef, Instant)>,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        let state = match recall {
            Some((reference, at)) => {
                let bytes = self.states.bytes(&reference);
                match bytes
                    .map(|bytes| lambda_model::cbor::decode::<lambda_protocol::RecallState>(bytes))
                {
                    Some(Ok(state)) => Some((state, at)),
                    _ => return Response::Failed(Failure::StateNotFound),
                }
            }
            None => None,
        };
        let incoming = state.as_ref().map(|(state, at)| (state, *at));
        let response = match change {
            Change::Show(show) => self.install_show(*show, incoming, now, out),
            Change::Edits(edits) => self.follow_with(incoming, now, |control| {
                control.change(edits, Vec::new(), now, out, Source::Leader)
            }),
            Change::Combined { edits, sets } => self.follow_with(incoming, now, |control| {
                control.change(edits, sets, now, out, Source::Leader)
            }),
            Change::Sets(sets) => self.follow_with(incoming, now, |control| {
                let previous = control.previous(&sets, now);
                control.sets_from(sets, previous, now, out)
            }),
        };
        if matches!(response, Response::Committed(_) | Response::Accepted(_))
            && !self.show.pointers.undo
        {
            self.undo = None;
        }
        response
    }

    /// Applies a followed change (`apply`) with the recall state that came
    /// with it, if any: the state meets the change before it applies; a
    /// refusal puts this engine's state back; after a commit each strip
    /// that held or glided before and does not now, or no longer holds as
    /// it did, gets its acting values.
    fn follow_with(
        &mut self,
        incoming: Option<(&lambda_protocol::RecallState, Instant)>,
        now: Instant,
        apply: impl FnOnce(&mut Self) -> Response,
    ) -> Response {
        let kept = (
            self.recall_ends.clone(),
            self.glides.clone(),
            self.undo.clone(),
        );
        let before = self.glides.holds();
        if let Some((state, at)) = incoming {
            self.take_recall_state(state, at, false);
        }
        // A change that brings a recall state is a recall's (or its end's),
        // as on the engine in control: its fader sets end no glide.
        self.recall_changed = incoming.is_some();
        let response = apply(self);
        self.recall_changed = false;
        if matches!(response, Response::Committed(_) | Response::Accepted(_)) {
            let after = self.glides.holds();
            let left: Vec<StripRef> = (before.into_iter())
                .filter(|held| !after.contains(held))
                .map(|(strip, _)| strip)
                .collect();
            self.send_acting(&left, now);
        } else {
            (self.recall_ends, self.glides, self.undo) = kept;
        }
        response
    }

    /// Tells the engine that it follows the engine in control of its
    /// protected group, or no longer does. The host's redundancy role sets
    /// it at each pass. While it follows, nothing on this engine changes
    /// its show: a tick commits no set of its own (a gone client's talkback
    /// or solo, a recall's end, a plug-in window's value or saved state), a
    /// plug-in value or state that only this engine's plug-in reports goes
    /// back to the show's, and a state request keeps the show's state. The
    /// engine in control does each of these itself, and its deltas bring
    /// them. At the start of a follow, the work of this engine's own
    /// changes goes: the recall ends that wait, the undo record, the
    /// holders of talkback and solos. At its end (promotion), what a
    /// client of the other engine held goes to a safe state.
    pub fn set_following(&mut self, following: bool) {
        if following && !self.following {
            self.recall_ends.clear();
            self.undo = None;
            self.talker = Talker::Nobody;
            self.soloists.clear();
            self.released.clear();
        }
        // Promotion (a takeover or a hand-over): every client of the engine
        // that was in control is gone, and this engine cannot tell whose
        // talkback or solo it was. The next tick releases them as for a
        // client that detached: talkback off, and every solo off on a cue
        // bus whose solo in place is armed (it mutes the mix).
        if !following && self.following {
            self.talker = Talker::Gone;
            self.released = (CueId::ALL.into_iter())
                .filter(|&cue| self.show.cue_bus(cue).solo_in_place)
                .flat_map(|cue| {
                    let show = &self.show;
                    (show.strips()).map(move |strip| (cue, strip.strip_ref()))
                })
                .filter(|&(cue, strip)| self.show.solo(cue, strip) != Solo::Off)
                .collect();
        }
        // A takeover, or the start of following: no late commit of before.
        if following != self.following {
            self.instance = self.instance.next();
        }
        self.following = following;
    }

    /// Removes a client's subscriptions and upload. If the client turned
    /// talkback on, or turned solos on while solo in place is armed on
    /// their cue bus, the next [`EngineControl::tick`] turns them off: a
    /// lost link never leaves talkback open or the mix muted.
    pub fn disconnect(&mut self, client: ClientId) {
        if self.clients.remove(&client).is_some() {
            self.request_meters();
        }
        if self.talker == Talker::Client(client) {
            self.talker = Talker::Gone;
        }
        let show = &self.show;
        let released = &mut self.released;
        self.soloists.retain(|&(cue, strip), owner| {
            let mine = *owner == client;
            if mine && show.cue_bus(cue).solo_in_place {
                released.push((cue, strip));
            }
            !mine
        });
    }

    /// Retries rings, steps recalls, turns talkback and solo in place
    /// solos off after their client detached, reads meters and telemetry,
    /// and polls autosave.
    pub fn tick(&mut self, now: Instant, out: &mut Vec<Outgoing>) {
        let released: Vec<ParamSet> = (self.released.drain(..))
            .filter(|&(cue, strip)| self.show.solo(cue, strip) != Solo::Off)
            .map(|(cue, strip)| ParamSet {
                target: ParamRef::solo(cue, strip),
                value: ParamValue::Solo(Solo::Off),
                ramp: None,
            })
            .collect();
        if !released.is_empty() {
            self.sets(released, now, out);
        }
        if self.talker == Talker::Gone {
            self.talker = Talker::Nobody;
            if self.show.talkback.on {
                let off = ParamSet {
                    target: ParamRef::Talkback(TalkbackParam::On),
                    value: ParamValue::Switch(false),
                    ramp: None,
                };
                self.sets(vec![off], now, out);
            }
        }
        let returned = self.link.collect_returned();
        for _ in 0..returned {
            self.plans.pop_front();
        }
        let installed = self.link.installed();
        self.plan_revisions.retain(|&(plan, _)| plan > installed);
        self.analyser.drain(self.link.spectrum_rings());
        self.send_plans();
        let mut intermediate = Vec::new();
        self.ramps.step(now, |target, value| {
            intermediate.push((target, ParamValue::Number(value)));
        });
        for (target, value) in intermediate {
            self.queue_param(target, value, now);
        }
        // Before the recall ends: a glide that ends now lets their unmutes
        // through.
        self.step_glides(now);
        // An engine that follows holds a due end: the leader's delta of it
        // ends it here, or this engine applies it once it takes over.
        if !self.following {
            // One end at a time: the delta of each names the queue with the
            // ends that are still to come, also one due in this tick.
            while let Some(at) = (self.recall_ends.iter()).position(|end| now >= end.at) {
                let end = self.recall_ends.remove(at);
                self.end_recall(end, now, out);
            }
        }
        self.send_params();
        self.expire_uploads(now);
        self.send_input_gains();
        // After the parameters: the meters have a fixed amount of work.
        self.metered.drain(self.link.meter_rings());
        if interval_due(self.last_meters, now, METER_INTERVAL) {
            self.last_meters = Some(now);
            self.follow_plugins(now, out);
            self.publish_meters(out);
        }
        if interval_due(self.last_telemetry, now, TELEMETRY_INTERVAL) {
            self.last_telemetry = Some(now);
            self.publish_telemetry(out);
        }
        self.finish_show_jobs(now, out);
        self.poll_autosave(now);
    }

    /// Flushes autosave, then stops the runtime. The host joins the lead afterwards.
    pub fn shutdown(mut self) {
        self.stop();
    }

    /// Flushes autosave and stops the runtime. Safe to call before drop.
    pub fn stop(&mut self) {
        let document = self.states.document(&self.show);
        if let Some(autosave) = self.autosave.take() {
            autosave.flush(document.ok());
        } else if self.committed
            && let Some(store) = &self.store
            && let Ok(document) = document
        {
            // Retry persistence even if the OS could not start the storage thread.
            let _ = store.write_running(&lambda_model::cbor::encode(&document));
        }
        self.link.stop();
    }

    fn subscribe(
        &mut self,
        from: Origin,
        subscribe: Subscribe,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        let Origin::Client(client) = from else {
            return Response::Subscribed(Subscribed {
                revision: self.revision,
                snapshot: None,
                recall: None,
            });
        };
        let mut meters = subscribe.meters;
        meters.sort_unstable();
        meters.dedup();
        let mut fx = subscribe.fx;
        fx.sort_unstable();
        fx.dedup();
        let entry = self.clients.entry(client).or_default();
        entry.state = !matches!(subscribe.state, StateMode::Off);
        entry.meters = meters;
        entry.telemetry = subscribe.telemetry;
        entry.texts.retain(|id, _| fx.binary_search(id).is_ok());
        entry.fx = fx;
        entry.cue = subscribe.cue;
        entry.outputs = subscribe.outputs;
        entry.spectra = (subscribe.spectra.iter().copied())
            .take(lambda_protocol::CLIENT_SPECTRA)
            .collect();
        entry.listen = subscribe.listen;
        let moved = std::mem::replace(&mut entry.cue_bus, subscribe.cue_bus) != subscribe.cue_bus;
        entry.loudness = subscribe.loudness;
        entry.goniometer = subscribe.goniometer;
        self.request_meters();
        if moved && self.talker == Talker::Client(client) {
            // Dim on talkback moves with the talker's cue bus.
            for cue in CueId::ALL {
                let dim = self.show.acting_dim(cue, subscribe.cue_bus);
                let target = ParamRef::cue_param(cue, CueParam::Dim);
                self.queue_record(target, ParamValue::Switch(dim), now);
            }
            self.send_params();
        }
        let snapshot = match subscribe.state {
            StateMode::Off => None,
            StateMode::Since { run, revision } if run == self.run => {
                if let Some(deltas) = self.history.since(revision) {
                    out.extend(deltas.into_iter().map(|delta| Outgoing {
                        to: client,
                        message: EngineMessage::Delta(delta),
                    }));
                    None
                } else {
                    Some(Box::new(self.show.clone()))
                }
            }
            StateMode::Snapshot | StateMode::Since { .. } => Some(Box::new(self.show.clone())),
        };
        let recall = self.recall_state(now, true);
        let recall = (!recall.is_empty()).then(|| self.store_recall(&recall));
        Response::Subscribed(Subscribed {
            revision: self.revision,
            snapshot,
            recall,
        })
    }

    fn invalid(&self, error: ModelError) -> Response {
        Response::Invalid {
            revision: self.revision,
            error,
        }
    }

    /// The message guard, on every path that commits: refuses a change
    /// after which the snapshot, or its delta, could pass one message, so
    /// a client or the engine that follows could not subscribe or follow
    /// (architecture sections 6 and 8.2). A structural change measures the
    /// wide length of the show after it: every value at its widest. So a
    /// later parameter set that adds no key can never pass the bound, and
    /// costs no whole-show encode; a set that adds keys adds
    /// [`NEW_VALUE_BYTES`] for each. `objects` names what the operator
    /// must change.
    fn guard(
        &self,
        after: &After<'_>,
        objects: impl FnOnce() -> Vec<ObjectRef>,
    ) -> Result<Fits, Response> {
        let (bound, delta) = match after {
            After::Structure(show, edits, sets) => (
                lambda_model::cbor::wide_len(*show),
                lambda_model::cbor::encoded_len(edits) + lambda_model::cbor::encoded_len(sets),
            ),
            After::Values(sets) => (
                self.bound + NEW_VALUE_BYTES * new_keys(&self.show, sets).len(),
                lambda_model::cbor::encoded_len(sets),
            ),
        };
        // A set that adds no key keeps the bound: it cannot pass it, also
        // when a show from before this rule starts above it.
        let grows = matches!(after, After::Structure(..)) || bound > self.bound;
        let needed =
            if grows { bound.max(delta) } else { delta } + ENVELOPE_BYTES + RECALL_REF_BYTES;
        if needed <= self.limits.message {
            return Ok(Fits(bound));
        }
        let objects = match after {
            After::Structure(..) => objects(),
            After::Values(sets) => {
                let mut fx: Vec<ObjectRef> = (new_keys(&self.show, sets).into_iter())
                    .map(|(fx, _)| ObjectRef::Fx(fx))
                    .collect();
                fx.dedup();
                fx
            }
        };
        Err(Response::Rejected(Rejected {
            revision: self.revision,
            reasons: vec![Reason {
                limit: Limit::Message,
                needed: needed as u64,
                available: self.limits.message as u64,
                objects,
            }],
        }))
    }

    /// Checks a client's transaction, and the sets of a combined change,
    /// then applies them as one change.
    fn transaction(
        &mut self,
        transaction: Transaction,
        sets: Vec<ParamSet>,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        if transaction.base < self.structural || transaction.base > self.revision {
            return Response::Stale(self.revision);
        }
        // A host tells an operator's phantom power action by its own
        // transaction (architecture 8.10): sets make it not alone.
        let phantom = (transaction.edits.iter()).find_map(|edit| match edit {
            Edit::SetPreamp {
                preamp,
                value: PreampValue::Phantom(_),
            } => Some(*preamp),
            _ => None,
        });
        if let (Some(preamp), false) = (phantom, sets.is_empty()) {
            return self.invalid(ModelError::PhantomNotAlone(preamp));
        }
        if let Err(error) = lambda_model::check_phantom_alone(&transaction.edits) {
            return self.invalid(error);
        }
        // A client names states by reference, after an upload.
        let mut edits = transaction.edits;
        if (edits.iter_mut()).any(|edit| edit.states_mut().any(|state| state.bytes().is_some())) {
            return Response::Failed(Failure::Unsupported);
        }
        self.change(edits, sets, now, out, Source::Client)
    }

    /// The cue bus of the sender `from`: a client's choice, Cue A for the
    /// host.
    fn cue_of(&self, from: Origin) -> CueId {
        match from {
            Origin::Client(client) => self.clients.get(&client).map_or(CueId::A, |c| c.cue_bus),
            Origin::Local => CueId::A,
        }
    }

    /// The cue bus of the client that holds talkback on; Cue A for none.
    fn talker_cue(&self) -> CueId {
        match self.talker {
            Talker::Client(client) => self.cue_of(Origin::Client(client)),
            Talker::Nobody | Talker::Gone => CueId::A,
        }
    }

    /// Before a change from `from` runs: makes the sender of a talkback
    /// switch in `sets` the holder of talkback, so that dim on talkback
    /// acts on its cue bus. Returns the holder before and the solo switches
    /// of `sets`, for [`EngineControl::follow_holders`].
    fn hold(&mut self, from: Origin, sets: &[ParamSet]) -> Held {
        let talker = self.talker;
        if let Some(on) = talk_switch(sets) {
            self.talker = match from {
                Origin::Client(client) if on => Talker::Client(client),
                _ => Talker::Nobody,
            };
        }
        let solos = (sets.iter())
            .filter_map(|set| match (set.target.solo_strip(), set.value) {
                (Some(solo), ParamValue::Solo(value)) => Some((solo, value != Solo::Off)),
                _ => None,
            })
            .collect();
        Held { talker, solos }
    }

    /// After a change from `from`: keeps the new talkback holder if the
    /// change committed, else gives it back. A committed solo that a client
    /// turned on is that client's: if the client goes while solo in place
    /// is armed on that cue bus, the next tick turns the solo off.
    fn follow_holders(&mut self, from: Origin, held: Held, response: &Response) {
        if !matches!(response, Response::Committed(_) | Response::Accepted(_)) {
            self.talker = held.talker;
            return;
        }
        for (solo, on) in held.solos {
            match from {
                Origin::Client(client) if on => {
                    self.soloists.insert(solo, client);
                }
                _ => {
                    self.soloists.remove(&solo);
                }
            }
        }
    }

    /// Applies the engine's own `edits` alone.
    fn edits(&mut self, edits: Vec<Edit>, now: Instant, out: &mut Vec<Outgoing>) -> Response {
        self.change(edits, Vec::new(), now, out, Source::Engine)
    }

    /// Applies `edits`, then `sets` on the show after them, as one change
    /// and one revision: `Change::Combined` when both are there. A scene
    /// recall commits its edits, sets and pointers this way with
    /// [`Source::Engine`]. A refusal keeps no state that the edits named
    /// but the show does not.
    fn change(
        &mut self,
        edits: Vec<Edit>,
        sets: Vec<ParamSet>,
        now: Instant,
        out: &mut Vec<Outgoing>,
        source: Source,
    ) -> Response {
        let response = self.try_change(edits, sets, now, out, source);
        if !matches!(response, Response::Accepted(_) | Response::Committed(_)) {
            self.states.retain(&self.show);
        }
        response
    }

    /// Checks, admits and commits the edits and the sets together, as one
    /// delta, or changes nothing. One plan, compiled for the show after
    /// both, covers them.
    #[allow(
        clippy::too_many_lines,
        reason = "the checks, the plan and the commit of one change, in order"
    )]
    fn try_change(
        &mut self,
        edits: Vec<Edit>,
        sets: Vec<ParamSet>,
        now: Instant,
        out: &mut Vec<Outgoing>,
        source: Source,
    ) -> Response {
        let checked = source != Source::Engine;
        let mut edits = match self.scene_edits(edits, checked) {
            Ok(edits) => edits,
            Err(response) => return response,
        };
        let mut sets = sets;
        for state in edits.iter_mut().flat_map(Edit::states_mut) {
            if !self.states.take(state) {
                return Response::Failed(Failure::StateNotFound);
            }
        }
        let mut candidate = self.show.clone();
        if let Err(error) = candidate.apply_in_place(&edits) {
            return self.invalid(error);
        }
        if edits.iter().any(|edit| matches!(edit, Edit::PutScene(_)))
            && let Err(error) = self.check_scene_bytes(&candidate)
        {
            return self.invalid(error);
        }
        // A followed change holds the pointer edit of the leader's record.
        let undo_lost = source != Source::Leader && self.undo_lost(&mut candidate, &mut edits);
        if !sets.is_empty() {
            if source == Source::Client {
                // A client's sets fan out to gang members, as a set does.
                sets.extend(candidate.gang_sets(&sets));
                sets.extend(candidate.solo_rule(&sets));
            }
            if let Err(error) = candidate.apply_sets(&sets) {
                return self.invalid(error);
            }
        }
        let fits = match self.guard(&After::Structure(&candidate, &edits, &sets), || {
            let mut objects = added_objects(&self.show, &candidate);
            objects.extend(edits.iter().filter_map(|edit| match edit {
                Edit::SetPluginState { fx, .. } => Some(ObjectRef::Fx(*fx)),
                _ => None,
            }));
            objects.sort_unstable();
            objects.dedup();
            objects
        }) {
            Ok(fits) => fits,
            Err(response) => return response,
        };
        // Edits that only change the metered taps or their marks never plan,
        // even for a show that is not admitted: the taps reach the DSP side
        // as requests, like the analyser's.
        let meters = !edits.is_empty()
            && (edits.iter()).all(|edit| {
                matches!(
                    edit,
                    Edit::SetLoudnessTap { .. } | Edit::SetLoudnessMarks(_)
                )
            });
        let replan = (!meters && (self.unadmitted.is_some() || edits.iter().any(needs_plan)))
            || sets.iter().any(|set| self.retaps(set));
        // A new receive delay changes the declared latency, not the plan.
        let previous_capabilities = (replan
            || edits
                .iter()
                .any(|edit| matches!(edit, Edit::SetReceiveDelay(_))))
        .then(|| self.capabilities());
        if replan {
            let mut objects = added_objects(&self.show, &candidate);
            if objects.is_empty() {
                objects = touched_objects(&edits, &self.show);
            }
            if let Err(reasons) = self.compile(&candidate, &objects, now) {
                return self.rejected(reasons);
            }
        }
        let previous = self.previous(&sets, now);
        let before = std::mem::replace(&mut self.show, candidate);
        // The members of each removed DCA, from the show before the edit,
        // for the commit's glide rule.
        self.removed_members = (edits.iter())
            .filter_map(|edit| match edit {
                Edit::RemoveGroup(lambda_model::GroupRef::Dca(id)) => before.dca(*id).ok(),
                _ => None,
            })
            .flat_map(|dca| dca.members.iter().copied())
            .collect();
        if checked {
            self.sync_plugins(&before);
        }
        if undo_lost {
            self.undo = None;
        }
        for edit in &edits {
            if let Edit::SetPluginState { fx, .. } = edit {
                self.refused_states.remove(fx);
            }
        }
        let show = &self.show;
        self.refused_states.retain(|fx, _| show.fx(*fx).is_ok());
        if !replan {
            // A member edit changes fader and mute targets, not the plan.
            let changes =
                groups::changed_gains(&before, &self.show, self.talker_cue(), |show, target| {
                    self.current(show, target, now)
                });
            for (target, value) in changes {
                self.queue_record(target, value, now);
            }
        }
        // After the gains: a set's ramp starts from its previous value.
        self.run_sets(&sets, previous, now);
        self.send_params();
        // One revision for every listener: a takeover between two
        // revisions can never show half of one action.
        let change = match (edits.is_empty(), sets.is_empty()) {
            (_, true) => Change::Edits(edits),
            (true, false) => Change::Sets(sets),
            (false, false) => Change::Combined { edits, sets },
        };
        self.commit(fits, change, now, out);
        if let Some(previous) = previous_capabilities
            && previous != self.capabilities()
        {
            self.publish_capabilities(out);
        }
        if checked {
            Response::Accepted(Accepted {
                revision: self.revision,
                load: self.admission.load(),
                latency: self.latency(),
            })
        } else {
            Response::Committed(self.revision)
        }
    }

    /// Recompiles the running show so that new rack runtimes apply: the
    /// host calls it after a catalogue change, a dead port, a port move or
    /// a new VM generation. The compiler asks the host for every rack's
    /// runtime again ([`RackHost::runtime`](crate::rack::RackHost::runtime));
    /// a rack whose runtime kind or epoch changed gets a new lane, and the
    /// others keep theirs. It never changes the show or the revision.
    ///
    /// The result is the admission of the recompiled show. On a refusal the
    /// running plan stays. The engine does not know which runtimes add
    /// load: when the host needs a recompile that cannot be refused, it
    /// must answer only runtimes that do not add load (a new epoch, a
    /// change to none) and keep its promotions (none to Linux or VM) for a
    /// later recompile. A recompile of a show that the engine did not admit
    /// at start can admit it.
    ///
    /// # Errors
    ///
    /// All failing limits, as for a transaction.
    pub fn recompile_racks(
        &mut self,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Result<(), Vec<Reason>> {
        let previous_capabilities = self.capabilities();
        let show = self.show.clone();
        self.compile(&show, &[], now)?;
        if previous_capabilities != self.capabilities() {
            self.publish_capabilities(out);
        }
        Ok(())
    }

    fn rejected(&self, reasons: Vec<Reason>) -> Response {
        Response::Rejected(Rejected {
            revision: self.revision,
            reasons,
        })
    }

    /// Compiles only after admission. The plan chain also covers ring backpressure.
    ///
    /// A runtime has one rate. A show at another rate gets only the hard caps
    /// at that rate and no plan: the old plan runs until the host restarts the
    /// engine ([`EngineControl::restart`]).
    fn compile(
        &mut self,
        candidate: &Show,
        added: &[ObjectRef],
        now: Instant,
    ) -> Result<(), Vec<Reason>> {
        let Some((layout, dsp_show, admission)) = self.admit(candidate, added, now)? else {
            return Ok(());
        };
        let plan = Arc::new(Plan::build(
            self.next_plan,
            layout,
            &dsp_show,
            admission.workers,
            self.plans.back().map(AsRef::as_ref),
            self.racks.as_mut().map(|racks| &mut *racks.host),
        ));
        self.request_plan_meters(&plan);
        self.next_plan.0 += 1;
        self.admission = admission;
        self.unadmitted = None;
        self.waiting.clear();
        self.waiting_at.clear();
        // The audio side runs the current revision until this plan
        // installs: also for a recompile, which commits no revision.
        self.plan_revisions.push_back((plan.id(), self.revision));
        self.plans.push_back(Arc::clone(&plan));
        self.pending_plans.push_back(plan);
        self.send_plans();
        Ok(())
    }

    /// Admits `candidate` as [`EngineControl::compile`] does, with no plan
    /// built and nothing kept: the layout, the show that the plan runs (at
    /// the current ramp values, with the states' bytes) and the admission.
    /// `None` for a show at another rate, which gets only the hard caps.
    fn admit(
        &mut self,
        candidate: &Show,
        added: &[ObjectRef],
        now: Instant,
    ) -> Result<Option<(Layout, Show, Admission)>, Vec<Reason>> {
        if candidate.rate != self.plan_config.rate {
            let plan = PlanConfig {
                rate: candidate.rate,
                ..self.plan_config
            };
            let mut layout = Layout::new(candidate, plan, self.fx);
            if let Some(racks) = &mut self.racks {
                layout.ask_runtimes(candidate, &mut *racks.host);
            }
            let costs = CostModel::free(plan.rate, plan.block);
            return cost::admit_layout(
                candidate,
                &mut layout,
                &costs,
                self.clock_io,
                self.policy,
                self.aes67,
                self.racks.as_ref().map(|racks| &racks.rules),
            )
            .map(|_| None);
        }
        // Layout holds install targets too, so it must start from the
        // acting state: the ramps, glides and holds as they are now. Racks
        // open with their states' bytes: the change took them into the
        // store.
        let mut dsp_show = candidate.clone();
        for state in dsp_show.states_mut() {
            self.states.attach(state);
        }
        let acting = self.write_acting(&mut dsp_show, now);
        let mut layout = Layout::new(&dsp_show, self.plan_config, self.fx);
        for (target, value) in acting {
            layout.set_value(&target, self.glides.apply(&target, value, now));
        }
        layout.set_talker(&dsp_show, self.talker_cue());
        if let Some(racks) = &mut self.racks {
            layout.ask_runtimes(&dsp_show, &mut *racks.host);
        }
        let admission = match cost::admit_layout(
            candidate,
            &mut layout,
            &self.costs,
            self.clock_io,
            self.policy,
            self.aes67,
            self.racks.as_ref().map(|racks| &racks.rules),
        ) {
            Ok(admission) => admission,
            Err(mut reasons) => {
                for reason in &mut reasons {
                    if reason.limit == Limit::DspBudget {
                        reason.objects = added.to_vec();
                    }
                }
                return Err(reasons);
            }
        };
        Ok(Some((layout, dsp_show, admission)))
    }

    fn commit(&mut self, Fits(bound): Fits, change: Change, now: Instant, out: &mut Vec<Outgoing>) {
        self.bound = bound;
        self.committed = true;
        self.revision = self.revision.next();
        if matches!(
            &change,
            Change::Edits(_) | Change::Combined { .. } | Change::Show(_)
        ) {
            self.structural = self.revision;
            self.states.retain(&self.show);
        }
        // After every commit, on every engine: the one rule of the holds,
        // and a client's fader set ends the glides that it touches (not a
        // recall's own sets: their change names a recall state). Before the
        // recall state is made, so it holds none that this commit ended.
        let mut ended = self.glides.end_changed(&self.show);
        if !self.recall_changed
            && let Change::Sets(sets) | Change::Combined { sets, .. } = &change
        {
            ended.extend(self.glides.end_faders(&self.show, sets));
        }
        // An operator's DCA membership edit ends the glides that it touches:
        // of a removed DCA, those of its members.
        let removed = std::mem::take(&mut self.removed_members);
        if !self.recall_changed
            && let Change::Edits(edits) | Change::Combined { edits, .. } = &change
        {
            let mut strips = removed;
            strips.extend(edits.iter().filter_map(|edit| match edit {
                Edit::SetMember {
                    group: lambda_model::GroupRef::Dca(_),
                    strip,
                    ..
                } => Some(*strip),
                _ => None,
            }));
            ended.extend(self.glides.end_strips(&strips));
        }
        self.send_acting(&ended, now);
        // The recall state goes with a change that started or ended a
        // recall, and with a whole show, which would else clear it on the
        // engine that follows (a Save as keeps the running recall).
        let show = matches!(change, Change::Show(_));
        let recall = if self.recall_changed {
            Some(self.recall_state(now, false))
        } else {
            show.then(|| self.recall_state(now, true))
                .filter(|state| !state.is_empty())
        };
        let delta = Delta {
            revision: self.revision,
            change,
            recall: recall.map(|state| self.store_recall(&state)),
        };
        self.history.push(delta.clone());
        let mut clients: Vec<_> = self
            .clients
            .iter()
            .filter_map(|(&id, client)| client.state.then_some(id))
            .collect();
        clients.sort_unstable();
        out.extend(clients.into_iter().map(|to| Outgoing {
            to,
            message: EngineMessage::Delta(delta.clone()),
        }));
        if let Some(autosave) = &mut self.autosave {
            autosave.committed(now);
        }
        self.sync_metered();
    }

    /// Puts `state` in the store, where a client fetches it by reference
    /// (a delta or a subscription's answer names it).
    fn store_recall(&mut self, state: &lambda_protocol::RecallState) -> StateRef {
        self.states.put(lambda_model::cbor::encode(state).into())
    }

    fn publish_capabilities(&self, out: &mut Vec<Outgoing>) {
        let capabilities = self.capabilities();
        out.extend(self.client_ids().into_iter().map(|to| Outgoing {
            to,
            message: EngineMessage::Capabilities(Box::new(capabilities.clone())),
        }));
    }

    /// "All channels to `side`", resolved now from the running show
    /// ([`Show::all_to`]): so a request that a client made from an older
    /// copy cannot switch a source in a virtual soundcheck that started
    /// since. Scene actions use it too.
    pub(super) fn all_sources(
        &mut self,
        side: SourceSide,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        if self.show.soundcheck.is_on() {
            return Response::Failed(Failure::Soundcheck);
        }
        let sets = self.show.all_to(side);
        if sets.is_empty() {
            return Response::Committed(self.revision);
        }
        self.sets(sets, now, out)
    }

    fn sets(&mut self, mut sets: Vec<ParamSet>, now: Instant, out: &mut Vec<Outgoing>) -> Response {
        let solo_rule = self.show.solo_rule(&sets);
        sets.extend(solo_rule);
        let previous = self.previous(&sets, now);
        self.sets_from(sets, previous, now, out)
    }

    /// The value of each target of `sets` now, where a ramp starts: a
    /// running ramp's value, else the show's.
    fn previous(&self, sets: &[ParamSet], now: Instant) -> Vec<Option<ParamValue>> {
        sets.iter()
            .map(|set| {
                self.ramps
                    .value(&set.target, now)
                    .map(ParamValue::Number)
                    .or_else(|| self.show.known_value(&set.target))
            })
            .collect()
    }

    /// True if `set` moves the alignment, so it needs a new plan, not a
    /// record for the old one: a send tap change that moves the send in
    /// time (architecture section 5, "Pre-fader point"), or a preamp model
    /// that turns on or off (its latency comes or goes). A set that keeps
    /// the value changes nothing and needs none.
    fn retaps(&self, set: &ParamSet) -> bool {
        match set.target {
            ParamRef::Send {
                from,
                to,
                param: SendParam::Tap,
            } => {
                self.show.known_value(&set.target) != Some(set.value)
                    && (self.plans.back()).is_some_and(|plan| plan.tap_moves_alignment(from, to))
            }
            ParamRef::Preamp(channel, param) if param == lambda_model::PREAMP_PARAMS[0].id => {
                let on = |value: Option<ParamValue>| matches!(value, Some(ParamValue::Number(model)) if model != 0.0);
                on(self.show.known_value(&set.target)) != on(Some(set.value))
                    && self.show.channel(channel).is_ok()
            }
            _ => false,
        }
    }

    /// The object that a set which [`Self::retaps`] moves in time: the
    /// sending strip, or the channel of a preamp model.
    pub(super) fn retapped(set: &ParamSet) -> Option<StripRef> {
        match set.target {
            ParamRef::Send { from, .. } => Some(from),
            ParamRef::Preamp(channel, _) => Some(StripRef::Channel(channel)),
            _ => None,
        }
    }

    /// Commits parameter sets. A tap change that moves the alignment
    /// builds and admits its new plan first; when that plan does not
    /// build, the sets are refused with the reasons and nothing changes.
    fn sets_from(
        &mut self,
        sets: Vec<ParamSet>,
        previous: Vec<Option<ParamValue>>,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        if let Err(error) = self.show.check_sets(&sets) {
            return self.invalid(error);
        }
        let fits = match self.guard(&After::Values(&sets), Vec::new) {
            Ok(fits) => fits,
            Err(response) => return response,
        };
        let retaps: Vec<StripRef> = (sets.iter())
            .filter(|set| self.retaps(set))
            .filter_map(Self::retapped)
            .collect();
        let replan = !retaps.is_empty() && self.restart().is_none();
        let previous_capabilities = replan.then(|| self.capabilities());
        // A solo, a cue switch or talkback can change the acting mutes (solo
        // in place), the acting solos (input priority) and the cue dims.
        let monitoring = (sets.iter())
            .any(|set| set.target.cue().is_some() || matches!(set.target, ParamRef::Talkback(_)));
        let before = monitoring.then(|| self.show.clone());
        if replan {
            let mut candidate = self.show.clone();
            if let Err(error) = candidate.apply_sets(&sets) {
                return self.invalid(error);
            }
            let objects: Vec<ObjectRef> = retaps.into_iter().map(ObjectRef::from).collect();
            if let Err(reasons) = self.compile(&candidate, &objects, now) {
                return self.rejected(reasons);
            }
            self.show = candidate;
        } else if let Err(error) = self.show.apply_sets(&sets) {
            return self.invalid(error);
        }
        if let Some(before) = before {
            let changes =
                groups::changed_gains(&before, &self.show, self.talker_cue(), |show, target| {
                    self.current(show, target, now)
                });
            for (target, value) in changes {
                self.queue_record(target, value, now);
            }
        }
        // After the compile: the records go to the newest plan.

        self.run_sets(&sets, previous, now);

        self.send_params();
        self.commit(fits, Change::Sets(sets), now, out);
        if let Some(previous) = previous_capabilities
            && previous != self.capabilities()
        {
            self.publish_capabilities(out);
        }
        Response::Committed(self.revision)
    }

    /// Sends committed `sets` to the plan: each ends the ramp or recall
    /// on its target, then starts its own ramp from `previous` or goes at
    /// once.
    fn run_sets(&mut self, sets: &[ParamSet], previous: Vec<Option<ParamValue>>, now: Instant) {
        for (set, previous) in sets.iter().zip(previous) {
            self.cancel_target(&set.target);
            if let (Some(ramp), Some(ParamValue::Number(from)), ParamValue::Number(to)) =
                (set.ramp, previous, set.value)
                && ramp != Ramp::ZERO
            {
                self.ramps.start(
                    set.target,
                    from,
                    to,
                    Duration::from_millis(u64::from(ramp.ms())),
                    now,
                );
                self.queue_param(set.target, ParamValue::Number(from), now);
            } else {
                self.queue_param(set.target, set.value, now);
            }
        }
    }

    fn cancel_target(&mut self, target: &ParamRef) {
        self.ramps.cancel(target);
        for end in &mut self.recall_ends {
            end.sets.retain(|set| &set.target != target);
        }
        self.recall_ends.retain(|end| !end.sets.is_empty());
    }

    /// The value of the fader `target` of `show` now: a running ramp's
    /// value, else the show's. `-inf` for a target that is not a number.
    fn current(&self, show: &Show, target: &ParamRef, now: Instant) -> f32 {
        self.ramps
            .value(target, now)
            .unwrap_or_else(|| match show.param(target) {
                Ok((ParamValue::Number(value), _)) => value,
                _ => f32::NEG_INFINITY,
            })
    }

    /// Queues the plan targets of one model value: a group value goes to
    /// its members' faders and mutes, a strip's fader and mute take its
    /// groups (see [`groups::dsp_targets`]).
    fn queue_param(&mut self, target: ParamRef, value: ParamValue, now: Instant) {
        let targets =
            groups::dsp_targets(&self.show, target, value, self.talker_cue(), |show, t| {
                self.current(show, t, now)
            });
        for (target, value) in targets {
            self.queue_record(target, value, now);
        }
    }

    /// Sends the fader of each gliding strip about every ramp step, and
    /// its last fader and mute when its glide ends.
    fn step_glides(&mut self, now: Instant) {
        for (strip, finished) in self.glides.step(now) {
            let current = |show: &Show, target: &ParamRef| self.current(show, target, now);
            let fader = groups::acting_fader(&self.show, strip, &current);
            let muted = self.show.acting_mute(strip);
            self.queue_record(
                groups::gain_param(strip, true),
                ParamValue::Number(fader),
                now,
            );
            if finished {
                self.queue_record(
                    groups::gain_param(strip, false),
                    ParamValue::Switch(muted),
                    now,
                );
            }
        }
    }

    /// Queues one plan record. A gliding strip's fader and mute take its
    /// glide ([`groups::Glides::apply`]).
    fn queue_record(&mut self, target: ParamRef, value: ParamValue, now: Instant) {
        let value = self.glides.apply(&target, value, now);
        if let (ParamRef::Plugin(fx, param), ParamValue::Number(value), Some(racks)) =
            (target, value, &mut self.racks)
        {
            // The worker owns plug-in values; the host sends them there.
            racks.host.set_value(fx, param, value);
            return;
        }
        let Some(plan) = self.plans.back() else {
            return;
        };
        let Some(slot) = plan.param_slot(&target) else {
            return;
        };
        let record = ParamRecord {
            plan: plan.id(),
            slot,
            value,
        };
        match self.waiting_at.entry((record.plan, record.slot)) {
            Entry::Occupied(at) => self.waiting[*at.get()] = record,
            Entry::Vacant(at) => {
                at.insert(self.waiting.len());
                self.waiting.push(record);
            }
        }
    }

    fn send_plans(&mut self) {
        while let Some(plan) = self.pending_plans.pop_front() {
            if let Err(plan) = self.link.send_plan(plan) {
                self.pending_plans.push_front(plan);
                break;
            }
        }
    }

    fn send_params(&mut self) {
        // Keep records of unsent plans on the control side, not in front of older records.
        let unsent = &self.pending_plans;
        self.waiting.retain(|record| {
            unsent.iter().any(|plan| plan.id() == record.plan)
                || self.link.send_param(*record).is_err()
        });
        self.waiting_at.clear();
        (self.waiting_at).extend(
            (self.waiting.iter().enumerate()).map(|(at, record)| ((record.plan, record.slot), at)),
        );
    }

    fn plugin_request(
        &mut self,
        from: Origin,
        request: PluginRequest,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        let fx = match request {
            PluginRequest::Catalog => {
                return Response::Plugins(
                    self.racks
                        .as_mut()
                        .map_or_else(Vec::new, |racks| racks.host.catalog()),
                );
            }
            PluginRequest::PutState(chunk) => return self.put_state_chunk(from, chunk, now),
            PluginRequest::GetState { state, offset } => return self.state_chunk(&state, offset),
            PluginRequest::Params(fx)
            | PluginRequest::State(fx)
            | PluginRequest::OpenEditor(fx)
            | PluginRequest::CloseEditor(fx) => fx,
            // The host's editor stream answers these before the engine.
            PluginRequest::Picture { .. }
            | PluginRequest::StopPicture
            | PluginRequest::Input(..) => {
                return Response::Failed(Failure::Unsupported);
            }
        };
        let data = match self.show.fx(fx) {
            Ok(instance) => instance.plugin.as_deref().cloned(),
            Err(error) => return self.invalid(error),
        };
        let Some(data) = data else {
            return self.invalid(ModelError::PluginData(fx));
        };
        match request {
            PluginRequest::OpenEditor(_) | PluginRequest::CloseEditor(_) => {
                let open = matches!(request, PluginRequest::OpenEditor(_));
                let running = self.plans.back().is_some_and(|plan| plan.runs_plugin(fx));
                let sent = self
                    .racks
                    .as_mut()
                    .filter(|racks| racks.editors.is_some() && running)
                    .is_some_and(|racks| racks.host.editor(fx, open));
                if sent {
                    Response::Done
                } else {
                    Response::Failed(Failure::Unsupported)
                }
            }
            PluginRequest::Params(_) => self
                .racks
                .as_mut()
                .and_then(|racks| racks.host.params(fx, &data.plugin))
                .map_or(
                    Response::Failed(Failure::Unsupported),
                    Response::PluginParams,
                ),
            PluginRequest::State(_) => {
                let running = self.plans.back().is_some_and(|plan| plan.runs_plugin(fx));
                let saved = self
                    .racks
                    .as_mut()
                    .filter(|_| running)
                    .and_then(|racks| racks.host.save_state(fx))
                    .map(PluginState::new);
                match saved {
                    // An engine that follows keeps the show's state.
                    Some(state) if state != data.state && !self.following => {
                        let named = state.reference().map(PluginState::named);
                        match self.keep_state(fx, state, now, out) {
                            Response::Committed(_) => {
                                Response::PluginState(named.unwrap_or_default())
                            }
                            refused => refused,
                        }
                    }
                    _ => Response::PluginState(data.state),
                }
            }
            PluginRequest::Catalog
            | PluginRequest::PutState(_)
            | PluginRequest::GetState { .. }
            | PluginRequest::Picture { .. }
            | PluginRequest::StopPicture
            | PluginRequest::Input(..) => Response::Failed(Failure::Unsupported),
        }
    }

    /// Takes the next chunk of a client's state upload. After the last one
    /// the state is in the store, and the answer names it.
    fn put_state_chunk(&mut self, from: Origin, chunk: Chunk, now: Instant) -> Response {
        match self.upload(from, UploadKind::State, chunk, now) {
            Ok(Some(bytes)) => {
                Response::PluginState(PluginState::named(self.states.put(bytes.into())))
            }
            Ok(None) => Response::Done,
            Err(failure) => Response::Failed(failure),
        }
    }

    /// The upload slot of `kind` of `from`.
    fn transfer(&mut self, from: Origin, kind: UploadKind) -> &mut Transfer {
        match (from, kind) {
            (Origin::Client(client), UploadKind::Show | UploadKind::Presets) => {
                &mut self.clients.entry(client).or_default().upload
            }
            (Origin::Client(client), UploadKind::State) => {
                &mut self.clients.entry(client).or_default().state_upload
            }
            (Origin::Local, UploadKind::Show | UploadKind::Presets) => &mut self.local_upload,
            (Origin::Local, UploadKind::State) => &mut self.local_state_upload,
        }
    }

    /// Every upload slot.
    fn transfers(&mut self) -> impl Iterator<Item = &mut Transfer> {
        (self.clients.values_mut())
            .flat_map(|client| [&mut client.upload, &mut client.state_upload])
            .chain([&mut self.local_upload, &mut self.local_state_upload])
    }

    /// Expires each upload that had no chunk for [`UPLOAD_EXPIRY`].
    fn expire_uploads(&mut self, now: Instant) {
        for transfer in self.transfers() {
            if let Transfer::Open { last, .. } = transfer
                && now.saturating_duration_since(*last) >= UPLOAD_EXPIRY
            {
                *transfer = Transfer::Expired;
            }
        }
    }

    /// Takes the next chunk of an upload of `from`: a show or a state, one
    /// of each per client. Offset zero starts a fresh upload (also after a
    /// failed one), if every client's uploads, by their declared totals,
    /// stay within [`UPLOAD_BYTES`]. The whole upload after its last chunk.
    fn upload(
        &mut self,
        from: Origin,
        kind: UploadKind,
        chunk: Chunk,
        now: Instant,
    ) -> Result<Option<Vec<u8>>, Failure> {
        let limit = self.limits.uploads;
        let reserved: u64 = self.transfers().map(|transfer| transfer.reserved()).sum();
        let transfer = self.transfer(from, kind);
        if chunk.offset == 0 {
            let others = reserved - transfer.reserved();
            if others.saturating_add(chunk.total) > limit {
                *transfer = Transfer::Idle;
                return Err(Failure::UploadBusy);
            }
            let upload = match kind {
                UploadKind::Show => Upload::default(),
                UploadKind::State => Upload::with_limit(MAX_PLUGIN_STATE_BYTES as u64),
                UploadKind::Presets => Upload::with_limit(lambda_protocol::MAX_PRESET_FILE_BYTES),
            };
            *transfer = Transfer::Open { upload, last: now };
        }
        match std::mem::take(transfer) {
            Transfer::Idle => Err(Failure::ChunkOrder),
            Transfer::Expired => Err(Failure::UploadExpired),
            Transfer::Open { mut upload, .. } => match upload.push(chunk) {
                Ok(Some(bytes)) => Ok(Some(bytes)),
                Ok(None) => {
                    *transfer = Transfer::Open { upload, last: now };
                    Ok(None)
                }
                Err(error) => Err(error.failure()),
            },
        }
    }

    /// The chunk of state `hash` at `offset`: at most [`MAX_CHUNK`] bytes.
    fn state_chunk(&self, hash: &StateHash, offset: u64) -> Response {
        let Some(bytes) = self.states.get(hash) else {
            return Response::Failed(Failure::StateNotFound);
        };
        chunk_of(bytes, offset).map_or(Response::Failed(Failure::ChunkOrder), Response::StateChunk)
    }

    /// Keeps the bytes of a state that the engine that follows fetched
    /// from the engine in control, before the change that names it
    /// (architecture section 8.8). The store keeps them, unlike recent
    /// states, until a commit or [`EngineControl::release_states`]: a
    /// snapshot can name more states than the recent store holds.
    pub fn put_state(&mut self, bytes: Vec<u8>) -> StateRef {
        self.states.keep(bytes.into())
    }

    /// Lets the states that [`EngineControl::put_state`] kept and the
    /// running show does not name become recent: the engine that follows
    /// dropped the changes that named them.
    pub fn release_states(&mut self) {
        self.states.retain(&self.show);
    }

    /// The bytes of the plug-in state with `hash`, if the engine has them.
    pub fn state(&self, hash: &StateHash) -> Option<&[u8]> {
        self.states.get(hash).map(AsRef::as_ref)
    }

    /// The states that `change` names and the engine does not have, each
    /// once: the engine that follows fetches them before it applies it.
    ///
    /// # Errors
    ///
    /// The states that the change names have more bytes than one show may
    /// hold ([`ModelError::ShowStateSize`]): the change cannot apply, so
    /// the engine fetches none of them.
    pub fn missing_states(
        &self,
        change: &Change,
        recall: Option<&StateRef>,
    ) -> Result<Vec<StateRef>, ModelError> {
        let (mut named, bodies): (Vec<StateRef>, Vec<StateRef>) = match change {
            Change::Show(show) => (
                show.states().filter_map(PluginState::reference).collect(),
                show.scenes.iter().map(|scene| scene.body).collect(),
            ),
            Change::Edits(edits) | Change::Combined { edits, .. } => (
                (edits.iter())
                    .flat_map(Edit::states)
                    .filter_map(PluginState::reference)
                    .collect(),
                (edits.iter())
                    .filter_map(|edit| match edit {
                        Edit::PutScene(scene) => Some(scene.body),
                        _ => None,
                    })
                    .collect(),
            ),
            Change::Sets(_) => (Vec::new(), Vec::new()),
        };
        let total: u64 = named
            .iter()
            .map(|reference| u64::from(reference.size))
            .sum();
        if total > MAX_SHOW_STATE_BYTES {
            return Err(ModelError::ShowStateSize(total));
        }
        // A body names its target table: the table is known once the body
        // is here, so the follower asks again after each fetch. The budget
        // is the one of the engine in control: each body and table once.
        named.extend(lambda_model::scene_data_names(&self.states, bodies)?);
        // The recall state that came with the change: so a follower has it
        // before it counts as synced.
        named.extend(recall.copied());
        named.retain(|reference| self.states.bytes(reference).is_none());
        named.sort_unstable();
        named.dedup();
        Ok(named)
    }

    /// Commits what the plug-ins did on their own: a value changed in a
    /// plug-in's window becomes a parameter set from no client, and the
    /// state saved when a window closed replaces the show's state when the
    /// show holds one. Neither goes back to the plug-in.
    ///
    /// An engine that follows commits neither: the show of the engine in
    /// control is the truth. A value that differs from the show's, and a
    /// state that differs from the show's state, go back to the plug-in
    /// as the show has them. A value that the show does not hold yet is
    /// dropped: the delta of the engine in control brings its own.
    fn follow_plugins(&mut self, now: Instant, out: &mut Vec<Outgoing>) {
        let Some(racks) = &mut self.racks else { return };
        let news = racks.host.take_news();
        if self.following {
            for (fx, param, value) in news.values {
                if let Some(ParamValue::Number(kept)) =
                    self.show.known_value(&ParamRef::Plugin(fx, param))
                    && kept.to_bits() != value.to_bits()
                {
                    racks.host.set_value(fx, param, kept);
                }
            }
            for (fx, state) in news.states {
                let Some(data) = (self.show.fx(fx).ok()).and_then(|fx| fx.plugin.as_deref()) else {
                    continue;
                };
                if !data.state.is_empty() && data.state != PluginState::new(state) {
                    let bytes = (data.state.reference())
                        .and_then(|reference| self.states.bytes(&reference));
                    racks.host.set_state(fx, bytes.map_or(&[], AsRef::as_ref));
                }
            }
            return;
        }
        let sets: Vec<ParamSet> = (news.values.into_iter())
            .map(|(fx, param, value)| ParamSet {
                target: ParamRef::Plugin(fx, param),
                value: ParamValue::Number(value),
                ramp: None,
            })
            .filter(|set| {
                let ParamValue::Number(value) = set.value else {
                    return false;
                };
                self.show.check_set(set).is_ok()
                    && !matches!(self.show.known_value(&set.target),
                        Some(ParamValue::Number(old)) if old.to_bits() == value.to_bits())
            })
            .collect();
        if !sets.is_empty() {
            self.sets(sets, now, out);
        }
        for (fx, state) in news.states {
            let state = PluginState::new(state);
            let changed = (self.show.fx(fx).ok())
                .and_then(|instance| instance.plugin.as_deref())
                .is_some_and(|data| !data.state.is_empty() && data.state != state);
            if changed {
                self.keep_state(fx, state, now, out);
            }
        }
    }

    /// Commits a state that plug-in `fx` saved, as its own edit. A refusal
    /// stays in the plug-in's live state until the engine keeps a state
    /// of it, so the operator sees that the show kept the earlier one.
    fn keep_state(
        &mut self,
        fx: FxId,
        state: PluginState,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        let response = self.edits(vec![Edit::SetPluginState { fx, state }], now, out);
        let refusal = match &response {
            Response::Invalid { error, .. } => StateRefusal::Invalid(error.clone()),
            Response::Rejected(rejected) => StateRefusal::Rejected(rejected.reasons.clone()),
            _ => return response,
        };
        self.refused_states.insert(fx, refusal);
        response
    }

    /// Sends the plug-in states and values that a client transaction or a
    /// show load changed to the host. A new rack gets them when it opens.
    fn sync_plugins(&mut self, before: &Show) {
        let Some(racks) = &mut self.racks else { return };
        for fx in &self.show.fx {
            let (Some(new), Some(old)) = (
                fx.plugin.as_deref(),
                before.fx(fx.id).ok().and_then(|old| old.plugin.as_deref()),
            ) else {
                continue;
            };
            if new.state != old.state {
                let bytes =
                    (new.state.reference()).and_then(|reference| self.states.bytes(&reference));
                racks
                    .host
                    .set_state(fx.id, bytes.map_or(&[], AsRef::as_ref));
            }
            for (param, value) in &new.values.0 {
                if old.values.0.get(param).map(|old| old.to_bits()) != Some(value.to_bits()) {
                    racks.host.set_value(fx.id, *param, *value);
                }
            }
        }
    }

    fn show_request(
        &mut self,
        from: Origin,
        request: ShowRequest,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        // A new show needs no store.
        let Some(store) = self.store.clone() else {
            return match request {
                ShowRequest::New { name, starter } => self.new_show(name, starter, now, out),
                _ => Response::Failed(Failure::Storage),
            };
        };
        match request {
            ShowRequest::New { name, starter } => self.new_show(name, starter, now, out),
            ShowRequest::List => store.list().map_or_else(
                |error| Response::Failed(error.failure()),
                Response::ShowList,
            ),
            // With no request ID the job runs here and answers now
            // (`show_jobs`; `handle_request` runs it on the storage thread).
            request @ (ShowRequest::Save
            | ShowRequest::SaveAs { .. }
            | ShowRequest::Autosaves
            | ShowRequest::Load(_)
            | ShowRequest::LoadAutosave(_)
            | ShowRequest::Upload(_)) => self
                .show_job(from, None, request, now, out)
                .unwrap_or(Response::Failed(Failure::Storage)),
            ShowRequest::Download { show, offset } => store.chunk(show, offset).map_or_else(
                |error| Response::Failed(error.failure()),
                Response::ShowChunk,
            ),
            ShowRequest::Delete(id) => store.delete(id).map_or_else(
                |error| Response::Failed(error.failure()),
                |()| Response::Done,
            ),
            ShowRequest::Rename { show, name } => {
                // The running show first: its edit can be refused.
                if show == self.show.id {
                    let response = self.edits(vec![Edit::RenameShow(name.clone())], now, out);
                    if !matches!(response, Response::Committed(_)) {
                        return response;
                    }
                }
                match store.rename(show, &name) {
                    Ok(()) if show == self.show.id => Response::Committed(self.revision),
                    Ok(()) => Response::Done,
                    Err(error) => Response::Failed(error.failure()),
                }
            }
        }
    }

    /// Makes a show that the store read the running show, with the undo
    /// pointer, the generator, talkback and solo in place off, and on live
    /// inputs (no virtual soundcheck).
    fn load_stored(
        &mut self,
        loaded: Result<Show, StoreError>,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        match loaded {
            Ok(mut show) => {
                show.pointers.undo = false;
                show.generator.on = false;
                show.talkback.on = false;
                show.cue.solo_in_place = false;
                show.cue_b.solo_in_place = false;
                show.end_soundcheck();
                self.install_show(show, None, now, out)
            }
            Err(error) => Response::Failed(error.failure()),
        }
    }

    /// Answers a preset request from the preset store. It never changes the
    /// running show. With no store, the factory presets list and read, and
    /// a save fails as a show save does. A preset file holds its plug-in
    /// states' bytes; in messages they are by reference, and the bytes are
    /// in the state store (a read puts them there, a save takes them). An
    /// export and an import move preset files, which hold the bytes.
    fn preset_request(&mut self, from: Origin, request: PresetRequest, now: Instant) -> Response {
        let failed = |error: StoreError| Response::Failed(error.failure());
        let done = |result: Result<(), StoreError>| result.map_or_else(failed, |()| Response::Done);
        match request {
            PresetRequest::List { filter, offset } => self
                .presets
                .list(filter, offset)
                .map_or_else(failed, Response::PresetList),
            PresetRequest::Get(id) => match self.presets.get(id) {
                Ok(mut preset) => {
                    for state in preset.states_mut() {
                        if let Some(bytes) = state.detach() {
                            self.states.put(bytes);
                        }
                    }
                    Response::Preset(Box::new(preset))
                }
                Err(error) => failed(error),
            },
            PresetRequest::Save(mut preset) => {
                for state in preset.states_mut() {
                    if state.bytes().is_some() {
                        return Response::Failed(Failure::Unsupported);
                    }
                    if !self.states.attach(state) {
                        return Response::Failed(Failure::StateNotFound);
                    }
                }
                done(self.presets.save(&preset))
            }
            PresetRequest::Rename { preset, name } => done(self.presets.rename(preset, &name)),
            PresetRequest::Delete(id) => done(self.presets.delete(id)),
            PresetRequest::Export { preset, offset } => {
                let export = match from {
                    Origin::Client(client) => &mut self.clients.entry(client).or_default().export,
                    Origin::Local => &mut self.local_export,
                };
                if offset == 0 || export.as_ref().is_none_or(|(scope, _)| *scope != preset) {
                    *export = None;
                    match self.presets.export(preset) {
                        Ok(bytes) => *export = Some((preset, bytes)),
                        Err(error) => return failed(error),
                    }
                }
                let Some((_, bytes)) = export.as_ref() else {
                    return Response::Failed(Failure::Storage);
                };
                let chunk = chunk_of(bytes, offset)
                    .map_or(Response::Failed(Failure::ChunkOrder), Response::PresetChunk);
                // The last chunk ends the export and frees its bytes.
                let more = usize::try_from(offset)
                    .is_ok_and(|start| start.saturating_add(MAX_CHUNK) < bytes.len());
                if !more {
                    *export = None;
                }
                chunk
            }
            PresetRequest::Import(chunk) => {
                match self.upload(from, UploadKind::Presets, chunk, now) {
                    Ok(Some(bytes)) => done(self.presets.import(&bytes).map(|_| ())),
                    Ok(None) => Response::Done,
                    Err(failure) => Response::Failed(failure),
                }
            }
        }
    }

    /// Makes a new show from `starter` for the current I/O channels, with
    /// the running show's rate and clock, and installs it as a load does.
    fn new_show(
        &mut self,
        name: String,
        starter: Starter,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        // The starter fits the clock's own channels, not the virtual ones.
        let io = self.clock_io;
        let mut show = Show::new(
            ShowId::generate(),
            name,
            self.show.rate,
            self.show.clock.clone(),
        );
        match starter
            .edits(io.inputs, io.outputs)
            .and_then(|edits| show.apply(&edits))
        {
            Ok(()) => self.install_show(show, None, now, out),
            Err(error) => self.invalid(error),
        }
    }

    /// Makes `candidate` the running show, as a show load does: it needs
    /// admission. The show and its acting state install as one value:
    /// `recall` is the recall state that comes with it (the engine in
    /// control's, with its ramps, and when it came), or none for a load or a
    /// new show, which ends every ramp, glide, hold and recall end. Its
    /// states are kept from the moment they enter the store; a refusal
    /// keeps none that the running show does not name, and changes nothing
    /// else.
    fn install_show(
        &mut self,
        candidate: Show,
        recall: Option<(&lambda_protocol::RecallState, Instant)>,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        let response = self.try_install_show(candidate, recall, now, out);
        if !matches!(response, Response::Committed(_)) {
            self.states.retain(&self.show);
        }
        response
    }

    fn try_install_show(
        &mut self,
        mut candidate: Show,
        recall: Option<(&lambda_protocol::RecallState, Instant)>,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        for state in candidate.states_mut() {
            if !self.states.take(state) {
                return Response::Failed(Failure::StateNotFound);
            }
        }
        // A document brings its scene data (checked as it loaded); a
        // followed snapshot names bodies that the follower fetched.
        for bytes in candidate.scene_data.take().into_values() {
            self.states.keep(bytes);
        }
        if let Err(error) = candidate.validate() {
            return self.invalid(error);
        }
        // Every body, and the table of every body that is here.
        let names = self.states.scene_names(&candidate);
        if names.iter().any(|name| self.states.bytes(name).is_none()) {
            return Response::Failed(Failure::StateNotFound);
        }
        if let Err(error) = self.check_scene_bytes(&candidate) {
            return self.invalid(error);
        }
        let fits = match self.guard(&After::Structure(&candidate, &[], &[]), Vec::new) {
            Ok(fits) => fits,
            Err(response) => return response,
        };
        let previous_capabilities = self.capabilities();
        let added = added_objects(&self.show, &candidate);
        // The acting state of the show before goes before the plan is built,
        // and the incoming one (none for a load) comes in, so the plan
        // starts from the incoming show's acting values alone. A refusal
        // puts the outgoing state back.
        let outgoing = (
            std::mem::take(&mut self.ramps),
            std::mem::take(&mut self.glides),
            std::mem::take(&mut self.recall_ends),
            self.undo.take(),
            // The holders of talkback and of solos belong to the show before.
            std::mem::replace(&mut self.talker, Talker::Nobody),
        );
        if let Some((state, at)) = recall {
            self.take_recall_state(state, at, true);
        }
        if let Err(reasons) = self.compile(&candidate, &added, now) {
            (
                self.ramps,
                self.glides,
                self.recall_ends,
                self.undo,
                self.talker,
            ) = outgoing;
            return self.rejected(reasons);
        }
        self.recall_fault = None;
        self.soloists.clear();
        self.released.clear();
        self.refused_states.clear();
        let before = std::mem::replace(&mut self.show, candidate);
        self.instance = self.instance.next();
        self.sync_plugins(&before);
        self.commit(fits, Change::Show(Box::new(self.show.clone())), now, out);
        if previous_capabilities != self.capabilities() {
            self.publish_capabilities(out);
        }
        Response::Committed(self.revision)
    }

    /// Applies the meter subscriptions of every client: the FX detail
    /// meters, the output meters, the analyser slots and key listen, in
    /// every plan that the lead may run.
    fn request_meters(&mut self) {
        let ids = self.client_ids();
        let clients = || ids.iter().map(|id| &self.clients[id]);
        let mut fx: Vec<FxId> = clients().flat_map(|client| client.fx.clone()).collect();
        fx.sort_unstable();
        fx.dedup();
        self.meter_fx = fx;
        self.meter_outputs = clients().any(|client| client.outputs);
        let mut wanted: Vec<SpectrumTap> = Vec::new();
        for tap in clients().flat_map(|client| client.spectra.iter().copied()) {
            if !wanted.contains(&tap) {
                wanted.push(tap);
            }
        }
        self.spectrum_wanted = wanted.len();
        self.analyser.assign(&wanted);
        self.listens = CueId::ALL.map(|cue| {
            clients()
                .filter(|client| client.cue_bus == cue)
                .find_map(|client| client.listen)
        });
        for plan in &self.plans {
            self.request_plan_meters(plan);
        }
    }

    /// Applies the meter subscriptions to one plan. No allocation.
    fn request_plan_meters(&self, plan: &Plan) {
        plan.meters().request(&self.meter_fx, self.meter_outputs);
        for (cue, fx) in CueId::ALL.into_iter().zip(self.listens) {
            plan.request_listen(fx, cue);
        }
        for slot in 0..SPECTRUM_TAPS {
            let source = self.analyser.tap(slot).and_then(|tap| plan.tap_source(tap));
            plan.request_tap(slot, source);
        }
        for slot in 0..METER_TAPS {
            let source = self.metered.tap(slot).map_or(MeterSource::Off, |tap| {
                plan.tap_source(SpectrumTap::Strip(tap.strip, tap.tap))
                    .map_or(MeterSource::Silent, MeterSource::Tap)
            });
            plan.request_meter(slot, source, self.metered.mark(slot));
        }
    }

    /// Matches the meter slots to the metered taps of the show, and asks
    /// every plan for the new sources if a slot changed.
    fn sync_metered(&mut self) {
        if self.metered.sync(&self.show, self.link.meter_rings()) {
            for plan in &self.plans {
                self.request_plan_meters(plan);
            }
        }
    }

    fn publish_meters(&mut self, out: &mut Vec<Outgoing>) {
        let installed = self.link.installed();
        let Some(plan) = self.plans.iter().find(|plan| plan.id() == installed) else {
            return;
        };
        let meters = plan.meters();
        // Drain every installed strip and the cue bus each interval, even
        // with no subscriber.
        let strips = meters.read_all();
        let cues = meters.read_cue();
        let outputs = if self.meter_outputs {
            meters.read_outputs()
        } else {
            Vec::new()
        };
        let fx = meters.read_fx(&self.meter_fx);
        let mut spectra = Vec::new();
        for slot in 0..SPECTRUM_TAPS {
            let Some(tap) = self.analyser.tap(slot) else {
                continue;
            };
            let bands = if plan.tap_source(tap).is_some() {
                self.analyser.bands(slot)
            } else {
                self.analyser.clear(slot);
                vec![f32::NEG_INFINITY; SPECTRUM_BANDS]
            };
            spectra.push((tap, bands));
        }
        let loudness = self.metered.meters(&self.show.loudness.taps);
        let refused = TapLimit {
            needed: u16::try_from(self.spectrum_wanted).unwrap_or(u16::MAX),
            available: u16::try_from(SPECTRUM_TAPS).unwrap_or(u16::MAX),
        };
        for to in self.client_ids() {
            let client = &self.clients[&to];
            if !client.wants_meters() {
                continue;
            }
            let client_spectra: Vec<Spectrum> = (client.spectra.iter().copied())
                .map(|tap| {
                    let running = spectra.iter().find(|(running, _)| *running == tap);
                    Spectrum {
                        tap,
                        bands: running.map(|(_, bands)| bands.clone()).unwrap_or_default(),
                        refused: running.is_none().then_some(refused),
                    }
                })
                .collect();
            let mut fx: Vec<FxMeters> = (fx.iter())
                .filter(|meter| client.fx.binary_search(&meter.fx).is_ok())
                .cloned()
                .collect();
            if let Some(racks) = &mut self.racks {
                let Some(client) = self.clients.get_mut(&to) else {
                    continue;
                };
                for meter in &mut fx {
                    let since = client.texts.get(&meter.fx).copied().unwrap_or(0);
                    if let Some((mut live, mark)) = racks.host.live(meter.fx, since) {
                        client.texts.insert(meter.fx, mark);
                        live.refused = self.refused_states.get(&meter.fx).cloned();
                        meter.plugin = Some(live);
                    }
                }
            }
            let client = &self.clients[&to];
            let frame = MeterFrame {
                strips: (strips.iter())
                    .filter(|meter| client.meters.contains(&meter.strip))
                    .cloned()
                    .collect(),
                cue: if client.cue {
                    cues[client.cue_bus.index()].clone()
                } else {
                    Vec::new()
                },
                outputs: if client.outputs {
                    outputs.clone()
                } else {
                    Vec::new()
                },
                fx,
                spectra: client_spectra,
                loudness: if client.loudness {
                    loudness.clone()
                } else {
                    Vec::new()
                },
                goniometer: client
                    .goniometer
                    .and_then(|tap| self.metered.goniometer(tap)),
            };
            out.push(Outgoing {
                to,
                message: EngineMessage::Meters(frame),
            });
        }
    }

    /// Sets the clock's cumulative Tunnel receive counters. Control thread.
    pub fn set_tunnel_counters(&mut self, counters: lambda_protocol::TunnelCounters) {
        self.tunnel_counters = Some(counters);
    }

    /// Declares the renderer protocols that the host sends object positions
    /// in (capabilities key 62). The host calls it before it greets clients.
    pub fn set_renderers(&mut self, protocols: &[lambda_model::RendererProtocol]) {
        protocols.clone_into(&mut self.renderers);
    }

    /// Sets the clock's AES67 offset and receive counters. Control thread.
    pub fn set_aes67_telemetry(&mut self, telemetry: Aes67Telemetry) {
        self.aes67_telemetry = Some(telemetry);
    }

    fn publish_telemetry(&mut self, out: &mut Vec<Outgoing>) {
        let counters = self.link.counters();
        let pool = self.link.telemetry().read();
        let blocks = counters.blocks.saturating_sub(self.report_blocks);
        let mean = average_ns(counters.block_time.saturating_sub(self.report_time), blocks);
        let pool_blocks = pool.blocks.saturating_sub(self.report_pool_blocks);
        let workers = pool
            .busy
            .iter()
            .enumerate()
            .map(|(index, &busy)| {
                let before = self
                    .report_busy
                    .get(index)
                    .copied()
                    .unwrap_or(Duration::ZERO);
                let mean_ns = average_ns(busy.saturating_sub(before), pool_blocks);
                DspTime {
                    mean_ns,
                    max_ns: nanos_u32(pool.peak_busy[index]).max(mean_ns),
                }
            })
            .collect();
        let telemetry = Telemetry {
            block: DspTime {
                mean_ns: mean,
                max_ns: nanos_u32(pool.peak_block).max(mean),
            },
            workers,
            deadline_misses: counters.deadline_misses,
            underruns: counters.underruns,
            tunnel: self.tunnel_counters,
            aes67: self.aes67_telemetry.clone(),
        };
        self.report_blocks = counters.blocks;
        self.report_time = counters.block_time;
        self.report_pool_blocks = pool.blocks;
        self.report_busy = pool.busy;
        for to in self.client_ids() {
            if self.clients[&to].telemetry {
                out.push(Outgoing {
                    to,
                    message: EngineMessage::Telemetry(telemetry.clone()),
                });
            }
        }
    }

    fn client_ids(&self) -> Vec<ClientId> {
        let mut ids: Vec<_> = self.clients.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    fn poll_autosave(&mut self, now: Instant) {
        if self.autosave.is_none()
            && interval_due(self.last_storage_attempt, now, TELEMETRY_INTERVAL)
            && let Some(store) = &self.store
        {
            self.last_storage_attempt = Some(now);
            match Autosave::start(store.clone()) {
                Ok(mut autosave) => {
                    if self.committed {
                        autosave.committed(now);
                    }
                    self.autosave = Some(autosave);
                }
                Err(_) => self.storage_failures = self.storage_failures.saturating_add(1),
            }
        }
        if let Some(autosave) = &mut self.autosave {
            let (states, show) = (&self.states, &self.show);
            autosave.poll(now, || states.document(show).ok());
        }
    }
}

/// The parameter keys that `sets` add to `show`, each once, in order: an FX
/// or plug-in parameter that the instance does not hold yet.
fn new_keys(show: &Show, sets: &[ParamSet]) -> Vec<(FxId, u32)> {
    let mut keys: Vec<(FxId, u32)> = (sets.iter())
        .filter_map(|set| {
            let (fx, param, held) = match set.target {
                ParamRef::Fx(fx, param) => {
                    let instance = show.fx(fx).ok()?;
                    (
                        fx,
                        u32::from(param.0),
                        instance.params.0.contains_key(&param),
                    )
                }
                ParamRef::Plugin(fx, param) => {
                    let data = show.fx(fx).ok()?.plugin.as_deref()?;
                    (fx, param.0, data.values.0.contains_key(&param))
                }
                _ => return None,
            };
            (!held).then_some((fx, param))
        })
        .collect();
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// The last talkback switch that `sets` hold, if any.
fn talk_switch(sets: &[ParamSet]) -> Option<bool> {
    sets.iter()
        .rev()
        .find_map(|set| match (set.target, set.value) {
            (ParamRef::Talkback(TalkbackParam::On), ParamValue::Switch(on)) => Some(on),
            _ => None,
        })
}

/// The chunk of `bytes` at `offset`, at most [`MAX_CHUNK`] bytes, or `None`
/// past the end.
fn chunk_of(bytes: &[u8], offset: u64) -> Option<Chunk> {
    let start = usize::try_from(offset).ok()?;
    let end = start.checked_add(MAX_CHUNK)?.min(bytes.len());
    Some(Chunk {
        offset,
        total: bytes.len() as u64,
        data: bytes.get(start..end)?.to_vec(),
    })
}

fn interval_due(previous: Option<Instant>, now: Instant, interval: Duration) -> bool {
    previous.is_none_or(|previous| now.saturating_duration_since(previous) >= interval)
}

fn nanos_u32(time: Duration) -> u32 {
    u32::try_from(time.as_nanos()).unwrap_or(u32::MAX)
}

fn average_ns(time: Duration, blocks: u64) -> u32 {
    if blocks == 0 {
        0
    } else {
        u32::try_from(time.as_nanos() / u128::from(blocks)).unwrap_or(u32::MAX)
    }
}

fn needs_plan(edit: &Edit) -> bool {
    !matches!(
        edit,
        Edit::RenameStrip { .. }
            | Edit::SetColour { .. }
            | Edit::RenameShow(_)
            | Edit::PutTemplate(_)
            | Edit::RemoveTemplate(_)
            | Edit::PutScene(_)
            | Edit::RemoveScene(_)
            | Edit::SetSafes(_)
            | Edit::SetMidiMap(_)
            | Edit::SetOsc(_)
            | Edit::SetClock(_)
            | Edit::PutReceive(_)
            | Edit::PutSend(_)
            | Edit::RemoveStream(_)
            | Edit::SetReceiveDelay(_)
            | Edit::SetPluginState { .. }
            | Edit::PutLayer(_)
            | Edit::RemoveLayer(_)
            | Edit::MoveLayer { .. }
            | Edit::SetLayerSize(_)
            | Edit::SetMainColumns(_)
            | Edit::SetScenePointers(_)
            | Edit::AddDca { .. }
            | Edit::AddMuteGroup { .. }
            | Edit::RemoveGroup(_)
            | Edit::MoveGroup { .. }
            | Edit::SetMember { .. }
            | Edit::RenameGroup { .. }
            | Edit::SetDcaColour { .. }
            | Edit::SetSoloMode(..)
            | Edit::SetSoloSafe { .. }
            | Edit::PutSoftKey { .. }
            | Edit::RemoveSoftKey(_)
            | Edit::MoveSoftKey { .. }
            | Edit::SetTalkbackDim(_)
            | Edit::UpdateFxInScenes { .. }
            | Edit::AddPreamp(_)
            | Edit::SetPreamp { .. }
            | Edit::RemovePreamp(_)
            | Edit::SetPreampLink { .. }
            | Edit::MovePreamp { .. }
            | Edit::RenameAlignmentGroup { .. }
            | Edit::SetLoudnessTap { .. }
            | Edit::SetLoudnessMarks(_)
            | Edit::AddRenderer(_)
            | Edit::SetRenderer(_)
            | Edit::RemoveRenderer(_)
            | Edit::SetChannelObject { .. }
            | Edit::RenameAutomixGroup { .. }
            | Edit::PutGang(_)
            | Edit::RemoveGang(_)
            | Edit::SetStaysLive { .. }
            | Edit::SetSoundcheck(_)
            | Edit::PutCueList(_)
            | Edit::RemoveCueList(_)
            | Edit::SetOscTargets(_)
    )
}

fn added_objects(before: &Show, after: &Show) -> Vec<ObjectRef> {
    let mut added = Vec::new();
    added.extend(
        after
            .channels
            .iter()
            .filter(|channel| !before.channels.iter().any(|old| old.id == channel.id))
            .map(|channel| ObjectRef::Channel(channel.id)),
    );
    added.extend(
        after
            .buses
            .iter()
            .filter(|bus| !before.buses.iter().any(|old| old.id == bus.id))
            .map(|bus| ObjectRef::Bus(bus.id)),
    );
    added.extend(
        after
            .fx
            .iter()
            .filter(|fx| !before.fx.iter().any(|old| old.id == fx.id))
            .map(|fx| ObjectRef::Fx(fx.id)),
    );
    added
}

/// Objects touched by edits that change cost without adding an object.
fn touched_objects(edits: &[Edit], before: &Show) -> Vec<ObjectRef> {
    let mut objects = Vec::new();
    for edit in edits {
        match edit {
            Edit::AddSend { from, send } => {
                objects.extend([(*from).into(), ObjectRef::Bus(send.bus)]);
            }
            Edit::RemoveSend { from, to } => objects.extend([(*from).into(), ObjectRef::Bus(*to)]),
            Edit::SetBusProfile { bus, .. }
            | Edit::MoveBus { bus, .. }
            | Edit::RemoveBus(bus)
            | Edit::SetSignalBus { bus, .. }
            | Edit::SetCueSource(lambda_model::CueSource::Bus(bus), _) => {
                objects.push(ObjectRef::Bus(*bus));
            }
            Edit::MoveFx { fx, .. }
            | Edit::RemoveFx(fx)
            | Edit::SetKey { fx, .. }
            | Edit::SetFxDisabled { fx, .. }
            | Edit::SetFxUncompensated { fx, .. } => {
                objects.push(ObjectRef::Fx(*fx));
            }
            Edit::PatchOutput(patch) => match patch.source {
                OutputSource::Bus(bus) => objects.push(ObjectRef::Bus(bus)),
                OutputSource::Direct { channel, .. } => objects.push(ObjectRef::Channel(channel)),
                OutputSource::Cue(_) | OutputSource::Tie(_) => {}
            },
            Edit::UnpatchOutput(output) => {
                for patch in &before.patch.outputs {
                    if patch.output == *output {
                        match patch.source {
                            OutputSource::Bus(bus) => objects.push(ObjectRef::Bus(bus)),
                            OutputSource::Direct { channel, .. } => {
                                objects.push(ObjectRef::Channel(channel));
                            }
                            OutputSource::Cue(_) | OutputSource::Tie(_) => {}
                        }
                    }
                }
            }
            Edit::PatchInput(patch) => objects.push(ObjectRef::Channel(patch.channel)),
            Edit::SetWidth { strip, .. } => objects.push((*strip).into()),
            Edit::SetBusFormat { bus, .. } => objects.push(ObjectRef::Bus(*bus)),
            Edit::UnpatchInput { channel, .. }
            | Edit::MoveChannel { channel, .. }
            | Edit::RemoveChannel(channel)
            | Edit::SetAutomixMember { channel, .. } => objects.push(ObjectRef::Channel(*channel)),
            _ => {}
        }
    }
    objects.sort_unstable();
    objects.dedup();
    objects
}

#[path = "input_gains.rs"]
mod input_gains;
#[path = "scene_jobs.rs"]
mod scene_jobs;
pub use scene_jobs::QueuedSend;
#[path = "scenes.rs"]
mod scenes;
#[path = "show_jobs.rs"]
mod show_jobs;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
