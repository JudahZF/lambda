//! DRAFT (plan F3, decision 12). The draft Phonon backend against a
//! simulated Phonon on Tunnel's simulated product channel, namespace 6,
//! which the pinned Tunnel accepts although its registry does not list
//! it. Two Lambda devices share the Phonon: A owns input 1, B does not.
//!
//! The simulated Phonon follows Lambda's draft schema
//! (`lambda_host::preamp::phonon_draft::messages`) and the rules that the
//! draft assumes: the first controller that claims an input owns it, only
//! the owner may set it, a gain step happens [`LEAD`] frames after the set
//! and goes as a `gain-step` to every other subscriber.

use std::collections::BTreeSet;
use std::num::NonZeroU16;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use lambda_engine::runtime::{GainAt, InputGain};
use lambda_host::preamp::phonon_draft::messages::{
    self, FromPhonon, GainStep, Hello, Set, Setting, State, ToPhonon,
};
use lambda_host::preamp::{PhononDraft, Preamps};
use lambda_host::tunnel::{Endpoints, Query, TunnelControl};
use lambda_model::{IoChannel, Preamp, PreampId, PreampTarget, PreampValues, SampleRate, cbor};
use tunnel_device::{ClientError, DeviceIndex, Pending, SimDeviceSpec, SimSystem};
use tunnel_host::audio::{AudioApp, Block};
use tunnel_host::product::messages::ProductEvent;
use tunnel_host::product::port::ProductPort;
use tunnel_product::{LaneKey, Namespace};
use tunnel_types::{
    ChannelRef, ClockState, EndpointDecl, EndpointId, EndpointKind, ErrorCode, RouteOpKind,
    TxnReply,
};

const PHONON: EndpointId = EndpointId([0x60; 16]);
const INPUTS: u16 = 16;
/// A gain step happens this many frames after its set: 10 ms at 48 kHz.
const LEAD: u64 = 480;
/// Engine A's inputs 5 to 8 get Phonon inputs 1 to 4; engine B's 11 to 14.
const A_FIRST: u16 = 4;
const B_FIRST: u16 = 10;
const REQUEST: Duration = Duration::from_secs(15);
const SETTLE: Duration = Duration::from_secs(30);

/// Values that the simulated Phonon holds exactly.
const SHOW: PreampValues = PreampValues {
    gain_db: 39.6,
    pad: false,
    phantom: true,
    high_pass_hz: Some(80.0),
};

fn target(input: u16) -> PreampTarget {
    PreampTarget::Tunnel {
        endpoint: PHONON.0,
        input,
    }
}

/// The Phonon's app: it only keeps the media time of its last cycle.
struct Clock(Arc<AtomicU64>);

impl AudioApp for Clock {
    fn process(&mut self, block: &mut Block<'_>) {
        self.0.store(block.time().0, Ordering::Relaxed);
    }
}

/// A simulated Phonon: the draft schema's device side.
struct SimPhonon {
    port: ProductPort,
    boot: u64,
    media: Arc<AtomicU64>,
    states: Vec<State>,
    subscribers: BTreeSet<EndpointId>,
    /// Every set that it received: the sender and the set.
    received: Vec<(EndpointId, Set)>,
    /// The media time of each gain step that is not a restore.
    steps: Vec<u64>,
    /// True for each input whose gain was set since boot.
    set: Vec<bool>,
}

impl SimPhonon {
    fn new(mut port: ProductPort, boot: u64, media: Arc<AtomicU64>) -> Self {
        port.register(PHONON, Namespace(messages::NAMESPACE))
            .unwrap();
        let boot_state = |input| State {
            input,
            gain: 56,
            pad: true,
            phantom: false,
            high_pass: None,
            owner: None,
        };
        Self {
            port,
            boot,
            media,
            states: (0..INPUTS).map(boot_state).collect(),
            subscribers: BTreeSet::new(),
            received: Vec::new(),
            steps: Vec::new(),
            set: vec![false; usize::from(INPUTS)],
        }
    }

    fn send(&mut self, to: EndpointId, message: &FromPhonon) {
        let lane = LaneKey {
            source: PHONON,
            destination: to,
            namespace: Namespace(messages::NAMESPACE),
            number: messages::LANE,
        };
        self.port.send(lane, cbor::encode(message));
    }

    fn report(&mut self, input: u16) {
        let state = FromPhonon::State(self.states[usize::from(input)]);
        for to in self.subscribers.clone() {
            self.send(to, &state);
        }
    }

    fn serve(&mut self) {
        while let Some(event) = self.port.poll_event() {
            let ProductEvent::Ready {
                lane,
                session,
                sequence,
                message,
                ..
            } = event
            else {
                continue;
            };
            self.port.take(lane, session, sequence);
            match cbor::decode::<ToPhonon>(&message).unwrap() {
                ToPhonon::Subscribe(subscribe) => {
                    let new = self.subscribers.insert(lane.source);
                    for input in subscribe.claims {
                        let state = &mut self.states[usize::from(input)];
                        state.owner.get_or_insert(lane.source.0);
                    }
                    let hello = FromPhonon::Hello(Hello {
                        boot: self.boot,
                        inputs: INPUTS,
                    });
                    self.send(lane.source, &hello);
                    if new || subscribe.full {
                        for state in self.states.clone() {
                            self.send(lane.source, &FromPhonon::State(state));
                        }
                    }
                }
                ToPhonon::Set(set) => {
                    self.received.push((lane.source, set));
                    let index = usize::from(set.input);
                    if self.states[index].owner == Some(lane.source.0) {
                        self.apply(lane.source, set);
                    }
                    self.report(set.input);
                }
            }
        }
    }

    fn apply(&mut self, owner: EndpointId, set: Set) {
        let index = usize::from(set.input);
        let state = &mut self.states[index];
        match set.value {
            Setting::Gain(gain) => {
                let restore = !std::mem::replace(&mut self.set[index], true);
                let step = GainStep {
                    input: set.input,
                    old: state.gain,
                    new: gain,
                    media_time: self.media.load(Ordering::Relaxed) + LEAD,
                    restore,
                };
                state.gain = gain;
                if !restore {
                    self.steps.push(step.media_time);
                }
                for to in self.subscribers.clone() {
                    if to != owner {
                        self.send(to, &FromPhonon::GainStep(step));
                    }
                }
            }
            Setting::Pad(on) => state.pad = on,
            Setting::Phantom(on) => state.phantom = on,
            Setting::HighPass(hz) => state.high_pass = hz,
        }
    }

    /// The values that `from` sent for `input`, in order.
    fn sets_from(&self, from: EndpointId, input: u16) -> Vec<Setting> {
        (self.received.iter())
            .filter(|(sender, set)| *sender == from && set.input == input)
            .map(|(_, set)| set.value)
            .collect()
    }
}

/// One Lambda engine's preamp part on its own simulated device.
struct Engine {
    endpoints: Endpoints,
    preamps: Preamps,
    show: Vec<Preamp>,
    owners: Vec<PreampTarget>,
}

impl Engine {
    fn follow(&mut self) {
        self.preamps.follow(&self.show, &self.owners, true);
    }

    fn report(&self, input: u16) -> Option<lambda_protocol::PreampReport> {
        let target = target(input);
        (self.preamps.report().iter())
            .find(|report| report.target == target)
            .cloned()
    }
}

/// The system: a master, two Lambda devices, the Phonon, and each part.
struct Rig {
    sim: SimSystem,
    phonon_device: DeviceIndex,
    media: Arc<AtomicU64>,
    phonon: SimPhonon,
    a: Engine,
    b: Engine,
    a_control: TunnelControl,
    virtual_micros: Arc<AtomicU64>,
}

fn endpoints(name: &str) -> Endpoints {
    let dir = std::env::temp_dir().join(format!(
        "lambda-phonon-draft-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let endpoints = Endpoints::load_or_create(&dir.join("endpoints")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    endpoints
}

fn lambda_device(sim: &mut SimSystem, n: u8, endpoints: Endpoints) -> DeviceIndex {
    let mut spec = SimDeviceSpec::host(&format!("Lambda {n}"), [10, 0, 0, n]);
    spec.config.endpoints = endpoints.decls();
    sim.add_device(spec).unwrap()
}

fn phonon_spec(media: &Arc<AtomicU64>) -> SimDeviceSpec {
    let mut spec = SimDeviceSpec::host("Stage left", [10, 0, 0, 9]);
    spec.config.info.model = "Phonon 16·8".into();
    spec.config.endpoints = vec![EndpointDecl {
        id: PHONON,
        kind: EndpointKind::Source,
        channel_count: INPUTS,
        label: "Phonon inputs".into(),
        channel_labels: None,
    }];
    spec.app = Box::new(Clock(Arc::clone(media)));
    spec
}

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

fn route(sim: &mut SimSystem, request: impl Fn() -> Pending<TxnReply>) {
    for _ in 0..20 {
        match sim.wait(request(), REQUEST) {
            Ok(_) => return,
            Err(ClientError::Rejected(error)) if error.code.effective() == ErrorCode::Busy => {
                sim.run_for(Duration::from_millis(500));
            }
            Err(error) => panic!("route failed: {error}"),
        }
    }
    panic!("the master stayed busy");
}

/// Routes Phonon inputs 1 to 4 into the engine inputs from `first`.
fn route_phonon(sim: &mut SimSystem, control: &TunnelControl, kind: RouteOpKind, first: u16) {
    let source = ChannelRef {
        endpoint: PHONON,
        channel: 0,
    };
    route(sim, || {
        control.route_into(kind, source, first, NonZeroU16::new(4).unwrap())
    });
}

/// A preamp part with the draft backend on `device`. Its frame map is the
/// presentation time itself: a test reads the frame as that time.
fn engine(
    sim: &mut SimSystem,
    device: DeviceIndex,
    endpoints: Endpoints,
    micros: &Arc<AtomicU64>,
) -> (Engine, TunnelControl) {
    let port = sim.take_product_port(device).unwrap();
    let control = TunnelControl::new(sim.device_client(device).unwrap(), endpoints);
    let micros = Arc::clone(micros);
    let backend = PhononDraft::new(
        port,
        control,
        Box::new(Some),
        Box::new(move || Duration::from_micros(micros.load(Ordering::Relaxed))),
    )
    .unwrap();
    let engine = Engine {
        endpoints,
        preamps: Preamps::new(Some(Box::new(backend))),
        show: vec![Preamp {
            id: PreampId::generate(),
            target: target(0),
            values: SHOW,
        }],
        owners: Vec::new(),
    };
    let control = TunnelControl::new(sim.device_client(device).unwrap(), endpoints);
    (engine, control)
}

impl Rig {
    fn new(seed: u64) -> Self {
        let mut sim = SimSystem::new(seed);
        let a_endpoints = endpoints("a");
        let b_endpoints = endpoints("b");
        let a_device = lambda_device(&mut sim, 1, a_endpoints);
        let b_device = lambda_device(&mut sim, 2, b_endpoints);
        let media = Arc::new(AtomicU64::new(0));
        let phonon_device = sim.add_device(phonon_spec(&media)).unwrap();
        sim.create_system(a_device, tunnel_types::SampleRate::Hz48000)
            .unwrap();
        sim.adopt(a_device, b_device).unwrap();
        sim.adopt(a_device, phonon_device).unwrap();
        let settled = sim.run_until(SETTLE, |sim| {
            [b_device, phonon_device].iter().all(|&device| {
                let status = sim.status(device);
                status.registered && status.clock == Some(ClockState::Locked)
            })
        });
        assert!(settled, "the system did not settle");
        let virtual_micros = Arc::new(AtomicU64::new(0));
        let (mut a, a_control) = engine(&mut sim, a_device, a_endpoints, &virtual_micros);
        let (b, b_control) = engine(&mut sim, b_device, b_endpoints, &virtual_micros);
        a.owners = vec![target(0)];
        for _ in 0..40 {
            let records = wait(&mut sim, a_control.all_endpoints());
            if records.len() == 5 && records.iter().all(|r| r.active_host.is_some()) {
                break;
            }
            sim.run_for(Duration::from_millis(500));
        }
        route_phonon(&mut sim, &a_control, RouteOpKind::Add, A_FIRST);
        route_phonon(&mut sim, &b_control, RouteOpKind::Add, B_FIRST);
        let port = sim.take_product_port(phonon_device).unwrap();
        let phonon = SimPhonon::new(port, 1, Arc::clone(&media));
        Self {
            sim,
            phonon_device,
            media,
            phonon,
            a,
            b,
            a_control,
            virtual_micros,
        }
    }

    /// Runs in steps of 1 ms, with every part, until `done` or `limit`.
    fn run_until(&mut self, limit: Duration, mut done: impl FnMut(&Self) -> bool) -> bool {
        let end = self.sim.now().saturating_add(limit);
        while self.sim.now() < end {
            if done(self) {
                return true;
            }
            self.sim.run_for(Duration::from_millis(1));
            (self.virtual_micros).store(self.sim.now().as_micros(), Ordering::Relaxed);
            self.phonon.serve();
            self.a.follow();
            self.b.follow();
        }
        done(self)
    }

    /// Runs until A owns input 1 at the show's values and B reads them.
    fn join(&mut self) {
        let joined = self.run_until(Duration::from_secs(10), |rig| {
            let a = rig.a.report(0);
            let b = rig.b.report(0);
            a.is_some_and(|a| a.owner && a.state == Some(SHOW))
                && b.is_some_and(|b| b.state == Some(SHOW))
        });
        assert!(joined, "A did not push, or B did not read the state");
    }
}

/// The owner's push in the order gain, pad, high-pass, phantom.
fn push() -> Vec<Setting> {
    vec![
        Setting::Gain(396),
        Setting::Pad(false),
        Setting::HighPass(Some(80)),
        Setting::Phantom(true),
    ]
}

/// A joined Phonon gets the owner's push, phantom last; the engine that
/// is not the owner sends nothing and reads the true state read-only. A
/// gain change by the owner reaches the other engine as a `gain-step`,
/// which becomes an F2 record at the frame of its media time plus the
/// flow latency; the owner does not compensate.
#[test]
fn a_phonon_gets_the_owners_push_and_a_gain_step_reaches_the_other_engine() {
    let mut rig = Rig::new(11);
    rig.join();
    let a_inputs = rig.a.endpoints.inputs;
    let b_inputs = rig.b.endpoints.inputs;
    assert_eq!(rig.phonon.sets_from(a_inputs, 0), push());
    assert!(
        rig.phonon
            .received
            .iter()
            .all(|(from, _)| *from != b_inputs),
        "B sends nothing"
    );
    let b_report = rig.b.report(0).unwrap();
    assert!(!b_report.owner);
    assert_eq!(b_report.inputs, [IoChannel(B_FIRST)]);
    assert_eq!(rig.a.report(0).unwrap().inputs, [IoChannel(A_FIRST)]);
    assert!(rig.a.preamps.take_gains(SampleRate::Hz48000).is_empty());
    assert!(rig.b.preamps.take_gains(SampleRate::Hz48000).is_empty());

    rig.a.show[0].values.gain_db = 45.6;
    let stepped = rig.run_until(Duration::from_secs(5), |rig| {
        rig.b
            .report(0)
            .and_then(|b| b.state)
            .map(|state| state.gain_db)
            == Some(45.6)
    });
    assert!(stepped, "the step did not reach B");
    let flows = wait(&mut rig.sim, rig.a_control.flows());
    let latency = (flows.iter())
        .find(|flow| {
            flow.tx.channels.contains(&ChannelRef {
                endpoint: PHONON,
                channel: 0,
            })
        })
        .map(|flow| u64::from(flow.declared_latency))
        .unwrap();
    assert_eq!(rig.phonon.steps.len(), 1);
    let frame = rig.phonon.steps[0] + latency;
    assert_eq!(
        rig.b.preamps.take_gains(SampleRate::Hz48000),
        [InputGain {
            input: IoChannel(B_FIRST),
            gain: 10.0_f32.powf(-6.0 / 20.0),
            at: GainAt::Frame(frame),
            ramp: 0,
        }]
    );
    assert!(
        rig.a.preamps.take_gains(SampleRate::Hz48000).is_empty(),
        "the owner hears its own change"
    );
    assert_eq!(
        rig.b.preamps.compensation(0, 0).unwrap().offsets[0]
            .db
            .to_bits(),
        (-6.0_f32).to_bits()
    );
}

/// A route change moves the preamp to the engine input that it feeds now.
/// A Phonon that leaves reads offline; when it comes back (a new boot, at
/// its boot state) the owner pushes everything again, phantom last.
#[test]
fn a_route_change_moves_the_preamp_and_a_returning_phonon_gets_the_push_again() {
    let mut rig = Rig::new(12);
    rig.join();
    let control = TunnelControl::new(
        rig.sim.device_client(DeviceIndex(0)).unwrap(),
        rig.a.endpoints,
    );
    route_phonon(&mut rig.sim, &control, RouteOpKind::Remove, A_FIRST);
    route_phonon(&mut rig.sim, &control, RouteOpKind::Add, 9);
    let moved = rig.run_until(Duration::from_secs(5), |rig| {
        rig.a.report(0).is_some_and(|a| a.inputs == [IoChannel(9)])
    });
    assert!(moved, "the preamp did not move to engine input 10");

    rig.sim.power_off(rig.phonon_device);
    let gone = rig.run_until(Duration::from_secs(10), |rig| {
        rig.a.report(0).is_some_and(|a| a.state.is_none())
    });
    assert!(gone, "A did not see the Phonon go");
    rig.sim
        .power_on(rig.phonon_device, Box::new(Clock(Arc::clone(&rig.media))))
        .unwrap();
    let port = rig.sim.take_product_port(rig.phonon_device).unwrap();
    rig.phonon = SimPhonon::new(port, 2, Arc::clone(&rig.media));
    let back = rig.run_until(Duration::from_secs(30), |rig| {
        rig.a.report(0).is_some_and(|a| a.state == Some(SHOW))
    });
    assert!(back, "A did not push again");
    assert_eq!(rig.phonon.sets_from(rig.a.endpoints.inputs, 0), push());
}
