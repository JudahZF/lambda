//! DRAFT. A preamp backend for Phonon stage boxes over the Tunnel product
//! channel, against Lambda's draft schema ([`messages`]) and the Tunnel and
//! Phonon change proposal of 20 October (namespace 6), which neither Tunnel
//! nor Phonon has accepted. `docs/preamp-phonon-draft.md` states what is
//! open. The host uses it only on the Tunnel clock with the development
//! setting `--phonon-draft`.
//!
//! What it does:
//!
//! - It finds the Phonons in the Tunnel registry: each source endpoint of a
//!   device whose model starts with [`PHONON_MODEL`]. Each input of one is a
//!   target `PreampTarget::Tunnel { endpoint, input }`. The routes into
//!   "Lambda inputs" give the engine inputs that each input feeds. It reads
//!   the registry and the routes again every [`REFRESH`].
//! - It subscribes to each active Phonon every [`REFRESH`], with the inputs
//!   that this engine owns as claims. The `hello` answer carries the boot
//!   number: a new number means a new boot, so every input of that Phonon
//!   reads offline for one report and then at its true (boot) values, and
//!   the owner pushes everything again, phantom last (`Preamps`). A
//!   subscribe that the product channel cannot deliver marks the Phonon
//!   offline.
//! - It sends `set` for each value that `Preamps` pushes, and turns each
//!   `state` into a [`PreampState`] and each `gain-step` into a
//!   [`GainStep`], except a restore (the owner's push after a boot), whose
//!   gain is the new reference. The step's media time m is the source time of its first
//!   sample; that sample reaches "Lambda inputs" at presentation time
//!   m + L, where L is the declared latency of the flow that carries the
//!   input. [`FrameOf`] maps that presentation time to the engine input
//!   frame ([`crate::tunnel::FrameMap`]).

pub mod messages;

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use lambda_model::{IoChannel, PreampTarget, PreampValue, PreampValues};
use tunnel_host::product::messages::ProductEvent;
use tunnel_host::product::port::ProductPort;
use tunnel_product::{LaneKey, MessageHandle, Namespace};
use tunnel_types::{
    ChannelRef, DeviceRecord, EndpointId, EndpointKind, EndpointRecord, FlowRecord, Route,
};

use self::messages::{FromPhonon, Set, Setting, Subscribe, Tenths, ToPhonon};
use super::fake::phonon_offer;
use super::{GainStep, PreampBackend, PreampInfo, PreampState};
use crate::tunnel::{Query, TunnelControl};

/// The start of the model name of a Phonon in the Tunnel registry.
pub const PHONON_MODEL: &str = "Phonon";

/// How often the backend reads the registry and the routes, and subscribes
/// again.
pub const REFRESH: Duration = Duration::from_secs(1);

/// Maps a presentation time of "Lambda inputs" to an engine input frame,
/// or `None` while no engine takes Tunnel input ([`crate::tunnel::FrameMap`]).
pub type FrameOf = Box<dyn Fn(u64) -> Option<u64> + Send>;

/// The time since some fixed start. The host gives a monotonic clock;
/// a simulation gives its virtual time.
pub type Elapsed = Box<dyn FnMut() -> Duration + Send>;

/// What the backend knows of one Phonon source endpoint.
#[derive(Debug, Default)]
struct Phonon {
    /// The display name: the device name.
    name: String,
    /// The input count: the endpoint's channel count.
    inputs: u16,
    /// True while the registry has an active host for the endpoint.
    active: bool,
    /// The boot number of the last hello. `None`: offline.
    boot: Option<u64>,
    /// The last true values of each input that reported.
    values: BTreeMap<u16, (PreampValues, bool)>,
    /// The subscribe in flight.
    subscribing: Option<MessageHandle>,
    /// When the last subscribe went.
    subscribed: Option<Duration>,
    /// The claims of the last subscribe.
    claims: Vec<u16>,
}

/// The registry queries in flight, and the replies that wait for the
/// others.
#[derive(Default)]
struct Queries {
    devices: Option<Query<Vec<DeviceRecord>>>,
    endpoints: Option<Query<Vec<EndpointRecord>>>,
    routes: Option<Query<Vec<Route>>>,
    flows: Option<Query<Vec<FlowRecord>>>,
    devices_reply: Option<Vec<DeviceRecord>>,
    endpoints_reply: Option<Vec<EndpointRecord>>,
}

impl Queries {
    fn idle(&self) -> bool {
        self.devices.is_none()
            && self.endpoints.is_none()
            && self.routes.is_none()
            && self.flows.is_none()
    }
}

/// The reply of the query in `slot`, if it came. A reply ends the query,
/// also a failed one, so the next refresh asks again.
fn reply<T>(slot: &mut Option<Query<T>>) -> Option<T> {
    let reply = slot.as_mut()?.try_take()?;
    *slot = None;
    reply.ok()
}

/// The draft Phonon backend.
pub struct PhononDraft {
    port: ProductPort,
    control: TunnelControl,
    /// "Lambda inputs": the lane end on this side, and the sink that the
    /// routes feed.
    local: EndpointId,
    frame_of: FrameOf,
    elapsed: Elapsed,
    last_refresh: Option<Duration>,
    queries: Queries,
    phonons: BTreeMap<EndpointId, Phonon>,
    /// The routes into "Lambda inputs".
    routes: Vec<Route>,
    /// The declared latency of the flow that carries each source channel.
    latency: HashMap<ChannelRef, u32>,
    /// The inputs that this engine owns, by endpoint.
    owned: HashMap<EndpointId, Vec<u16>>,
    reports: Vec<(PreampTarget, PreampState)>,
}

impl std::fmt::Debug for PhononDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhononDraft")
            .field("phonons", &self.phonons)
            .finish_non_exhaustive()
    }
}

/// Tenths of a dB as dB.
fn db(tenths: Tenths) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "a gain in tenths is small")]
    let tenths = tenths as f32;
    tenths / 10.0
}

/// dB as tenths of a dB, rounded.
fn tenths(db: f32) -> Tenths {
    #[allow(clippy::cast_possible_truncation, reason = "a preamp gain is small")]
    let tenths = (db * 10.0).round() as Tenths;
    tenths
}

impl PhononDraft {
    /// A backend on `port` (the device's product port) that reads the
    /// registry through `control`. It registers the namespace 6 handler of
    /// "Lambda inputs" on the port.
    ///
    /// # Errors
    ///
    /// The port has a handler for that endpoint and namespace already.
    pub fn new(
        mut port: ProductPort,
        control: TunnelControl,
        frame_of: FrameOf,
        elapsed: Elapsed,
    ) -> Result<Self, tunnel_product::HandlerError> {
        let local = control.endpoints().inputs;
        port.register(local, Namespace(messages::NAMESPACE))?;
        Ok(Self {
            port,
            control,
            local,
            frame_of,
            elapsed,
            last_refresh: None,
            queries: Queries::default(),
            phonons: BTreeMap::new(),
            routes: Vec::new(),
            latency: HashMap::new(),
            owned: HashMap::new(),
            reports: Vec::new(),
        })
    }

    fn lane(&self, phonon: EndpointId) -> LaneKey {
        LaneKey {
            source: self.local,
            destination: phonon,
            namespace: Namespace(messages::NAMESPACE),
            number: messages::LANE,
        }
    }

    fn send(&mut self, phonon: EndpointId, message: &ToPhonon) -> MessageHandle {
        let lane = self.lane(phonon);
        self.port.send(lane, lambda_model::cbor::encode(message))
    }

    /// Reads the registry replies, and starts new queries every
    /// [`REFRESH`].
    fn refresh(&mut self, now: Duration) {
        let queries = &mut self.queries;
        if let Some(devices) = reply(&mut queries.devices) {
            queries.devices_reply = Some(devices);
        }
        if let Some(endpoints) = reply(&mut queries.endpoints) {
            queries.endpoints_reply = Some(endpoints);
        }
        if let Some(routes) = reply(&mut queries.routes) {
            let local = self.local;
            self.routes = routes
                .into_iter()
                .filter(|route| route.sink.endpoint == local)
                .collect();
        }
        if let Some(flows) = reply(&mut queries.flows) {
            self.latency = flows
                .iter()
                .flat_map(|flow| {
                    (flow.tx.channels.iter()).map(|channel| (*channel, flow.declared_latency))
                })
                .collect();
        }
        if let (Some(devices), Some(endpoints)) = (&queries.devices_reply, &queries.endpoints_reply)
        {
            let phonon_devices: HashMap<_, _> = devices
                .iter()
                .filter(|device| device.info.model.starts_with(PHONON_MODEL))
                .map(|device| (device.device, device.info.name.clone()))
                .collect();
            for record in endpoints {
                let Some(name) =
                    (record.declared_by.iter()).find_map(|device| phonon_devices.get(device))
                else {
                    continue;
                };
                if record.decl.kind != EndpointKind::Source {
                    continue;
                }
                let phonon = self.phonons.entry(record.decl.id).or_default();
                phonon.name.clone_from(name);
                phonon.inputs = record.decl.channel_count;
                phonon.active = record.active_host.is_some();
            }
            queries.devices_reply = None;
            queries.endpoints_reply = None;
        }
        let due = self
            .last_refresh
            .is_none_or(|last| now.saturating_sub(last) >= REFRESH);
        if due && queries.idle() {
            self.last_refresh = Some(now);
            queries.devices = Some(self.control.devices());
            queries.endpoints = Some(self.control.all_endpoints());
            queries.routes = Some(self.control.routes());
            queries.flows = Some(self.control.flows());
        }
    }

    /// Subscribes to each active Phonon that is due, and marks an inactive
    /// one offline.
    fn subscribe(&mut self, now: Duration) {
        let endpoints: Vec<EndpointId> = self.phonons.keys().copied().collect();
        for endpoint in endpoints {
            let claims = self.owned.get(&endpoint).cloned().unwrap_or_default();
            let Some(phonon) = self.phonons.get_mut(&endpoint) else {
                continue;
            };
            if !phonon.active {
                if phonon.boot.take().is_some() {
                    offline(&mut self.reports, endpoint, phonon);
                }
                continue;
            }
            let due = phonon
                .subscribed
                .is_none_or(|last| now.saturating_sub(last) >= REFRESH);
            if phonon.subscribing.is_some() || !(due || claims != phonon.claims) {
                continue;
            }
            phonon.subscribed = Some(now);
            phonon.claims.clone_from(&claims);
            let full = phonon.boot.is_none();
            let handle = self.send(endpoint, &ToPhonon::Subscribe(Subscribe { claims, full }));
            if let Some(phonon) = self.phonons.get_mut(&endpoint) {
                phonon.subscribing = Some(handle);
            }
        }
    }

    /// Handles the product channel's events.
    fn events(&mut self) {
        while let Some(event) = self.port.poll_event() {
            match event {
                ProductEvent::Ready {
                    lane,
                    session,
                    sequence,
                    message,
                    ..
                } => {
                    self.port.take(lane, session, sequence);
                    if lane.namespace == Namespace(messages::NAMESPACE)
                        && let Ok(message) = lambda_model::cbor::decode::<FromPhonon>(&message)
                    {
                        self.receive(lane.source, &message);
                    }
                }
                ProductEvent::Delivered(handle) => {
                    for phonon in self.phonons.values_mut() {
                        if phonon.subscribing == Some(handle) {
                            phonon.subscribing = None;
                        }
                    }
                }
                ProductEvent::Failed { handle, .. } | ProductEvent::Rejected { handle, .. } => {
                    for (&endpoint, phonon) in &mut self.phonons {
                        if phonon.subscribing == Some(handle) {
                            phonon.subscribing = None;
                            if phonon.boot.take().is_some() {
                                offline(&mut self.reports, endpoint, phonon);
                            }
                        }
                    }
                }
            }
        }
    }

    fn receive(&mut self, endpoint: EndpointId, message: &FromPhonon) {
        let local = self.local;
        let Some(phonon) = self.phonons.get_mut(&endpoint) else {
            return;
        };
        let target = |input| PreampTarget::Tunnel {
            endpoint: endpoint.0,
            input,
        };
        match message {
            FromPhonon::Hello(hello) => {
                if phonon.boot.is_some_and(|boot| boot != hello.boot) {
                    offline(&mut self.reports, endpoint, phonon);
                }
                phonon.boot = Some(hello.boot);
                phonon.inputs = hello.inputs;
            }
            FromPhonon::State(state) => {
                if phonon.boot.is_none() {
                    return;
                }
                let values = PreampValues {
                    gain_db: db(state.gain),
                    pad: state.pad,
                    phantom: state.phantom,
                    high_pass_hz: state.high_pass.map(f32::from),
                };
                let accepts = state.owner.is_none_or(|owner| owner == local.0);
                phonon.values.insert(state.input, (values, accepts));
                self.reports.push((
                    target(state.input),
                    PreampState {
                        values: Some(values),
                        accepts,
                        step: None,
                    },
                ));
            }
            FromPhonon::GainStep(step) => {
                let Some((values, accepts)) = phonon.values.get_mut(&step.input) else {
                    return;
                };
                values.gain_db = db(step.new);
                let source = ChannelRef {
                    endpoint,
                    channel: step.input,
                };
                let latency = self.latency.get(&source).copied().unwrap_or(0);
                let presented = step.media_time + u64::from(latency);
                // A restore is the owner's push after a boot: the gain
                // after it is the reference, so it is no step to follow.
                let frame = (!step.restore)
                    .then(|| (self.frame_of)(presented))
                    .flatten();
                let state = PreampState {
                    values: Some(*values),
                    accepts: *accepts,
                    step: frame.map(|frame| GainStep {
                        old_db: db(step.old),
                        new_db: db(step.new),
                        frame,
                    }),
                };
                self.reports.push((target(step.input), state));
            }
        }
    }
}

/// Reports every input of `phonon` offline and forgets its values.
fn offline(
    reports: &mut Vec<(PreampTarget, PreampState)>,
    endpoint: EndpointId,
    phonon: &mut Phonon,
) {
    phonon.values.clear();
    for input in 0..phonon.inputs {
        reports.push((
            PreampTarget::Tunnel {
                endpoint: endpoint.0,
                input,
            },
            PreampState {
                values: None,
                accepts: true,
                step: None,
            },
        ));
    }
}

impl PreampBackend for PhononDraft {
    fn targets(&self) -> Vec<PreampInfo> {
        let offer = phonon_offer();
        self.phonons
            .iter()
            .flat_map(|(&endpoint, phonon)| {
                let offer = offer.clone();
                let routes = &self.routes;
                (0..phonon.inputs).map(move |input| PreampInfo {
                    target: PreampTarget::Tunnel {
                        endpoint: endpoint.0,
                        input,
                    },
                    name: format!("{} · In {}", phonon.name, input + 1),
                    inputs: routes
                        .iter()
                        .filter(|route| {
                            route.source.endpoint == endpoint && route.source.channel == input
                        })
                        .map(|route| IoChannel(route.sink.channel))
                        .collect(),
                    offer: offer.clone(),
                })
            })
            .collect()
    }

    fn set(&mut self, target: &PreampTarget, value: PreampValue) {
        let PreampTarget::Tunnel { endpoint, input } = *target else {
            return;
        };
        let endpoint = EndpointId(endpoint);
        if self
            .phonons
            .get(&endpoint)
            .is_none_or(|phonon| phonon.boot.is_none())
        {
            return;
        }
        let value = match value {
            PreampValue::Gain(gain) => Setting::Gain(tenths(gain)),
            PreampValue::Pad(on) => Setting::Pad(on),
            PreampValue::Phantom(on) => Setting::Phantom(on),
            PreampValue::HighPass(hz) => {
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "10 to 1000 Hz"
                )]
                let hz = hz.map(|hz| hz.round() as u16);
                Setting::HighPass(hz)
            }
        };
        self.send(endpoint, &ToPhonon::Set(Set { input, value }));
    }

    fn poll(&mut self) -> Vec<(PreampTarget, PreampState)> {
        let now = (self.elapsed)();
        self.refresh(now);
        self.events();
        self.subscribe(now);
        std::mem::take(&mut self.reports)
    }

    fn set_owned(&mut self, targets: &[PreampTarget]) {
        self.owned.clear();
        for target in targets {
            if let PreampTarget::Tunnel { endpoint, input } = *target {
                self.owned
                    .entry(EndpointId(endpoint))
                    .or_default()
                    .push(input);
            }
        }
        for inputs in self.owned.values_mut() {
            inputs.sort_unstable();
        }
    }
}
