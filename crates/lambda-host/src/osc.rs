//! OSC control over UDP. See `docs/osc.md` for addresses, types and limits.
//! One attached engine client follows the running show, including reordered strips.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use lambda_model::{
    BusParam, ChannelParam, FxId, OscSettings, ParamRef, ParamSet, ParamValue, Show, StripRef,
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

/// Resolves one exact address and validates its single argument against the show.
/// Unknown addresses, missing objects and invalid values return `None`.
pub fn request(show: &Show, message: &OscMessage) -> Option<Request> {
    let parts: Vec<_> = message.addr.strip_prefix("/lambda/")?.split('/').collect();
    let [arg] = message.args.as_slice() else {
        return None;
    };
    let target = match parts.as_slice() {
        ["scene", "recall"] => {
            let OscType::Int(number) = arg else {
                return None;
            };
            let number = u16::try_from(*number).ok()?;
            let scene = show.scenes.iter().find(|scene| scene.number == number)?;
            return Some(Request::Scene(SceneRequest::Recall(scene.id)));
        }
        ["channel", number, param] => {
            let index = number.parse::<usize>().ok()?.checked_sub(1)?;
            strip_param(StripRef::Channel(show.channels.get(index)?.id), param)?
        }
        ["bus", number, param] => {
            let index = number.parse::<usize>().ok()?.checked_sub(1)?;
            strip_param(StripRef::Bus(show.buses.get(index)?.id), param)?
        }
        ["id", id, param] => {
            let id = Uuid::parse_str(id).ok()?;
            let strip =
                if let Some(channel) = show.channels.iter().find(|channel| channel.id.0 == id) {
                    StripRef::Channel(channel.id)
                } else {
                    StripRef::Bus(show.buses.iter().find(|bus| bus.id.0 == id)?.id)
                };
            strip_param(strip, param)?
        }
        ["fx", id, key] => {
            let fx = show.fx(FxId(Uuid::parse_str(id).ok()?)).ok()?;
            let desc = fx.kind.params().iter().find(|desc| desc.key == *key)?;
            ParamRef::Fx(fx.id, desc.id)
        }
        _ => return None,
    };
    let value = match (target, arg) {
        (
            ParamRef::Channel(_, ChannelParam::Mute) | ParamRef::Bus(_, BusParam::Mute),
            OscType::Int(n),
        ) if *n == 0 || *n == 1 => ParamValue::Switch(*n == 1),
        (
            ParamRef::Channel(_, ChannelParam::Pan) | ParamRef::Bus(_, BusParam::Pan),
            OscType::Float(n),
        ) if (-1.0..=1.0).contains(n) => ParamValue::Number(*n * 100.0),
        (
            ParamRef::Channel(_, ChannelParam::Fader)
            | ParamRef::Bus(_, BusParam::Fader)
            | ParamRef::Fx(..),
            OscType::Float(n),
        ) => ParamValue::Number(*n),
        _ => return None,
    };
    let set = ParamSet {
        target,
        value,
        ramp: None,
    };
    show.check_set(&set).ok()?;
    Some(Request::Set(vec![set]))
}

fn strip_param(strip: StripRef, key: &str) -> Option<ParamRef> {
    match (strip, key) {
        (StripRef::Channel(id), "fader") => Some(ParamRef::Channel(id, ChannelParam::Fader)),
        (StripRef::Channel(id), "mute") => Some(ParamRef::Channel(id, ChannelParam::Mute)),
        (StripRef::Channel(id), "pan") => Some(ParamRef::Channel(id, ChannelParam::Pan)),
        (StripRef::Bus(id), "fader") => Some(ParamRef::Bus(id, BusParam::Fader)),
        (StripRef::Bus(id), "mute") => Some(ParamRef::Bus(id, BusParam::Mute)),
        (StripRef::Bus(id), "pan") => Some(ParamRef::Bus(id, BusParam::Pan)),
        _ => None,
    }
}

// Accept only a single int/float message before calling rosc. This also stops
// recursive bundles and OSC arrays from entering its unbounded recursive decoder.
fn decode(bytes: &[u8]) -> Option<OscMessage> {
    if bytes.len() > MAX_PACKET_BYTES || bytes.first() != Some(&b'/') {
        return None;
    }
    let address_end = bytes.iter().position(|byte| *byte == 0)?;
    let tags_start = (address_end + 4) & !3;
    if bytes
        .get(address_end..tags_start)?
        .iter()
        .any(|byte| *byte != 0)
        || bytes.len() != tags_start + 8
        || !matches!(
            bytes.get(tags_start..tags_start + 4)?,
            b",f\0\0" | b",i\0\0"
        )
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
    /// Malformed, unsupported, unknown or out-of-range datagrams.
    pub ignored: u64,
    /// Requests rejected by the engine after local validation.
    pub rejected: u64,
}

#[derive(Default)]
struct Counters {
    received: AtomicU64,
    sent: AtomicU64,
    ignored: AtomicU64,
    rejected: Arc<AtomicU64>,
}

/// Owns a UDP listener and a non-real-time input worker. Drop stops and joins it.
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
    while !stop.load(Ordering::Relaxed) {
        link.poll()?;
        let Some(show) = link.ready() else {
            thread::sleep(POLL);
            continue;
        };
        let size = match socket.recv_from(&mut buffer) {
            Ok((size, _)) => size,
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
        if let Some(request) = decode(&buffer[..size]).and_then(|message| request(show, &message)) {
            link.send(request)?;
            counters.sent.fetch_add(1, Ordering::Relaxed);
        } else {
            counters.ignored.fetch_add(1, Ordering::Relaxed);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use lambda_dsp::{FxKind, SampleRate, Width};
    use lambda_model::{
        Bus, BusId, BusPreset, BusProfile, Channel, ChannelId, ClockSource, FxInstance,
        InsertCount, ShowId,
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
}
