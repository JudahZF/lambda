//! The MIDI and OSC messages of a recalled scene (`Scene::sends`). The
//! engine in control queues them after the commit of a recall, each with
//! its OSC target's address and port at the commit (`QueuedSend`,
//! `EngineControl::take_scene_sends`); the control thread sends each once,
//! a MIDI message on the named MIDI output of the host settings, an OSC
//! message on one UDP socket to that address. Nothing is looked up in the
//! show at the send. An Undo and an engine that follows queue none, and the
//! host sends only while this engine is in control. A port or a target that
//! cannot take the message gives words for the recall fault, not a refusal
//! of the recall. "Send now" of the scene editor sends one the same way.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

use lambda_engine::control::QueuedSend;
use lambda_model::{OscArg, SceneSend};
use rosc::{OscMessage, OscPacket, OscType};

use crate::midi::MidiPorts;

/// The sender of scene messages: the OSC sockets, opened at the first
/// send, one for IPv4 and one for IPv6 targets.
#[derive(Default)]
pub struct SceneSender {
    v4: Option<UdpSocket>,
    v6: Option<UdpSocket>,
}

impl SceneSender {
    /// Sends `queued`. Why it did not go, in words, if it did not.
    ///
    /// # Errors
    ///
    /// The MIDI output is not in the settings or not open, the OSC target
    /// was not in the show at the commit, or the socket failed.
    pub fn send(&mut self, queued: &QueuedSend, midi: Option<&MidiPorts>) -> Result<(), String> {
        match &queued.send {
            SceneSend::Midi {
                port,
                channel,
                message,
            } => {
                let midi = midi.ok_or_else(|| format!("MIDI to {port}: no MIDI output is open"))?;
                (midi.send(port, message.bytes(*channel)))
                    .map_err(|why| format!("MIDI to {port}: {why}"))
            }
            SceneSend::Osc {
                target,
                address,
                args,
            } => {
                let to: SocketAddr =
                    (queued.to).ok_or_else(|| format!("OSC to {target}: the target is gone"))?;
                let packet = OscPacket::Message(OscMessage {
                    addr: address.clone(),
                    args: args
                        .iter()
                        .map(|arg| match arg {
                            OscArg::Int(value) => OscType::Int(*value),
                            OscArg::Float(value) => OscType::Float(*value),
                            OscArg::Text(text) => OscType::String(text.clone()),
                        })
                        .collect(),
                });
                let bytes = rosc::encoder::encode(&packet)
                    .map_err(|error| format!("OSC to {target}: {error}"))?;
                let socket = self
                    .socket(to)
                    .map_err(|error| format!("OSC to {target}: {error}"))?;
                (socket.send_to(&bytes, to))
                    .map(drop)
                    .map_err(|error| format!("OSC to {target}: {error}"))
            }
        }
    }

    /// The socket for `to`, opened at the first use. It does not block.
    fn socket(&mut self, to: SocketAddr) -> std::io::Result<&UdpSocket> {
        let (slot, any): (&mut Option<UdpSocket>, SocketAddr) = if to.is_ipv4() {
            (&mut self.v4, (Ipv4Addr::UNSPECIFIED, 0).into())
        } else {
            (&mut self.v6, (Ipv6Addr::UNSPECIFIED, 0).into())
        };
        if slot.is_none() {
            let socket = UdpSocket::bind(any)?;
            socket.set_nonblocking(true)?;
            *slot = Some(socket);
        }
        slot.as_ref()
            .ok_or_else(|| std::io::Error::other("the socket did not open"))
    }

    /// Sends every message of `sends`, in order. Each message that did not
    /// go, in words.
    pub fn send_all(&mut self, sends: &[QueuedSend], midi: Option<&MidiPorts>) -> Vec<String> {
        (sends.iter())
            .filter_map(|send| self.send(send, midi).err())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, UdpSocket};
    use std::num::NonZeroU16;
    use std::time::Duration;

    use lambda_model::{
        ClockSource, MidiChannel, MidiSend, OscArg, OscTarget, SampleRate, SceneSend, Show, ShowId,
        U7,
    };
    use rosc::{OscPacket, OscType};

    use super::SceneSender;

    /// Finding S3: an OSC message of a scene reaches its target once, as
    /// typed; a MIDI message to an output that is not open does not go, and
    /// says why, so the recall fault can name it.
    #[test]
    fn a_scene_message_reaches_its_target_or_says_why_not() {
        let target = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        target
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut show = Show::new(
            ShowId::generate(),
            "Sends",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        show.osc_targets.push(OscTarget {
            name: "Video".into(),
            address: Ipv4Addr::LOCALHOST.into(),
            port: NonZeroU16::new(target.local_addr().unwrap().port()).unwrap(),
        });
        let sends = [
            SceneSend::Osc {
                target: "Video".into(),
                address: "/cue/12/go".into(),
                args: vec![OscArg::Int(1), OscArg::Text("now".into())],
            },
            SceneSend::Midi {
                port: "Lights".into(),
                channel: MidiChannel::new(0).unwrap(),
                message: MidiSend::ProgramChange(U7::new(12).unwrap()),
            },
        ];
        let sends = sends.map(|send| lambda_engine::control::QueuedSend::new(send, &show));
        let unsent = SceneSender::default().send_all(&sends, None);
        assert_eq!(unsent, ["MIDI to Lights: no MIDI output is open"]);
        let mut bytes = [0; 256];
        let (len, _) = target.recv_from(&mut bytes).unwrap();
        let Ok((_, OscPacket::Message(message))) = rosc::decoder::decode_udp(&bytes[..len]) else {
            panic!("not one OSC message");
        };
        assert_eq!(message.addr, "/cue/12/go");
        assert_eq!(
            message.args,
            [OscType::Int(1), OscType::String("now".into())]
        );
        target.set_nonblocking(true).unwrap();
        assert!(target.recv_from(&mut bytes).is_err(), "once");
    }
}
