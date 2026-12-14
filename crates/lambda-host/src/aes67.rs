//! AES67 I/O (Linux): the engine on an AES67 network.
//!
//! [`Aes67Io`] runs while the show clock is AES67. It owns:
//!
//! - the PTP port ([`ptp`]): the Tunnel PTP driver with the open profile.
//!   It follows the best master of the show's domain, or is the master
//!   (priority1 250 and clockClass 248 by default, so any real grandmaster
//!   wins). Its clock mapping is the media timeline.
//! - the SAP thread ([`sap`]): it lists the sessions that other hosts
//!   announce and announces the sent streams every 30 s, and deletes them
//!   when they stop.
//! - the block thread ([`block`]): the clock of the engine. It runs one
//!   1 ms block per wake on the media clock, reads the received streams
//!   into the engine's [`CHANNELS`] AES67 inputs and packetises its
//!   AES67 outputs.
//!
//! At each host check, [`Aes67Io::update`] compares the show's streams
//! with the network ([`streams::plan`]), builds new streams on the control
//! thread and hands them to the block thread, one at a time, so a change
//! to one stream does not stop the others.

mod block;
pub(crate) mod clock;
mod ptp;
mod sap;
mod streams;

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{SystemTime, UNIX_EPOCH};

use lambda_engine::runtime::IoSide;
use lambda_model::{AES67_CHANNELS, Aes67, PacketTime, PtpDomain, SampleRate, Show, StreamId};
use lambda_protocol::{
    Aes67Report, Aes67Telemetry, ClockIdentity, EngineId, FoundStream, PtpState, RefClock,
    StreamCounters, StreamEncoding, StreamReport, StreamState,
};
use quanta_aes67::packetiser::Packetiser;
use quanta_aes67::pcm::Encoding;
use quanta_aes67::receiver::Receiver;
use quanta_aes67::sdp::{Origin, PtpReference, StreamDescription};
use socket2::{Domain, Protocol, Socket, Type};
use tunnel_types::Interface;

use block::{BlockLink, Command, MAX_BLOCK, RxCounters, RxStream, TxStream};
use ptp::PtpPort;
use sap::Sap;
use streams::{Network, ReceiveSpec, SendSpec, Want};

/// The engine's AES67 inputs, and also its AES67 outputs.
pub const CHANNELS: u16 = AES67_CHANNELS;

/// The UDP port of every sent stream.
pub const SEND_PORT: u16 = 5004;

/// The RTP payload type of every sent stream: dynamic.
pub const PAYLOAD_TYPE: u8 = 98;

/// The multicast TTL of sent streams and announcements.
pub const TTL: u8 = 32;

/// DSCP AF41 (AES67 media class, as RFC 8551 maps it), in the IP TOS byte.
const MEDIA_TOS: u32 = 34 << 2;

/// How to start the AES67 I/O.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aes67Config {
    /// The engine ID: the source of the PTP clock identity and of the
    /// groups that the host picks.
    pub engine: EngineId,
    /// The AES67 network interface.
    pub interface: Interface,
    /// Master-capable with this priority1, or `None`: follow only.
    pub master: Option<u8>,
}

/// The AES67 I/O did not start.
#[derive(Debug, thiserror::Error)]
pub enum Aes67Error {
    /// The PTP port did not start.
    #[error(
        "the AES67 PTP port did not start on {address}: {reason} (UDP 319 and 320 need root or CAP_NET_BIND_SERVICE)"
    )]
    Ptp {
        /// The interface address.
        address: Ipv4Addr,
        /// Why.
        reason: String,
    },
    /// The SAP socket or a thread did not start.
    #[error("the AES67 SAP socket or a thread did not start: {0}")]
    Io(#[from] io::Error),
}

/// A stream that the block thread runs.
enum Running {
    Receive {
        spec: ReceiveSpec,
        counters: Arc<RxCounters>,
    },
    Send {
        spec: SendSpec,
        /// The announced SDP text, with the grandmaster that it names.
        sdp: Option<(Option<ClockIdentity>, String)>,
    },
}

/// The AES67 I/O of the host. Control thread.
pub struct Aes67Io {
    config: Aes67Config,
    // Field order is drop order: the block thread stops first, then SAP
    // sends its deletes, then PTP stops.
    block: BlockLink,
    sap: Sap,
    ptp: PtpPort,
    running: HashMap<StreamId, Running>,
}

impl std::fmt::Debug for Aes67Io {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Aes67Io")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Aes67Io {
    /// Starts the PTP port on `domain`, the SAP thread and the block
    /// thread. No engine is attached yet: the block thread runs nothing.
    ///
    /// # Errors
    ///
    /// A socket or a thread did not start.
    pub fn start(config: Aes67Config, domain: PtpDomain) -> Result<Self, Aes67Error> {
        let ptp = PtpPort::start(config.interface, config.engine, domain, config.master)?;
        let sap = Sap::start(config.interface.address)?;
        let block = BlockLink::start(ptp.clock(), ptp.origin())?;
        Ok(Self {
            config,
            block,
            sap,
            ptp,
            running: HashMap::new(),
        })
    }

    /// Follows the show's PTP domain.
    pub fn set_domain(&mut self, domain: PtpDomain) {
        self.ptp.set_domain(domain);
        // The announced SDP names the domain.
        for running in self.running.values_mut() {
            if let Running::Send { sdp, .. } = running {
                *sdp = None;
            }
        }
    }

    /// Gives an engine's I/O side at `rate` to the block thread, which
    /// takes it at its next pass.
    ///
    /// # Errors
    ///
    /// The block thread has not taken the earlier commands: `io` comes
    /// back.
    pub fn attach(&mut self, io: IoSide, rate: SampleRate) -> Result<(), IoSide> {
        self.block
            .send(Command::Attach(io, rate))
            .map_err(|command| match command {
                Command::Attach(io, _) => io,
                _ => unreachable!("the ring gives back the command that it refused"),
            })
    }

    /// Takes the engine's I/O side back from the block thread at its next
    /// pass. With a full ring the side stays until the next attach.
    pub fn detach(&mut self) {
        let _ = self.block.send(Command::Detach);
    }

    /// Blocks that the block thread ran on the media clock.
    pub fn blocks(&self) -> u64 {
        self.block.shared().blocks.load(Relaxed)
    }

    /// Times that the block thread fell behind and skipped blocks.
    pub fn late(&self) -> u64 {
        self.block.shared().late.load(Relaxed)
    }

    /// The `SCHED_FIFO` level of the block thread, if it runs real time.
    pub fn priority(&self) -> Option<i32> {
        Some(self.block.shared().level.load(Relaxed)).filter(|&level| level > 0)
    }

    /// Makes the running streams match `show` at `rate`, announces the
    /// sends, and reports. Control thread, once per check.
    pub fn update(&mut self, show: &Show, rate: SampleRate) -> (Aes67Report, Aes67Telemetry) {
        let view = self.ptp.poll();
        self.block
            .shared()
            .locked
            .store(view.state != PtpState::Unlocked, Relaxed);
        let found = self.sap.found();
        let network = Network {
            rate,
            domain: self.ptp.domain(),
            engine: self.config.engine,
            found: &found,
        };
        let wants = streams::plan(show, &network);
        self.retire(&wants);
        let mut states = Vec::with_capacity(wants.len());
        for (id, want) in wants {
            let state = match want {
                Want::Waiting => StreamState::Waiting,
                Want::Failed(reason) => StreamState::Failed(reason),
                want => self.run(id, want, view.state),
            };
            states.push(StreamReport { stream: id, state });
        }
        self.announce(view.grandmaster);
        let report = Aes67Report {
            ptp: view.state,
            grandmaster: view.grandmaster,
            found: found
                .iter()
                .filter_map(|announced| {
                    let description = announced.description.as_ref().ok()?;
                    Some(found_stream(announced.origin, description))
                })
                .collect(),
            streams: states,
        };
        let telemetry = Aes67Telemetry {
            offset_ns: view.offset_ns,
            receives: show
                .aes67
                .receives
                .iter()
                .filter_map(|receive| match self.running.get(&receive.id) {
                    Some(Running::Receive { counters, .. }) => Some(StreamCounters {
                        stream: receive.id,
                        received: counters.received.load(Relaxed),
                        lost: counters.lost.load(Relaxed),
                        late: counters.late.load(Relaxed),
                    }),
                    _ => None,
                })
                .collect(),
        };
        (report, telemetry)
    }

    /// Stops every running stream that the show no longer wants as it
    /// runs.
    fn retire(&mut self, wants: &[(StreamId, Want)]) {
        let stale: Vec<StreamId> = self
            .running
            .iter()
            .filter(|(id, running)| {
                let want = wants
                    .iter()
                    .find(|(want, _)| want == *id)
                    .map(|(_, want)| want);
                !matches!(
                    (running, want),
                    (Running::Receive { spec, .. }, Some(Want::Receive(want))) if spec == want
                ) && !matches!(
                    (running, want),
                    (Running::Send { spec, .. }, Some(Want::Send(want))) if spec == want
                )
            })
            .map(|(id, _)| *id)
            .collect();
        for id in stale {
            // A full ring keeps the stream for the next update.
            if self.block.send(Command::Remove(id)).is_ok() {
                self.running.remove(&id);
            }
        }
    }

    /// Starts `want` if it does not run yet. Returns its state.
    fn run(&mut self, id: StreamId, want: Want, ptp: PtpState) -> StreamState {
        if !self.running.contains_key(&id) {
            let started = match want {
                Want::Receive(spec) => self.start_receive(id, spec),
                Want::Send(spec) => self.start_send(id, spec),
                Want::Waiting | Want::Failed(_) => return StreamState::Waiting,
            };
            // The next update tries again.
            if let Err(error) = started {
                return StreamState::Failed(format!("the stream did not start: {error}"));
            }
        }
        if ptp == PtpState::Unlocked {
            StreamState::Waiting
        } else {
            StreamState::Running
        }
    }

    fn start_receive(&mut self, id: StreamId, spec: ReceiveSpec) -> io::Result<()> {
        let socket = multicast_socket(spec.description.destination, self.config.interface.address)?;
        let counters = Arc::new(RxCounters::default());
        let stream = RxStream {
            id,
            rate: spec.rate,
            input: usize::from(spec.input),
            channels: usize::from(spec.description.channels.get()),
            socket,
            receiver: Receiver::new(&spec.description, spec.latency, MAX_BLOCK),
            counters: Arc::clone(&counters),
        };
        self.block
            .send(Command::Receive(Box::new(stream)))
            .map_err(|_| io::Error::other("the block thread is busy"))?;
        self.running.insert(id, Running::Receive { spec, counters });
        Ok(())
    }

    fn start_send(&mut self, id: StreamId, spec: SendSpec) -> io::Result<()> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        let interface = self.config.interface.address;
        socket.bind(&SocketAddrV4::new(interface, 0).into())?;
        socket.set_multicast_if_v4(&interface)?;
        socket.set_multicast_ttl_v4(u32::from(TTL))?;
        socket.set_tos_v4(MEDIA_TOS)?;
        socket.connect(&SocketAddrV4::new(spec.group, SEND_PORT).into())?;
        socket.set_nonblocking(true)?;
        let (mut ssrc, mut sequence) = ([0; 4], [0; 2]);
        getrandom::fill(&mut ssrc).map_err(io::Error::other)?;
        getrandom::fill(&mut sequence).map_err(io::Error::other)?;
        let mut packetiser = Packetiser::new(
            spec.channels,
            aes67_packet_time(spec.packet_time),
            PAYLOAD_TYPE,
            u32::from_le_bytes(ssrc),
            u16::from_le_bytes(sequence),
        );
        packetiser
            .start(aes67_rate(spec.rate))
            .map_err(io::Error::other)?;
        let stream = TxStream {
            id,
            rate: spec.rate,
            output: usize::from(spec.output),
            channels: usize::from(spec.channels.get()),
            socket: socket.into(),
            packetiser,
            frames: vec![0; usize::from(spec.channels.get()) * MAX_BLOCK].into_boxed_slice(),
        };
        self.block
            .send(Command::Send(Box::new(stream)))
            .map_err(|_| io::Error::other("the block thread is busy"))?;
        self.running.insert(id, Running::Send { spec, sdp: None });
        Ok(())
    }

    /// Announces each running send that names the current grandmaster.
    /// Without a grandmaster (no lock) nothing is announced: the sends do
    /// not run.
    fn announce(&mut self, grandmaster: Option<ClockIdentity>) {
        let domain = self.ptp.domain().get();
        let address = self.config.interface.address;
        let mut announce = Vec::new();
        for (id, running) in &mut self.running {
            let Running::Send { spec, sdp } = running else {
                continue;
            };
            let Some(grandmaster) = grandmaster else {
                continue;
            };
            if sdp
                .as_ref()
                .is_none_or(|(named, _)| *named != Some(grandmaster))
            {
                let text = send_description(*id, spec, address, grandmaster, domain).to_string();
                *sdp = Some((Some(grandmaster), text));
            }
            if let Some((_, text)) = sdp {
                announce.push((*id, text.clone()));
            }
        }
        self.sap.announce(announce);
    }
}

/// The AES67 report of a show whose AES67 I/O does not run: PTP unlocked,
/// nothing found, every stream waiting.
pub fn idle_report(aes67: &Aes67) -> Aes67Report {
    Aes67Report {
        ptp: PtpState::Unlocked,
        grandmaster: None,
        found: Vec::new(),
        streams: aes67
            .receives
            .iter()
            .map(|receive| receive.id)
            .chain(aes67.sends.iter().map(|send| send.id))
            .map(|stream| StreamReport {
                stream,
                state: StreamState::Waiting,
            })
            .collect(),
    }
}

/// The SDP of a sent stream: L24 at the show rate, RTP time on the PTP
/// media timeline (`mediaclk:direct=0`).
fn send_description(
    id: StreamId,
    spec: &SendSpec,
    address: Ipv4Addr,
    grandmaster: ClockIdentity,
    domain: u8,
) -> StreamDescription {
    let bytes = id.0.as_bytes();
    let session_id = u64::from_be_bytes([
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
    ]);
    // NTP-style version: it grows with each new description.
    let version = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |time| time.as_secs());
    StreamDescription {
        origin: Origin {
            username: "-".into(),
            session_id,
            version,
            address,
        },
        name: spec.session.clone(),
        destination: SocketAddrV4::new(spec.group, SEND_PORT),
        ttl: TTL,
        payload_type: PAYLOAD_TYPE,
        encoding: Encoding::L24,
        rate: spec.rate.hz(),
        channels: spec.channels,
        packet_time: aes67_packet_time(spec.packet_time),
        reference: Some(PtpReference {
            grandmaster: Some(quanta_aes67::sdp::ClockIdentity(grandmaster.0)),
            domain,
        }),
        media_clock_offset: 0,
    }
}

/// A stream as the report lists it.
fn found_stream(origin: Ipv4Addr, description: &StreamDescription) -> FoundStream {
    let per_second = match description.packet_time {
        quanta_aes67::time::PacketTime::Ms1 => 1_000,
        quanta_aes67::time::PacketTime::Us125 => 8_000,
    };
    FoundStream {
        session: description.name.clone(),
        source: origin,
        group: *description.destination.ip(),
        port: description.destination.port(),
        channels: description.channels.get(),
        rate_hz: description.rate,
        encoding: match description.encoding {
            Encoding::L16 => StreamEncoding::L16,
            Encoding::L24 => StreamEncoding::L24,
        },
        packet_frames: u16::try_from(description.rate / per_second).unwrap_or(u16::MAX),
        refclk: match description.reference {
            None => RefClock::Other,
            Some(PtpReference {
                grandmaster: None, ..
            }) => RefClock::Traceable,
            Some(PtpReference {
                grandmaster: Some(grandmaster),
                domain,
            }) => PtpDomain::new(domain).map_or(RefClock::Other, |domain| RefClock::Ptp {
                grandmaster: ClockIdentity(grandmaster.0),
                domain,
            }),
        },
    }
}

fn aes67_packet_time(packet_time: PacketTime) -> quanta_aes67::time::PacketTime {
    match packet_time {
        PacketTime::Ms1 => quanta_aes67::time::PacketTime::Ms1,
        PacketTime::Us125 => quanta_aes67::time::PacketTime::Us125,
    }
}

fn aes67_rate(rate: SampleRate) -> quanta_aes67::time::SampleRate {
    match rate {
        SampleRate::Hz48000 => quanta_aes67::time::SampleRate::Hz48000,
        SampleRate::Hz96000 => quanta_aes67::time::SampleRate::Hz96000,
    }
}

/// A nonblocking UDP socket bound to `group` that receives only that
/// group, joined on `interface`, and sends multicast on `interface`.
fn multicast_socket(group: SocketAddrV4, interface: Ipv4Addr) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    // Without this, a socket gets every joined group on its port.
    socket.set_multicast_all_v4(false)?;
    socket.bind(&group.into())?;
    socket.join_multicast_v4(group.ip(), &interface)?;
    socket.set_multicast_if_v4(&interface)?;
    socket.set_multicast_ttl_v4(u32::from(TTL))?;
    socket.set_nonblocking(true)?;
    // A smaller buffer (net.core.rmem_max) still works.
    let _ = socket.set_recv_buffer_size(256 * 1024);
    Ok(socket.into())
}
