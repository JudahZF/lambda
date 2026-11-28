//! OSC control and feedback over UDP. See `docs/osc.md` for addresses,
//! types, feedback and limits. One attached engine client follows the
//! running show, including reordered strips and groups. Address parsing,
//! values, subscriptions and pacing are pure; the caller gives the time.

use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_model::{
    BusId, BusParam, ChannelParam, CueParam, DcaId, FxId, GeneratorParam, GroupRef, MuteGroupId,
    OscSettings, ParamRef, ParamSet, ParamValue, SceneId, SendParam, Show, Solo, SourceSide,
    StripRef, TalkbackParam,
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
    /// A float32 in the model's unit: dB, ms, percent or an FX parameter.
    Float,
    /// A float32, -1 to +1, for the model's -100 to +100.
    Pan,
    /// An int32, 0 or 1.
    Switch,
    /// An int32: a whole number of the model, for example a stereo mode.
    Whole,
    /// An int32: 0 for source A, 1 for source B.
    Source,
    /// An int32: 0 off, 1 PFL, 2 AFL.
    Solo,
}

/// The base strip parameters by key: the key after the strip's address, the
/// channel and the bus parameter that it names, and its argument. Both
/// directions use this table: an address to a parameter, and a parameter to
/// its feedback address.
const KEYS: [(&str, Option<ChannelParam>, Option<BusParam>, Arg); 18] = {
    use BusParam as B;
    use ChannelParam as C;
    [
        ("fader", Some(C::Fader), Some(B::Fader), Arg::Float),
        ("mute", Some(C::Mute), Some(B::Mute), Arg::Switch),
        ("pan", Some(C::Pan), Some(B::Pan), Arg::Pan),
        ("trim", Some(C::Trim), Some(B::Trim), Arg::Float),
        (
            "polarity",
            Some(C::InvertLeft),
            Some(B::InvertLeft),
            Arg::Switch,
        ),
        (
            "polarity/right",
            Some(C::InvertRight),
            Some(B::InvertRight),
            Arg::Switch,
        ),
        ("align", Some(C::Align), None, Arg::Float),
        ("source", Some(C::Source), None, Arg::Source),
        ("stereo/mode", Some(C::StereoMode), None, Arg::Whole),
        ("stereo/width", Some(C::StereoWidth), None, Arg::Float),
        ("delay", None, Some(B::Delay), Arg::Float),
        ("followpan", None, Some(B::FollowPan), Arg::Switch),
        ("position/azimuth", Some(C::Azimuth), None, Arg::Float),
        ("position/elevation", Some(C::Elevation), None, Arg::Float),
        ("position/divergence", Some(C::Divergence), None, Arg::Float),
        ("position/centre", Some(C::CentreShare), None, Arg::Float),
        ("position/spread", Some(C::Spread), None, Arg::Float),
        ("position/distance", Some(C::Distance), None, Arg::Float),
    ]
};

/// The table row of a base strip parameter, or `None` for another
/// parameter.
fn key_of(target: &ParamRef) -> Option<(&'static str, Arg)> {
    let (key, _, _, arg) = KEYS.iter().find(|(_, channel, bus, _)| match target {
        ParamRef::Channel(_, param) => *channel == Some(*param),
        ParamRef::Bus(_, param) => *bus == Some(*param),
        _ => false,
    })?;
    Some((key, *arg))
}

/// The group parameters by key: the key after the group's address, the
/// parameter that it names on a DCA and on a mute group. Both directions
/// use this table, as [`KEYS`] for strips.
type DcaKey = fn(DcaId) -> ParamRef;
type MuteKey = fn(MuteGroupId) -> ParamRef;
const GROUP_KEYS: [(&str, Option<DcaKey>, Option<MuteKey>); 3] = [
    ("fader", Some(ParamRef::DcaFader), None),
    ("mute", Some(ParamRef::DcaMute), None),
    ("on", None, Some(ParamRef::MuteGroup)),
];

/// The cue bus values by key after `/lambda/cue/`. Both directions use
/// this table.
const CUE_KEYS: [(&str, ParamRef); 5] = [
    ("level", ParamRef::CueLevel),
    ("dim", ParamRef::Cue(CueParam::Dim)),
    ("dim/level", ParamRef::Cue(CueParam::DimLevel)),
    ("mono", ParamRef::Cue(CueParam::Mono)),
    ("pfltrim", ParamRef::Cue(CueParam::PflTrim)),
];

/// The generator and talkback values by address after `/lambda/`, with
/// their arguments. Both directions use this table.
const SIGNAL_KEYS: [(&str, ParamRef, Arg); 6] = [
    (
        "generator/on",
        ParamRef::Generator(GeneratorParam::On),
        Arg::Switch,
    ),
    (
        "generator/kind",
        ParamRef::Generator(GeneratorParam::Kind),
        Arg::Whole,
    ),
    (
        "generator/freq",
        ParamRef::Generator(GeneratorParam::Frequency),
        Arg::Float,
    ),
    (
        "generator/level",
        ParamRef::Generator(GeneratorParam::Level),
        Arg::Float,
    ),
    (
        "talkback/on",
        ParamRef::Talkback(TalkbackParam::On),
        Arg::Switch,
    ),
    (
        "talkback/level",
        ParamRef::Talkback(TalkbackParam::Level),
        Arg::Float,
    ),
];

/// The argument of `target`, or `None` if OSC cannot address it.
fn arg(target: &ParamRef) -> Option<Arg> {
    match target {
        ParamRef::Channel(..) | ParamRef::Bus(..) => Some(key_of(target)?.1),
        ParamRef::Send {
            param: SendParam::Level,
            ..
        }
        | ParamRef::Fx(..)
        | ParamRef::CueLevel
        | ParamRef::DcaFader(_)
        | ParamRef::Cue(CueParam::DimLevel | CueParam::PflTrim) => Some(Arg::Float),
        ParamRef::Send {
            param: SendParam::On,
            ..
        }
        | ParamRef::FxBypass(_)
        | ParamRef::DcaMute(_)
        | ParamRef::MuteGroup(_)
        | ParamRef::Cue(CueParam::Dim | CueParam::Mono) => Some(Arg::Switch),
        ParamRef::Solo(_) => Some(Arg::Solo),
        // OSC addresses Cue A and its monitor values of before Cue B.
        ParamRef::Send { .. }
        | ParamRef::Plugin(..)
        | ParamRef::AutomixGroup(..)
        | ParamRef::AutomixMember(..)
        | ParamRef::Preamp(..)
        | ParamRef::Cue(_)
        | ParamRef::SoloB(_)
        | ParamRef::CueLevelB
        | ParamRef::CueB(_) => None,
        ParamRef::Generator(_) | ParamRef::Talkback(_) => SIGNAL_KEYS
            .iter()
            .find(|(_, other, _)| other == target)
            .map(|(_, _, arg)| *arg),
    }
}

const SOLOS: [Solo; 3] = [Solo::Off, Solo::Pfl, Solo::Afl];
const SOURCES: [SourceSide; 2] = [SourceSide::A, SourceSide::B];

/// The value that `osc` sets on a parameter with argument `kind`.
fn value(kind: Arg, osc: &OscType) -> Option<ParamValue> {
    match (kind, osc) {
        (Arg::Float, OscType::Float(n)) => Some(ParamValue::Number(*n)),
        (Arg::Pan, OscType::Float(n)) if (-1.0..=1.0).contains(n) => {
            Some(ParamValue::Number(*n * 100.0))
        }
        (Arg::Switch, OscType::Int(n)) if *n == 0 || *n == 1 => Some(ParamValue::Switch(*n == 1)),
        (Arg::Whole, OscType::Int(n)) => {
            Some(ParamValue::Number(f32::from(i16::try_from(*n).ok()?)))
        }
        (Arg::Source, OscType::Int(n)) => {
            Some(ParamValue::Source(*SOURCES.get(usize::try_from(*n).ok()?)?))
        }
        (Arg::Solo, OscType::Int(n)) => {
            Some(ParamValue::Solo(*SOLOS.get(usize::try_from(*n).ok()?)?))
        }
        _ => None,
    }
}

/// The int32 of the item `item` in `list`.
fn position<T: PartialEq>(list: &[T], item: &T) -> Option<OscType> {
    let index = list.iter().position(|other| other == item)?;
    Some(OscType::Int(i32::try_from(index).ok()?))
}

/// The OSC argument that sets `value` on a parameter with argument `kind`:
/// the inverse of [`value`].
fn osc(kind: Arg, value: ParamValue) -> Option<OscType> {
    match (kind, value) {
        (Arg::Float, ParamValue::Number(n)) => Some(OscType::Float(n)),
        (Arg::Pan, ParamValue::Number(n)) => Some(OscType::Float(n / 100.0)),
        (Arg::Switch, ParamValue::Switch(on)) => Some(OscType::Int(i32::from(on))),
        (Arg::Whole, ParamValue::Number(n)) if n.fract() == 0.0 && n.abs() <= 32_767.0 =>
        {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a whole number in the range of an i16"
            )]
            Some(OscType::Int(i32::from(n as i16)))
        }
        (Arg::Source, ParamValue::Source(side)) => position(&SOURCES, &side),
        (Arg::Solo, ParamValue::Solo(solo)) => position(&SOLOS, &solo),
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

/// The triggers, by key after `/lambda/`: the scene steps and clear solo.
const TRIGGERS: [(&str, Request); 5] = [
    ("scene/go", Request::Scene(SceneRequest::Go(None))),
    ("scene/next", Request::Scene(SceneRequest::Next)),
    ("scene/previous", Request::Scene(SceneRequest::Previous)),
    ("scene/undo", Request::Scene(SceneRequest::Undo)),
    ("solo/clear", Request::ClearSolo),
];

/// Resolves one exact address and validates its argument against the show.
/// Unknown addresses, missing objects, invalid values and a trigger with
/// an int32 or float32 of 0 (a button's release) return `None`.
pub fn request(show: &Show, message: &OscMessage) -> Option<Request> {
    let path = message.addr.strip_prefix("/lambda/")?;
    if let Some((_, trigger)) = TRIGGERS.iter().find(|(key, _)| path == *key) {
        let press = match message.args.as_slice() {
            [] => true,
            [OscType::Int(n)] => *n != 0,
            [OscType::Float(n)] => *n != 0.0,
            _ => false,
        };
        return press.then(|| trigger.clone());
    }
    let [arg_value] = message.args.as_slice() else {
        return None;
    };
    let (kind, rest) = path.split_once('/')?;
    let target = match (kind, rest) {
        ("scene", "recall") => {
            let OscType::Int(number) = arg_value else {
                return None;
            };
            let number = u16::try_from(*number).ok()?;
            let scene = show.scenes.iter().find(|scene| scene.number == number)?;
            return Some(Request::Scene(SceneRequest::Recall(scene.id)));
        }
        ("cue", key) => CUE_KEYS.iter().find(|(other, _)| *other == key)?.1,
        ("generator" | "talkback", _) => SIGNAL_KEYS.iter().find(|(other, ..)| *other == path)?.1,
        ("fx", rest) => {
            let (id, key) = rest.split_once('/')?;
            let fx = show.fx(FxId(Uuid::parse_str(id).ok()?)).ok()?;
            if key == "bypass" {
                ParamRef::FxBypass(fx.id)
            } else {
                let desc = fx.kind.params().iter().find(|desc| desc.key == key)?;
                ParamRef::Fx(fx.id, desc.id)
            }
        }
        (kind, rest) => {
            let (object, key) = rest.split_once('/')?;
            if let Some(group) = group_of(show, kind, object) {
                group_param(group, key)?
            } else {
                strip_target(show, kind, object, key)?
            }
        }
    };
    let set = ParamSet {
        target,
        value: value(arg(&target)?, arg_value)?,
        ramp: None,
    };
    show.check_set(&set).ok()?;
    Some(Request::Set(vec![set]))
}

/// The parameter of the strip `<kind>/<strip>` (see [`strip_of`]) with the
/// address key `key`: a base parameter, the solo or a send.
fn strip_target(show: &Show, kind: &str, strip: &str, key: &str) -> Option<ParamRef> {
    let (strip, numbered) = strip_of(show, kind, strip)?;
    if let Some(send) = key.strip_prefix("send/") {
        let (bus, param) = send.split_once('/')?;
        let to = if numbered {
            show.buses.get(index(bus)?)?.id
        } else {
            BusId(Uuid::parse_str(bus).ok()?)
        };
        let param = match param {
            "level" => SendParam::Level,
            "on" => SendParam::On,
            _ => return None,
        };
        Some(ParamRef::Send {
            from: strip,
            to,
            param,
        })
    } else {
        strip_param(strip, key)
    }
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

/// The group of `dca/<n>`, `mutegroup/<n>` or `id/<uuid>`, or `None` for
/// another object.
fn group_of(show: &Show, kind: &str, group: &str) -> Option<GroupRef> {
    match kind {
        "dca" => Some(GroupRef::Dca(show.dcas.get(index(group)?)?.id)),
        "mutegroup" => Some(GroupRef::Mute(show.mute_groups.get(index(group)?)?.id)),
        "id" => {
            let id = Uuid::parse_str(group).ok()?;
            if let Some(dca) = show.dcas.iter().find(|dca| dca.id.0 == id) {
                Some(GroupRef::Dca(dca.id))
            } else {
                let group = show.mute_groups.iter().find(|group| group.id.0 == id)?;
                Some(GroupRef::Mute(group.id))
            }
        }
        _ => None,
    }
}

/// The parameter of `group` with address key `key`, from [`GROUP_KEYS`].
fn group_param(group: GroupRef, key: &str) -> Option<ParamRef> {
    let (_, dca, mute) = GROUP_KEYS.iter().find(|(other, ..)| *other == key)?;
    match group {
        GroupRef::Dca(id) => Some((*dca)?(id)),
        GroupRef::Mute(id) => Some((*mute)?(id)),
    }
}

/// The numbered address of a group parameter: `/lambda/dca/<n>/<key>` or
/// `/lambda/mutegroup/<n>/<key>`.
fn group_address(show: &Show, target: ParamRef) -> Option<String> {
    let (group, kind, index) = match target {
        ParamRef::DcaFader(id) | ParamRef::DcaMute(id) => (
            GroupRef::Dca(id),
            "dca",
            show.dcas.iter().position(|dca| dca.id == id)?,
        ),
        ParamRef::MuteGroup(id) => (
            GroupRef::Mute(id),
            "mutegroup",
            show.mute_groups.iter().position(|group| group.id == id)?,
        ),
        _ => return None,
    };
    let (key, ..) = GROUP_KEYS
        .iter()
        .find(|(key, ..)| group_param(group, key) == Some(target))?;
    Some(format!("/lambda/{kind}/{}/{key}", index + 1))
}

/// The base parameter or the solo of `strip` with address key `key`, from
/// [`KEYS`]. A key that names no parameter of this kind of strip gives
/// `None`.
fn strip_param(strip: StripRef, key: &str) -> Option<ParamRef> {
    if key == "solo" {
        return Some(ParamRef::Solo(strip));
    }
    let (_, channel, bus, _) = KEYS.iter().find(|(other, ..)| *other == key)?;
    match strip {
        StripRef::Channel(id) => Some(ParamRef::Channel(id, (*channel)?)),
        StripRef::Bus(id) => Some(ParamRef::Bus(id, (*bus)?)),
    }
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
/// form for strips, sends and groups. `None` if OSC cannot address it, or
/// the show does not have it.
pub fn feedback(show: &Show, target: ParamRef) -> Option<OscMessage> {
    let addr = match target {
        ParamRef::Channel(id, _) => {
            format!(
                "{}/{}",
                strip_address(show, StripRef::Channel(id))?,
                key_of(&target)?.0
            )
        }
        ParamRef::Bus(id, _) => {
            format!(
                "{}/{}",
                strip_address(show, StripRef::Bus(id))?,
                key_of(&target)?.0
            )
        }
        ParamRef::Solo(strip) => format!("{}/solo", strip_address(show, strip)?),
        ParamRef::Send { from, to, param } => {
            let bus = show.buses.iter().position(|bus| bus.id == to)?;
            let param = match param {
                SendParam::Level => "level",
                SendParam::On => "on",
                SendParam::Pan
                | SendParam::Tap
                | SendParam::Azimuth
                | SendParam::Elevation
                | SendParam::Divergence
                | SendParam::CentreShare
                | SendParam::Spread
                | SendParam::Lfe => return None,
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
        ParamRef::CueLevel | ParamRef::Cue(_) => {
            let (key, _) = CUE_KEYS.iter().find(|(_, other)| *other == target)?;
            format!("/lambda/cue/{key}")
        }
        ParamRef::DcaFader(_) | ParamRef::DcaMute(_) | ParamRef::MuteGroup(_) => {
            group_address(show, target)?
        }
        ParamRef::Plugin(..)
        | ParamRef::AutomixGroup(..)
        | ParamRef::AutomixMember(..)
        | ParamRef::Preamp(..)
        | ParamRef::SoloB(_)
        | ParamRef::CueLevelB
        | ParamRef::CueB(_) => {
            return None;
        }

        ParamRef::Generator(_) | ParamRef::Talkback(_) => {
            let (key, ..) = SIGNAL_KEYS.iter().find(|(_, other, _)| *other == target)?;
            format!("/lambda/{key}")
        }
    };
    let (current, _) = show.param(&target).ok()?;
    Some(OscMessage {
        addr,
        args: vec![osc(arg(&target)?, current)?],
    })
}

/// The scene pointer messages: the numbers of the next and the last scene,
/// or -1 for none.
fn pointers(show: &Show) -> [OscMessage; 2] {
    let number = |scene: Option<SceneId>| {
        let scene = scene.and_then(|id| show.scene(id).ok());
        OscType::Int(scene.map_or(-1, |scene| i32::from(scene.number)))
    };
    [
        ("/lambda/scene/pointer/next", show.pointers.next),
        ("/lambda/scene/pointer/last", show.pointers.last),
    ]
    .map(|(addr, scene)| OscMessage {
        addr: addr.to_owned(),
        args: vec![number(scene)],
    })
}

/// Every message of [`feedback`] for the show: the strips in order, each
/// with its base parameters, sends, FX and solo; then the groups (each
/// DCA's fader and mute, each mute group's switch), the cue values and the
/// scene pointers.
pub fn every_value(show: &Show) -> Vec<OscMessage> {
    show.strips()
        .flat_map(|strip| show.strip_params(strip.strip_ref()))
        .chain(show.group_params())
        .chain(CUE_KEYS.map(|(_, target)| target))
        .chain(SIGNAL_KEYS.map(|(_, target, _)| target))
        .filter_map(|target| feedback(show, target))
        .chain(pointers(show))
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
    use std::collections::HashSet;

    use lambda_dsp::{FxKind, SampleRate, Width};
    use lambda_model::{
        Bus, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, Dca, FxInstance,
        MuteGroup, Ramp, RecallScope, Scene, ShowId, Strip, Tap, ValueSpec,
    };

    use super::*;

    fn show() -> Show {
        let mut show = Show::new(
            ShowId::generate(),
            "OSC",
            SampleRate::Hz48000,
            ClockSource::Local(String::new()),
        );
        show.channels
            .push(Channel::new(ChannelId::generate(), "One", Width::Mono));
        show.channels
            .push(Channel::new(ChannelId::generate(), "Two", Width::Mono));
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
            ("/lambda/bus/1/trim", OscType::Float(24.5)),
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
        // Each value but a scene pointer is a message that the listener
        // takes. The pointers are feedback only.
        for message in &values {
            if !message.addr.starts_with("/lambda/scene/pointer/") {
                assert!(request(&show, message).is_some(), "{message:?}");
            }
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

    /// A mono and a stereo channel, a stereo and a mono bus.
    fn every_width() -> Show {
        let mut show = show();
        show.channels[1] = Channel::new(ChannelId::generate(), "Keys", Width::Stereo);
        show.buses.push(Bus::new(
            BusId::generate(),
            BusPreset::Aux,
            Width::Mono,
            BusProfile::In32,
        ));
        // A 5.1 bus: the channel that sends to it has the position values.
        let surround = BusId::generate();
        show.buses.push(Bus::new(
            surround,
            BusPreset::Group,
            lambda_model::BusFormat::Surround51,
            BusProfile::In32,
        ));
        show.channels[1]
            .sends
            .push(BusSend::new(surround, Tap::PostFader));
        // A renderer object: the mono channel has the position values and
        // the distance with no surround send.
        let room = lambda_model::RendererId::generate();
        show.renderers.push(lambda_model::Renderer {
            id: room,
            name: "Room".into(),
            protocol: lambda_model::RendererProtocol::AdmOsc,
            address: std::net::IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: std::num::NonZeroU16::new(lambda_model::ADM_OSC_PORT).unwrap(),
        });
        show.channels[0].object = Some(lambda_model::ChannelObject::new(
            room,
            std::num::NonZeroU16::MIN,
        ));
        show
    }

    /// A valid value of the parameter other than `current`.
    fn other(current: ParamValue, spec: &ValueSpec) -> ParamValue {
        match (current, spec) {
            (ParamValue::Switch(on), _) => ParamValue::Switch(!on),
            (ParamValue::Source(SourceSide::A), _) => ParamValue::Source(SourceSide::B),
            (ParamValue::Number(_), ValueSpec::Number { range, .. }) => {
                let end = ParamValue::Number(*range.end());
                if current == end {
                    ParamValue::Number(*range.start())
                } else {
                    end
                }
            }
            (value, _) => value,
        }
    }

    /// The show of [`every_width`] with a DCA group and a mute group.
    fn with_groups() -> Show {
        let mut show = every_width();
        show.dcas.push(Dca::new(DcaId::generate(), "Drums"));
        show.mute_groups
            .push(MuteGroup::new(MuteGroupId::generate(), "Band"));
        show
    }

    /// Each base, group and cue parameter of `show`, with its numbered
    /// address and its ID: none for the cue values.
    fn addressed(show: &Show) -> Vec<(ParamRef, Option<(String, Uuid)>)> {
        let mut targets = Vec::new();
        for strip in show.strips().map(Strip::strip_ref) {
            let id = match strip {
                StripRef::Channel(id) => id.0,
                StripRef::Bus(id) => id.0,
            };
            let numbered = strip_address(show, strip).unwrap();
            let base = show
                .strip_params(strip)
                .into_iter()
                .filter(|target| matches!(target, ParamRef::Channel(..) | ParamRef::Bus(..)));
            targets.extend(base.map(|target| (target, Some((numbered.clone(), id)))));
        }
        for target in show.group_params() {
            let (numbered, id) = match target {
                ParamRef::DcaFader(id) | ParamRef::DcaMute(id) => ("/lambda/dca/1", id.0),
                ParamRef::MuteGroup(id) => ("/lambda/mutegroup/1", id.0),
                _ => panic!("{target:?} is not a group parameter"),
            };
            targets.push((target, Some((numbered.to_owned(), id))));
        }
        // The CBOR codes 0 to 63 list every variant of the model's enums.
        // OSC has the cue values of before Cue B (`docs/osc.md`).
        let cue = (0..24_u8)
            .filter_map(|code| lambda_model::cbor::decode(&[code]).ok())
            .filter(|param: &CueParam| {
                CUE_KEYS
                    .iter()
                    .any(|(_, key)| *key == ParamRef::Cue(*param))
            })
            .map(ParamRef::Cue);
        let codes = || (0..64_u8).map(|code| lambda_model::cbor::encode(&code));
        let generator = codes()
            .filter_map(|code| lambda_model::cbor::decode(&code).ok())
            .map(ParamRef::Generator);
        let talkback = codes()
            .filter_map(|code| lambda_model::cbor::decode(&code).ok())
            .map(ParamRef::Talkback);
        targets.extend(
            std::iter::once(ParamRef::CueLevel)
                .chain(cue)
                .chain(generator)
                .chain(talkback)
                .map(|target| (target, None)),
        );
        targets
    }

    /// Every base parameter of the model, on each width of strip, and every
    /// group and cue parameter has an address that sets it (strips and
    /// groups in both forms), and its feedback is that address with the new
    /// value. A parameter that the model adds later without a row in
    /// `KEYS`, `GROUP_KEYS`, `CUE_KEYS` or `SIGNAL_KEYS` fails here.
    #[test]
    fn every_parameter_has_its_addresses_and_feedback() {
        let show = with_groups();
        let targets = addressed(&show);
        let mut group_and_cue = Vec::new();
        for (target, forms) in &targets {
            let target = *target;
            let (current, spec) = show.param(&target).unwrap();
            let set = ParamSet {
                target,
                value: other(current, &spec),
                ramp: None,
            };
            assert_ne!(set.value, current, "{target:?}");
            let mut changed = show.clone();
            changed.apply_sets(&[set]).unwrap();
            let reply =
                feedback(&changed, target).unwrap_or_else(|| panic!("{target:?} has no address"));
            assert_eq!(
                request(&show, &reply),
                Some(Request::Set(vec![set])),
                "{}",
                reply.addr
            );
            if show.owner(&target).is_none() {
                group_and_cue.push(reply.addr.clone());
            }
            let Some((numbered, id)) = forms else {
                continue;
            };
            let by_id = OscMessage {
                addr: reply
                    .addr
                    .replacen(numbered, &format!("/lambda/id/{id}"), 1),
                args: reply.args.clone(),
            };
            assert_ne!(by_id.addr, reply.addr);
            assert_eq!(
                request(&show, &by_id),
                Some(Request::Set(vec![set])),
                "{}",
                by_id.addr
            );
        }
        // The strips above hold every channel and bus parameter.
        let codes = || (0..64_u8).map(|code| lambda_model::cbor::encode(&code));
        let channel: HashSet<ChannelParam> = codes()
            .filter_map(|code| lambda_model::cbor::decode(&code).ok())
            .collect();
        let bus: HashSet<BusParam> = codes()
            .filter_map(|code| lambda_model::cbor::decode(&code).ok())
            .collect();
        let seen_channel: HashSet<_> = targets
            .iter()
            .filter_map(|(target, _)| match target {
                ParamRef::Channel(_, param) => Some(*param),
                _ => None,
            })
            .collect();
        let seen_bus: HashSet<_> = targets
            .iter()
            .filter_map(|(target, _)| match target {
                ParamRef::Bus(_, param) => Some(*param),
                _ => None,
            })
            .collect();
        assert_eq!(seen_channel, channel);
        assert_eq!(seen_bus, bus);
        // The contract of docs/osc.md.
        assert_eq!(
            group_and_cue,
            [
                "/lambda/dca/1/fader",
                "/lambda/dca/1/mute",
                "/lambda/mutegroup/1/on",
                "/lambda/cue/level",
                "/lambda/cue/dim",
                "/lambda/cue/dim/level",
                "/lambda/cue/mono",
                "/lambda/cue/pfltrim",
                "/lambda/generator/on",
                "/lambda/generator/kind",
                "/lambda/generator/freq",
                "/lambda/generator/level",
                "/lambda/talkback/on",
                "/lambda/talkback/level",
            ]
        );
    }

    /// A group address names a group that the show has, by its position or
    /// its ID, with a key of that kind of group. Feedback follows the
    /// position: a moved DCA sends from its new number.
    #[test]
    fn group_addresses_follow_the_order_and_refuse_what_is_missing() {
        let mut show = with_groups();
        let first = show.dcas[0].id;
        let gone = DcaId::generate();
        for (addr, arg) in [
            ("/lambda/dca/0/fader", OscType::Float(0.0)),
            ("/lambda/dca/2/fader", OscType::Float(0.0)),
            ("/lambda/mutegroup/2/on", OscType::Int(1)),
            (&format!("/lambda/id/{gone}/mute"), OscType::Int(1)),
            ("/lambda/dca/1/on", OscType::Int(1)),
            ("/lambda/mutegroup/1/fader", OscType::Float(0.0)),
            ("/lambda/mutegroup/1/mute", OscType::Int(1)),
            ("/lambda/dca/1/pan", OscType::Float(0.0)),
            ("/lambda/dca/1/fader", OscType::Float(10.5)),
            ("/lambda/dca/1/mute", OscType::Float(1.0)),
            ("/lambda/cue/dim", OscType::Int(2)),
            ("/lambda/cue/dim/level", OscType::Float(1.0)),
            ("/lambda/cue/pfltrim", OscType::Float(-25.0)),
            ("/lambda/cue/mono/extra", OscType::Int(1)),
        ] {
            assert!(
                request(&show, &message(addr, arg)).is_none(),
                "accepted {addr}"
            );
        }
        let target = ParamRef::DcaFader(first);
        assert_eq!(feedback(&show, target).unwrap().addr, "/lambda/dca/1/fader");
        show.dcas.insert(0, Dca::new(DcaId::generate(), "Vocals"));
        assert_eq!(feedback(&show, target).unwrap().addr, "/lambda/dca/2/fader");
        let Some(Request::Set(sets)) =
            request(&show, &message("/lambda/dca/2/fader", OscType::Float(-5.0)))
        else {
            panic!("the moved DCA did not resolve")
        };
        assert_eq!(sets[0].target, target);
        show.dcas.remove(1);
        assert!(feedback(&show, target).is_none());
    }

    /// A parameter that the strip does not have is refused, and sends no
    /// feedback. So is a value that the parameter does not take.
    #[test]
    fn a_parameter_that_the_strip_lacks_is_refused() {
        let show = every_width();
        let mono = show.channels[0].id;
        let mono_bus = show.buses[1].id;
        for (addr, arg) in [
            ("/lambda/channel/1/polarity/right", OscType::Int(1)),
            ("/lambda/channel/1/stereo/mode", OscType::Int(1)),
            (
                &format!("/lambda/id/{mono}/stereo/width"),
                OscType::Float(50.0),
            ),
            ("/lambda/bus/2/polarity/right", OscType::Int(1)),
            (&format!("/lambda/id/{mono_bus}/followpan"), OscType::Int(1)),
            ("/lambda/bus/1/align", OscType::Float(1.0)),
            ("/lambda/channel/2/delay", OscType::Float(1.0)),
            ("/lambda/channel/2/stereo/mode", OscType::Int(6)),
            ("/lambda/channel/2/stereo/mode", OscType::Float(1.0)),
            ("/lambda/channel/2/source", OscType::Int(2)),
            ("/lambda/channel/2/polarity/left", OscType::Int(1)),
            ("/lambda/bus/1/delay", OscType::Float(681.0)),
        ] {
            assert!(
                request(&show, &message(addr, arg)).is_none(),
                "accepted {addr}"
            );
        }
        for target in [
            ParamRef::Channel(mono, ChannelParam::InvertRight),
            ParamRef::Channel(mono, ChannelParam::StereoMode),
            ParamRef::Bus(mono_bus, BusParam::FollowPan),
        ] {
            assert!(feedback(&show, target).is_none(), "{target:?}");
        }
    }

    /// Each trigger (the scene steps and clear solo) acts with no argument
    /// or a non-zero int32 or float32, as a show-control button sends it;
    /// 0 is a release.
    #[test]
    fn triggers_send_their_requests() {
        let show = show();
        for (addr, expected) in [
            ("/lambda/scene/go", Request::Scene(SceneRequest::Go(None))),
            ("/lambda/scene/next", Request::Scene(SceneRequest::Next)),
            (
                "/lambda/scene/previous",
                Request::Scene(SceneRequest::Previous),
            ),
            ("/lambda/scene/undo", Request::Scene(SceneRequest::Undo)),
            ("/lambda/solo/clear", Request::ClearSolo),
        ] {
            for args in [
                vec![],
                vec![OscType::Int(1)],
                vec![OscType::Int(-1)],
                vec![OscType::Float(1.0)],
            ] {
                let trigger = OscMessage {
                    addr: addr.to_owned(),
                    args,
                };
                assert_eq!(
                    request(&show, &trigger),
                    Some(expected.clone()),
                    "{trigger:?}"
                );
            }
            for args in [
                vec![OscType::Int(0)],
                vec![OscType::Float(0.0)],
                vec![OscType::String("go".into())],
                vec![OscType::Int(1), OscType::Int(1)],
            ] {
                let release = OscMessage {
                    addr: addr.to_owned(),
                    args,
                };
                assert!(request(&show, &release).is_none(), "{release:?}");
            }
        }
        for addr in [
            "/lambda/scene/go/now",
            "/lambda/solo",
            "/lambda/solo/clear/all",
        ] {
            assert!(request(&show, &message(addr, OscType::Int(1))).is_none());
        }
    }

    /// A subscriber gets the next and the last scene numbers on subscribe,
    /// then each change; -1 is none, so scene 0 is a number like any other.
    #[test]
    fn scene_pointers_go_on_subscribe_and_on_change() {
        let mut show = show();
        for number in [0, 7] {
            show.scenes.push(Scene::new(
                SceneId::generate(),
                number,
                String::new(),
                Ramp::ZERO,
                RecallScope::everything(),
                Default::default(),
            ));
        }
        show.pointers.next = Some(show.scenes[1].id);
        let pointer =
            |which: &str, n| message(format!("/lambda/scene/pointer/{which}"), OscType::Int(n));
        let start = Instant::now();
        let mut subscribers = Subscribers::default();
        assert!(subscribers.subscribe(address(9001), start, &every_value(&show)));
        let mut first = Vec::new();
        for ms in 0..1000 {
            first.extend(subscribers.due(start + Duration::from_millis(ms)));
        }
        for expected in [pointer("next", 7), pointer("last", -1)] {
            assert!(
                first.contains(&(address(9001), expected.clone())),
                "{expected:?}"
            );
        }
        // A recall moves the pointers: only they change.
        show.pointers.last = Some(show.scenes[0].id);
        show.pointers.next = None;
        for message in every_value(&show) {
            subscribers.offer(&message);
        }
        let later = start + Duration::from_secs(2);
        assert_eq!(
            subscribers.due(later),
            vec![
                (address(9001), pointer("next", -1)),
                (address(9001), pointer("last", 0))
            ]
        );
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
