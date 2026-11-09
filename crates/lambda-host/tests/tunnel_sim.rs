//! The Lambda Tunnel device in a simulated Tunnel system: a test-pattern
//! device feeds "Lambda inputs", a passthrough show runs, and "Lambda
//! outputs" feeds a recorder device.
//!
//! `SimSystem` runs every device on one thread in virtual time, so the
//! engine's lead cannot run on its own real-time thread: it would fall
//! behind the simulated clock. Here the device's app is the production
//! [`EngineApp`], and the lead steps right after it in the same cycle (as
//! the offline runner does). The adapter, the cycle clock and the one
//! block of engine latency are the same as in production.
//!
//! This binary sets an allocator that aborts the process if the adapter
//! allocates or frees inside a cycle (architecture section 4, rule 5).

use std::num::NonZeroU16;
use std::time::Duration;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use lambda_dsp::Width;
use lambda_engine::cost::{BudgetPercent, CostModel, Policy, WorkerChoice};
use lambda_engine::plan::{BlockFrames, IoChannels, PlanConfig};
use lambda_engine::runtime::Lead;
use lambda_engine::{DEFAULT_HISTORY, Engine, EngineConfig};
use lambda_host::tunnel::{self, Endpoints, EngineApp, Query, TunnelControl};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, InputPatch,
    InsertCount, IoChannel, OutputPatch, OutputSource, Show, ShowId, SourceSide, Tap,
};
use lambda_protocol::EngineId;
use tunnel_device::{ClientError, DeviceIndex, Pending, SimDeviceSpec, SimSystem};
use tunnel_host::audio::apps::{RecordedBlock, Recorder, TestPattern};
use tunnel_host::audio::{AudioApp, AudioBuffers, AudioLayout, Block};
use tunnel_types::{
    ChannelRef, ClockState, EndpointDecl, EndpointId, EndpointKind, ErrorCode, LatencyClass,
    MediaTime, Route, RouteOpKind, SampleRate, SystemConfig, TxnReply,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: SampleRate = SampleRate::Hz96000;

/// The routed channels.
const CHANNELS: u16 = tunnel::CHANNELS;

/// The engine block: the Tunnel cycle with 12-sample flows.
const BLOCK: BlockFrames = match BlockFrames::new(12) {
    Some(block) => block,
    None => panic!("12 frames is a valid block"),
};

const PATTERN: EndpointId = EndpointId([0x50; 16]);
const RECORD: EndpointId = EndpointId([0x52; 16]);

/// Long enough for any single request.
const REQUEST: Duration = Duration::from_secs(15);

/// Long enough for PTP to lock and every device to register.
const SETTLE: Duration = Duration::from_secs(30);

/// The Lambda device's app: the adapter, then one lead step.
struct Stepped {
    app: EngineApp,
    lead: Lead,
}

impl AudioApp for Stepped {
    fn process(&mut self, block: &mut Block<'_>) {
        assert_no_alloc(|| self.app.process(block));
        self.lead.step();
    }
}

fn endpoint(id: EndpointId, kind: EndpointKind) -> EndpointDecl {
    EndpointDecl {
        id,
        kind,
        channel_count: CHANNELS,
        label: format!("{kind:?}"),
        channel_labels: None,
    }
}

fn device(
    sim: &mut SimSystem,
    n: u8,
    endpoints: Vec<EndpointDecl>,
    app: Box<dyn AudioApp>,
) -> DeviceIndex {
    let mut spec = SimDeviceSpec::host(&format!("device {n}"), [10, 0, 0, n]);
    spec.config.endpoints = endpoints;
    spec.app = app;
    sim.add_device(spec).unwrap()
}

/// Input `k` through channel `k` and its own bus to output `k`, at unity
/// gain.
fn passthrough() -> Show {
    let mut show = Show::new(
        ShowId::generate(),
        "Passthrough",
        lambda_dsp::SampleRate::Hz96000,
        ClockSource::Tunnel,
    );
    for index in 0..CHANNELS {
        let bus = Bus::new(
            BusId::generate(),
            BusPreset::Aux,
            Width::Mono,
            BusProfile::In32,
        );
        let mut channel = Channel::new(
            ChannelId::generate(),
            format!("Input {index}"),
            Width::Mono,
            InsertCount::Four,
        );
        channel.sends.push(BusSend::new(bus.id, Tap::PreFader));
        show.patch.inputs.push(InputPatch {
            channel: channel.id,
            side: SourceSide::A,
            input: IoChannel(index),
        });
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Bus(bus.id),
            output: IoChannel(index),
        });
        show.channels.push(channel);
        show.buses.push(bus);
    }
    show
}

/// Runs the simulation until `query` replies.
fn wait<T>(sim: &mut SimSystem, mut query: Query<T>) -> T {
    let end = sim.now().saturating_add(REQUEST);
    while sim.now() < end {
        if let Some(reply) = query.try_take() {
            return reply.unwrap();
        }
        sim.run_for(Duration::from_millis(1));
    }
    panic!("no query reply");
}

/// Runs until the master has made all four endpoints active.
fn wait_for_endpoints(sim: &mut SimSystem, control: &TunnelControl) {
    for _ in 0..40 {
        let records = wait(sim, control.all_endpoints());
        if records.len() == 4 && records.iter().all(|r| r.active_host.is_some()) {
            return;
        }
        sim.run_for(Duration::from_millis(500));
    }
    panic!("the endpoints did not become active");
}

/// Sends a route request, and again while the master is busy.
fn route(sim: &mut SimSystem, request: impl Fn() -> Pending<TxnReply>) -> TxnReply {
    for _ in 0..20 {
        match sim.wait(request(), REQUEST) {
            Ok(reply) => return reply,
            Err(ClientError::Rejected(error)) if error.code.effective() == ErrorCode::Busy => {
                sim.run_for(Duration::from_millis(500));
            }
            Err(error) => panic!("route failed: {error}"),
        }
    }
    panic!("the master stayed busy");
}

/// The test pattern of all channels for the `frames` media times from
/// `time`, channel after channel.
fn pattern(time: u64, frames: usize) -> Vec<i32> {
    let decls = [endpoint(PATTERN, EndpointKind::Source)];
    let layout = AudioLayout::new(&decls);
    let mut buffers = AudioBuffers::new(&layout);
    TestPattern::new(0, None).process(&mut buffers.block(&layout, MediaTime(time), frames));
    (0..usize::from(CHANNELS))
        .flat_map(|channel| buffers.source(channel).unwrap()[..frames].to_vec())
        .collect()
}

/// A passthrough engine with the Tunnel I/O of a 12-frame cycle at
/// 96 kHz, and its configuration.
fn passthrough_engine() -> (Engine, PlanConfig) {
    let plan = PlanConfig {
        rate: lambda_dsp::SampleRate::Hz96000,
        block: BLOCK,
        io: IoChannels {
            inputs: tunnel::CHANNELS,
            outputs: tunnel::CHANNELS,
        },
    };
    let show = passthrough();
    let engine = lambda_engine::start(
        EngineConfig {
            engine: EngineId(show.id.0),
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
    .unwrap();
    assert!(engine.control.unadmitted().is_none());
    (engine, plan)
}

/// Creates a system on `master`, adopts `others` and runs until each is
/// locked and registered.
fn system(sim: &mut SimSystem, master: DeviceIndex, others: &[DeviceIndex]) {
    sim.create_system(master, RATE).unwrap();
    for &other in others {
        sim.adopt(master, other).unwrap();
    }
    let settled = sim.run_until(SETTLE, |sim| {
        sim.status(master).master
            && others.iter().all(|&device| {
                let status = sim.status(device);
                status.registered && status.clock == Some(ClockState::Locked)
            })
    });
    assert!(settled, "the system did not settle");
}

/// Routes the pattern into "Lambda inputs" and "Lambda outputs" to the
/// recorder, all channels from 0, and checks the routes that the master
/// reports. Returns both transaction replies, in that order.
fn route_through(sim: &mut SimSystem, control: &TunnelControl) -> (TxnReply, TxnReply) {
    let count = NonZeroU16::new(CHANNELS).unwrap();
    let pattern = ChannelRef {
        endpoint: PATTERN,
        channel: 0,
    };
    let recorder = ChannelRef {
        endpoint: RECORD,
        channel: 0,
    };
    let into = route(sim, || {
        control.route_into(RouteOpKind::Add, pattern, 0, count)
    });
    let from = route(sim, || {
        control.route_from(RouteOpKind::Add, 0, recorder, count)
    });
    let routes = wait(sim, control.routes());
    assert_eq!(routes.len(), 2 * usize::from(CHANNELS));
    assert!(routes.contains(&Route {
        source: ChannelRef {
            endpoint: PATTERN,
            channel: 7,
        },
        sink: ChannelRef {
            endpoint: control.endpoints().inputs,
            channel: 7,
        },
    }));
    (into, from)
}

/// Checks every recorded sample: zero before media time `first`, then the
/// pattern `total` samples earlier. Returns how many samples were at or
/// after `first`.
fn check(blocks: &[RecordedBlock], first: u64, total: u64) -> u64 {
    let mut checked = 0;
    for block in blocks {
        let frames = block.samples.len() / usize::from(CHANNELS);
        let expected = pattern(block.time.0 - total, frames);
        for (index, (&sample, &want)) in block.samples.iter().zip(&expected).enumerate() {
            let time = block.time.0 + u64::try_from(index % frames).unwrap();
            let channel = index / frames;
            let want = if time < first { 0 } else { want };
            assert_eq!(sample, want, "channel {channel} at {time}");
            checked += u64::from(time >= first);
        }
    }
    checked
}

/// Plan phase P7: samples of all 128 routed channels pass the Tunnel flow into
/// "Lambda inputs", a passthrough show and the flow from "Lambda outputs"
/// bit-exact, and arrive at the recorder after the two flow latencies plus
/// the engine's declared latency. No cycle is skipped, and the adapter
/// does not allocate in a cycle.
#[test]
fn routed_pattern_passes_the_engine_intact_at_the_declared_latency() {
    let dir = std::env::temp_dir().join(format!("lambda-tunnel-sim-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let endpoints = Endpoints::load_or_create(&dir.join("endpoints")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    let (mut engine, plan) = passthrough_engine();
    let engine_latency = u64::from(engine.control.latency());
    let (app, mut link) = EngineApp::new(
        Box::new(tunnel::protect::NoWithhold),
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
    );
    assert!(link.attach(engine.io).is_ok());

    let mut sim = SimSystem::new(7);
    let source = device(
        &mut sim,
        1,
        vec![endpoint(PATTERN, EndpointKind::Source)],
        Box::new(TestPattern::new(0, None)),
    );
    let lambda = device(
        &mut sim,
        2,
        endpoints.decls(),
        Box::new(Stepped {
            app,
            lead: engine.lead,
        }),
    );
    let (recorder, mut recording) = Recorder::new(0, CHANNELS, 4_000);
    let sink = device(
        &mut sim,
        3,
        vec![endpoint(RECORD, EndpointKind::Sink)],
        Box::new(recorder),
    );
    system(&mut sim, source, &[lambda, sink]);
    assert_eq!(link.plan_config(sim.status(lambda).adoption), Some(plan));

    let control = TunnelControl::new(sim.device_client(lambda).unwrap(), endpoints);
    wait_for_endpoints(&mut sim, &control);
    let (into, from) = route_through(&mut sim, &control);
    assert_eq!(wait(&mut sim, control.devices()).len(), 3);

    recording.take();
    let mut blocks = Vec::new();
    for _ in 0..30 {
        sim.run_for(Duration::from_millis(100));
        blocks.extend(recording.take());
    }
    assert_eq!(link.plan_config(sim.status(lambda).adoption), Some(plan));
    let counters = link.counters();
    assert!(counters.cycles > 0);
    assert_eq!(counters.skipped, 0);

    let media = sim.status(lambda).media.expect("Tunnel receive statistics");
    assert!(media.rx.iter().any(|flow| flow.received > 0));
    let expected = tunnel::receive_counters(&media.rx);
    engine.control.set_tunnel_counters(expected);
    let mut messages = Vec::new();
    engine.control.handle(
        lambda_engine::control::Origin::Client(lambda_engine::control::ClientId(0)),
        lambda_protocol::Request::Subscribe(lambda_protocol::Subscribe {
            state: lambda_protocol::StateMode::Off,
            meters: Vec::new(),
            telemetry: true,
            midi: false,
            ..lambda_protocol::Subscribe::default()
        }),
        std::time::Instant::now(),
        &mut messages,
    );
    engine
        .control
        .tick(std::time::Instant::now(), &mut messages);
    assert!(messages.iter().any(|message| matches!(&message.message,
        lambda_protocol::EngineMessage::Telemetry(telemetry) if telemetry.tunnel == Some(expected))));

    let flow = u64::from(SystemConfig::defaults(RATE).latency(LatencyClass::Host));
    let total = 2 * flow + engine_latency;
    // The recorder presents Lambda output m at m + flow; that output is
    // the input that Lambda presented at m - engine_latency.
    let first = (from.at.0 + flow).max(into.at.0 + total);
    let checked = check(&blocks, first, total);
    // About 2.5 s of all 128 channels at 96 kHz.
    assert!(
        checked > 2 * 96_000 * u64::from(CHANNELS),
        "{checked} samples checked"
    );
}
