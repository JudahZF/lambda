//! OSC control and feedback over UDP. See `docs/osc.md` for addresses,
//! types, feedback and limits. One attached engine client follows the
//! running show, including reordered strips. Address parsing, values,
//! subscriptions and pacing are pure; the caller gives the time.

use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_model::{
    BusId, BusParam, ChannelParam, FxId, OscSettings, ParamRef, ParamSet, ParamValue, SendParam,
    Show, Solo, StripRef,
};
use lambda_protocol::{Request, SceneRequest};
use rosc::{OscMessage, OscPacket, OscType};
use uuid::Uuid;

use crate::clients::Hub;
use crate::midi::ControlError;
use crate::midi::client::ControlLink;

const POLL: Duration = Duration::from_millis(5);

/// The largest accepted UDP datagram, in bytes. Larger datagrams are ignored.
pub const MAX_PACKET_BYTES: usize = 1536;

/// How long a subscription lasts after its last subscribe message.
pub const SUBSCRIPTION: Duration = Duration::from_mins(1);

/// The most subscribers at one time. Another subscribe message is ignored.
pub const MAX_SUBSCRIBERS: usize = 8;

/// The shortest time between two messages for one address to one
/// subscriber. A newer value waits and replaces the older one.
pub const INTERVAL: Duration = Duration::from_millis(20);

/// The pace of the datagrams to one subscriber: at most [`BURST`] at
/// once, then one each `PACE` on average (500 a second).
pub const PACE: Duration = Duration::from_millis(2);

/// The datagrams that one subscriber can get at once after a pause.
pub const BURST: u32 = 4;

/// How the OSC argument of a parameter maps to its value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Arg {
    /// A float32 in the model's unit: dB or an FX parameter.
    Float,
    /// A float32, -1 to +1, for the model's -100 to +100.
    Pan,
    /// An int32, 0 or 1.
    Switch,
    /// An int32: 0 off, 1 PFL, 2 AFL.
    Solo,
}

/// The argument of `target`, or `None` if OSC cannot address it.
const fn arg(target: &ParamRef) -> Option<Arg> {
    Some(match target {
        ParamRef::Channel(_, ChannelParam::Fader | ChannelParam::Trim)
        | ParamRef::Bus(_, BusParam::Fader)
        | ParamRef::Send {
            param: SendParam::Level,
            ..
        }
        | ParamRef::Fx(..) => Arg::Float,
        ParamRef::Channel(_, ChannelParam::Pan) | ParamRef::Bus(_, BusParam::Pan) => Arg::Pan,
        ParamRef::Channel(_, ChannelParam::Mute)
        | ParamRef::Bus(_, BusParam::Mute)
        | ParamRef::Send {
            param: SendParam::On,
            ..
        }
        | ParamRef::FxBypass(_) => Arg::Switch,
        ParamRef::Solo(_) => Arg::Solo,
        _ => return None,
    })
}

const SOLOS: [Solo; 3] = [Solo::Off, Solo::Pfl, Solo::Afl];

/// The value that `osc` sets on a parameter with argument `kind`.
fn value(kind: Arg, osc: &OscType) -> Option<ParamValue> {
    match (kind, osc) {
        (Arg::Float, OscType::Float(n)) => Some(ParamValue::Number(*n)),
        (Arg::Pan, OscType::Float(n)) if (-1.0..=1.0).contains(n) => {
            Some(ParamValue::Number(*n * 100.0))
        }
        (Arg::Switch, OscType::Int(n)) if *n == 0 || *n == 1 => Some(ParamValue::Switch(*n == 1)),
        (Arg::Solo, OscType::Int(n)) => {
            Some(ParamValue::Solo(*SOLOS.get(usize::try_from(*n).ok()?)?))
        }
        _ => None,
    }
}

/// The OSC argument that sets `value` on a parameter with argument `kind`:
/// the inverse of [`value`].
fn osc(kind: Arg, value: ParamValue) -> Option<OscType> {
    match (kind, value) {
        (Arg::Float, ParamValue::Number(n)) => Some(OscType::Float(n)),
        (Arg::Pan, ParamValue::Number(n)) => Some(OscType::Float(n / 100.0)),
        (Arg::Switch, ParamValue::Switch(on)) => Some(OscType::Int(i32::from(on))),
        (Arg::Solo, ParamValue::Solo(solo)) => {
            let index = SOLOS.iter().position(|other| *other == solo)?;
            Some(OscType::Int(i32::try_from(index).ok()?))
        }
        _ => None,
    }
}

/// A subscription message: the reply port, if it names one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subscription {
    /// `/lambda/subscribe`.
    Subscribe(Option<u16>),
    /// `/lambda/unsubscribe`.
    Unsubscribe(Option<u16>),
}

/// The subscription that `message` asks for: no argument, or one int32
/// port, 1 to 65535. Another message returns `None`.
pub fn subscription(message: &OscMessage) -> Option<Subscription> {
    let port = match message.args.as_slice() {
        [] => None,
        [OscType::Int(port)] => Some(u16::try_from(*port).ok().filter(|port| *port > 0)?),
        _ => return None,
    };
    match message.addr.as_str() {
        "/lambda/subscribe" => Some(Subscription::Subscribe(port)),
        "/lambda/unsubscribe" => Some(Subscription::Unsubscribe(port)),
        _ => None,
    }
}

/// Resolves one exact address and validates its single argument against the show.
/// Unknown addresses, missing objects and invalid values return `None`.
pub fn request(show: &Show, message: &OscMessage) -> Option<Request> {
    let parts: Vec<_> = message.addr.strip_prefix("/lambda/")?.split('/').collect();
    let [arg_value] = message.args.as_slice() else {
        return None;
    };
    let target = match parts.as_slice() {
        ["scene", "recall"] => {
            let OscType::Int(number) = arg_value else {
                return None;
            };
            let number = u16::try_from(*number).ok()?;
            let scene = show.scenes.iter().find(|scene| scene.number == number)?;
            return Some(Request::Scene(SceneRequest::Recall(scene.id)));
        }
        ["fx", id, "bypass"] => {
            ParamRef::FxBypass(show.fx(FxId(Uuid::parse_str(id).ok()?)).ok()?.id)
        }
        ["fx", id, key] => {
            let fx = show.fx(FxId(Uuid::parse_str(id).ok()?)).ok()?;
            let desc = fx.kind.params().iter().find(|desc| desc.key == *key)?;
            ParamRef::Fx(fx.id, desc.id)
        }
        [kind, strip, rest @ ..] => {
            let (strip, numbered) = strip_of(show, kind, strip)?;
            match rest {
                [param] => strip_param(strip, param)?,
                ["send", bus, param] => {
                    let to = if numbered {
                        show.buses.get(index(bus)?)?.id
                    } else {
                        BusId(Uuid::parse_str(bus).ok()?)
                    };
                    let param = match *param {
                        "level" => SendParam::Level,
                        "on" => SendParam::On,
                        _ => return None,
                    };
                    ParamRef::Send {
                        from: strip,
                        to,
                        param,
                    }
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    let set = ParamSet {
        target,
        value: value(arg(&target)?, arg_value)?,
        ramp: None,
    };
    show.check_set(&set).ok()?;
    Some(Request::Set(vec![set]))
}

/// A 1-based number as a list index.
fn index(number: &str) -> Option<usize> {
    number.parse::<usize>().ok()?.checked_sub(1)
}

/// The strip of `channel/<n>`, `bus/<n>` or `id/<uuid>`, and true for the
/// numbered forms.
fn strip_of(show: &Show, kind: &str, strip: &str) -> Option<(StripRef, bool)> {
    match kind {
        "channel" => Some((
            StripRef::Channel(show.channels.get(index(strip)?)?.id),
            true,
        )),
        "bus" => Some((StripRef::Bus(show.buses.get(index(strip)?)?.id), true)),
        "id" => {
            let id = Uuid::parse_str(strip).ok()?;
            let strip = if let Some(channel) = show.channels.iter().find(|ch| ch.id.0 == id) {
                StripRef::Channel(channel.id)
            } else {
                StripRef::Bus(show.buses.iter().find(|bus| bus.id.0 == id)?.id)
            };
            Some((strip, false))
        }
        _ => None,
    }
}

/// The base parameters, by key: the inverse of [`strip_key`].
fn strip_param(strip: StripRef, key: &str) -> Option<ParamRef> {
    if key == "solo" {
        return Some(ParamRef::Solo(strip));
    }
    Some(match strip {
        StripRef::Channel(id) => ParamRef::Channel(
            id,
            match key {
                "fader" => ChannelParam::Fader,
                "mute" => ChannelParam::Mute,
                "pan" => ChannelParam::Pan,
                "trim" => ChannelParam::Trim,
                _ => return None,
            },
        ),
        StripRef::Bus(id) => ParamRef::Bus(
            id,
            match key {
                "fader" => BusParam::Fader,
                "mute" => BusParam::Mute,
                "pan" => BusParam::Pan,
                _ => return None,
            },
        ),
    })
}

/// The numbered address of `strip`: `/lambda/channel/<n>` or `/lambda/bus/<n>`.
fn strip_address(show: &Show, strip: StripRef) -> Option<String> {
    Some(match strip {
        StripRef::Channel(id) => {
            let index = show.channels.iter().position(|ch| ch.id == id)?;
            format!("/lambda/channel/{}", index + 1)
        }
        StripRef::Bus(id) => {
            let index = show.buses.iter().position(|bus| bus.id == id)?;
            format!("/lambda/bus/{}", index + 1)
        }
    })
}

/// The message that sets `target` to its current value, in the numbered
/// form for strips and sends. `None` if OSC cannot address it.
pub fn feedback(show: &Show, target: ParamRef) -> Option<OscMessage> {
    let key = |target: &ParamRef| match target {
        ParamRef::Channel(_, ChannelParam::Fader) | ParamRef::Bus(_, BusParam::Fader) => {
            Some("fader")
        }
        ParamRef::Channel(_, ChannelParam::Mute) | ParamRef::Bus(_, BusParam::Mute) => Some("mute"),
        ParamRef::Channel(_, ChannelParam::Pan) | ParamRef::Bus(_, BusParam::Pan) => Some("pan"),
        ParamRef::Channel(_, ChannelParam::Trim) => Some("trim"),
        ParamRef::Solo(_) => Some("solo"),
        _ => None,
    };
    let base = |strip| Some(format!("{}/{}", strip_address(show, strip)?, key(&target)?));
    let addr = match target {
        ParamRef::Channel(id, _) => base(StripRef::Channel(id))?,
        ParamRef::Bus(id, _) => base(StripRef::Bus(id))?,
        ParamRef::Solo(strip) => base(strip)?,
        ParamRef::Send { from, to, param } => {
            let bus = show.buses.iter().position(|bus| bus.id == to)?;
            let param = match param {
                SendParam::Level => "level",
                SendParam::On => "on",
                SendParam::Pan | SendParam::Tap => return None,
            };
            format!("{}/send/{}/{param}", strip_address(show, from)?, bus + 1)
        }
        ParamRef::Fx(id, param) => {
            let desc = show
                .fx(id)
                .ok()?
                .kind
                .params()
                .iter()
                .find(|desc| desc.id == param)?;
            format!("/lambda/fx/{}/{}", id.0, desc.key)
        }
        ParamRef::FxBypass(id) => format!("/lambda/fx/{}/bypass", id.0),
        ParamRef::CueLevel | ParamRef::Plugin(..) => return None,
    };
    let (current, _) = show.param(&target).ok()?;
    Some(OscMessage {
        addr,
        args: vec![osc(arg(&target)?, current)?],
    })
}

/// Every message of [`feedback`] for the show: the strips in order, each
/// with its base parameters, sends, FX and solo.
pub fn every_value(show: &Show) -> Vec<OscMessage> {
    show.strips()
        .flat_map(|strip| show.strip_params(strip.strip_ref()))
        .filter_map(|target| feedback(show, target))
        .collect()
}

/// One subscriber and the values that wait for it.
#[derive(Debug)]
struct Subscriber {
    to: SocketAddr,
    until: Instant,
    /// The addresses that wait, oldest first, each once.
    queue: VecDeque<String>,
    /// The latest value of each waiting address.
    waiting: HashMap<String, OscType>,
    /// The last value sent to each address, and when.
    sent: HashMap<String, (OscType, Instant)>,
    /// The pace: the time at which the subscriber has had all its datagrams.
    paced: Instant,
}

impl Subscriber {
    /// Queues the value `arg` of `addr`, unless the subscriber has it.
    fn offer(&mut self, addr: &str, arg: &OscType) {
        if let Some(waiting) = self.waiting.get_mut(addr) {
            *waiting = arg.clone();
        } else if self.sent.get(addr).is_none_or(|(sent, _)| sent != arg) {
            self.queue.push_back(addr.to_owned());
            self.waiting.insert(addr.to_owned(), arg.clone());
        }
    }
}

/// The OSC subscribers: who asked for feedback, and what waits for them.
#[derive(Debug, Default)]
pub struct Subscribers {
    list: Vec<Subscriber>,
}

impl Subscribers {
    /// True if nobody subscribes.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Starts or renews the subscription of `to` until [`SUBSCRIPTION`]
    /// after `now`, and queues `values` (the current value of every
    /// address) for it. False, and nothing changes, for a new subscriber
    /// beyond [`MAX_SUBSCRIBERS`].
    pub fn subscribe(&mut self, to: SocketAddr, now: Instant, values: &[OscMessage]) -> bool {
        let index = match self.list.iter().position(|subscriber| subscriber.to == to) {
            Some(index) => index,
            None if self.list.len() < MAX_SUBSCRIBERS => {
                self.list.push(Subscriber {
                    to,
                    until: now,
                    queue: VecDeque::new(),
                    waiting: HashMap::new(),
                    sent: HashMap::new(),
                    paced: now,
                });
                self.list.len() - 1
            }
            None => return false,
        };
        let subscriber = &mut self.list[index];
        subscriber.until = now + SUBSCRIPTION;
        subscriber.sent.clear();
        for message in values {
            if let [arg] = message.args.as_slice() {
                subscriber.offer(&message.addr, arg);
            }
        }
        true
    }

    /// Ends the subscription of `to`.
    pub fn unsubscribe(&mut self, to: SocketAddr) {
        self.list.retain(|subscriber| subscriber.to != to);
    }

    /// Queues `message` for every subscriber.
    pub fn offer(&mut self, message: &OscMessage) {
        if let [arg] = message.args.as_slice() {
            for subscriber in &mut self.list {
                subscriber.offer(&message.addr, arg);
            }
        }
    }

    /// The datagrams to send at `now`, each with its destination. Ends the
    /// subscriptions whose time is over.
    pub fn due(&mut self, now: Instant) -> Vec<(SocketAddr, OscMessage)> {
        self.list.retain(|subscriber| now < subscriber.until);
        let burst = PACE * (BURST - 1);
        let mut due = Vec::new();
        for subscriber in &mut self.list {
            for _ in 0..subscriber.queue.len() {
                if subscriber.paced > now + burst {
                    break;
                }
                let Some(addr) = subscriber.queue.pop_front() else {
                    break;
                };
                if subscriber
                    .sent
                    .get(&addr)
                    .is_some_and(|(_, at)| now < *at + INTERVAL)
                {
                    subscriber.queue.push_back(addr);
                    continue;
                }
                let Some(arg) = subscriber.waiting.remove(&addr) else {
                    continue;
                };
                subscriber.sent.insert(addr.clone(), (arg.clone(), now));
                subscriber.paced = subscriber.paced.max(now) + PACE;
                due.push((
                    subscriber.to,
                    OscMessage {
                        addr,
                        args: vec![arg],
                    },
                ));
            }
        }
        due
    }
}

// Accept only a single message with no argument or one int/float before
// calling rosc. This also stops recursive bundles and OSC arrays from
// entering its unbounded recursive decoder.
fn decode(bytes: &[u8]) -> Option<OscMessage> {
    if bytes.len() > MAX_PACKET_BYTES || bytes.first() != Some(&b'/') {
        return None;
    }
    let address_end = bytes.iter().position(|byte| *byte == 0)?;
    let tags_start = (address_end + 4) & !3;
    let size = match bytes.get(tags_start..tags_start + 4)? {
        b",\0\0\0" => tags_start + 4,
        b",f\0\0" | b",i\0\0" => tags_start + 8,
        _ => return None,
    };
    if bytes
        .get(address_end..tags_start)?
        .iter()
        .any(|byte| *byte != 0)
        || bytes.len() != size
    {
        return None;
    }
    let (rest, OscPacket::Message(message)) = rosc::decoder::decode_udp(bytes).ok()? else {
        return None;
    };
    rest.is_empty().then_some(message)
}

/// OSC listener startup or worker failure.
#[derive(Debug, thiserror::Error)]
pub enum OscError {
    /// UDP binding, timeout setup or receiving failed.
    #[error("OSC UDP: {0}")]
    Io(#[from] std::io::Error),
    /// The worker could not use the engine.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// The OSC worker panicked.
    #[error("the OSC worker panicked")]
    WorkerPanic,
}

/// OSC counters since this listener started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OscStats {
    /// UDP datagrams received.
    pub received: u64,
    /// Engine requests sent.
    pub sent: u64,
    /// Malformed, unsupported, unknown or out-of-range datagrams, and
    /// subscribe messages beyond [`MAX_SUBSCRIBERS`].
    pub ignored: u64,
    /// Requests rejected by the engine after local validation.
    pub rejected: u64,
    /// Subscribe and unsubscribe messages that the listener took.
    pub subscriptions: u64,
    /// Feedback datagrams sent to subscribers.
    pub replies: u64,
}

#[derive(Default)]
struct Counters {
    received: AtomicU64,
    sent: AtomicU64,
    ignored: AtomicU64,
    rejected: Arc<AtomicU64>,
    subscriptions: AtomicU64,
    replies: AtomicU64,
}

/// Owns a UDP listener and a non-real-time worker. Drop stops and joins it.
/// OSC has no authentication; expose it only on a trusted control network.
pub struct OscServer {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    counters: Arc<Counters>,
    worker: Option<JoinHandle<Result<(), OscError>>>,
}

impl OscServer {
    /// Listens on the show's port on all IPv4 interfaces, or does nothing if disabled.
    /// The host must restart the listener when the show's OSC settings change.
    ///
    /// # Errors
    ///
    /// UDP or the engine connection cannot start.
    pub fn start(settings: OscSettings, hub: &Hub) -> Result<Option<Self>, OscError> {
        if !settings.enabled {
            return Ok(None);
        }
        Self::bind(
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, settings.port.get())),
            hub,
        )
        .map(Some)
    }

    /// Binds an explicit interface and port. Port zero selects an available port.
    /// Use this for loopback tests or a listener restricted to a control interface.
    ///
    /// # Errors
    ///
    /// UDP or the engine connection cannot start.
    pub fn bind(address: SocketAddr, hub: &Hub) -> Result<Self, OscError> {
        let socket = UdpSocket::bind(address)?;
        socket.set_read_timeout(Some(POLL))?;
        let address = socket.local_addr()?;
        let counters = Arc::new(Counters::default());
        let stop = Arc::new(AtomicBool::new(false));
        let link = ControlLink::new(hub, Arc::clone(&counters.rejected))?;
        let worker = {
            let counters = Arc::clone(&counters);
            let stop = Arc::clone(&stop);
            thread::Builder::new()
                .name("lambda-osc".into())
                .spawn(move || run(&socket, link, &stop, &counters))?
        };
        Ok(Self {
            address,
            stop,
            counters,
            worker: Some(worker),
        })
    }

    /// The bound UDP address, including the actual port when zero was requested.
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    /// Reads counters. The fields may cover slightly different instants.
    pub fn stats(&self) -> OscStats {
        OscStats {
            received: self.counters.received.load(Ordering::Relaxed),
            sent: self.counters.sent.load(Ordering::Relaxed),
            ignored: self.counters.ignored.load(Ordering::Relaxed),
            rejected: self.counters.rejected.load(Ordering::Relaxed),
            subscriptions: self.counters.subscriptions.load(Ordering::Relaxed),
            replies: self.counters.replies.load(Ordering::Relaxed),
        }
    }

    /// True while the worker has not exited.
    pub fn is_running(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
    }

    /// Stops the listener and waits for the worker. Pending datagrams are discarded.
    ///
    /// # Errors
    ///
    /// UDP failed, the worker lost the engine, or it panicked.
    pub fn stop(mut self) -> Result<(), OscError> {
        self.finish()
    }

    fn finish(&mut self) -> Result<(), OscError> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.join().map_err(|_| OscError::WorkerPanic)??;
        }
        Ok(())
    }
}

impl Drop for OscServer {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn run(
    socket: &UdpSocket,
    mut link: ControlLink,
    stop: &AtomicBool,
    counters: &Counters,
) -> Result<(), OscError> {
    let mut buffer = [0_u8; MAX_PACKET_BYTES + 1];
    let mut subscribers = Subscribers::default();
    while !stop.load(Ordering::Relaxed) {
        link.poll()?;
        let changes = link.take_changes();
        if let Some(show) = link.show()
            && !subscribers.is_empty()
        {
            if changes.replaced || changes.edited {
                for message in every_value(show) {
                    subscribers.offer(&message);
                }
            } else {
                for target in changes.sets {
                    if let Some(message) = feedback(show, target) {
                        subscribers.offer(&message);
                    }
                }
            }
        }
        for (to, message) in subscribers.due(Instant::now()) {
            // UDP gives no promise of arrival: a failed send is a lost one.
            if let Ok(bytes) = rosc::encoder::encode(&OscPacket::Message(message))
                && socket.send_to(&bytes, to).is_ok()
            {
                counters.replies.fetch_add(1, Ordering::Relaxed);
            }
        }
        let Some(show) = link.ready() else {
            thread::sleep(POLL);
            continue;
        };
        let (size, from) = match socket.recv_from(&mut buffer) {
            Ok(received) => received,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        counters.received.fetch_add(1, Ordering::Relaxed);
        let Some(message) = decode(&buffer[..size]) else {
            counters.ignored.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let reply = |port: Option<u16>| SocketAddr::new(from.ip(), port.unwrap_or(from.port()));
        let taken = match subscription(&message) {
            Some(Subscription::Subscribe(port)) => {
                subscribers.subscribe(reply(port), Instant::now(), &every_value(show))
            }
            Some(Subscription::Unsubscribe(port)) => {
                subscribers.unsubscribe(reply(port));
                true
            }
            None => {
                if let Some(request) = request(show, &message) {
                    link.send(request)?;
                    counters.sent.fetch_add(1, Ordering::Relaxed);
                } else {
                    counters.ignored.fetch_add(1, Ordering::Relaxed);
                }
                continue;
            }
        };
        let counter = if taken {
            &counters.subscriptions
        } else {
            &counters.ignored
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use lambda_dsp::{FxKind, SampleRate, Width};
    use lambda_model::{
        Bus, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, FxInstance,
        InsertCount, ShowId, Tap,
    };

    use super::*;

    fn show() -> Show {
        let mut show = Show::new(
            ShowId::generate(),
            "OSC",
            SampleRate::Hz48000,
            ClockSource::Local(String::new()),
        );
        show.channels.push(Channel::new(
            ChannelId::generate(),
            "One",
            Width::Mono,
            InsertCount::Four,
        ));
        show.channels.push(Channel::new(
            ChannelId::generate(),
            "Two",
            Width::Mono,
            InsertCount::Four,
        ));
        show.buses.push(Bus::new(
            BusId::generate(),
            BusPreset::Main,
            Width::Stereo,
            BusProfile::In32,
        ));
        show.fx.push(FxInstance::new(
            FxId::generate(),
            FxKind::Compressor,
            Width::Mono,
        ));
        show.channels[0].inserts[0] = Some(show.fx[0].id);
        let bus = show.buses[0].id;
        show.channels[1]
            .sends
            .push(BusSend::new(bus, Tap::PostFader));
        show
    }

    fn message(addr: impl Into<String>, arg: OscType) -> OscMessage {
        OscMessage {
            addr: addr.into(),
            args: vec![arg],
        }
    }

    #[test]
    fn order_ids_bus_pan_and_catalogue_keys_resolve() {
        let mut show = show();
        let channel = show.channels[0].id;
        let bus = show.buses[0].id;
        let cases = [
            (
                message("/lambda/channel/1/fader", OscType::Float(-6.0)),
                ParamRef::Channel(channel, ChannelParam::Fader),
                ParamValue::Number(-6.0),
            ),
            (
                message(format!("/lambda/id/{channel}/mute"), OscType::Int(1)),
                ParamRef::Channel(channel, ChannelParam::Mute),
                ParamValue::Switch(true),
            ),
            (
                message("/lambda/bus/1/pan", OscType::Float(-0.5)),
                ParamRef::Bus(bus, BusParam::Pan),
                ParamValue::Number(-50.0),
            ),
            (
                message(
                    format!("/lambda/id/{bus}/fader"),
                    OscType::Float(f32::NEG_INFINITY),
                ),
                ParamRef::Bus(bus, BusParam::Fader),
                ParamValue::Number(f32::NEG_INFINITY),
            ),
        ];
        for (message, target, value) in cases {
            assert_eq!(
                request(&show, &message),
                Some(Request::Set(vec![ParamSet {
                    target,
                    value,
                    ramp: None
                }]))
            );
        }
        let fx = &show.fx[0];
        let desc = &fx.kind.params()[0];
        let fx_message = message(
            format!("/lambda/fx/{}/{}", fx.id, desc.key),
            OscType::Float(desc.default),
        );
        let Some(Request::Set(sets)) = request(&show, &fx_message) else {
            panic!("FX did not resolve")
        };
        assert_eq!(sets[0].target, ParamRef::Fx(fx.id, desc.id));
        show.channels.swap(0, 1);
        let Some(Request::Set(sets)) = request(
            &show,
            &message("/lambda/channel/1/fader", OscType::Float(0.0)),
        ) else {
            panic!("reordered channel did not resolve")
        };
        assert_eq!(
            sets[0].target,
            ParamRef::Channel(show.channels[0].id, ChannelParam::Fader)
        );
    }

    #[test]
    fn unknown_or_invalid_messages_do_not_make_requests() {
        let show = show();
        for message in [
            message("/lambda/channel/0/fader", OscType::Float(0.0)),
            message("/lambda/channel/3/fader", OscType::Float(0.0)),
            message("/lambda/channel/1/fader", OscType::Int(0)),
            message("/lambda/channel/1/fader", OscType::Float(10.1)),
            message("/lambda/channel/1/fader", OscType::Float(f32::NAN)),
            message("/lambda/channel/1/fader", OscType::Float(f32::INFINITY)),
            message("/lambda/channel/1/pan", OscType::Float(1.01)),
            message("/lambda/channel/1/mute", OscType::Int(2)),
            message("/lambda/id/not-a-uuid/fader", OscType::Float(0.0)),
            message("/lambda/scene/recall", OscType::Int(-1)),
            message("/lambda/scene/recall", OscType::Int(65536)),
            message("/lambda/channel/1/fader/extra", OscType::Float(0.0)),
            OscMessage {
                addr: "/lambda/channel/1/mute".into(),
                args: vec![OscType::Int(0), OscType::Int(1)],
            },
        ] {
            assert!(request(&show, &message).is_none(), "accepted {message:?}");
        }
    }

    #[test]
    fn decoder_rejects_bundles_arrays_and_trailing_bytes() {
        let valid = OscPacket::Message(message("/lambda/channel/1/fader", OscType::Float(-6.0)));
        let mut bytes = rosc::encoder::encode(&valid).unwrap();
        assert!(decode(&bytes).is_some());
        bytes.push(0);
        assert!(decode(&bytes).is_none());
        for packet in [
            OscPacket::Bundle(rosc::OscBundle {
                timetag: (0, 1).into(),
                content: vec![valid],
            }),
            OscPacket::Message(message(
                "/lambda/channel/1/mute",
                OscType::Array(rosc::OscArray {
                    content: vec![OscType::Int(1)],
                }),
            )),
        ] {
            assert!(decode(&rosc::encoder::encode(&packet).unwrap()).is_none());
        }
        assert!(decode(&[0_u8; MAX_PACKET_BYTES + 1]).is_none());
    }

    #[test]
    fn new_addresses_set_sends_solo_bypass_and_trim_in_both_forms() {
        let show = show();
        let two = show.channels[1].id;
        let bus = show.buses[0].id;
        let fx = show.fx[0].id;
        let send = |param| ParamRef::Send {
            from: StripRef::Channel(two),
            to: bus,
            param,
        };
        let cases = [
            (
                "/lambda/channel/2/send/1/level",
                OscType::Float(-3.0),
                send(SendParam::Level),
                ParamValue::Number(-3.0),
            ),
            (
                &format!("/lambda/id/{two}/send/{bus}/on"),
                OscType::Int(0),
                send(SendParam::On),
                ParamValue::Switch(false),
            ),
            (
                "/lambda/channel/2/solo",
                OscType::Int(1),
                ParamRef::Solo(StripRef::Channel(two)),
                ParamValue::Solo(Solo::Pfl),
            ),
            (
                &format!("/lambda/id/{bus}/solo"),
                OscType::Int(2),
                ParamRef::Solo(StripRef::Bus(bus)),
                ParamValue::Solo(Solo::Afl),
            ),
            (
                "/lambda/channel/2/trim",
                OscType::Float(6.0),
                ParamRef::Channel(two, ChannelParam::Trim),
                ParamValue::Number(6.0),
            ),
            (
                &format!("/lambda/fx/{fx}/bypass"),
                OscType::Int(1),
                ParamRef::FxBypass(fx),
                ParamValue::Switch(true),
            ),
        ];
        for (addr, arg, target, value) in cases {
            let set = ParamSet {
                target,
                value,
                ramp: None,
            };
            assert_eq!(
                request(&show, &message(addr, arg)),
                Some(Request::Set(vec![set])),
                "{addr}"
            );
            // Feedback is the message that sets the same value.
            let mut changed = show.clone();
            changed.apply_sets(&[set]).unwrap();
            let reply = feedback(&changed, target).unwrap();
            assert_eq!(request(&changed, &reply), Some(Request::Set(vec![set])));
        }
        for (addr, arg) in [
            ("/lambda/channel/1/send/1/level", OscType::Float(0.0)),
            ("/lambda/channel/2/send/2/on", OscType::Int(1)),
            ("/lambda/channel/2/send/1/pan", OscType::Float(0.0)),
            ("/lambda/channel/2/solo", OscType::Int(3)),
            ("/lambda/bus/1/trim", OscType::Float(0.0)),
            ("/lambda/channel/2/trim", OscType::Float(25.0)),
            (&format!("/lambda/fx/{fx}/bypass"), OscType::Float(1.0)),
        ] {
            assert!(
                request(&show, &message(addr, arg)).is_none(),
                "accepted {addr}"
            );
        }
    }

    #[test]
    fn every_value_and_subscription_messages() {
        let show = show();
        let values = every_value(&show);
        let addresses: Vec<_> = values.iter().map(|m| m.addr.as_str()).collect();
        for addr in [
            "/lambda/channel/1/fader",
            "/lambda/channel/1/trim",
            "/lambda/channel/2/send/1/on",
            "/lambda/bus/1/pan",
            "/lambda/bus/1/solo",
        ] {
            assert!(addresses.contains(&addr), "{addr} is missing");
        }
        assert!(addresses.contains(&format!("/lambda/fx/{}/bypass", show.fx[0].id).as_str()));
        // Each value is a message that the listener takes.
        for message in &values {
            assert!(request(&show, message).is_some(), "{message:?}");
        }
        let at = |addr: &str, args| OscMessage {
            addr: addr.into(),
            args,
        };
        assert_eq!(
            subscription(&at("/lambda/subscribe", vec![])),
            Some(Subscription::Subscribe(None))
        );
        assert_eq!(
            subscription(&at("/lambda/subscribe", vec![OscType::Int(9001)])),
            Some(Subscription::Subscribe(Some(9001)))
        );
        assert_eq!(
            subscription(&at("/lambda/unsubscribe", vec![])),
            Some(Subscription::Unsubscribe(None))
        );
        for args in [
            vec![OscType::Int(0)],
            vec![OscType::Int(70_000)],
            vec![OscType::Float(1.0)],
        ] {
            assert!(subscription(&at("/lambda/subscribe", args)).is_none());
        }
    }

    fn address(port: u16) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, port))
    }

    fn fader(value: f32) -> OscMessage {
        message("/lambda/channel/1/fader", OscType::Float(value))
    }

    /// The pace and the limits that protect a small device, with a test
    /// clock.
    #[test]
    fn subscriptions_pace_limit_and_end() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut subscribers = Subscribers::default();
        let values: Vec<_> = (0..10)
            .map(|n| message(format!("/lambda/channel/{n}/fader"), OscType::Float(0.0)))
            .collect();
        assert!(subscribers.subscribe(address(9001), at(0), &values));
        // A burst of four, then one each 2 ms.
        assert_eq!(subscribers.due(at(0)).len(), BURST as usize);
        assert_eq!(subscribers.due(at(1)).len(), 0);
        assert_eq!(subscribers.due(at(4)).len(), 2);
        assert_eq!(subscribers.due(at(100)).len(), 4);
        assert!(subscribers.due(at(200)).is_empty(), "each value goes once");

        // The latest value of an address, at most once each 20 ms.
        subscribers.offer(&fader(-6.0));
        subscribers.offer(&fader(-5.0));
        assert_eq!(subscribers.due(at(300)), vec![(address(9001), fader(-5.0))]);
        subscribers.offer(&fader(-4.0));
        assert!(subscribers.due(at(310)).is_empty());
        assert_eq!(subscribers.due(at(320)), vec![(address(9001), fader(-4.0))]);
        // A value that the subscriber has does not go again.
        subscribers.offer(&fader(-4.0));
        assert!(subscribers.due(at(400)).is_empty());

        // Eight subscribers at most; the ninth gets nothing.
        for port in 9002..9009 {
            assert!(subscribers.subscribe(address(port), at(400), &[]));
        }
        assert!(!subscribers.subscribe(address(9009), at(400), &values));
        subscribers.offer(&fader(0.0));
        let due = subscribers.due(at(500));
        assert_eq!(due.len(), MAX_SUBSCRIBERS);
        assert!(due.iter().all(|(to, _)| *to != address(9009)));

        // Unsubscribe ends one at once; the time ends the others, except a
        // subscription that was renewed.
        subscribers.unsubscribe(address(9002));
        assert!(subscribers.subscribe(address(9003), at(30_000), &[]));
        subscribers.offer(&fader(1.0));
        let due = subscribers.due(at(61_000));
        assert_eq!(due, vec![(address(9003), fader(1.0))]);
        assert!(subscribers.due(at(90_000)).is_empty());
        assert!(subscribers.is_empty());
    }
}
