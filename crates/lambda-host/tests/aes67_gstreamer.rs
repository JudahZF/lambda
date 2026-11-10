//! AES67 end to end on one host, offline: a headless Lambda host with an
//! AES67 show, and GStreamer as a software AES67 peer.
//!
//! ```text
//!  peer namespace (198.18.1.1, aes67-p)      Lambda namespace (198.18.1.2, aes67-l)
//!  GStreamer noise sender, L24 1 ms ───────► receive "GStreamer noise" → inputs 1-2
//!                                                 passthrough show, unity gain
//!  GStreamer receiver ◄──────────────────── send "Lambda out" ← outputs 1-2
//!  [ptp4l grandmaster]  ◄── PTP ──►          Lambda PTP: master, or follows ptp4l
//! ```
//!
//! The test announces the GStreamer stream by SAP; Lambda subscribes it by
//! its session name. Lambda announces its send by SAP; the test reads the
//! group from that announcement. The test captures the RTP packets of
//! both streams, so it knows each sample and its RTP timestamp. Lambda's
//! sample with RTP media time t must be the GStreamer sample with RTP media
//! time t − L, where L is the latency that the engine declares in its
//! capabilities, unchanged. GStreamer must depayload the same samples that
//! Lambda sent.
//!
//! The test runs again in a private user, network and mount namespace
//! (`unshare`), with a veth pair to a second network namespace for the
//! peer. It mounts a fresh sysfs, so that the Tunnel network layer sees the
//! veth link. It needs the `aes67` dev shell of the flake: GStreamer and
//! its Python bindings, linuxptp, iproute2 and util-linux.
//!
//! Linux only: it needs Linux namespaces and Linux socket options.
#![expect(clippy::doc_markdown, reason = "GStreamer is a name, not code")]
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::env;
use std::fs;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::num::NonZeroU8;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_dsp::Width;
use lambda_host::clients::ClientHandle;
use lambda_host::{Calibration, DataDir, Host, HostConfig, Paths, Settings};
use lambda_model::{
    Aes67Receive, Aes67Send, Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId,
    ClockSource, InputPatch, InsertCount, IoChannel, OutputPatch, OutputSource, PacketTime,
    PtpDomain, SampleRate, Show, ShowId, SourceSide, StreamId, Tap,
};
use lambda_protocol::{
    Aes67Report, Capabilities, ClientHello, ClientMessage, ClockIdentity, EngineMessage,
    HostReport, PROTOCOL_VERSION, PtpState, Request, RequestId, StateMode, StreamState, Subscribe,
    Telemetry,
};
use quanta_aes67::pcm::Encoding;
use quanta_aes67::rtp::RtpHeader;
use quanta_aes67::sap::{SAP_ADDRESS, SapKind, SapMessage, message_hash};
use quanta_aes67::sdp::{Origin, PtpReference, StreamDescription};
use quanta_aes67::time::PacketTime as Ptime;
use socket2::{Domain, Protocol, Socket, Type};
use tunnel_os::batch::monotonic_nanos;

/// Set inside the namespace.
const IN_NAMESPACE: &str = "LAMBDA_AES67_TEST_NAMESPACE";

const NAMESPACE_SETUP: &str = "mount -t sysfs sysfs /sys && ip link set lo up && exec \"$@\"";

const LAMBDA: Ipv4Addr = Ipv4Addr::new(198, 18, 1, 2);
const PEER: Ipv4Addr = Ipv4Addr::new(198, 18, 1, 1);
const LAMBDA_LINK: &str = "aes67-l";
const PEER_LINK: &str = "aes67-p";

const HZ: u32 = 48_000;
const CHANNELS: u16 = 2;

const GST_SESSION: &str = "GStreamer noise";
const GST_GROUP: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 69, 1, 1), 5004);
const GST_PAYLOAD_TYPE: u8 = 97;
/// `a=mediaclk:direct` of the GStreamer stream: Lambda must apply it.
const GST_OFFSET: u32 = 0x1234_5678;

const SEND_SESSION: &str = "Lambda out";

/// The most blocks that the engine may play late after its lead stalled:
/// the engine's I/O rings hold two blocks and drop input blocks after
/// that, so a stall of k blocks can delay the output by up to k blocks
/// until the lead catches up. Beyond 20 blocks the block thread skips
/// ahead instead (`aes67::block::CATCH_UP`).
const LATE_BLOCKS: u32 = 20;

/// How long the test records.
const RECORD: Duration = Duration::from_secs(5);

/// How long one wait for Lambda may take: PTP listens 6 s before it is
/// master.
const WAIT: Duration = Duration::from_secs(40);

/// Who is the PTP grandmaster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grandmaster {
    /// Lambda: no other clock on the network.
    Lambda,
    /// ptp4l in the peer namespace, with priority1 100: Lambda follows.
    Ptp4l,
}

/// Runs `test` again in the namespace, unless this is the run in it.
/// Returns true in the namespace.
fn in_namespace(test: &str) -> bool {
    if env::var_os(IN_NAMESPACE).is_some() {
        return true;
    }
    let output = Command::new("unshare")
        .args(["--user", "--map-root-user", "--net", "--mount", "--"])
        .args(["sh", "-c", NAMESPACE_SETUP, "sh"])
        .arg(env::current_exe().unwrap())
        .args([test, "--exact", "--include-ignored", "--nocapture"])
        .env(IN_NAMESPACE, "1")
        // No JACK server: device enumeration must not reach the user's.
        .env(
            "JACK_DEFAULT_SERVER",
            format!("lambda-none-{}", std::process::id()),
        )
        .output()
        .expect("unshare runs: the test needs unprivileged user namespaces");
    let stdout = String::from_utf8_lossy(&output.stdout);
    print!("{stdout}");
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "the test failed in the namespace");
    assert!(stdout.contains("1 passed"), "the test did not run");
    false
}

fn run(command: &mut Command) {
    let status = command.status().expect("the command runs");
    assert!(status.success(), "{command:?}: {status}");
}

/// The peer network namespace, held by a sleeping process, with one end
/// of the veth pair. Dropping it ends the namespace.
struct Peer {
    holder: Child,
}

impl Peer {
    fn start() -> Self {
        let holder = Command::new("unshare")
            .args(["--net", "--", "sleep", "infinity"])
            .spawn()
            .expect("unshare runs");
        let pid = holder.id().to_string();
        let own = fs::read_link("/proc/self/ns/net").unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while fs::read_link(format!("/proc/{pid}/ns/net")).ok().as_ref() == Some(&own) {
            assert!(Instant::now() < end, "the peer namespace did not start");
            thread::sleep(Duration::from_millis(10));
        }
        let peer = Self { holder };
        run(Command::new("ip")
            .args(["link", "add", LAMBDA_LINK, "type", "veth"])
            .args(["peer", "name", PEER_LINK, "netns", &pid]));
        run(Command::new("ip").args(["addr", "add", "198.18.1.2/24", "dev", LAMBDA_LINK]));
        run(Command::new("ip").args(["link", "set", LAMBDA_LINK, "up"]));
        run(peer
            .command("ip")
            .args(["addr", "add", "198.18.1.1/24", "dev", PEER_LINK]));
        run(peer.command("ip").args(["link", "set", PEER_LINK, "up"]));
        run(peer.command("ip").args(["link", "set", "lo", "up"]));
        let end = Instant::now() + Duration::from_secs(5);
        while fs::read_to_string(format!("/sys/class/net/{LAMBDA_LINK}/operstate"))
            .unwrap_or_default()
            .trim()
            != "up"
        {
            assert!(Instant::now() < end, "the veth link did not come up");
            thread::sleep(Duration::from_millis(10));
        }
        peer
    }

    /// `program` in the peer namespace.
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new("nsenter");
        command
            .args(["--target", &self.holder.id().to_string(), "--net", "--"])
            .arg(program);
        command
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.holder.kill();
        let _ = self.holder.wait();
    }
}

/// Stops a child with `signal`, then waits for it.
fn signal(child: &mut Child, signal: &str) {
    let _ = Command::new("kill")
        .args([signal, &child.id().to_string()])
        .status();
    let _ = child.wait();
}

/// A UDP socket that receives `group` on the Lambda link.
fn receive_socket(group: SocketAddrV4) -> UdpSocket {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap();
    socket.set_reuse_address(true).unwrap();
    socket.set_multicast_all_v4(false).unwrap();
    socket.bind(&group.into()).unwrap();
    socket.join_multicast_v4(group.ip(), &LAMBDA).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    socket.into()
}

/// A datagram and its `CLOCK_MONOTONIC` arrival time in ns.
type Captured = (u64, Vec<u8>);

/// The datagrams of one group, on its own thread.
struct Capture {
    packets: Arc<Mutex<Vec<Captured>>>,
    thread: JoinHandle<()>,
}

impl Capture {
    fn start(group: SocketAddrV4, stop: &Arc<AtomicBool>) -> Self {
        let socket = receive_socket(group);
        let packets = Arc::new(Mutex::new(Vec::new()));
        let shared = Arc::clone(&packets);
        let stop = Arc::clone(stop);
        let thread = thread::spawn(move || {
            let mut buffer = [0; 2048];
            while !stop.load(Relaxed) {
                if let Ok(len) = socket.recv(&mut buffer) {
                    let arrival = monotonic_nanos();
                    shared
                        .lock()
                        .unwrap()
                        .push((arrival, buffer[..len].to_vec()));
                }
            }
        });
        Self { packets, thread }
    }

    fn take(&self) -> Vec<Captured> {
        std::mem::take(&mut *self.packets.lock().unwrap())
    }

    fn finish(self) -> Vec<Captured> {
        self.thread.join().unwrap();
        Arc::try_unwrap(self.packets).unwrap().into_inner().unwrap()
    }
}

/// A SAP message: kind, origin and SDP text.
type Sap = (SapKind, Ipv4Addr, String);

/// Every SAP message on the Lambda link.
fn listen_sap(stop: &Arc<AtomicBool>) -> (Arc<Mutex<Vec<Sap>>>, JoinHandle<()>) {
    let socket = receive_socket(SAP_ADDRESS);
    let messages = Arc::new(Mutex::new(Vec::new()));
    let shared = Arc::clone(&messages);
    let stop = Arc::clone(stop);
    let thread = thread::spawn(move || {
        let mut buffer = [0; 4096];
        while !stop.load(Relaxed) {
            if let Ok(len) = socket.recv(&mut buffer)
                && let Ok(message) = SapMessage::parse(&buffer[..len])
            {
                let entry = (message.kind, message.origin, message.sdp.to_owned());
                shared.lock().unwrap().push(entry);
            }
        }
    });
    (messages, thread)
}

/// Announces `sdp` with origin [`PEER`] every 500 ms until `stop`.
fn announce(sdp: String, stop: &Arc<AtomicBool>) -> JoinHandle<()> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap();
    socket.set_multicast_if_v4(&LAMBDA).unwrap();
    let socket: UdpSocket = socket.into();
    let stop = Arc::clone(stop);
    thread::spawn(move || {
        let mut out = Vec::new();
        SapMessage {
            kind: SapKind::Announce,
            hash: message_hash(&sdp),
            origin: PEER,
            sdp: &sdp,
        }
        .write(&mut out);
        while !stop.load(Relaxed) {
            socket.send_to(&out, SAP_ADDRESS).unwrap();
            thread::sleep(Duration::from_millis(500));
        }
    })
}

/// Input `k` through channel `k` and its own bus to output `k`, at unity
/// gain, for k < [`CHANNELS`]; a receive of [`GST_SESSION`] at input 1
/// and a send of outputs 1 and 2 as [`SEND_SESSION`].
fn show() -> Show {
    let mut show = Show::new(
        ShowId::generate(),
        "AES67 passthrough",
        SampleRate::Hz48000,
        ClockSource::Aes67 {
            domain: PtpDomain::default(),
        },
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
    show.aes67.receives.push(Aes67Receive {
        id: StreamId::generate(),
        session: GST_SESSION.into(),
        input: IoChannel(0),
    });
    show.aes67.sends.push(Aes67Send {
        id: StreamId::generate(),
        session: SEND_SESSION.into(),
        channels: NonZeroU8::new(2).unwrap(),
        output: IoChannel(0),
        packet_time: PacketTime::Ms1,
        group: None,
    });
    show
}

/// An in-process client that keeps the latest capabilities, host report
/// and telemetry.
struct Watch {
    client: ClientHandle,
    capabilities: Option<Capabilities>,
    report: Option<HostReport>,
    telemetry: Option<Telemetry>,
}

impl Watch {
    fn new(host: &Host) -> Self {
        let client = host.attach();
        client
            .send(ClientMessage::Hello(ClientHello {
                version: PROTOCOL_VERSION,
                token: None,
            }))
            .unwrap();
        client
            .send(ClientMessage::Request(
                RequestId(0),
                Request::Subscribe(Subscribe {
                    state: StateMode::Off,
                    meters: Vec::new(),
                    telemetry: true,
                    midi: false,
                    ..Subscribe::default()
                }),
            ))
            .unwrap();
        Self {
            client,
            capabilities: None,
            report: None,
            telemetry: None,
        }
    }

    /// Takes every message that waits.
    fn drain(&mut self) {
        while let Some(message) = self.client.try_recv().unwrap() {
            match message {
                EngineMessage::Host(report) => self.report = Some(*report),
                EngineMessage::Telemetry(telemetry) => self.telemetry = Some(telemetry),
                _ => {}
            }
        }
    }

    /// Waits until the AES67 report passes `done`.
    fn wait(&mut self, what: &str, done: impl Fn(&Aes67Report) -> bool) -> Aes67Report {
        let end = Instant::now() + WAIT;
        loop {
            if let Some(report) = self
                .report
                .as_ref()
                .and_then(|report| report.aes67.as_ref())
                && done(report)
            {
                return report.clone();
            }
            let left = end.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "timed out: {what}; last report {:?}",
                self.report
            );
            match self.client.recv_timeout(left).unwrap() {
                Some(EngineMessage::Capabilities(capabilities)) => {
                    self.capabilities = Some(*capabilities);
                }
                Some(EngineMessage::Host(report)) => self.report = Some(*report),
                Some(EngineMessage::Telemetry(telemetry)) => self.telemetry = Some(telemetry),
                _ => {}
            }
        }
    }
}

/// The AES67 description of the GStreamer stream.
fn gst_description(grandmaster: ClockIdentity) -> StreamDescription {
    StreamDescription {
        origin: Origin {
            username: "-".into(),
            session_id: 7,
            version: 1,
            address: PEER,
        },
        name: GST_SESSION.into(),
        destination: GST_GROUP,
        ttl: 1,
        payload_type: GST_PAYLOAD_TYPE,
        encoding: Encoding::L24,
        rate: HZ,
        channels: CHANNELS,
        packet_time: Ptime::Ms1,
        reference: Some(PtpReference {
            grandmaster: Some(quanta_aes67::sdp::ClockIdentity(grandmaster.0)),
            domain: 0,
        }),
        media_clock_offset: GST_OFFSET,
    }
}

/// Lambda's media clock as the low 32 bits of the media time, from the
/// packets of its send: each 1 ms packet leaves when its media time has
/// passed, plus the host's send delay. The smallest delay is the
/// estimate.
#[derive(Clone, Copy, Debug)]
struct Timeline {
    /// A media time, mod 2^32.
    media: u32,
    /// Its `CLOCK_MONOTONIC` time in ns.
    monotonic: i128,
}

impl Timeline {
    fn estimate(packets: &[Captured]) -> Self {
        let Some((_, first)) = packets.first() else {
            panic!("Lambda sends no packets");
        };
        let media = RtpHeader::parse(first).unwrap().0.timestamp;
        let earliest = packets
            .iter()
            .map(|(arrival, packet)| {
                let timestamp = RtpHeader::parse(packet).unwrap().0.timestamp;
                let end = timestamp.wrapping_add(48).wrapping_sub(media);
                i128::from(*arrival) - Self::ns(end.cast_signed())
            })
            .min()
            .unwrap();
        Self {
            media,
            monotonic: earliest,
        }
    }

    /// The duration of `frames` frames, in ns.
    fn ns(frames: i32) -> i128 {
        i128::from(frames) * 1_000_000_000 / i128::from(HZ)
    }

    /// The `CLOCK_MONOTONIC` time of media time `media`, mod 2^32, near
    /// this one.
    fn monotonic(&self, media: u32) -> i128 {
        self.monotonic + Self::ns(media.wrapping_sub(self.media).cast_signed())
    }
}

/// Starts the GStreamer sender in the peer namespace, with its first
/// sample at media time `first` (mod 2^32).
fn spawn_sender(peer: &Peer, timeline: Timeline, first: u32) -> Child {
    let start_ns = timeline.monotonic(first);
    // rtpbasepayload: timestamp = offset + ⌊running time × rate / 1 s⌋ for
    // the first buffer, then one step per sample.
    let scaled = start_ns * i128::from(HZ) / 1_000_000_000;
    let rtp_offset = (i128::from(first) + i128::from(GST_OFFSET) - scaled).rem_euclid(1 << 32);
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/aes67_sender.py");
    peer.command("python3")
        .arg(script)
        .args(["--group", &GST_GROUP.ip().to_string()])
        .args(["--port", &GST_GROUP.port().to_string()])
        .args(["--interface", PEER_LINK, "--source", &PEER.to_string()])
        .args([
            "--channels",
            &CHANNELS.to_string(),
            "--rate",
            &HZ.to_string(),
        ])
        .args([
            "--frames",
            "48",
            "--payload-type",
            &GST_PAYLOAD_TYPE.to_string(),
        ])
        .args(["--start-ns", &start_ns.to_string()])
        .args(["--rtp-offset", &rtp_offset.to_string()])
        .args(["--seconds", "120"])
        .spawn()
        .expect("python3 with GStreamer runs: use nix develop .#aes67")
}

/// Starts ptp4l in the peer namespace as a grandmaster with priority1 100
/// and the AES67 media profile intervals.
fn spawn_ptp4l(peer: &Peer, dir: &Path) -> Child {
    let config = dir.join("ptp4l.conf");
    fs::write(
        &config,
        "[global]\npriority1 100\ndomainNumber 0\nlogAnnounceInterval 1\n\
         logSyncInterval -3\nlogMinDelayReqInterval -3\ntx_timestamp_timeout 100\n",
    )
    .unwrap();
    let log = fs::File::create(dir.join("ptp4l.log")).unwrap();
    peer.command("ptp4l")
        .args(["-i", PEER_LINK, "-S", "-m", "-f"])
        .arg(&config)
        .stdout(Stdio::from(log.try_clone().unwrap()))
        .stderr(Stdio::from(log))
        .spawn()
        .expect("ptp4l runs: use nix develop .#aes67")
}

/// The samples of each frame of L24 packets, by RTP timestamp.
fn frames(packets: &[Captured]) -> HashMap<u32, Vec<i32>> {
    let mut frames = HashMap::new();
    for (_, packet) in packets {
        let (header, payload) = RtpHeader::parse(packet).unwrap();
        for (timestamp, frame) in
            (header.timestamp..).zip(payload.chunks_exact(3 * usize::from(CHANNELS)))
        {
            let samples = frame
                .chunks_exact(3)
                .map(|bytes| Encoding::L24.decode(bytes))
                .collect();
            frames.insert(timestamp, samples);
        }
    }
    frames
}

/// The result of the sample check.
#[derive(Debug, Default)]
struct Tally {
    exact: u64,
    /// Zeros: a late packet, or a block that the engine did not compute
    /// in time.
    dropouts: u64,
    /// The sample of one to [`LATE_BLOCKS`] blocks later: after late
    /// blocks the engine plays late until its lead catches up
    /// (lambda-engine `IoSide`).
    late: u64,
    mismatches: u64,
    first_mismatch: Option<String>,
}

/// Each sample that Lambda sent against the GStreamer sample `latency`
/// before it. Samples whose source GStreamer did not send are skipped.
fn check_passthrough(sent: &[Captured], received: &[Captured], latency: u32) -> Tally {
    const BLOCK: u32 = HZ / 1000;
    let source = frames(received);
    let late = |key: u32, channel: usize, sample: i32| {
        (1..=LATE_BLOCKS).any(|blocks| {
            source
                .get(&key.wrapping_sub(blocks * BLOCK))
                .is_some_and(|late| late[channel] == sample)
        })
    };
    let mut tally = Tally::default();
    for (timestamp, samples) in frames(sent) {
        let key = timestamp.wrapping_sub(latency).wrapping_add(GST_OFFSET);
        let Some(expected) = source.get(&key) else {
            continue;
        };
        for (channel, (&sample, &expected)) in samples.iter().zip(expected).enumerate() {
            if sample == expected {
                tally.exact += 1;
            } else if sample == 0 {
                tally.dropouts += 1;
            } else if late(key, channel, sample) {
                tally.late += 1;
            } else {
                tally.mismatches += 1;
                tally.first_mismatch.get_or_insert_with(|| {
                    format!("channel {channel} at {timestamp}: {sample:#x}, expected {expected:#x}")
                });
            }
        }
    }
    tally
}

/// GStreamer's depayloaded file against the packets that Lambda sent
/// while the test recorded. The file holds the payloads of the packets
/// that GStreamer received, in order. Returns the packets of the file
/// with sound that are packets of Lambda; the others must be silence or
/// from before the recording.
fn check_gstreamer_file(sent: &[Captured], path: &Path) -> u64 {
    let file = fs::read(path).expect("GStreamer wrote its file");
    let payloads: std::collections::HashSet<&[u8]> = sent
        .iter()
        .map(|(_, packet)| RtpHeader::parse(packet).unwrap().1)
        .collect();
    let packet = 3 * usize::from(CHANNELS) * 48;
    let matched = file
        .chunks_exact(packet)
        .filter(|chunk| chunk.iter().any(|&byte| byte != 0) && payloads.contains(chunk))
        .count();
    u64::try_from(matched).unwrap()
}

/// What one run measured.
struct Run {
    tally: Tally,
    telemetry: Telemetry,
    latency: u32,
    gstreamer_packets: u64,
    report: Aes67Report,
}

/// The scenario: starts everything, records for [`RECORD`], stops
/// everything and checks. Asserts what holds without real-time priority.
#[expect(clippy::too_many_lines, reason = "one end-to-end scenario, in order")]
fn passthrough(grandmaster: Grandmaster) -> Run {
    let dir = env::temp_dir().join(format!("lambda-aes67-e2e-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let peer = Peer::start();
    let mut ptp4l = (grandmaster == Grandmaster::Ptp4l).then(|| spawn_ptp4l(&peer, &dir));
    let stop = Arc::new(AtomicBool::new(false));
    let (sap, sap_thread) = listen_sap(&stop);

    // Lambda: AES67 on the Lambda link, master-capable at the default
    // priority1, with the show as its running show.
    let data = dir.join("lambda");
    let paths = Paths::open(&DataDir::At(data.clone())).unwrap();
    let mut settings = Settings::load(&paths).unwrap();
    settings.aes67_interface = Some(tunnel_types::Interface {
        address: LAMBDA,
        prefix: 24,
    });
    settings.workers = std::num::NonZeroU16::new(1);
    settings.save(&paths).unwrap();
    lambda_engine::store::ShowStore::open(paths.shows())
        .unwrap()
        .write_running(&lambda_model::cbor::encode(&show()))
        .unwrap();
    let host = Host::start(HostConfig {
        data: DataDir::At(data),
        calibration: Calibration::Never,
        ..HostConfig::default()
    })
    .unwrap();
    let mut watch = Watch::new(&host);
    let expected_state = match grandmaster {
        Grandmaster::Lambda => PtpState::Master,
        Grandmaster::Ptp4l => PtpState::Following,
    };
    let report = watch.wait("PTP lock and the send running", |report| {
        report.ptp == expected_state
            && report
                .streams
                .iter()
                .any(|stream| stream.state == StreamState::Running)
    });
    let gm = report.grandmaster.expect("a grandmaster while locked");
    eprintln!("PTP {:?}, grandmaster {:02X?}", report.ptp, gm.0);

    // Lambda's SAP announcement gives the group of its send. It names the
    // current grandmaster: after a change of grandmaster (ptp4l claims
    // after Lambda), Lambda announces again.
    let reference = Some(PtpReference {
        grandmaster: Some(quanta_aes67::sdp::ClockIdentity(gm.0)),
        domain: 0,
    });
    let end = Instant::now() + Duration::from_secs(10);
    let announced = loop {
        let found = sap
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|(kind, origin, sdp)| {
                let description = StreamDescription::parse(sdp).ok()?;
                (*kind == SapKind::Announce
                    && *origin == LAMBDA
                    && description.name == SEND_SESSION
                    && description.reference == reference)
                    .then_some(description)
            });
        if let Some(found) = found {
            break found;
        }
        assert!(Instant::now() < end, "no SAP announcement from Lambda");
        thread::sleep(Duration::from_millis(100));
    };
    eprintln!("SAP from Lambda:\n{announced}");
    let group = announced.destination;
    assert_eq!(group.ip().octets()[..2], [239, 69]);
    assert_eq!(
        (
            group.port(),
            announced.rate,
            announced.channels,
            announced.encoding,
            announced.packet_time,
            announced.media_clock_offset,
        ),
        (5004, HZ, CHANNELS, Encoding::L24, Ptime::Ms1, 0)
    );

    // GStreamer receives Lambda's send. It starts before the recording,
    // so that its start does not load the host while the test records.
    let file = dir.join("gstreamer.raw");
    let caps = format!(
        "application/x-rtp,media=audio,clock-rate={HZ},encoding-name=L24,channels={CHANNELS},payload={}",
        announced.payload_type
    );
    let mut receiver = peer
        .command("gst-launch-1.0")
        .args(["-q", "-e", "udpsrc"])
        .arg(format!("address={}", group.ip()))
        .arg(format!("port={}", group.port()))
        .arg(format!("multicast-iface={PEER_LINK}"))
        .arg(format!("caps={caps}"))
        .args(["!", "rtpL24depay", "!", "filesink"])
        .arg(format!("location={}", file.display()))
        .spawn()
        .expect("gst-launch-1.0 runs: use nix develop .#aes67");

    // Lambda's packets give its media clock; GStreamer starts 1.5 s later
    // on it, announced by SAP.
    let lambda = Capture::start(group, &stop);
    thread::sleep(Duration::from_secs(1));
    let timeline = Timeline::estimate(&lambda.take());
    let first = timeline.media.wrapping_add(HZ * 3 / 2);
    let gst = Capture::start(GST_GROUP, &stop);
    let mut sender = spawn_sender(&peer, timeline, first);
    let announce_stop = Arc::new(AtomicBool::new(false));
    let announcing = announce(gst_description(gm).to_string(), &announce_stop);
    watch.wait("the receive running", |report| {
        report
            .streams
            .iter()
            .all(|stream| stream.state == StreamState::Running)
            && report
                .found
                .iter()
                .any(|found| found.session == GST_SESSION)
    });
    let latency = watch
        .capabilities
        .as_ref()
        .expect("capabilities after the hello")
        .latency;
    let wait = timeline.monotonic(first) - i128::from(monotonic_nanos());
    thread::sleep(Duration::from_nanos(u64::try_from(wait.max(0)).unwrap()));

    // Record.
    lambda.take();
    thread::sleep(RECORD);
    signal(&mut receiver, "-INT");
    watch.drain();
    let report = watch.wait("the last report", |_| true);
    let telemetry = watch.telemetry.clone().expect("telemetry once a second");
    host.shutdown();
    thread::sleep(Duration::from_millis(500));
    signal(&mut sender, "-TERM");
    announce_stop.store(true, Relaxed);
    announcing.join().unwrap();
    if let Some(ptp4l) = &mut ptp4l {
        signal(ptp4l, "-TERM");
    }
    stop.store(true, Relaxed);
    sap_thread.join().unwrap();
    let from_lambda = lambda.finish();
    let from_gstreamer = gst.finish();

    // Lambda deletes its announcement when it stops.
    assert!(
        sap.lock().unwrap().iter().any(|(kind, origin, sdp)| {
            *kind == SapKind::Delete
                && *origin == LAMBDA
                && StreamDescription::parse(sdp).is_ok_and(|d| d.name == SEND_SESSION)
        }),
        "no SAP delete from Lambda"
    );
    let run = Run {
        telemetry,
        tally: check_passthrough(&from_lambda, &from_gstreamer, latency),
        latency,
        gstreamer_packets: check_gstreamer_file(&from_lambda, &file),
        report,
    };
    // Lambda's packets leave at the end of their block; GStreamer's at
    // the end of their packet. Both are 1 ms (48 frames).
    let lateness = |packets: &[Captured], offset: u32| {
        let mut lateness: Vec<i128> = packets
            .iter()
            .map(|(arrival, packet)| {
                let timestamp = RtpHeader::parse(packet).unwrap().0.timestamp;
                let end = timestamp.wrapping_sub(offset).wrapping_add(48);
                (i128::from(*arrival) - timeline.monotonic(end)) / 1_000
            })
            .collect();
        lateness.sort_unstable();
        let at = |fraction: usize| lateness[(lateness.len() - 1) * fraction / 100];
        format!("median {}, p99 {}, max {}", at(50), at(99), at(100))
    };
    eprintln!(
        "measured GStreamer -> Lambda -> GStreamer ({grandmaster:?} grandmaster): {} samples exact, \
         {} dropouts, {} one block late, {} other; declared latency L = {} samples ({} µs); \
         GStreamer depayloaded {} recorded packets of Lambda's send; packet arrival after the end of \
         its media time in µs: Lambda {}, GStreamer {}",
        run.tally.exact,
        run.tally.dropouts,
        run.tally.late,
        run.tally.mismatches,
        run.latency,
        u64::from(run.latency) * 1_000_000 / u64::from(HZ),
        run.gstreamer_packets,
        lateness(&from_lambda, 0),
        lateness(&from_gstreamer, GST_OFFSET),
    );
    eprintln!("last AES67 report: {:?}", run.report);
    eprintln!(
        "last telemetry: engine underruns {}, deadline misses {}, AES67 {:?}",
        run.telemetry.underruns, run.telemetry.deadline_misses, run.telemetry.aes67
    );
    drop(peer);
    let _ = fs::remove_dir_all(&dir);

    let second = u64::from(HZ) * u64::from(CHANNELS);
    let aes67 = run.telemetry.aes67.as_ref().expect("AES67 telemetry");
    assert!(
        aes67
            .receives
            .iter()
            .all(|receive| receive.received > 1_000)
    );
    if grandmaster == Grandmaster::Ptp4l {
        assert!(aes67.offset_ns.is_some(), "a follower reports its offset");
    }
    assert_eq!(run.tally.mismatches, 0, "{:?}", run.tally.first_mismatch);
    assert!(run.tally.exact > 2 * second, "{:?}", run.tally);
    assert!(
        run.gstreamer_packets > 2_000,
        "{} packets",
        run.gstreamer_packets
    );
    // The default receive delay (2 ms) plus one 1 ms block, with no DSP
    // latency in this show.
    assert_eq!(run.latency, 96 + 48);
    run
}

/// The check of plan phase A4: bit-exact audio both ways between GStreamer
/// and a Lambda host, at the declared latency, with Lambda as the PTP
/// grandmaster and SAP both ways.
#[test]
#[ignore = "needs unprivileged user namespaces and the aes67 dev shell (GStreamer, Python)"]
fn passthrough_bit_exact_with_lambda_as_grandmaster() {
    if in_namespace("passthrough_bit_exact_with_lambda_as_grandmaster") {
        passthrough(Grandmaster::Lambda);
    }
}

/// As above, with ptp4l as the grandmaster: Lambda follows it.
#[test]
#[ignore = "needs unprivileged user namespaces and the aes67 dev shell (GStreamer, Python, ptp4l)"]
fn passthrough_bit_exact_following_ptp4l() {
    if in_namespace("passthrough_bit_exact_following_ptp4l") {
        passthrough(Grandmaster::Ptp4l);
    }
}

/// As the first, and no sample is late or missing: no dropouts and no
/// late blocks.
#[test]
#[ignore = "needs real-time priority: with RLIMIT_RTPRIO 0 the block thread can stall for \
            more than the receive delay, and Lambda plays zeros for late packets"]
fn every_sample_arrives_within_the_declared_latency() {
    if in_namespace("every_sample_arrives_within_the_declared_latency") {
        let run = passthrough(Grandmaster::Lambda);
        assert_eq!(
            (run.tally.dropouts, run.tally.late),
            (0, 0),
            "{:?}",
            run.tally
        );
    }
}
