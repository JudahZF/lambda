//! Host tests against a private JACK server (see `support`).
#![cfg(target_os = "linux")]

mod support;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use lambda_client::{FileStore, RemoteError, RemoteLink};
use lambda_host::audio::{ClockError, ClockInfo};
use lambda_host::host::{CHECK_INTERVAL, ClockStatus, CostSource};
use lambda_host::server::{Server, ServerConfig};
use lambda_host::{Calibration, Host};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, Edit, InputPatch, IoChannel,
    OutputPatch, OutputSource, SampleRate, SourceSide, StripRef, Tap, Width,
};
use lambda_protocol::{
    ClientHello, ClientMessage, EngineMessage, HostChange, HostEffect, HostRequest,
    PROTOCOL_VERSION, Request, Response, StateMode, Subscribe, Transaction,
};
use quanta_audio_io::{AudioBlock, Callback, Stream, StreamConfig};
use support::{DataRoot, Jackd, PERIOD, TestClient, in_private_jack, wait_for, wait_for_clock};

const NONE: u64 = u64::MAX;

fn running_clock(host: &Host) -> Option<ClockInfo> {
    match host.status().clock {
        ClockStatus::Running(info) => Some(info),
        ClockStatus::Waiting { .. } => None,
    }
}

/// Input 1 to a mono channel, to a mono main bus, to output 1.
fn passthrough() -> Vec<Edit> {
    let channel = Channel::new(ChannelId::generate(), "In 1", Width::Mono);
    let bus = Bus::new(
        BusId::generate(),
        BusPreset::Main,
        Width::Mono,
        BusProfile::In32,
    );
    vec![
        Edit::AddBus {
            bus: bus.clone(),
            at: 0,
        },
        Edit::AddChannel {
            channel: channel.clone(),
            at: 0,
        },
        Edit::AddSend {
            from: StripRef::Channel(channel.id),
            send: BusSend::new(bus.id, Tap::PostFader),
        },
        Edit::PatchInput(InputPatch {
            channel: channel.id,
            side: SourceSide::A,
            input: IoChannel(0),
        }),
        Edit::PatchOutput(OutputPatch {
            source: OutputSource::Bus(bus.id),
            output: IoChannel(0),
            group: None,
        }),
    ]
}

/// The probe's view of one impulse, in its own sample times.
struct Impulse {
    armed: AtomicBool,
    sent: AtomicU64,
    received: AtomicU64,
}

/// A second JACK client: sends one impulse and finds it in its input.
struct Probe(Arc<Impulse>);

impl Callback for Probe {
    fn process(&mut self, mut block: AudioBlock<'_>) {
        let impulse = &*self.0;
        let time = block.sample_time();
        if impulse.sent.load(Ordering::Acquire) != NONE
            && impulse.received.load(Ordering::Acquire) == NONE
            && let Some(frame) = block
                .input(0)
                .and_then(|input| input.iter().position(|&sample| sample > 0.5))
        {
            impulse
                .received
                .store(time + frame as u64, Ordering::Release);
        }
        if impulse.armed.swap(false, Ordering::AcqRel)
            && let Some(output) = block.output(0)
        {
            output[0] = 1.0;
            impulse.sent.store(time, Ordering::Release);
        }
    }
}

/// The host runs on a JACK clock. An attached client says hello,
/// subscribes, commits a pass-through and receives its delta. A second JACK
/// client then measures the round trip: the declared engine latency plus
/// one JACK period, because the client graph is a cycle and JACK delays
/// its feedback edge by one period.
#[test]
#[ignore = "requires jackd; starts a private dummy server, never the user's server"]
fn jack_clock_passes_audio_at_the_declared_latency() {
    in_private_jack(
        "jack_clock_passes_audio_at_the_declared_latency",
        "latency",
        |server| {
            let (_jack, device) = Jackd::start(server, SampleRate::Hz96000);
            let data = DataRoot::new();
            let paths =
                lambda_host::Paths::open(&lambda_host::DataDir::At(data.0.clone())).unwrap();
            let store = lambda_engine::store::ShowStore::open(paths.shows()).unwrap();
            let show = lambda_model::Show::new(
                lambda_model::ShowId::generate(),
                "Calibration",
                SampleRate::Hz96000,
                lambda_model::ClockSource::Local(device),
            );
            store
                .write_running(&lambda_model::cbor::encode(&show))
                .unwrap();
            let host = Host::start(data.config(Calibration::Never)).unwrap();
            let info = wait_for_clock(&host);
            assert_eq!(info.rate, SampleRate::Hz96000);
            let status = host.status();
            assert!(status.helpers.iter().all(|helper| *helper == status.lead));
            assert_eq!(u32::from(info.block.get()), PERIOD);

            let (mut client, _) = TestClient::hello(host.attach());
            let subscribed = client.request(Request::Subscribe(Subscribe {
                state: StateMode::Snapshot,
                meters: Vec::new(),
                telemetry: false,
                midi: false,
                ..Subscribe::default()
            }));
            let Response::Subscribed(subscribed) = subscribed else {
                panic!("subscribe failed: {subscribed:?}");
            };
            let response = client.request(Request::Transaction(Transaction {
                base: subscribed.revision,
                edits: passthrough(),
            }));
            let Response::Accepted(accepted) = response else {
                panic!("the pass-through was not accepted: {response:?}");
            };
            client.expect(|message| match message {
                EngineMessage::Delta(delta) if delta.revision == accepted.revision => Some(()),
                _ => None,
            });

            let impulse = Arc::new(Impulse {
                armed: AtomicBool::new(false),
                sent: AtomicU64::new(NONE),
                received: AtomicU64::new(NONE),
            });
            let mut probe = Stream::open(
                StreamConfig {
                    sample_rate: 96_000,
                    frames_per_buffer: PERIOD,
                    input_channels: 1,
                    output_channels: 1,
                    auto_connect: false,
                    ..StreamConfig::default()
                },
                Probe(Arc::clone(&impulse)),
            )
            .unwrap();
            let ports = probe.port_names().clone();
            probe
                .connect(&ports.outputs[0], &info.ports.inputs[0])
                .unwrap();
            probe
                .connect(&info.ports.outputs[0], &ports.inputs[0])
                .unwrap();
            probe.start().unwrap();
            // A new path fades in; let it settle before the impulse.
            thread::sleep(Duration::from_millis(300));
            impulse.armed.store(true, Ordering::Release);
            let received = wait_for("the impulse", || {
                Some(impulse.received.load(Ordering::Acquire)).filter(|&time| time != NONE)
            });
            let round_trip = received - impulse.sent.load(Ordering::Acquire);
            assert_eq!(
                round_trip,
                u64::from(accepted.latency + PERIOD),
                "declared latency {} frames",
                accepted.latency
            );
            drop(probe);
            host.shutdown();
        },
    );
}

/// A lost JACK server fails the stream. The host keeps the engine without a
/// clock, opens a new server with the same name when it appears, and greets
/// the client again with a new run ID.
#[test]
#[ignore = "requires jackd; starts a private dummy server, never the user's server"]
fn host_restarts_when_the_jack_server_returns() {
    in_private_jack(
        "host_restarts_when_the_jack_server_returns",
        "restart",
        |server| {
            let (jack, _) = Jackd::start(server, SampleRate::Hz96000);
            let data = DataRoot::new();
            let host = Host::start(data.config(Calibration::Never)).unwrap();
            wait_for_clock(&host);
            let (mut client, first) = TestClient::hello(host.attach());

            drop(jack);
            wait_for("the host to lose the clock", || {
                let status = host.status();
                matches!(status.clock, ClockStatus::Waiting { .. }).then_some(())
            });

            let (_jack, _) = Jackd::start(server, SampleRate::Hz96000);
            let status = wait_for("the host to restart on the new server", || {
                let status = host.status();
                let blocks = status.counters.blocks;
                (running_clock(&host).is_some() && status.run != first && blocks > 0)
                    .then_some(status)
            });
            client.expect(|message| match message {
                EngineMessage::Hello(hello) if hello.run == status.run => Some(()),
                _ => None,
            });
            host.shutdown();
        },
    );
}

/// A show rate change commits and restarts the engine. On a server at the
/// old rate, the engine waits without a clock and names the rate mismatch,
/// with no restart loop. A server at the new rate then runs it, and the
/// client gets a hello for each new run.
#[test]
#[ignore = "requires jackd; starts a private dummy server, never the user's server"]
fn show_rate_change_needs_a_clock_at_the_new_rate() {
    in_private_jack(
        "show_rate_change_needs_a_clock_at_the_new_rate",
        "rate",
        |server| {
            let (jack, _) = Jackd::start(server, SampleRate::Hz48000);
            let data = DataRoot::new();
            let host = Host::start(data.config(Calibration::Never)).unwrap();
            assert_eq!(wait_for_clock(&host).rate, SampleRate::Hz48000);
            let (mut client, first) = TestClient::hello(host.attach());
            let response = client.request(Request::Transaction(Transaction {
                base: lambda_protocol::Revision(0),
                edits: passthrough(),
            }));
            let Response::Accepted(accepted) = response else {
                panic!("the pass-through was not accepted: {response:?}");
            };
            let response = client.request(Request::Transaction(Transaction {
                base: accepted.revision,
                edits: vec![Edit::SetRate(SampleRate::Hz96000)],
            }));
            assert!(
                matches!(response, Response::Accepted(_)),
                "the rate change was not accepted: {response:?}"
            );

            let waiting = wait_for("the host to name the rate mismatch", || {
                let status = host.status();
                match &status.clock {
                    ClockStatus::Waiting { error, .. } => matches!(
                        **error,
                        ClockError::RateMismatch {
                            clock: SampleRate::Hz48000,
                            show: SampleRate::Hz96000,
                        }
                    )
                    .then_some(status),
                    ClockStatus::Running(_) => None,
                }
            });
            assert_eq!(waiting.plan.rate, SampleRate::Hz96000);
            client.expect(|message| match message {
                EngineMessage::Hello(hello) if hello.run == waiting.run => Some(()),
                _ => None,
            });
            assert_ne!(waiting.run, first);
            thread::sleep(CHECK_INTERVAL * 3);
            let status = host.status();
            assert_eq!(status.restarts, waiting.restarts, "the host must not loop");
            assert!(running_clock(&host).is_none());

            drop(jack);
            let (_jack, _) = Jackd::start(server, SampleRate::Hz96000);
            let status = wait_for("the host to run at the new rate", || {
                let status = host.status();
                (running_clock(&host).is_some_and(|info| info.rate == SampleRate::Hz96000)
                    && status.counters.blocks > 0)
                    .then_some(status)
            });
            assert!(status.unadmitted.is_none());
            client.expect(|message| match message {
                EngineMessage::Hello(hello) if hello.run == status.run => Some(()),
                _ => None,
            });
            let Response::Subscribed(subscribed) = client.request(Request::Subscribe(Subscribe {
                state: StateMode::Snapshot,
                meters: Vec::new(),
                telemetry: false,
                midi: false,
                ..Subscribe::default()
            })) else {
                panic!("subscribe failed");
            };
            let show = subscribed.snapshot.unwrap();
            assert_eq!(show.rate, SampleRate::Hz96000);
            // The first show has the starter's channels; the pass-through
            // channel shows that the edits survive the restart.
            assert!(show.channels.iter().any(|channel| channel.name == "In 1"));
            host.shutdown();
        },
    );
}

/// The first start on a clock measures and stores a cost table; the next
/// start with the same rate, block and pool reuses it.
#[test]
#[ignore = "requires jackd; starts a private dummy server, never the user's server"]
fn calibration_is_stored_and_reused() {
    in_private_jack(
        "calibration_is_stored_and_reused",
        "calibration",
        |server| {
            let (_jack, _) = Jackd::start(server, SampleRate::Hz96000);
            let data = DataRoot::new();

            let host = Host::start(data.config(Calibration::IfMissing)).unwrap();
            wait_for_clock(&host);
            assert_eq!(host.status().costs, CostSource::Measured);
            let tables = fs::read_dir(host.paths().calibration()).unwrap().count();
            assert_eq!(tables, 1);
            host.shutdown();

            let host = Host::start(data.config(Calibration::IfMissing)).unwrap();
            wait_for_clock(&host);
            assert_eq!(host.status().costs, CostSource::Stored);
            host.shutdown();
        },
    );
}

/// A stored cost table that is far too high (as on the first Mac run)
/// warns without muting. `MeasureCosts` replaces it with a new table.
#[test]
#[ignore = "requires jackd; starts a private dummy server, never the user's server"]
fn measuring_again_replaces_a_wrong_table_and_clears_the_warning() {
    in_private_jack(
        "measuring_again_replaces_a_wrong_table_and_clears_the_warning",
        "remeasure",
        |server| {
            let (_jack, device) = Jackd::start(server, SampleRate::Hz96000);
            let data = DataRoot::new();
            // One channel: a debug build's measured costs admit it.
            let paths =
                lambda_host::Paths::open(&lambda_host::DataDir::At(data.0.clone())).unwrap();
            let store = lambda_engine::store::ShowStore::open(paths.shows()).unwrap();
            let mut show = lambda_model::Show::new(
                lambda_model::ShowId::generate(),
                "One channel",
                SampleRate::Hz96000,
                lambda_model::ClockSource::Local(device),
            );
            show.channels
                .push(Channel::new(ChannelId::generate(), "Vox", Width::Mono));
            store
                .write_running(&lambda_model::cbor::encode(&show))
                .unwrap();
            let host = Host::start(data.config(Calibration::IfMissing)).unwrap();
            wait_for_clock(&host);
            assert_eq!(host.status().costs, CostSource::Measured);
            assert!(
                host.status()
                    .unadmitted
                    .is_none_or(|reasons| reasons.is_empty()),
                "a measured table admits the show"
            );
            let table = fs::read_dir(host.paths().calibration())
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            host.shutdown();
            // Every op missing: each costs the unknown time.
            let good = lambda_engine::cost::CostModel::decode(&fs::read(&table).unwrap()).unwrap();
            let wrong = lambda_engine::cost::CostModel::measured(
                good.rate(),
                good.block(),
                std::collections::HashMap::new(),
                Vec::new(),
            )
            .encode();
            fs::write(&table, &wrong).unwrap();

            let host = Host::start(data.config(Calibration::IfMissing)).unwrap();
            wait_for_clock(&host);
            assert_eq!(host.status().costs, CostSource::Stored);
            assert!(host.status().unadmitted.is_none());
            let over_budget = || {
                let link = host.attach();
                link.send(ClientMessage::Hello(ClientHello {
                    version: PROTOCOL_VERSION,
                    token: None,
                }))
                .unwrap();
                wait_for("the DSP load", || {
                    match link.recv_timeout(Duration::from_millis(100)).unwrap() {
                        Some(EngineMessage::Capabilities(cap)) => {
                            Some(cap.budget.load.used_ns > cap.budget.load.budget_ns)
                        }
                        _ => None,
                    }
                })
            };
            assert!(over_budget());
            let (mut client, _) = TestClient::hello(host.attach());
            let answer = client.request(Request::Host(HostRequest::MeasureCosts));
            assert_eq!(answer, Response::Done);
            // A debug build measures for minutes.
            support::wait_long("a measured session", Duration::from_mins(15), || {
                let status = host.status();
                (status.costs == CostSource::Measured).then_some(status)
            });
            assert!(
                host.status()
                    .unadmitted
                    .is_none_or(|reasons| reasons.is_empty()),
                "the new table admits the show"
            );
            assert!(!over_budget());
            assert_ne!(fs::read(&table).unwrap(), wrong, "the stored table is new");
            host.shutdown();
        },
    );
}

/// The capabilities name the channels of the open device: its JACK ports,
/// as the clock has them.
#[test]
#[ignore = "requires jackd; starts a private dummy server, never the user's server"]
fn capabilities_name_the_ports_of_the_open_device() {
    in_private_jack(
        "capabilities_name_the_ports_of_the_open_device",
        "names",
        |server| {
            let (_jack, device) = Jackd::start(server, SampleRate::Hz96000);
            let data = DataRoot::new();
            let host = Host::start(data.config(Calibration::Never)).unwrap();
            let info = wait_for_clock(&host);
            assert!(!info.ports.inputs.is_empty() && !info.ports.outputs.is_empty());
            let client = host.attach();
            client
                .send(ClientMessage::Hello(ClientHello {
                    version: PROTOCOL_VERSION,
                    token: None,
                }))
                .unwrap();
            let capabilities = wait_for("the capabilities", || {
                match client.recv_timeout(Duration::from_millis(100)).unwrap() {
                    Some(EngineMessage::Capabilities(capabilities)) => Some(capabilities),
                    _ => None,
                }
            });
            let backend = capabilities
                .backends
                .iter()
                .find(|backend| backend.name == device)
                .expect("the JACK device is a backend");
            assert_eq!(backend.input_names, info.ports.inputs);
            assert_eq!(backend.output_names, info.ports.outputs);
            host.shutdown();
        },
    );
}

/// A remote client reads the host settings over the real server on
/// loopback, and changes them: the name is saved for the next start, and
/// a new block size of the local device starts a new session.
#[test]
#[ignore = "requires jackd; starts a private dummy server, never the user's server"]
fn a_remote_client_reads_and_changes_the_host_settings() {
    in_private_jack(
        "a_remote_client_reads_and_changes_the_host_settings",
        "settings",
        |server| {
            let (_jack, _) = Jackd::start(server, SampleRate::Hz96000);
            let data = DataRoot::new();
            let host = Host::start(data.config(Calibration::Never)).unwrap();
            wait_for_clock(&host);
            let mut server = Server::start(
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
            let address = std::net::SocketAddr::from((
                std::net::Ipv4Addr::LOCALHOST,
                server.local_addr().port(),
            ));
            let store = FileStore::new(data.0.join("client"));
            let first = RemoteLink::connect(address, None, "Settings", &store);
            assert!(matches!(first, Err(RemoteError::PairingRequired)));
            let prompt = server
                .recv_pairing_timeout(support::TIMEOUT)
                .expect("the server shows a pairing code");
            // The operator gives the code full access in the prompt.
            server
                .set_pairing_access(lambda_protocol::Access::Full)
                .unwrap();
            let link = RemoteLink::connect(address, Some(prompt.code), "Settings", &store).unwrap();
            let (mut client, run) = TestClient::hello(link);

            let Response::HostSettings { settings, effects } =
                client.request(Request::Host(HostRequest::Read))
            else {
                panic!("a read answers the settings");
            };
            assert!(effects.is_empty());
            assert_eq!(settings.name, "Lambda");
            assert_eq!(settings.block, lambda_host::audio::DEFAULT_FRAMES);

            let response = client.request(Request::Host(HostRequest::Change(vec![
                HostChange::Name("Remote rack".into()),
                HostChange::Block(128),
            ])));
            let Response::HostSettings { settings, effects } = response else {
                panic!("the change was not saved: {response:?}");
            };
            assert_eq!(effects, [HostEffect::NextStart, HostEffect::NewSession]);
            assert_eq!(
                (settings.name.as_str(), settings.block),
                ("Remote rack", 128)
            );
            let saved = lambda_host::Settings::load(host.paths()).unwrap();
            assert_eq!(
                (saved.name.as_str(), saved.block.get()),
                ("Remote rack", 128)
            );
            client.expect(|message| match message {
                EngineMessage::Hello(hello) if hello.run != run => Some(()),
                _ => None,
            });
            server.stop().unwrap();
            host.shutdown();
        },
    );
}
