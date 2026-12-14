//! What each of the show's streams needs: the pure part of the stream set.
//! The control thread runs [`plan`] at each check and then builds, keeps
//! or retires the block thread's streams to match.

use std::collections::HashSet;
use std::net::Ipv4Addr;
use std::num::NonZeroU16;

use lambda_model::{
    AES67_CHANNELS, Aes67, Aes67Send, AlignmentGroupId, MulticastGroup, OutputSource, PacketTime,
    PtpDomain, SampleRate, Show, StreamId, channel_count, format_channels,
};
use lambda_protocol::EngineId;
use quanta_aes67::sdp::StreamDescription;

/// A session that SAP announces, as the SAP thread found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Announced {
    /// The SAP originating source.
    pub origin: Ipv4Addr,
    /// The session name, also when the description cannot be read.
    pub session: String,
    /// The description, or why Lambda cannot read it.
    pub description: Result<StreamDescription, String>,
}

/// A receive that can run: its stream and where it goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReceiveSpec {
    pub description: StreamDescription,
    /// The first AES67 input.
    pub input: u16,
    /// The receiver's latency in frames: the receive delay D.
    pub latency: u64,
    pub rate: SampleRate,
}

/// A send that can run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SendSpec {
    pub session: String,
    pub channels: NonZeroU16,
    /// The first AES67 output.
    pub output: u16,
    pub packet_time: PacketTime,
    pub group: Ipv4Addr,
    pub rate: SampleRate,
}

/// What one of the show's streams needs now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Want {
    Receive(ReceiveSpec),
    Send(SendSpec),
    /// A receive whose session SAP does not announce.
    Waiting,
    /// A stream that cannot run, and why.
    Failed(String),
}

/// The facts that [`plan`] reads besides the show.
pub(super) struct Network<'a> {
    pub rate: SampleRate,
    pub domain: PtpDomain,
    pub engine: EngineId,
    /// The sessions that other hosts announce.
    pub found: &'a [Announced],
}

/// The want of each receive, then of each send, in show order.
///
/// A receive runs when SAP announces its session with a description that
/// Lambda can read, at the show rate, with a PTP reference on the show's
/// domain, and with every channel within the AES67 inputs and before the
/// first input of any other receive. A reference to another grandmaster
/// on the same domain does not stop it: after a grandmaster change, some
/// senders announce the new one late. A send runs when its outputs are in
/// one alignment group: its packets carry the latency of that group.
pub(super) fn plan(show: &Show, network: &Network<'_>) -> Vec<(StreamId, Want)> {
    let aes67 = &show.aes67;
    let latency = u64::from(aes67.delay.frames(network.rate));
    let receives = aes67.receives.iter().map(|receive| {
        let found = network
            .found
            .iter()
            .filter(|announced| announced.session == receive.session)
            .max_by_key(|announced| announced.description.is_ok());
        let want = match found.map(|announced| &announced.description) {
            None => Want::Waiting,
            Some(Err(reason)) => Want::Failed(reason.clone()),
            Some(Ok(description)) => {
                match check_receive(description, receive.input.0, receive.id, aes67, network) {
                    Some(reason) => Want::Failed(reason),
                    None => Want::Receive(ReceiveSpec {
                        description: description.clone(),
                        input: receive.input.0,
                        latency,
                        rate: network.rate,
                    }),
                }
            }
        };
        (receive.id, want)
    });
    let mut taken: HashSet<Ipv4Addr> = network
        .found
        .iter()
        .filter_map(|announced| announced.description.as_ref().ok())
        .map(|description| *description.destination.ip())
        .chain(
            aes67
                .sends
                .iter()
                .filter_map(|send| send.group.map(MulticastGroup::get)),
        )
        .collect();
    let sends: Vec<_> = aes67
        .sends
        .iter()
        .map(|send| {
            let group = send.group.map_or_else(
                || {
                    let group = pick_group(network.engine, send.id, &taken);
                    taken.insert(group);
                    group
                },
                MulticastGroup::get,
            );
            if let Some(reason) = check_send(send, show) {
                return (send.id, Want::Failed(reason));
            }
            let spec = SendSpec {
                session: send.session.clone(),
                channels: NonZeroU16::from(send.channels),
                output: send.output.0,
                packet_time: send.packet_time,
                group,
                rate: network.rate,
            };
            (send.id, Want::Send(spec))
        })
        .collect();
    receives.chain(sends).collect()
}

/// Why a found stream cannot feed the receive `id` at `input`, or `None`.
fn check_receive(
    description: &StreamDescription,
    input: u16,
    id: StreamId,
    aes67: &Aes67,
    network: &Network<'_>,
) -> Option<String> {
    if description.rate != network.rate.hz() {
        return Some(format!(
            "the stream runs at {} Hz and the show at {} Hz",
            description.rate,
            network.rate.hz()
        ));
    }
    let Some(reference) = description.reference else {
        return Some("the stream names no PTP reference clock".into());
    };
    if reference.domain != network.domain.get() {
        return Some(format!(
            "the stream follows PTP domain {} and the show domain {}",
            reference.domain,
            network.domain.get()
        ));
    }
    let end = u32::from(input) + u32::from(description.channels.get());
    if end > u32::from(AES67_CHANNELS) {
        return Some(format!(
            "the stream has {} channels: from input {} they pass the last AES67 input, {}",
            description.channels,
            input + 1,
            AES67_CHANNELS
        ));
    }
    aes67
        .receives
        .iter()
        .find(|other| other.id != id && (u32::from(input)..end).contains(&u32::from(other.input.0)))
        .map(|other| {
            format!(
                "the stream has {} channels: from input {} they cover input {}, the first input of the receive of {:?}",
                description.channels,
                input + 1,
                other.input.0 + 1,
                other.session
            )
        })
}

/// Why `send` cannot run, or `None`: the patched outputs that it carries
/// are in two alignment groups (the tie lines count as one), which play at
/// different latencies, so no one packet time stamp fits them.
fn check_send(send: &Aes67Send, show: &Show) -> Option<String> {
    let first = u32::from(send.output.0);
    let end = first + u32::from(send.channels.get());
    let width = |source: OutputSource| match source {
        OutputSource::Bus(id) => show.bus(id).map_or(1, |bus| format_channels(bus.format)),
        OutputSource::Cue(_) => 2,
        OutputSource::Tie(_) => 1,
        OutputSource::Direct { channel, .. } => {
            (show.channel(channel)).map_or(1, |channel| channel_count(channel.width))
        }
    };
    let mut groups = (show.patch.outputs.iter())
        .filter(|output| {
            let start = u32::from(output.output.0);
            start < end && first < start + u32::from(width(output.source))
        })
        // A tie line plays at the minimum latency, outside every group.
        .map(|output| (!matches!(output.source, OutputSource::Tie(_))).then_some(output.group));
    let one = groups.next()?;
    let other = groups.find(|group| *group != one)?;
    let name = |group: Option<Option<AlignmentGroupId>>| match group {
        None => "the tie lines".to_owned(),
        Some(None) => "the default group".to_owned(),
        Some(Some(id)) => show.patch.group(id).map_or_else(
            |_| format!("group {id}"),
            |group| format!("{:?}", group.name),
        ),
    };
    Some(format!(
        "its outputs are in two alignment groups, {} and {}, which play at different latencies",
        name(one),
        name(other)
    ))
}

/// A group in 239.69.0.0/16 for the send `stream`: the same for the same
/// engine and stream, and not in `taken`.
pub(super) fn pick_group(
    engine: EngineId,
    stream: StreamId,
    taken: &HashSet<Ipv4Addr>,
) -> Ipv4Addr {
    // FNV-1a: stable across Rust versions, unlike the std hasher.
    let hash = engine
        .0
        .as_bytes()
        .iter()
        .chain(stream.0.as_bytes())
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    let start = hash.to_le_bytes();
    let start = u16::from_le_bytes([start[0], start[1]]);
    (0..=u16::MAX)
        .map(|step| {
            let [high, low] = start.wrapping_add(step).to_be_bytes();
            Ipv4Addr::new(239, 69, high, low)
        })
        .find(|group| !taken.contains(group))
        .unwrap_or(Ipv4Addr::new(239, 69, 0, 0))
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddrV4;
    use std::num::NonZeroU8;

    use lambda_model::{Aes67Receive, Aes67Send, IoChannel, ReceiveDelay};
    use quanta_aes67::pcm::Encoding;
    use quanta_aes67::sdp::{Origin, PtpReference};
    use quanta_aes67::time::PacketTime as Ptime;

    use super::*;

    fn id(n: u8) -> StreamId {
        StreamId(uuid::Uuid::from_bytes([n; 16]))
    }

    fn found(session: &str, channels: u16, group: [u8; 4]) -> Announced {
        Announced {
            origin: Ipv4Addr::new(10, 0, 0, 9),
            session: session.into(),
            description: Ok(StreamDescription {
                origin: Origin {
                    username: "-".into(),
                    session_id: 1,
                    version: 1,
                    address: Ipv4Addr::new(10, 0, 0, 9),
                },
                name: session.into(),
                destination: SocketAddrV4::new(group.into(), 5004),
                ttl: 32,
                payload_type: 97,
                encoding: Encoding::L24,
                rate: 48_000,
                channels: NonZeroU16::new(channels).unwrap(),
                packet_time: Ptime::Ms1,
                reference: Some(PtpReference {
                    grandmaster: None,
                    domain: 0,
                }),
                media_clock_offset: 0,
            }),
        }
    }

    fn receive(n: u8, session: &str, input: u16) -> Aes67Receive {
        Aes67Receive {
            id: id(n),
            session: session.into(),
            input: IoChannel(input),
        }
    }

    fn network(found: &[Announced]) -> Network<'_> {
        Network {
            rate: SampleRate::Hz48000,
            domain: PtpDomain::default(),
            engine: EngineId(uuid::Uuid::from_bytes([7; 16])),
            found,
        }
    }

    /// A show with `aes67` and nothing else.
    fn show(aes67: Aes67) -> Show {
        let mut show = Show::new(
            lambda_model::ShowId::generate(),
            "Streams",
            SampleRate::Hz48000,
            lambda_model::ClockSource::Aes67 {
                domain: PtpDomain::default(),
            },
        );
        show.aes67 = aes67;
        show
    }

    fn failed(want: &Want) -> &str {
        match want {
            Want::Failed(reason) => reason,
            other => panic!("not failed: {other:?}"),
        }
    }

    /// The host checks what the model cannot: a found stream's channels
    /// must stay within the AES67 inputs and must not cover the first
    /// input of another receive. The rate and the PTP domain must be the
    /// show's; another grandmaster is allowed. A receive's latency is D.
    #[test]
    fn receives_run_only_when_the_found_stream_fits() {
        let mut found = vec![
            found("Stage", 8, [239, 69, 1, 1]),
            found("Wide", 4, [239, 69, 1, 2]),
            found("Fits", 2, [239, 69, 1, 3]),
            found("Fast", 2, [239, 69, 1, 4]),
            found("Other domain", 2, [239, 69, 1, 5]),
        ];
        if let Ok(description) = &mut found[3].description {
            description.rate = 96_000;
        }
        if let Ok(description) = &mut found[4].description {
            description.reference = Some(PtpReference {
                grandmaster: Some(quanta_aes67::sdp::ClockIdentity([1; 8])),
                domain: 5,
            });
        }
        found.push(Announced {
            origin: Ipv4Addr::new(10, 0, 0, 8),
            session: "Broken".into(),
            description: Err("encoding \"PCMU\" is not supported".into()),
        });
        let aes67 = Aes67 {
            receives: vec![
                receive(1, "Stage", 0),
                receive(2, "Wide", 126),
                receive(3, "Fits", 4),
                receive(4, "Missing", 20),
                receive(5, "Fast", 30),
                receive(6, "Other domain", 40),
                receive(7, "Broken", 50),
            ],
            sends: Vec::new(),
            delay: ReceiveDelay::DEFAULT,
        };
        let wants = plan(&show(aes67), &network(&found));
        assert!(failed(&wants[0].1).contains("cover input 5"), "{wants:?}");
        assert!(failed(&wants[1].1).contains("pass the last AES67 input"));
        assert_eq!(
            wants[2].1,
            Want::Receive(ReceiveSpec {
                description: found[2].description.clone().unwrap(),
                input: 4,
                latency: 96,
                rate: SampleRate::Hz48000,
            })
        );
        assert_eq!(wants[3].1, Want::Waiting);
        assert!(failed(&wants[4].1).contains("96000 Hz"));
        assert!(failed(&wants[5].1).contains("domain 5"));
        assert!(failed(&wants[6].1).contains("PCMU"));
    }

    /// A send without a group gets one in 239.69.0.0/16 that depends only
    /// on the engine and the stream, and that no found stream and no
    /// other send uses.
    #[test]
    fn sends_get_stable_free_groups() {
        let send = |n: u8, group: Option<Ipv4Addr>| Aes67Send {
            id: id(n),
            session: format!("Send {n}"),
            channels: NonZeroU8::new(2).unwrap(),
            output: IoChannel(u16::from(n) * 2),
            packet_time: PacketTime::Ms1,
            group: group.and_then(lambda_model::MulticastGroup::new),
        };
        let mut aes67 = Aes67 {
            sends: vec![send(1, None), send(2, None)],
            ..Aes67::default()
        };
        let groups = |aes67: &Aes67, found: &[Announced]| -> Vec<Ipv4Addr> {
            plan(&show(aes67.clone()), &network(found))
                .into_iter()
                .map(|(_, want)| match want {
                    Want::Send(spec) => spec.group,
                    other => panic!("not a send: {other:?}"),
                })
                .collect()
        };
        let first = groups(&aes67, &[]);
        assert_eq!(first, groups(&aes67, &[]));
        assert_ne!(first[0], first[1]);
        assert!(first.iter().all(|group| group.octets()[..2] == [239, 69]));
        let [_, _, high, low] = first[0].octets();
        let taken = [found("Taken", 2, [239, 69, high, low])];
        let moved = groups(&aes67, &taken);
        assert_ne!(moved[0], first[0]);
        assert_eq!(moved[1], first[1]);
        aes67.sends[1].group = lambda_model::MulticastGroup::new(moved[0]);
        let explicit = groups(&aes67, &taken);
        assert_eq!(explicit[1], moved[0]);
        assert!(!explicit.contains(&first[0]) && explicit[0] != moved[0]);
    }

    /// A send carries the latency of one alignment group: a send whose
    /// outputs are in two groups does not run, and says why.
    #[test]
    fn a_send_over_two_alignment_groups_does_not_run() {
        let send = Aes67Send {
            id: id(1),
            session: "Mix".into(),
            channels: NonZeroU8::new(4).unwrap(),
            output: IoChannel(0),
            packet_time: PacketTime::Ms1,
            group: None,
        };
        let mut show = show(Aes67 {
            sends: vec![send],
            ..Aes67::default()
        });
        let main = lambda_model::BusId::generate();
        show.buses.push(lambda_model::Bus::new(
            main,
            lambda_model::BusPreset::Main,
            lambda_model::Width::Stereo,
            lambda_model::BusProfile::In32,
        ));
        show.patch.outputs = vec![
            lambda_model::OutputPatch::new(OutputSource::Bus(main), IoChannel(0)),
            lambda_model::OutputPatch::new(OutputSource::Cue(lambda_model::CueId::A), IoChannel(2)),
        ];
        let runs = |show: &Show| matches!(plan(show, &network(&[]))[0].1, Want::Send(_));
        assert!(runs(&show));
        let wedges = AlignmentGroupId::generate();
        show.patch.groups.push(lambda_model::AlignmentGroup {
            id: wedges,
            name: "Wedges".into(),
            fixed_us: None,
        });
        show.patch.outputs[1].group = Some(wedges);
        let wants = plan(&show, &network(&[]));
        assert_eq!(
            failed(&wants[0].1),
            "its outputs are in two alignment groups, the default group and \"Wedges\", which play at different latencies"
        );
        show.patch.outputs[0].group = Some(wedges);
        assert!(runs(&show));
    }
}
