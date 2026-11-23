//! DRAFT (plan F3, decision 12). The draft Phonon backend against a
//! simulated Phonon on Tunnel's simulated product channel, namespace 6,
//! which the pinned Tunnel accepts although its registry does not list
//! it. Two Lambda devices share the Phonon: A owns input 1, B does not.
//!
//! The simulated Phonon follows Lambda's draft schema
//! (`lambda_host::preamp::phonon_draft::messages`) and the rules that the
//! draft assumes: the first controller identity that claims an input owns
//! it, only a subscriber of that identity may set it, a gain step happens
//! [`LEAD`] frames after the set and goes as a `gain-step` to every other
//! subscriber when it is scheduled; the state report of a gain comes when
//! it is in effect, of the pad at once. A test can make it lose every set
//! or send malformed messages.

#![allow(clippy::float_cmp, reason = "the Phonon's gains are exact tenths")]

use std::collections::BTreeMap;
use std::num::NonZeroU16;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use lambda_engine::runtime::{GainAt, InputGain};
use lambda_host::preamp::phonon_draft::messages::{
    self, FromPhonon, GainStep, Hello, Set, Setting, State, ToPhonon,
};
use lambda_host::preamp::phonon_draft::owner_identity;
use lambda_host::preamp::{BackendKey, PhononDraft, Preamps};
use lambda_host::tunnel::{Endpoints, Query, TunnelControl};
use lambda_model::{
    IoChannel, Preamp, PreampId, PreampTarget, PreampValue, PreampValues, SampleRate, cbor,
};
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
    /// Each subscriber and the controller identity that it named.
    subscribers: BTreeMap<EndpointId, [u8; 16]>,
    /// Every set that it received: the sender and the set.
    received: Vec<(EndpointId, Set)>,
    /// The media time of each gain step that is not a restore.
    steps: Vec<u64>,
    /// True for each input whose gain was set since boot.
    set: Vec<bool>,
    /// Gains that wait for their media time: the time, the input, the gain.
    scheduled: Vec<(u64, u16, i32)>,
    /// The state of an input after each change that it applied.
    applied: Vec<State>,
    /// True while every set is lost on the way.
    losing: bool,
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
            subscribers: BTreeMap::new(),
            received: Vec::new(),
            steps: Vec::new(),
            set: vec![false; usize::from(INPUTS)],
            scheduled: Vec::new(),
            applied: Vec::new(),
            losing: false,
        }
    }

    fn send_bytes(&mut self, to: EndpointId, bytes: Vec<u8>) {
        let lane = LaneKey {
            source: PHONON,
            destination: to,
            namespace: Namespace(messages::NAMESPACE),
            number: messages::LANE,
        };
        self.port.send(lane, bytes);
    }

    fn send(&mut self, to: EndpointId, message: &FromPhonon) {
        self.send_bytes(to, cbor::encode(message));
    }

    fn report(&mut self, input: u16) {
        let state = FromPhonon::State(self.states[usize::from(input)]);
        for to in self.subscribers.keys().copied().collect::<Vec<_>>() {
            self.send(to, &state);
        }
    }

    fn serve(&mut self) {
        let media = self.media.load(Ordering::Relaxed);
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.scheduled)
            .into_iter()
            .partition(|(time, _, _)| *time <= media);
        self.scheduled = later;
        for (_, input, gain) in due {
            self.states[usize::from(input)].gain = gain;
            self.applied.push(self.states[usize::from(input)]);
            self.report(input);
        }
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
                    let new = self
                        .subscribers
                        .insert(lane.source, subscribe.owner)
                        .is_none();
                    for input in subscribe.claims {
                        let state = &mut self.states[usize::from(input)];
                        state.owner.get_or_insert(subscribe.owner);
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
                    if self.losing {
                        continue;
                    }
                    self.received.push((lane.source, set));
                    let index = usize::from(set.input);
                    let identity = self.subscribers.get(&lane.source).copied();
                    if identity.is_some() && self.states[index].owner == identity {
                        self.apply(lane.source, set);
                    } else {
                        self.report(set.input);
                    }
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
                self.scheduled.push((step.media_time, set.input, gain));
                if !restore {
                    self.steps.push(step.media_time);
                }
                for to in self.subscribers.keys().copied().collect::<Vec<_>>() {
                    if to != owner {
                        self.send(to, &FromPhonon::GainStep(step));
                    }
                }
                return;
            }
            Setting::Pad(on) => state.pad = on,
            Setting::Phantom(on) => state.phantom = on,
            Setting::HighPass(hz) => state.high_pass = hz,
        }
        self.applied.push(*state);
        self.report(set.input);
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
    in_control: bool,
    /// The host time of virtual time 0.
    start: Instant,
}

impl Engine {
    fn follow(&mut self, virtual_time: Duration) {
        let now = self.start + virtual_time;
        (self.preamps).follow(&self.show, &self.owners, self.in_control, now);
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

/// A preamp part with the draft backend on `device`, in protected group
/// `group` or standalone. Its frame map is the presentation time itself: a
/// test reads the frame as that time.
fn engine(
    sim: &mut SimSystem,
    device: DeviceIndex,
    endpoints: Endpoints,
    micros: &Arc<AtomicU64>,
    group: Option<NonZeroU16>,
) -> (Engine, TunnelControl) {
    let port = sim.take_product_port(device).unwrap();
    let control = TunnelControl::new(sim.device_client(device).unwrap(), endpoints);
    let micros = Arc::clone(micros);
    let backend = PhononDraft::new(
        port,
        control,
        Box::new(Some),
        Box::new(move || Duration::from_micros(micros.load(Ordering::Relaxed))),
        owner_identity(group, endpoints.inputs),
    )
    .unwrap();
    let engine = Engine {
        endpoints,
        preamps: Preamps::new(vec![(BackendKey::PhononDraft, Box::new(backend))]),
        show: vec![Preamp {
            id: PreampId::generate(),
            target: target(0),
            values: SHOW,
            link: Vec::new(),
        }],
        owners: Vec::new(),
        in_control: true,
        start: Instant::now(),
    };
    let control = TunnelControl::new(sim.device_client(device).unwrap(), endpoints);
    (engine, control)
}

impl Rig {
    /// A and B standalone: A owns input 1.
    fn new(seed: u64) -> Self {
        Self::with_group(seed, None)
    }

    /// With `group`, A and B are the two engines of one protected pair: both
    /// name input 1 as owned, A is in control and B follows.
    fn with_group(seed: u64, group: Option<NonZeroU16>) -> Self {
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
        let (mut a, a_control) = engine(&mut sim, a_device, a_endpoints, &virtual_micros, group);
        let (mut b, b_control) = engine(&mut sim, b_device, b_endpoints, &virtual_micros, group);
        a.owners = vec![target(0)];
        if group.is_some() {
            b.owners = vec![target(0)];
            b.in_control = false;
        }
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
            let micros = self.sim.now().as_micros();
            (self.virtual_micros).store(micros, Ordering::Relaxed);
            self.phonon.serve();
            self.a.follow(Duration::from_micros(micros));
            self.b.follow(Duration::from_micros(micros));
        }
        done(self)
    }

    /// Runs until A owns input 1 at the show's values (phantom power
    /// stays off: no operator switched it) and B reads them.
    fn join(&mut self) {
        let joined = self.run_until(Duration::from_secs(10), |rig| {
            let a = rig.a.report(0);
            let b = rig.b.report(0);
            a.is_some_and(|a| a.owner && a.state == Some(JOINED))
                && b.is_some_and(|b| b.state == Some(JOINED))
        });
        assert!(joined, "A did not push, or B did not read the state");
    }

    /// Runs until `done`, or fails with `what`.
    fn expect(&mut self, limit: Duration, what: &str, done: impl FnMut(&Self) -> bool) {
        assert!(self.run_until(limit, done), "{what}");
    }
}

/// [`SHOW`] as a show load leaves the device: phantom power off.
const JOINED: PreampValues = PreampValues {
    phantom: false,
    ..SHOW
};

/// The owner's push of a show load: gain and pad (both raise the level
/// from the boot state, so neither waits), then high-pass. Never phantom.
fn push() -> Vec<Setting> {
    vec![
        Setting::Gain(396),
        Setting::Pad(false),
        Setting::HighPass(Some(80)),
    ]
}

/// A joined Phonon gets the owner's push of gain, pad and high-pass, but
/// not phantom power; the engine that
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
/// its boot state) the owner pushes gain, pad and high-pass again. Its
/// phantom power was never switched here, so it stays off.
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
        rig.a.report(0).is_some_and(|a| a.state == Some(JOINED))
    });
    assert!(back, "A did not push again");
    assert_eq!(rig.phonon.sets_from(rig.a.endpoints.inputs, 0), push());
}

/// Review of plan F1, finding 1: the join pushes no phantom power; the
/// owner's report gives the difference. An operator's own action switches
/// it, last after gain, pad and high-pass.
#[test]
fn phantom_power_switches_only_on_an_operators_action() {
    let mut rig = Rig::new(14);
    rig.join();
    let a_inputs = rig.a.endpoints.inputs;
    assert_eq!(rig.a.report(0).unwrap().phantom_differs, Some(true));
    rig.a.preamps.phantom_action(target(0), true);
    rig.expect(Duration::from_secs(5), "phantom did not switch", |rig| {
        rig.a.report(0).is_some_and(|a| a.state == Some(SHOW))
    });
    let mut sets = push();
    sets.push(Setting::Phantom(true));
    assert_eq!(rig.phonon.sets_from(a_inputs, 0), sets);
    assert_eq!(rig.a.report(0).unwrap().phantom_differs, None);
}

/// Review of plan F1, finding 2, on the simulated Phonon: it applies a gain
/// [`LEAD`] frames after the set and the pad at once. A recall from
/// 59.6 dB with the pad in to 39.6 dB with the pad out sends the gain
/// first and the pad only after the Phonon's report of the lower gain, so
/// the level never rises above both ends. The way there (pad in, gain up)
/// puts the pad in first.
#[test]
fn a_recall_lowers_the_gain_before_it_takes_the_pad_out() {
    let mut rig = Rig::new(15);
    rig.join();
    let a_inputs = rig.a.endpoints.inputs;
    let loud = PreampValues {
        gain_db: 59.6,
        pad: true,
        ..JOINED
    };
    rig.a.show[0].values = loud;
    rig.expect(Duration::from_secs(5), "A did not reach 59.6 dB", |rig| {
        rig.a.report(0).is_some_and(|a| a.state == Some(loud))
    });
    let sent = rig.phonon.sets_from(a_inputs, 0);
    assert_eq!(sent[3..], [Setting::Pad(true), Setting::Gain(596)]);
    let start = rig.phonon.applied.len();
    rig.a.show[0].values = JOINED;
    rig.expect(Duration::from_secs(5), "A did not recall", |rig| {
        rig.a.report(0).is_some_and(|a| a.state == Some(JOINED))
    });
    let level = |state: &State| state.gain - if state.pad { 200 } else { 0 };
    for state in &rig.phonon.applied[start..] {
        assert!(level(state) <= 396, "{state:?} rose above 39.6 dB");
    }
}

/// Review of plan F1, finding 9: while the Phonon loses every set, the
/// owner's gain stays not confirmed in the report and goes again with a
/// back-off; when sets arrive again, it takes.
#[test]
fn a_lost_set_is_sent_again_until_the_phonon_confirms_it() {
    let mut rig = Rig::new(16);
    rig.join();
    rig.phonon.losing = true;
    rig.a.show[0].values.gain_db = 45.6;
    rig.run_until(Duration::from_millis(2500), |_| false);
    let report = rig.a.report(0).unwrap();
    assert_eq!(report.unconfirmed, [PreampValue::Gain(45.6)]);
    assert_eq!(report.state, Some(JOINED));
    rig.phonon.losing = false;
    rig.expect(
        Duration::from_secs(15),
        "the gain was not sent again",
        |rig| {
            rig.a
                .report(0)
                .is_some_and(|a| a.state.is_some_and(|s| s.gain_db == 45.6))
        },
    );
    assert_eq!(rig.a.report(0).unwrap().unconfirmed, []);
}

/// Review of plan F2, finding 3: malformed Phonon messages (a gain step
/// from 2000 dB to 0, a state of input 999, bytes that do not decode, a
/// hello with 60000 inputs) are dropped and counted; no compensation
/// record comes of them.
#[test]
fn malformed_phonon_messages_are_dropped_and_counted() {
    let mut rig = Rig::new(17);
    rig.join();
    let b_inputs = rig.b.endpoints.inputs;
    let step = FromPhonon::GainStep(GainStep {
        input: 0,
        old: 20_000,
        new: 0,
        media_time: u64::MAX,
        restore: false,
    });
    let state = FromPhonon::State(State {
        input: 999,
        gain: 396,
        pad: false,
        phantom: false,
        high_pass: None,
        owner: None,
    });
    let hello = FromPhonon::Hello(Hello {
        boot: 1,
        inputs: 60_000,
    });
    for message in [step, state, hello] {
        rig.phonon.send(b_inputs, &message);
    }
    rig.phonon.send_bytes(b_inputs, vec![0xff, 0x00, 0x13]);
    rig.expect(Duration::from_secs(5), "B did not count them", |rig| {
        rig.b
            .preamps
            .compensation(0, 0)
            .is_some_and(|report| report.rejected >= 4)
    });
    assert!(rig.b.preamps.take_gains(SampleRate::Hz48000).is_empty());
    assert_eq!(rig.b.report(0).unwrap().state, Some(JOINED));
}

/// Review of plan F2, findings 5 and 10: A and B are one protected pair
/// with one controller identity; A is in control, B follows. A raises the
/// gain: B, which follows the show edit, reads the step and compensates
/// nothing. After a takeover B pushes at once, with no new claim, and the
/// Phonon takes its value; A, now following, compensates nothing either.
#[test]
fn a_protected_pair_is_one_owner_through_a_takeover() {
    let mut rig = Rig::with_group(18, NonZeroU16::new(7));
    rig.join();
    let (a_inputs, b_inputs) = (rig.a.endpoints.inputs, rig.b.endpoints.inputs);
    assert!(!rig.b.report(0).unwrap().owner, "B follows: read-only");
    for engine in [&mut rig.a, &mut rig.b] {
        engine.show[0].values.gain_db = 45.6;
    }
    rig.expect(Duration::from_secs(5), "B did not read the step", |rig| {
        (rig.b.report(0)).is_some_and(|b| b.state.is_some_and(|s| s.gain_db == 45.6))
    });
    assert_eq!(rig.phonon.steps.len(), 1);
    assert!(rig.b.preamps.take_gains(SampleRate::Hz48000).is_empty());
    assert_eq!(rig.b.preamps.compensation(0, 0), None);
    assert_eq!(rig.phonon.sets_from(b_inputs, 0), []);

    rig.a.in_control = false;
    rig.b.in_control = true;
    for engine in [&mut rig.a, &mut rig.b] {
        engine.show[0].values.gain_db = 49.6;
    }
    rig.expect(Duration::from_secs(5), "B did not push", |rig| {
        (rig.a.report(0)).is_some_and(|a| a.state.is_some_and(|s| s.gain_db == 49.6))
    });
    assert_eq!(rig.phonon.sets_from(b_inputs, 0), [Setting::Gain(496)]);
    assert!(rig.b.report(0).unwrap().owner);
    assert!(rig.a.preamps.take_gains(SampleRate::Hz48000).is_empty());
    assert_eq!(rig.a.preamps.compensation(0, 0), None);
    assert!(
        !rig.phonon
            .sets_from(a_inputs, 0)
            .contains(&Setting::Gain(496))
    );
}
