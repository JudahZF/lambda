//! End to end: the headless path from a remote client to live audio. A host
//! runs a 4-channel show on a private JACK server (see `support`), the
//! WebSocket server listens on a free localhost port, and a `RemoteLink`
//! pairs, edits the show and reads meters, and OSC moves a fader. A second
//! JACK client plays a sine into Lambda's input 1 and measures Lambda's
//! output 1.
#![cfg(target_os = "linux")]

mod support;

use std::f32::consts::TAU;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::num::NonZeroU16;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

use lambda_client::{FileStore, RemoteError, RemoteLink};
use lambda_engine::store::ShowStore;
use lambda_host::audio::ClockInfo;
use lambda_host::host::{ClockStatus, InputStatus};
use lambda_host::server::{Server, ServerConfig};
use lambda_host::{Calibration, DataDir, Host, Paths};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Change, Channel, ChannelId, ChannelParam,
    ClockSource, Edit, InputPatch, IoChannel, OscSettings, OutputPatch, OutputSource, ParamRef,
    ParamSet, ParamValue, SampleRate, Show, ShowId, SourceSide, StripRef, Tap, Width, cbor,
};
use lambda_protocol::{
    Delta, EngineMessage, Request, Response, Revision, RunId, StateMode, Subscribe, Transaction,
};
use quanta_audio_io::{AudioBlock, Callback, Stream, StreamConfig};
use rosc::{OscMessage, OscPacket, OscType};
use support::{DataRoot, Jackd, PERIOD, TestClient, in_private_jack, wait_for, wait_for_clock};

/// The probe's sine: 1 kHz at 96 kHz, so every period holds its exact peak.
const SINE_PERIOD: u64 = 96;
const SINE_PEAK: f32 = 0.5;
/// The fader level that the remote client sets.
const FADER_DB: f32 = -12.0;
/// The fader level that OSC sets.
const OSC_FADER_DB: f32 = -6.0;
/// The largest gain error, in dB.
const TOLERANCE_DB: f32 = 0.05;

fn db(gain: f32) -> f32 {
    20.0 * gain.log10()
}

/// The show that the host loads: four mono channels on inputs 2 to 5, each
/// sent post-fader to a mono main bus on output 1. Returns the main bus.
fn seed_show(data: &DataRoot, device: String) -> BusId {
    let main = Bus::new(
        BusId::generate(),
        BusPreset::Main,
        Width::Mono,
        BusProfile::In32,
    );
    let mut edits = vec![
        Edit::AddBus {
            bus: main.clone(),
            at: 0,
        },
        Edit::PatchOutput(OutputPatch {
            source: OutputSource::Bus(main.id),
            output: IoChannel(0),
            group: None,
        }),
    ];
    for input in 1..=4 {
        let channel = Channel::new(ChannelId::generate(), format!("Ch {input}"), Width::Mono);
        edits.extend([
            Edit::AddChannel {
                channel: channel.clone(),
                at: u32::from(input - 1),
            },
            Edit::PatchInput(InputPatch {
                channel: channel.id,
                side: SourceSide::A,
                input: IoChannel(input),
            }),
            Edit::AddSend {
                from: StripRef::Channel(channel.id),
                send: BusSend::new(main.id, Tap::PostFader),
            },
        ]);
    }
    let mut show = Show::new(
        ShowId::generate(),
        "End to end",
        SampleRate::Hz96000,
        ClockSource::Local(device),
    );
    show.apply(&edits).unwrap();
    let paths = Paths::open(&DataDir::At(data.0.clone())).unwrap();
    ShowStore::open(paths.shows())
        .unwrap()
        .write_running(&cbor::encode(&show))
        .unwrap();
    main.id
}

/// A JACK client that plays the sine on its output and keeps the largest
/// sample of its input, as `f32` bits.
struct SineProbe(Arc<AtomicU32>);

impl Callback for SineProbe {
    fn process(&mut self, mut block: AudioBlock<'_>) {
        let start = block.sample_time();
        if let Some(input) = block.input(0) {
            let peak = input
                .iter()
                .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            // Positive floats order as their bits do.
            self.0.fetch_max(peak.to_bits(), Ordering::Relaxed);
        }
        if let Some(output) = block.output(0) {
            for (time, sample) in (start..).zip(output.iter_mut()) {
                #[allow(clippy::cast_precision_loss, reason = "the phase is below SINE_PERIOD")]
                let phase = (time % SINE_PERIOD) as f32 / SINE_PERIOD as f32;
                *sample = SINE_PEAK * (TAU * phase).sin();
            }
        }
    }
}

/// The sine probe, connected to Lambda's input 1 and output 1.
struct Probe {
    _stream: Stream,
    peak: Arc<AtomicU32>,
}

impl Probe {
    fn connect(info: &ClockInfo) -> Self {
        let peak = Arc::new(AtomicU32::new(0));
        let mut stream = Stream::open(
            StreamConfig {
                sample_rate: 96_000,
                frames_per_buffer: PERIOD,
                input_channels: 1,
                output_channels: 1,
                auto_connect: false,
                ..StreamConfig::default()
            },
            SineProbe(Arc::clone(&peak)),
        )
        .unwrap();
        let ports = stream.port_names().clone();
        stream
            .connect(&ports.outputs[0], &info.ports.inputs[0])
            .unwrap();
        stream
            .connect(&info.ports.outputs[0], &ports.inputs[0])
            .unwrap();
        stream.start().unwrap();
        Self {
            _stream: stream,
            peak,
        }
    }

    /// The gain from the probe's output to its input, in dB, after the
    /// signal settles: fades and parameter ramps take a few milliseconds.
    fn gain_db(&self) -> f32 {
        thread::sleep(Duration::from_millis(300));
        self.peak.store(0, Ordering::Relaxed);
        thread::sleep(Duration::from_millis(200));
        db(f32::from_bits(self.peak.load(Ordering::Relaxed)) / SINE_PEAK)
    }
}

/// A host, its server and a paired remote client with a snapshot
/// subscription that meters the main bus.
struct Rig {
    client: TestClient<RemoteLink>,
    run: RunId,
    revision: Revision,
    main: BusId,
    server: Server,
    host: Host,
    _data: DataRoot,
}

impl Rig {
    fn start(device: String) -> Self {
        let data = DataRoot::new();
        let main = seed_show(&data, device);
        let host = Host::start(data.config(Calibration::Never)).unwrap();
        let info = wait_for_clock(&host);
        assert_eq!(info.rate, SampleRate::Hz96000);
        assert_eq!(u32::from(info.block.get()), PERIOD);
        let server = Server::start(
            host.hub(),
            ServerConfig {
                bind: std::net::Ipv4Addr::LOCALHOST,
                advertise: false,
                pairing: true,
                data_dir: host.paths().root().to_owned(),
                port: 0,
                engine_name: host.settings().name.clone(),
                engine_id: host.settings().engine,
                web: None,
            },
        )
        .unwrap();

        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, server.local_addr().port()));
        let store = FileStore::new(data.0.join("remote"));
        let first = RemoteLink::connect(address, None, "End to end", &store);
        assert!(matches!(first, Err(RemoteError::PairingRequired)));
        let prompt = server
            .recv_pairing_timeout(support::TIMEOUT)
            .expect("the server shows a pairing code");
        assert_eq!(prompt.client_name, "End to end");
        // The operator gives the code full access in the prompt.
        server
            .set_pairing_access(lambda_protocol::Access::Full)
            .unwrap();
        let link = RemoteLink::connect(address, Some(prompt.code), "End to end", &store).unwrap();

        let (mut client, run) = TestClient::hello(link);
        assert_eq!(run, host.status().run);
        let (revision, show) = subscribe(&mut client, StateMode::Snapshot, main);
        assert_eq!(show.map(|show| show.channels.len()), Some(4));
        Self {
            client,
            run,
            revision,
            main,
            server,
            host,
            _data: data,
        }
    }

    /// Adds "Vox" on input 1, sent to the main bus, through a transaction,
    /// and waits for its delta.
    fn add_vox(&mut self) -> ChannelId {
        let vox = Channel::new(ChannelId::generate(), "Vox", Width::Mono);
        let id = vox.id;
        self.transact(vec![
            Edit::AddChannel {
                channel: vox,
                at: 4,
            },
            Edit::PatchInput(InputPatch {
                channel: id,
                side: SourceSide::A,
                input: IoChannel(0),
            }),
            Edit::AddSend {
                from: StripRef::Channel(id),
                send: BusSend::new(self.main, Tap::PostFader),
            },
        ]);
        id
    }

    /// Commits a transaction and waits for its delta.
    fn transact(&mut self, edits: Vec<Edit>) {
        let response = self.client.request(Request::Transaction(Transaction {
            base: self.revision,
            edits,
        }));
        let Response::Accepted(accepted) = response else {
            panic!("the transaction was not accepted: {response:?}");
        };
        self.await_delta(accepted.revision);
    }

    /// Sets a channel fader and waits for its delta.
    fn set_fader(&mut self, channel: ChannelId, level: f32) {
        let response = self.client.request(Request::Set(vec![ParamSet {
            target: ParamRef::Channel(channel, ChannelParam::Fader),
            value: ParamValue::Number(level),
            ramp: None,
        }]));
        let Response::Committed(revision) = response else {
            panic!("the fader set was not committed: {response:?}");
        };
        self.await_delta(revision);
    }

    fn await_delta(&mut self, revision: Revision) {
        self.client.expect(|message| match message {
            EngineMessage::Delta(delta) if delta.revision == revision => Some(()),
            _ => None,
        });
        self.revision = revision;
    }

    /// Waits for a meter frame whose main bus post-fader peak is `level`.
    fn await_main_meter(&mut self, level: f32) {
        let main = StripRef::Bus(self.main);
        self.client.expect(|message| match message {
            EngineMessage::Meters(frame) => frame
                .strips
                .iter()
                .find(|strip| strip.strip == main)
                .and_then(|strip| strip.post_fader.first())
                .filter(|&&peak| (peak - level).abs() < TOLERANCE_DB)
                .map(|_| ()),
            _ => None,
        });
    }
}

/// Subscribes to show state and to the main bus meters. Returns the
/// revision and the snapshot, if any.
fn subscribe(
    client: &mut TestClient<RemoteLink>,
    state: StateMode,
    main: BusId,
) -> (Revision, Option<Box<Show>>) {
    let response = client.request(Request::Subscribe(Subscribe {
        state,
        meters: vec![StripRef::Bus(main)],
        telemetry: false,
        midi: false,
        ..Subscribe::default()
    }));
    let Response::Subscribed(subscribed) = response else {
        panic!("subscribe failed: {response:?}");
    };
    (subscribed.revision, subscribed.snapshot)
}

/// A paired remote client adds a channel and sets its fader. The sine on
/// input 1 reaches output 1 at unity, then at the fader level, and the
/// main bus meters show the same level. Then the client turns OSC on, and
/// an OSC message moves the same fader.
#[test]
#[ignore = "requires jackd; starts a private dummy server, never the user's server"]
fn remote_client_mixes_live_audio() {
    in_private_jack("remote_client_mixes_live_audio", "e2e-mix", |server| {
        let (_jack, device) = Jackd::start(server, SampleRate::Hz96000);
        let mut rig = Rig::start(device);
        let vox = rig.add_vox();
        let probe = Probe::connect(&wait_for_clock(&rig.host));
        let unity = probe.gain_db();
        assert!(unity.abs() < TOLERANCE_DB, "unity gain was {unity} dB");
        rig.await_main_meter(db(SINE_PEAK));

        rig.set_fader(vox, FADER_DB);
        let gain = probe.gain_db();
        assert!(
            (gain - FADER_DB).abs() < TOLERANCE_DB,
            "gain was {gain} dB, the fader is at {FADER_DB} dB"
        );
        rig.await_main_meter(db(SINE_PEAK) + FADER_DB);

        // The client turns OSC on in the show; the host starts the listener.
        let port = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|socket| socket.local_addr())
            .map(|address| NonZeroU16::new(address.port()).unwrap())
            .unwrap();
        rig.transact(vec![Edit::SetOsc(OscSettings {
            enabled: true,
            port,
        })]);
        wait_for("the OSC listener", || {
            matches!(rig.host.status().osc, InputStatus::Running).then_some(())
        });
        let message = OscPacket::Message(OscMessage {
            addr: format!("/lambda/id/{}/fader", vox.0),
            args: vec![OscType::Float(OSC_FADER_DB)],
        });
        UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .send_to(
                &rosc::encoder::encode(&message).unwrap(),
                (Ipv4Addr::LOCALHOST, port.get()),
            )
            .unwrap();
        let fader = ParamRef::Channel(vox, ChannelParam::Fader);
        rig.client.expect(|message| match message {
            EngineMessage::Delta(Delta {
                change: Change::Sets(sets),
                ..
            }) => sets
                .iter()
                .any(|set| set.target == fader && set.value == ParamValue::Number(OSC_FADER_DB))
                .then_some(()),
            _ => None,
        });
        let gain = probe.gain_db();
        assert!(
            (gain - OSC_FADER_DB).abs() < TOLERANCE_DB,
            "gain was {gain} dB, OSC set the fader to {OSC_FADER_DB} dB"
        );
        // Audio and its deadline counters do not depend on the UI connection.
        let before = rig.host.status().counters;
        let mut local = TestClient::hello(rig.host.attach()).0;
        let baseline = local.request(Request::Subscribe(Subscribe {
            state: StateMode::Off,
            meters: Vec::new(),
            telemetry: true,
            midi: false,
            ..Subscribe::default()
        }));
        assert!(matches!(baseline, Response::Subscribed(_)));
        let underruns = local.expect(|message| match message {
            EngineMessage::Telemetry(value) => Some(value.underruns),
            _ => None,
        });
        drop(rig.client);
        let gain = probe.gain_db();
        assert!((gain - OSC_FADER_DB).abs() < TOLERANCE_DB);
        let after = local.expect(|message| match message {
            EngineMessage::Telemetry(value) => Some(value.underruns),
            _ => None,
        });
        assert_eq!(after, underruns, "disconnect must not cause an underrun");
        assert_eq!(rig.host.status().counters.xruns, before.xruns);
        drop(probe);
        rig.server.stop().unwrap();
        rig.host.shutdown();
    });
}

/// The JACK server stops and comes back. The remote link stays open, the
/// client gets a hello with a new run ID, subscribes again and gets the
/// edited show, and the audio path plays at the fader level on the new
/// server.
#[test]
#[ignore = "requires jackd; starts a private dummy server, never the user's server"]
fn remote_client_resubscribes_after_a_jack_restart() {
    in_private_jack(
        "remote_client_resubscribes_after_a_jack_restart",
        "e2e-restart",
        |server| {
            let (jack, device) = Jackd::start(server, SampleRate::Hz96000);
            let mut rig = Rig::start(device);
            let vox = rig.add_vox();
            rig.set_fader(vox, FADER_DB);

            drop(jack);
            wait_for("the host to lose the clock", || {
                matches!(rig.host.status().clock, ClockStatus::Waiting { .. }).then_some(())
            });
            let (_jack, _) = Jackd::start(server, SampleRate::Hz96000);
            let status = wait_for("the host to restart on the new server", || {
                let status = rig.host.status();
                (matches!(status.clock, ClockStatus::Running(_))
                    && status.run != rig.run
                    && status.counters.blocks > 0)
                    .then_some(status)
            });
            rig.client.expect(|message| match message {
                EngineMessage::Hello(hello) if hello.run == status.run => Some(()),
                _ => None,
            });

            let (_, show) = subscribe(
                &mut rig.client,
                StateMode::Since {
                    run: rig.run,
                    revision: rig.revision,
                },
                rig.main,
            );
            let show = show.expect("a new run sends a snapshot");
            let channel = show.channels.iter().find(|channel| channel.id == vox);
            assert_eq!(channel.map(|channel| channel.fader_db), Some(FADER_DB));

            let probe = Probe::connect(&wait_for_clock(&rig.host));
            let gain = probe.gain_db();
            assert!(
                (gain - FADER_DB).abs() < TOLERANCE_DB,
                "gain was {gain} dB after the restart"
            );
            rig.await_main_meter(db(SINE_PEAK) + FADER_DB);
            drop(probe);
            rig.server.stop().unwrap();
            rig.host.shutdown();
        },
    );
}
