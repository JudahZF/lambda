//! Two Lambda engines of one protected group in a simulated Tunnel system,
//! in virtual time, through the failures of plan phase P5 (architecture
//! section 8.8, Tunnel spec 03 section 9).
//!
//! - The Tunnel master is a device of its own. It sends the signal that
//!   both engines mix, so neither engine is master-capable or master.
//! - Each engine is a protected sender with the production [`EngineApp`]
//!   and its [`Withhold`], the role ([`Redundancy`]) with the Tunnel switch
//!   receiver and a control client for `ProtectSelect`, and the same show.
//!   The lead steps right after the app in the same cycle, as in
//!   `tunnel_sim.rs`. The host is modelled: a control pass every 5 ms of
//!   virtual time (the role, the engine tick, and a new engine at the
//!   pass that sees a new cycle size, as `Clock::failed` makes the host
//!   do), and the role's check every 1 s. A new session starts at once
//!   here; on a real host it takes the engine start time.
//! - A kill (kill -9, or power loss of the box) cuts the power of the
//!   engine's device: the engine and its Tunnel device die together.
//! - The two engines follow each other through an in-process link that
//!   answers as the host does (as the role's unit tests do).
//! - Two receivers present the protected flows. Channels 0 and 1 carry the
//!   same mix from both engines. Channel 2 carries a marker that differs
//!   between the engines (each engine gets another source channel on input
//!   2), so a receiver's output shows the side that it plays.
//!
//! Each receiver checks every presented sample of channels 0 and 1 against
//! the signal, delayed by the two flows and the engine latency, and records
//! the step at each cut (the click size that P5 asks for).

use std::collections::VecDeque;
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use lambda_dsp::Width;
use lambda_engine::control::{ClientId, Origin, Outgoing};
use lambda_engine::cost::{BudgetPercent, CostModel, Policy, WorkerChoice};
use lambda_engine::plan::{BlockFrames, IoChannels, PlanConfig};
use lambda_engine::runtime::Lead;
use lambda_engine::{DEFAULT_HISTORY, EngineConfig, EngineControl};
use lambda_host::redundancy::{Health, LinkState, Master, PeerLink, Redundancy, Role};
use lambda_host::tunnel::protect::{ClientSelect, Side, TunnelSwitches, Withhold};
use lambda_host::tunnel::{self, AppLink, Endpoints, EngineApp, TunnelControl};
use lambda_host::{DataDir, Paths};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, Edit, InputPatch,
    IoChannel, OutputPatch, OutputSource, Show, ShowId, SourceSide, Tap,
};
use lambda_protocol::{
    ClientMessage, ClockReport, EngineId, EngineMessage, Failure, HostReport, InputReport,
    RedundancyState, Request, Response, Transaction,
};
use tunnel_device::{Client, ClientError, DeviceIndex, Pending, SimDeviceSpec, SimSystem};
use tunnel_host::audio::{AudioApp, Block};
use tunnel_host::net::sim::Impairment;
use tunnel_types::{
    ClockState, EndpointDecl, EndpointId, EndpointKind, ErrorCode, GroupId, LatencyClass,
    PacketTime, Path, ProtectGroup, ProtectGroups, RouteOp, RouteOpKind, RouteRange, SampleRate,
    SystemConfig, TxnReply,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: SampleRate = SampleRate::Hz48000;
/// One second in samples.
const SECOND: u64 = 48_000;
/// One millisecond in samples.
const MS: u64 = SECOND / 1_000;

/// The engine block at the start: the Tunnel cycle of 12-sample flows.
const BLOCK: u16 = 12;

/// The protected group of the two engines.
const GROUP: NonZeroU16 = NonZeroU16::new(7).unwrap();

/// The routed channels of each engine: two audio channels and the marker.
const ROUTED: u16 = 3;

/// The master's signal endpoint: the audio on 0 and 1, the main marker on
/// 2 and the backup marker on 3.
const SIGNAL: EndpointId = EndpointId([0x51; 16]);
/// A source that offers only 6-sample packets: a flow from it to both
/// engines changes their cycle.
const NARROW: EndpointId = EndpointId([0x61; 16]);
const RECEIVERS: [EndpointId; 2] = [EndpointId([0x71; 16]), EndpointId([0x72; 16])];

/// The host's control pass (`host::TICK`).
const PASS: Duration = Duration::from_millis(5);
/// The host's check (`host::CHECK_INTERVAL`).
const CHECK: Duration = Duration::from_secs(1);
const REQUEST: Duration = Duration::from_secs(15);

/// The host time of virtual time `now`: a fixed base plus the virtual time.
fn host_time(now: tunnel_types::Instant) -> Instant {
    static BASE: OnceLock<Instant> = OnceLock::new();
    *BASE.get_or_init(Instant::now) + Duration::from_nanos(now.as_nanos())
}

/// The other engine's client ID at each engine.
const PEER: ClientId = ClientId(1);
/// An operator's client at each engine.
const OPERATOR: ClientId = ClientId(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Heard {
    Main,
    Backup,
    Silence,
    Other,
}

/// What a receiver presents on the audio channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Audio {
    /// The signal at the declared latency.
    Expected,
    /// Zeros: missing samples.
    Silence,
    /// Anything else.
    Other,
}

/// The sample of the signal on `channel` at media time `t`.
fn signal(channel: u16, t: u64) -> i32 {
    let marker = i32::try_from((t % 8_191 + 1) * 512).unwrap();
    match channel {
        0 | 1 => {
            let hz = if channel == 0 { 997.0 } else { 1_499.0 };
            #[expect(clippy::cast_precision_loss, reason = "t is below 2^52")]
            let phase = std::f64::consts::TAU * hz * (t as f64) / 48_000.0;
            #[expect(clippy::cast_possible_truncation, reason = "within 24 bits")]
            let sample = (f64::from(1 << 22) * phase.sin()).round() as i32;
            sample
        }
        2 => marker,
        _ => -marker,
    }
}

/// The master's app: the signal on its source endpoint.
struct Signal;

impl AudioApp for Signal {
    fn process(&mut self, block: &mut Block<'_>) {
        let start = block.time().0;
        for channel in 0..4 {
            if let Some(samples) = block.source(0, channel) {
                for (t, sample) in (start..).zip(samples.iter_mut()) {
                    *sample = signal(channel, t);
                }
            }
        }
    }
}

/// One cut at a receiver: the side changed between two samples.
#[derive(Clone, Copy, Debug)]
struct Cut {
    /// The presentation time of the first sample of the new side.
    at: u64,
    to: Heard,
    /// The largest step on the audio channels from the old side's last
    /// sample to the new side's first sample, in 24-bit steps.
    step: i64,
    /// The step of the signal itself at that time.
    natural: i64,
}

#[derive(Debug, Default)]
struct Log {
    heard: Vec<(u64, Heard)>,
    audio: Vec<(u64, Audio)>,
    cuts: Vec<Cut>,
    /// The last presented time and samples of channels 0 and 1.
    last: Option<(u64, [i32; 2], Heard)>,
}

impl Log {
    /// The changes of the side since `from`.
    fn heard_since(&self, from: u64) -> Vec<(u64, Heard)> {
        self.heard.iter().copied().filter(|c| c.0 >= from).collect()
    }

    /// The changes of the audio since `from`.
    fn audio_since(&self, from: u64) -> Vec<(u64, Audio)> {
        self.audio.iter().copied().filter(|c| c.0 >= from).collect()
    }

    /// The samples from `from` to `until` that are not the expected signal.
    fn missing(&self, from: u64, until: u64) -> u64 {
        let mut state = self
            .audio
            .iter()
            .rev()
            .find(|c| c.0 <= from)
            .map_or(Audio::Silence, |c| c.1);
        let mut at = from;
        let mut missing = 0;
        for &(time, audio) in self.audio.iter().filter(|c| c.0 > from && c.0 < until) {
            if state != Audio::Expected {
                missing += time - at;
            }
            (state, at) = (audio, time);
        }
        if state != Audio::Expected {
            missing += until - at;
        }
        missing
    }

    fn cuts_since(&self, from: u64) -> Vec<Cut> {
        self.cuts.iter().copied().filter(|c| c.at >= from).collect()
    }
}

/// A receiver's app: classifies every presented sample.
struct Probe {
    log: Arc<Mutex<Log>>,
    /// The two flow latencies and the engine latency, for each block size
    /// that the engines run: the engine latency of this show is one block.
    totals: [u64; 2],
}

impl AudioApp for Probe {
    fn process(&mut self, block: &mut Block<'_>) {
        let start = block.time().0;
        let channels = [block.sink(0, 0), block.sink(0, 1), block.sink(0, 2)];
        let [Some(left), Some(right), Some(marker)] = channels.map(|c| c.map(<[i32]>::to_vec))
        else {
            return;
        };
        let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        for (index, p) in (start..).enumerate().take(left.len()) {
            let samples = [left[index], right[index]];
            // The source time of the sample: the first engine latency at
            // which the marker matches, else the 12-frame one.
            let times = self.totals.map(|total| p.checked_sub(total));
            let [Some(t12), Some(_)] = times else {
                continue;
            };
            let heard_at = |t: u64| match marker[index] {
                m if m == signal(2, t) => Some(Heard::Main),
                m if m == signal(3, t) => Some(Heard::Backup),
                _ => None,
            };
            let (t, heard) = times
                .into_iter()
                .flatten()
                .find_map(|t| heard_at(t).map(|heard| (t, heard)))
                .unwrap_or((
                    t12,
                    if marker[index] == 0 {
                        Heard::Silence
                    } else {
                        Heard::Other
                    },
                ));
            let audio = if samples == [signal(0, t), signal(1, t)] {
                Audio::Expected
            } else if samples == [0, 0] {
                Audio::Silence
            } else {
                Audio::Other
            };
            if log.audio.last().map(|c| c.1) != Some(audio) {
                log.audio.push((p, audio));
            }
            if let Some((last, old, old_heard)) = log.last
                && last + 1 == p
                && old_heard != heard
                && matches!(heard, Heard::Main | Heard::Backup)
                && matches!(old_heard, Heard::Main | Heard::Backup)
            {
                let step = (0..2)
                    .map(|k| (i64::from(samples[k]) - i64::from(old[k])).abs())
                    .max()
                    .unwrap_or(0);
                let natural = (0..2)
                    .map(|k| (i64::from(signal(k, t)) - i64::from(signal(k, t - 1))).abs())
                    .max()
                    .unwrap_or(0);
                log.cuts.push(Cut {
                    at: p,
                    to: heard,
                    step,
                    natural,
                });
            }
            if log.heard.last().map(|c| c.1) != Some(heard) {
                log.heard.push((p, heard));
            }
            log.last = Some((p, samples, heard));
        }
    }
}

/// A Lambda device's app: the adapter, then one step of the current lead.
/// The rig swaps the lead when it starts a new engine. The simulation runs
/// on one thread, so the lock never waits.
struct Stepped {
    app: EngineApp,
    lead: Arc<Mutex<Option<Lead>>>,
}

impl AudioApp for Stepped {
    fn process(&mut self, block: &mut Block<'_>) {
        assert_no_alloc(|| self.app.process(block));
        if let Some(lead) = self
            .lead
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            lead.step();
        }
    }
}

/// Input `k` through channel `k` and its own bus to output `k`.
fn show() -> Show {
    let mut show = Show::new(
        ShowId::generate(),
        "Show",
        lambda_dsp::SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    for index in 0..ROUTED {
        let bus = Bus::new(
            BusId::generate(),
            BusPreset::Aux,
            Width::Mono,
            BusProfile::In32,
        );
        let mut channel =
            Channel::new(ChannelId::generate(), format!("Input {index}"), Width::Mono);
        channel.sends.push(BusSend::new(bus.id, Tap::PreFader));
        show.patch.inputs.push(InputPatch {
            channel: channel.id,
            side: SourceSide::A,
            input: IoChannel(index),
        });
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Bus(bus.id),
            output: IoChannel(index),
            group: None,
        });
        show.channels.push(channel);
        show.buses.push(bus);
    }
    show
}

fn plan(block: u16) -> PlanConfig {
    PlanConfig {
        rate: lambda_dsp::SampleRate::Hz48000,
        block: BlockFrames::new(block).unwrap(),
        io: IoChannels {
            inputs: tunnel::CHANNELS,
            outputs: tunnel::CHANNELS,
        },
    }
}

fn start_engine(engine: EngineId, plan: PlanConfig, show: Show) -> lambda_engine::Engine {
    lambda_engine::start(
        EngineConfig {
            engine,
            plan,
            fx: lambda_engine::FxKinds::default(),
            aes67: true,
            policy: Policy {
                pool: NonZeroU16::MIN,
                workers: WorkerChoice::All,
                budget: BudgetPercent::DEFAULT,
            },
            realtime: None,
            costs: CostModel::free(plan.rate, plan.block),
            backends: Vec::new(),
            store: None,
            history: DEFAULT_HISTORY,
            racks: None,
        },
        show,
        (),
    )
    .unwrap()
}

/// One engine and its host, as the control loop runs them.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the host and link state of one engine, as the test drives it"
)]
struct Node {
    device: DeviceIndex,
    engine: EngineId,
    control: EngineControl,
    lead: Arc<Mutex<Option<Lead>>>,
    link: AppLink,
    role: Redundancy,
    plan: PlanConfig,
    /// The process runs.
    alive: bool,
    /// The DSP halted: no engine runs, the process and device do.
    halted: bool,
    /// The link from the other engine to this one.
    up: bool,
    session: u64,
    /// The other engine said hello on this session.
    greeted: bool,
    /// Messages for the other engine, in order.
    queue: VecDeque<EngineMessage>,
}

impl Node {
    fn health(&self) -> Health {
        Health {
            running: !self.halted,
            clock: true,
            admitted: !self.halted && self.control.unadmitted().is_none(),
        }
    }

    fn host_report(&self) -> HostReport {
        HostReport {
            clock: ClockReport::Running,
            fault: None,
            unadmitted: Vec::new(),
            midi: InputReport::Off,
            osc: InputReport::Off,
            aes67: None,
            racks: Vec::new(),
            redundancy: self.role.report(),
            devices: None,
            vm: None,
            preamps: Vec::new(),
            compensation: None,
            renderers: Vec::new(),
            drivers: Vec::new(),
            recovery: None,
            recall: None,
            surface: Vec::new(),
            plugins: None,
        }
    }

    fn deliver(&mut self, out: Vec<Outgoing>) {
        for outgoing in out {
            if outgoing.to == PEER && self.up {
                self.queue.push_back(outgoing.message);
            }
        }
    }

    /// One control pass: the role, the engine's tick, and the host report
    /// if the role changed.
    fn pass(&mut self, now: Instant) {
        if !self.alive {
            return;
        }
        let mut out = Vec::new();
        let health = self.health();
        let control = (!self.halted).then_some(&mut self.control);
        let changed = self.role.poll(control, health, now, &mut out);
        if !self.halted {
            self.control.tick(now, &mut out);
        }
        // `Clock::failed`: a new cycle size restarts the session at once.
        if let Some(block) = self.link.counters().block
            && block != self.plan.block
            && !self.halted
        {
            self.restart(PlanConfig { block, ..self.plan });
        }
        self.deliver(out);
        if changed && self.up && self.greeted {
            let report = self.host_report();
            self.queue.push_back(EngineMessage::Host(Box::new(report)));
        }
    }

    /// The host's check, once a second: the role's (the side repair).
    fn check(&mut self) {
        if self.alive {
            self.role.check();
        }
    }

    /// Starts a new engine with the show of the old one and attaches it.
    fn restart(&mut self, plan: PlanConfig) {
        let show = self.control.show().clone();
        self.control.stop();
        let engine = start_engine(self.engine, plan, show);
        assert!(self.link.attach(engine.io).is_ok(), "the app took its I/O");
        *self.lead.lock().unwrap() = Some(engine.lead);
        self.control = engine.control;
        self.plan = plan;
        self.halted = false;
        if self.greeted && self.up {
            // The host greets each client of the old session again.
            self.queue
                .push_back(EngineMessage::Hello(self.control.hello()));
            self.queue.push_back(EngineMessage::Capabilities(Box::new(
                self.control.capabilities(),
            )));
            let report = self.host_report();
            self.queue.push_back(EngineMessage::Host(Box::new(report)));
        }
    }

    /// The host's answer to a request of `from`.
    fn handle(&mut self, from: ClientId, request: Request, now: Instant) -> Response {
        let mut out = Vec::new();
        let response = self
            .role
            .answer(from, &request, &self.control, now)
            .or_else(|| {
                self.role
                    .refuses(&request)
                    .then_some(Response::Failed(Failure::NotInControl))
            })
            .unwrap_or_else(|| {
                self.control
                    .handle(Origin::Client(from), request, now, &mut out)
            });
        self.deliver(out);
        response
    }

    /// A message from the other engine on its link.
    fn serve(&mut self, message: ClientMessage, now: Instant) {
        match message {
            ClientMessage::Hello(hello) => {
                let hello = self.control.accept_hello(hello, true).unwrap();
                self.greeted = true;
                self.queue.push_back(EngineMessage::Hello(hello));
                self.queue.push_back(EngineMessage::Capabilities(Box::new(
                    self.control.capabilities(),
                )));
                let report = self.host_report();
                self.queue.push_back(EngineMessage::Host(Box::new(report)));
            }
            ClientMessage::Request(id, request) => {
                let response = self.handle(PEER, request, now);
                self.queue
                    .push_back(EngineMessage::Response(id, Box::new(response)));
            }
            ClientMessage::Ping => self.queue.push_back(EngineMessage::Pong),
        }
    }

    /// The other engine's session ends.
    fn close(&mut self) {
        self.queue.clear();
        self.session += 1;
        self.greeted = false;
        self.control.disconnect(PEER);
        self.role.detached(PEER);
    }

    fn rename(&mut self, name: &str, now: Instant) -> Response {
        let base = self.control.revision();
        self.handle(
            OPERATOR,
            Request::Transaction(Transaction {
                base,
                edits: vec![Edit::RenameShow(name.into())],
            }),
            now,
        )
    }

    fn state(&self) -> RedundancyState {
        self.role.report().unwrap().state
    }

    fn name(&self) -> &str {
        &self.control.show().name
    }
}

type Shared = Arc<Mutex<Node>>;

/// The link to the engine in the slot: calls that engine's host at once.
/// The slot fills after both engines exist.
struct Pipe {
    node: Arc<OnceLock<Shared>>,
    now: Arc<Mutex<Instant>>,
}

impl Pipe {
    fn node(&self) -> Option<MutexGuard<'_, Node>> {
        self.node.get().map(|node| node.lock().unwrap())
    }
}

impl PeerLink for Pipe {
    fn state(&mut self) -> LinkState {
        match self.node() {
            Some(node) if node.up && node.alive => LinkState::Up {
                session: node.session,
            },
            _ => LinkState::Down("the link is cut".into()),
        }
    }

    fn send(&mut self, message: ClientMessage) -> bool {
        let now = *self.now.lock().unwrap();
        match self.node() {
            Some(mut node) if node.up && node.alive => {
                node.serve(message, now);
                true
            }
            _ => false,
        }
    }

    fn recv(&mut self) -> Option<EngineMessage> {
        let mut node = self.node()?;
        if !(node.up && node.alive) {
            return None;
        }
        node.queue.pop_front()
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        if let Some(mut node) = self.node() {
            node.close();
        }
    }
}

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lambda-protected-sim-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The system: the master with the signal, two engines, two receivers and
/// a narrow source for cycle changes.
struct Rig {
    sim: SimSystem,
    master: DeviceIndex,
    main: Shared,
    backup: Shared,
    receivers: [DeviceIndex; 2],
    logs: [Arc<Mutex<Log>>; 2],
    endpoints: [Endpoints; 2],
    client: Client,
    /// The virtual time, for the links.
    now: Arc<Mutex<Instant>>,
    next_check: tunnel_types::Instant,
    dirs: Vec<PathBuf>,
}

fn endpoint(id: EndpointId, kind: EndpointKind, channels: u16) -> EndpointDecl {
    EndpointDecl {
        id,
        kind,
        channel_count: channels,
        label: format!("{kind:?}"),
        channel_labels: None,
    }
}

fn op(
    source: EndpointId,
    source_first: u16,
    sink: EndpointId,
    sink_first: u16,
    count: u16,
) -> RouteOp {
    RouteOp {
        kind: RouteOpKind::Add,
        range: RouteRange {
            source,
            source_first,
            sink,
            sink_first,
            count: NonZeroU16::new(count).unwrap(),
        },
    }
}

impl Rig {
    #[expect(clippy::too_many_lines, reason = "the whole system, in order")]
    fn new(seed: u64) -> Self {
        let mut sim = SimSystem::new(seed);
        let dirs = vec![temp_dir(), temp_dir()];
        let endpoints =
            [0, 1].map(|n| Endpoints::load_or_create(&dirs[n].join("endpoints")).unwrap());

        let mut spec = SimDeviceSpec::host("master", [10, 0, 0, 1]);
        spec.config.endpoints = vec![endpoint(SIGNAL, EndpointKind::Source, 4)];
        spec.app = Box::new(Signal);
        let master = sim.add_device(spec).unwrap();

        let flow = u64::from(SystemConfig::defaults(RATE).latency(LatencyClass::Host));
        let show = show();
        let now = Arc::new(Mutex::new(host_time(sim.now())));
        let slots: [Arc<OnceLock<Shared>>; 2] = Default::default();
        let mut parts = Vec::new();
        let mut total = 0;
        for (n, side) in [Side::Main, Side::Backup].into_iter().enumerate() {
            let engine = EngineId(uuid::Uuid::now_v7());
            let started = start_engine(engine, plan(BLOCK), show.clone());
            total = 2 * flow + u64::from(started.control.latency());
            let sends = Arc::new(AtomicBool::new(false));
            let (app, mut link) = EngineApp::new(Box::new(Withhold), Arc::clone(&sends));
            assert!(link.attach(started.io).is_ok());
            let lead = Arc::new(Mutex::new(Some(started.lead)));
            let address = 2 + u8::try_from(n).unwrap();
            let mut spec = SimDeviceSpec::host(&format!("lambda {side:?}"), [10, 0, 0, address]);
            spec.config = spec.config.protected_sender();
            spec.config.endpoints = endpoints[n].decls();
            spec.config.capabilities.packet_times =
                vec![PacketTime::N6, PacketTime::N12, PacketTime::N24];
            spec.app = Box::new(Stepped {
                app,
                lead: Arc::clone(&lead),
            });
            let device = sim.add_device(spec).unwrap();
            parts.push((side, engine, started.control, sends, link, lead, device));
        }
        let logs: [Arc<Mutex<Log>>; 2] = Default::default();
        let receivers = [0, 1].map(|n| {
            let address = 4 + u8::try_from(n).unwrap();
            let mut spec = SimDeviceSpec::host(&format!("receiver {n}"), [10, 0, 0, address]);
            spec.config.endpoints = vec![endpoint(RECEIVERS[n], EndpointKind::Sink, ROUTED)];
            spec.app = Box::new(Probe {
                log: Arc::clone(&logs[n]),
                totals: [total, total - u64::from(BLOCK / 2)],
            });
            sim.add_device(spec).unwrap()
        });
        let mut spec = SimDeviceSpec::host("narrow", [10, 0, 0, 6]);
        spec.config.endpoints = vec![endpoint(NARROW, EndpointKind::Source, 1)];
        spec.config.capabilities.packet_times = vec![PacketTime::N6];
        spec.app = Box::new(Signal);
        let narrow = sim.add_device(spec).unwrap();

        let devices = [parts[0].6, parts[1].6, receivers[0], receivers[1], narrow];
        sim.create_system(master, RATE).unwrap();
        for device in devices {
            sim.adopt(master, device).unwrap();
        }
        let settled = sim.run_until(Duration::from_secs(40), |sim| {
            sim.status(master).master
                && devices.iter().all(|&device| {
                    let status = sim.status(device);
                    status.registered && status.clock == Some(ClockState::Locked)
                })
        });
        assert!(settled, "the system did not settle");

        // Each role, with its hooks to the master now that its device is
        // adopted. The link of each engine goes to the other's slot.
        *now.lock().unwrap() = host_time(sim.now());
        let nodes: Vec<Shared> = parts
            .into_iter()
            .enumerate()
            .map(|(n, (side, engine, control, send, link, lead, device))| {
                let paths = Paths::open(&DataDir::At(dirs[n].clone())).unwrap();
                let (peer, clock) = (Arc::clone(&slots[1 - n]), Arc::clone(&now));
                let client = Arc::new(sim.device_client(device).unwrap());
                let switches = sim.take_protect_switches(device).unwrap();
                let master = Master {
                    switches: Box::new(TunnelSwitches::new(switches, Some(Arc::clone(&client)))),
                    select: Box::new(ClientSelect(client)),
                };
                let role = Redundancy::with_link(
                    &Role::Protected {
                        group: GROUP,
                        side,
                        peer: Some("peer".into()),
                    },
                    &paths,
                    master,
                    send,
                    Box::new(move || -> Box<dyn PeerLink> {
                        Box::new(Pipe {
                            node: Arc::clone(&peer),
                            now: Arc::clone(&clock),
                        })
                    }),
                    host_time(sim.now()),
                );
                Arc::new(Mutex::new(Node {
                    device,
                    engine,
                    control,
                    lead,
                    link,
                    role,
                    plan: plan(BLOCK),
                    alive: true,
                    halted: false,
                    up: true,
                    session: 1,
                    greeted: false,
                    queue: VecDeque::new(),
                }))
            })
            .collect();
        let (main, backup) = (Arc::clone(&nodes[0]), Arc::clone(&nodes[1]));
        assert!(slots[0].set(Arc::clone(&main)).is_ok());
        assert!(slots[1].set(Arc::clone(&backup)).is_ok());

        let client = sim.device_client(master).unwrap();
        let mut rig = Self {
            sim,
            master,
            main,
            backup,
            receivers,
            logs,
            endpoints,
            client,
            now,
            next_check: tunnel_types::Instant::from_nanos(0),
            dirs,
        };
        rig.next_check = rig.sim.now().saturating_add(CHECK);
        rig.wait_for_endpoints(8);
        let groups = ProtectGroups::new(vec![ProtectGroup {
            id: GroupId(GROUP),
            main: endpoints[0].outputs,
            backup: endpoints[1].outputs,
        }])
        .unwrap();
        rig.txn(|client| client.set_protection(groups.clone()));
        let ops = vec![
            op(SIGNAL, 0, endpoints[0].inputs, 0, 3),
            op(SIGNAL, 0, endpoints[1].inputs, 0, 2),
            op(SIGNAL, 3, endpoints[1].inputs, 2, 1),
            op(endpoints[0].outputs, 0, RECEIVERS[0], 0, ROUTED),
            op(endpoints[0].outputs, 0, RECEIVERS[1], 0, ROUTED),
        ];
        rig.txn(|client| client.route(ops.clone()));
        rig.run(Duration::from_secs(3));
        rig
    }

    fn wait_for_endpoints(&mut self, count: usize) {
        let endpoints = self.endpoints[0];
        let control = TunnelControl::new(self.sim.device_client(self.master).unwrap(), endpoints);
        for _ in 0..40 {
            let mut query = control.all_endpoints();
            let end = self.sim.now().saturating_add(REQUEST);
            while self.sim.now() < end {
                if let Some(reply) = query.try_take() {
                    let records = reply.unwrap();
                    if records.len() == count && records.iter().all(|r| r.active_host.is_some()) {
                        return;
                    }
                    break;
                }
                self.sim.run_for(Duration::from_millis(1));
            }
            self.sim.run_for(Duration::from_millis(500));
        }
        panic!("the endpoints did not become active");
    }

    /// A transaction, asked again while the master is busy. The engines
    /// run their control passes meanwhile.
    fn txn(&mut self, request: impl Fn(&Client) -> Pending<TxnReply>) -> TxnReply {
        for _ in 0..20 {
            let mut pending = request(&self.client);
            let end = self.sim.now().saturating_add(REQUEST);
            let reply = loop {
                if let Some(reply) = pending.try_take() {
                    break reply;
                }
                assert!(self.sim.now() < end, "no reply");
                self.run(Duration::from_millis(1));
            };
            match reply {
                Ok(reply) => return reply,
                Err(ClientError::Rejected(error)) if error.code.effective() == ErrorCode::Busy => {
                    self.run(Duration::from_millis(500));
                }
                Err(error) => panic!("request failed: {error}"),
            }
        }
        panic!("the master stayed busy");
    }

    /// Runs the system and both hosts for `duration`.
    fn run(&mut self, duration: Duration) {
        let end = self.sim.now().saturating_add(duration);
        while self.sim.now() < end {
            let step = PASS.min(end.saturating_since(self.sim.now()));
            self.sim.run_for(step);
            let virtual_now = self.sim.now();
            let now = host_time(virtual_now);
            *self.now.lock().unwrap() = now;
            self.main().pass(now);
            self.backup().pass(now);
            if virtual_now >= self.next_check {
                self.next_check = virtual_now.saturating_add(CHECK);
                self.main().check();
                self.backup().check();
            }
        }
    }

    /// Runs until `done` or `limit`. True if done.
    fn run_until(&mut self, limit: Duration, mut done: impl FnMut(&mut Self) -> bool) -> bool {
        let end = self.sim.now().saturating_add(limit);
        while self.sim.now() < end {
            if done(self) {
                return true;
            }
            self.run(PASS);
        }
        done(self)
    }

    fn main(&self) -> MutexGuard<'_, Node> {
        self.main.lock().unwrap()
    }

    fn backup(&self) -> MutexGuard<'_, Node> {
        self.backup.lock().unwrap()
    }

    fn now(&self) -> Instant {
        host_time(self.sim.now())
    }

    /// The media time now.
    fn media_now(&self) -> u64 {
        let nanos = self.sim.ptp_now_ns(self.master).unwrap();
        u64::try_from(nanos * i128::from(SECOND) / 1_000_000_000).unwrap()
    }

    fn log(&self, n: usize) -> MutexGuard<'_, Log> {
        self.logs[n].lock().unwrap()
    }

    fn states(&self) -> (RedundancyState, RedundancyState) {
        (self.main().state(), self.backup().state())
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        for dir in &self.dirs {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Every receiver, for the checks of one case.
const ALL: [usize; 2] = [0, 1];

/// 24-bit full scale, for steps in dBFS.
const FULL_SCALE: f64 = 8_388_608.0;

/// Samples in milliseconds.
#[expect(clippy::cast_precision_loss, reason = "test durations are short")]
fn ms(samples: u64) -> f64 {
    samples as f64 / MS as f64
}

/// A step in dB below full scale.
#[expect(clippy::cast_precision_loss, reason = "a step is below 2^24")]
fn dbfs(step: i64) -> f64 {
    20.0 * (step as f64 / FULL_SCALE).log10()
}

impl Rig {
    /// Runs until both engines are ready, one in control and one following
    /// it, and the engine in control has the follower's ready status.
    fn ready(&mut self) {
        let ready = self.run_until(Duration::from_secs(10), |rig| {
            let (main, backup) = (
                rig.main().role.report().unwrap(),
                rig.backup().role.report().unwrap(),
            );
            let leader = match (main.state, backup.state) {
                (RedundancyState::InControl, RedundancyState::Following) => &main,
                (RedundancyState::Following, RedundancyState::InControl) => &backup,
                _ => return false,
            };
            main.not_ready.is_empty()
                && backup.not_ready.is_empty()
                && leader.peer == Some(Vec::new())
        });
        assert!(
            ready,
            "not ready: {:?}",
            (self.main().role.report(), self.backup().role.report())
        );
    }

    fn node(&self, side: Side) -> MutexGuard<'_, Node> {
        match side {
            Side::Main => self.main(),
            Side::Backup => self.backup(),
        }
    }

    fn rename(&self, side: Side, name: &str) -> Response {
        let now = self.now();
        self.node(side).rename(name, now)
    }

    fn hand_over(&self, side: Side) -> Response {
        let now = self.now();
        self.node(side).handle(OPERATOR, Request::HandOver, now)
    }

    /// Every receiver made one cut since `from`, to `to`, and presented 0
    /// missing samples from `from` to now. The two engines' outputs match
    /// sample for sample, so the step at each cut is the signal's own step.
    /// Returns the cuts.
    fn assert_one_cut(&self, from: u64, to: Heard) -> [Cut; 2] {
        let until = self.media_now() - SECOND / 10;
        ALL.map(|n| {
            let log = self.log(n);
            let heard = log.heard_since(from);
            assert!(
                matches!(heard[..], [(_, side)] if side == to),
                "receiver {n}: not one cut to {to:?}: {heard:?}"
            );
            assert_eq!(
                log.missing(from, until),
                0,
                "receiver {n}: {:?}",
                log.audio_since(from)
            );
            let cut = log.cuts_since(from)[0];
            assert_eq!(cut.to, to);
            assert_eq!(cut.step, cut.natural, "receiver {n}: a click at the cut");
            cut
        })
    }

    /// Runs until the backup is in control and the main follows it or is
    /// dead. Returns how long it took.
    fn takeover(&mut self) -> Duration {
        let start = self.now();
        let took = self.run_until(Duration::from_secs(3), |rig| {
            let main = rig.main();
            rig.backup().state() == RedundancyState::InControl
                && (!main.alive || main.state() == RedundancyState::Following)
        });
        assert!(took, "no takeover: {:?}", self.states());
        self.now() - start
    }

    /// The operator returns to the main: edits on the backup, then a
    /// hand-over. The main takes control with every edit, and every
    /// receiver cuts to it with 0 missing samples. The main must have
    /// played for a moment: a return does not check the slot that it cuts
    /// at (Tunnel AB-31).
    fn return_to_main(&mut self, edit: &str) -> [Cut; 2] {
        self.ready();
        self.run(Duration::from_secs(1));
        assert!(matches!(
            self.rename(Side::Backup, edit),
            Response::Accepted(_)
        ));
        let from = self.media_now();
        // A hand-over waits for the main's status of the edit (architecture
        // section 8.8), so the operator asks until it is done.
        let handed = self.run_until(Duration::from_secs(1), |rig| {
            rig.hand_over(Side::Backup) == Response::Done
        });
        assert!(handed, "the main did not report the edit");
        self.run(Duration::from_secs(2));
        assert_eq!(
            self.states(),
            (RedundancyState::InControl, RedundancyState::Following)
        );
        assert_eq!(self.main().name(), edit, "no edit is lost");
        assert_eq!(self.backup().name(), edit);
        let cuts = self.assert_one_cut(from, Heard::Main);
        println!(
            "P5 return ({edit}): the main has the last edit; 0 missing samples; cuts at {:?} samples after the hand-over",
            cuts.map(|cut| cut.at - from)
        );
        cuts
    }

    /// Cuts or restores every link of the main: its Tunnel path and the
    /// link between the engines.
    fn main_link(&mut self, up: bool) {
        let host = self.sim.host(self.main().device);
        self.sim.net().set_link_up(host, Path::A, up);
        for node in [&self.main, &self.backup] {
            let mut node = node.lock().unwrap();
            node.up = up;
            if !up {
                node.close();
            }
        }
    }

    /// Cuts the main's power: the engine and its device die at once.
    fn kill_main(&mut self) {
        let device = self.main().device;
        self.sim.power_off(device);
        self.main().alive = false;
        // Its link to the backup's server closes.
        self.backup().close();
    }

    fn lossy(&self, from: DeviceIndex, to: DeviceIndex, lossy: bool) {
        let impairment = if lossy {
            Impairment {
                loss_ppm: 1_000_000,
                ..Impairment::LAN
            }
        } else {
            Impairment::LAN
        };
        self.sim
            .net()
            .set_link(self.sim.host(from), self.sim.host(to), Path::A, impairment);
    }

    fn print_cuts(case: &str, from: u64, cuts: &[Cut; 2]) {
        let at = cuts.map(|cut| cut.at - from);
        let step = cuts.iter().map(|cut| cut.step).max().unwrap_or(0);
        println!(
            "P5 {case}: 0 missing samples; cuts at {at:?} samples after the failure; \
             largest step at the cut {step} ({:.1} dBFS), the signal's own step, no added click",
            dbfs(step)
        );
    }
}

/// Plan P5, every failure of the main with the show running: a DSP halt
/// with the process alive (withhold), a takeover with edits on the backup
/// that the old main follows, a lossless return, the loss of the main's
/// links, packet loss at one receiver, a blocked switch report, and a kill
/// of the main. 0 missing samples at every receiver for each, and no step
/// at a cut beyond the signal's own.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one system through every case, in order"
)]
fn the_backup_takes_over_with_no_missing_sample() {
    let mut rig = Rig::new(5);
    rig.ready();
    rig.run(Duration::from_secs(1));

    // A forced DSP halt with the process alive: the main withholds.
    let from = rig.media_now();
    {
        let mut main = rig.main();
        main.control.stop();
        main.halted = true;
    }
    let took = rig.takeover();
    println!("P5 DSP halt: the backup in control {took:?} after the halt");
    rig.run(Duration::from_secs(1));
    let cuts = rig.assert_one_cut(from, Heard::Backup);
    Rig::print_cuts("DSP halt", from, &cuts);
    assert!(matches!(
        rig.rename(Side::Backup, "Edited on the backup"),
        Response::Accepted(_)
    ));
    assert_eq!(
        rig.rename(Side::Main, "Edited on the old main"),
        Response::Failed(Failure::NotInControl)
    );
    // The host starts the main's engine again; the old main follows.
    {
        let mut main = rig.main();
        let plan = main.plan;
        main.restart(plan);
    }
    rig.ready();
    assert_eq!(rig.main().name(), "Edited on the backup");
    rig.return_to_main("Last edit before the return");
    assert_eq!(
        rig.rename(Side::Backup, "On the old backup"),
        Response::Failed(Failure::NotInControl)
    );

    // The main loses its network links for 1 s. The master's switch does
    // not reach it; the side repair tells it after the link comes back.
    rig.run(Duration::from_secs(1));
    let from = rig.media_now();
    rig.main_link(false);
    rig.run(Duration::from_secs(1));
    let cuts = rig.assert_one_cut(from, Heard::Backup);
    Rig::print_cuts("main links lost", from, &cuts);
    assert_eq!(rig.backup().state(), RedundancyState::InControl);
    rig.main_link(true);
    let took = rig.takeover();
    println!(
        "P5 main links lost: the old main follows {took:?} after its link came back (side repair)"
    );
    assert!(took <= CHECK + PASS * 4, "{took:?}");
    rig.return_to_main("After the link loss");

    // Packet loss on the main's flow to one receiver: every receiver is
    // on the backup within 100 ms of the first cut (Tunnel ROUTE-90).
    rig.run(Duration::from_secs(1));
    let from = rig.media_now();
    let main = rig.main().device;
    rig.lossy(main, rig.receivers[0], true);
    rig.run(Duration::from_secs(1));
    let cuts = rig.assert_one_cut(from, Heard::Backup);
    let spread = cuts[1].at.abs_diff(cuts[0].at);
    assert!(cuts[0].at <= cuts[1].at, "the lossy receiver cut first");
    assert!(spread <= 100 * MS, "spread {spread} samples");
    Rig::print_cuts("loss at one receiver", from, &cuts);
    println!(
        "P5 loss at one receiver: every receiver on the backup {spread} samples ({:.2} ms) after the first cut",
        ms(spread)
    );
    rig.takeover();
    rig.lossy(main, rig.receivers[0], false);
    rig.return_to_main("After the packet loss");

    // A blocked switch report: receiver 0 loses the main and the master.
    // It cuts alone and raises split mix 1 s later; the engines get no
    // switch. When it reaches the master again, its status moves the whole
    // group to the backup (ROUTE-91).
    rig.run(Duration::from_secs(1));
    let from = rig.media_now();
    rig.lossy(main, rig.receivers[0], true);
    rig.lossy(rig.receivers[0], rig.master, true);
    rig.run(Duration::from_millis(100));
    let cut = match rig.log(0).heard_since(from)[..] {
        [(at, Heard::Backup)] => at,
        ref other => panic!("receiver 0 did not cut: {other:?}"),
    };
    assert!(rig.log(1).heard_since(from).is_empty());
    let r0 = rig.receivers[0];
    let split = |rig: &mut Rig| {
        rig.sim
            .status(r0)
            .protection
            .first()
            .is_some_and(|s| s.split)
    };
    assert!(rig.run_until(Duration::from_millis(2_100), split));
    let shown = rig.media_now() - cut;
    assert!(
        (SECOND..=SECOND + SECOND / 50).contains(&shown),
        "split mix after {shown} samples"
    );
    assert!(
        rig.log(1).heard_since(from).is_empty(),
        "the others stay on the main"
    );
    assert_eq!(
        rig.states(),
        (RedundancyState::InControl, RedundancyState::Following)
    );
    println!(
        "P5 blocked report: split mix shown {shown} samples ({:.1} ms) after the cut; no engine switched",
        ms(shown)
    );
    rig.lossy(main, rig.receivers[0], false);
    rig.lossy(rig.receivers[0], rig.master, false);
    rig.takeover();
    rig.run(Duration::from_secs(1));
    let until = rig.media_now();
    assert_eq!(ALL.map(|n| rig.log(n).missing(from, until)), [0, 0]);
    rig.return_to_main("After the blocked report");

    // kill -9 of the main, or power loss of its box: the engine and its
    // device die at once.
    rig.run(Duration::from_secs(1));
    let from = rig.media_now();
    let killed = rig.now();
    rig.kill_main();
    let took = rig.takeover();
    assert!(matches!(
        rig.rename(Side::Backup, "After the kill"),
        Response::Accepted(_)
    ));
    println!(
        "P5 main killed: the backup accepts edits {:?} after the kill",
        rig.now() - killed
    );
    assert!(took <= Duration::from_millis(50), "{took:?}");
    rig.run(Duration::from_secs(1));
    let cuts = rig.assert_one_cut(from, Heard::Backup);
    Rig::print_cuts("main killed", from, &cuts);
}

/// Plan P5, a cycle change of the main engine with the show running: no
/// switch, and the new session plays within 1 s (the host restarts the
/// session at its next pass). A kill of the main during a cycle change:
/// every receiver switches when it arms again, 1 s after the commit
/// (Tunnel AB-30).
#[test]
fn a_cycle_change_does_not_switch_and_a_kill_during_it_does() {
    let mut rig = Rig::new(9);
    rig.ready();
    rig.run(Duration::from_secs(1));
    // A new input of 6-sample packets, to both engines as every input of
    // the show is, makes their cycle 6; its removal makes it 12 again.
    let narrow = rig
        .endpoints
        .map(|endpoints| op(NARROW, 0, endpoints.inputs, 100, 1));
    for (case, kind) in [
        ("to 6 frames", RouteOpKind::Add),
        ("back to 12", RouteOpKind::Remove),
    ] {
        let from = rig.media_now();
        let ops = narrow.map(|op| RouteOp { kind, ..op }).to_vec();
        let t = rig.txn(|client| client.route(ops.clone())).at.0;
        rig.run(Duration::from_secs(3));
        let block = if kind == RouteOpKind::Add { 6 } else { 12 };
        assert_eq!(rig.main().plan.block.get(), block);
        assert_eq!(rig.backup().plan.block.get(), block);
        rig.ready();
        for n in ALL {
            let log = rig.log(n);
            let heard = log.heard_since(from);
            assert!(
                heard.iter().all(|(_, side)| *side != Heard::Backup),
                "receiver {n} switched: {heard:?}"
            );
            let audio = log.audio_since(t);
            let resumed = audio
                .iter()
                .find(|(_, audio)| *audio != Audio::Silence)
                .unwrap_or_else(|| panic!("receiver {n} never played again: {audio:?}"))
                .0;
            let gap = resumed - t;
            assert!(gap < SECOND, "receiver {n} played {gap} samples after T");
            println!(
                "P5 cycle change {case}: no switch; receiver {n} silent from T, plays {gap} samples ({:.1} ms) after T; then {:?}",
                ms(gap),
                audio.last().map(|a| a.1)
            );
        }
        let latencies = (rig.main().control.latency(), rig.backup().control.latency());
        println!(
            "P5 cycle change {case}: latency main {} backup {}; backup {:?}",
            latencies.0,
            latencies.1,
            rig.backup().role.report().map(|r| r.not_ready)
        );
        for n in ALL {
            let state = rig.sim.status(rig.receivers[n]).protection[0];
            assert!(
                state.side == tunnel_types::Side::Main && state.armed,
                "{state:?}"
            );
        }
    }

    // kill -9 of the main at T of a cycle change.
    rig.ready();
    rig.run(Duration::from_secs(1));
    let ops = narrow.to_vec();
    let t = rig.txn(|client| client.route(ops.clone())).at.0;
    // The main dies after T and before its new session plays: step the
    // network alone to the first cycle after T, with no control pass.
    rig.run_until(Duration::from_secs(2), |rig| rig.media_now() + 10 * MS >= t);
    let to_t = Duration::from_nanos((t - rig.media_now() + 12) * 1_000_000 / MS);
    rig.sim.run_for(to_t);
    assert!(rig.media_now() >= t);
    assert_eq!(
        rig.main().plan.block.get(),
        12,
        "the main's new session has not started"
    );
    rig.kill_main();
    rig.run(Duration::from_secs(3));
    for n in ALL {
        let log = rig.log(n);
        let heard = log.heard_since(t);
        let cut = heard
            .iter()
            .find(|(_, side)| *side == Heard::Backup)
            .unwrap_or_else(|| panic!("receiver {n} did not switch: {heard:?}"))
            .0;
        assert_eq!(heard.last().map(|c| c.1), Some(Heard::Backup));
        let after = cut - t;
        assert!(
            (SECOND..=SECOND + SECOND / 100).contains(&after),
            "receiver {n}: {after}"
        );
        println!(
            "P5 kill during a cycle change: receiver {n} switches {after} samples ({:.1} ms) after T, silent before by design (disarmed)",
            ms(after)
        );
    }
    assert_eq!(rig.backup().state(), RedundancyState::InControl);
    assert!(matches!(
        rig.rename(Side::Backup, "After the kill"),
        Response::Accepted(_)
    ));
}
