//! A remote client on loopback owns a fake preamp, sets its gain and reads
//! the device's true value in the host report. The host runs without a
//! clock (a Tunnel show without Tunnel interfaces), in a child process with
//! a JACK server name that does not exist, so no test touches the user's
//! audio server.

#![allow(clippy::float_cmp, reason = "the fake device's values are exact")]

#[allow(dead_code, reason = "this test starts no private jackd")]
mod support;

use std::net::{Ipv4Addr, SocketAddr};
use std::num::NonZeroU16;
use std::time::Duration;

use lambda_client::{FileStore, RemoteError, RemoteLink};
use lambda_engine::store::ShowStore;
use lambda_host::preamp::{FakePreamps, fake_target};
use lambda_host::server::{Server, ServerConfig};
use lambda_host::{Calibration, Host, HostConfig, Paths, Settings};
use lambda_model::{
    ClockSource, Edit, IoChannel, Preamp, PreampId, PreampValue, PreampValues, SampleRate, Show,
    ShowId, cbor,
};
use lambda_protocol::{
    EngineMessage, HostChange, HostRequest, InputOffset, Request, Response, StateMode, Subscribe,
    Transaction,
};
use support::{DataRoot, TestClient, in_private_jack};

/// Architecture section 8.10 end to end: the owner setting through
/// `HostRequest::Change`, the gain through a transaction, the clamped true
/// value through the host report. The show keeps the value that was set.
#[test]
fn a_remote_client_sets_a_preamp_gain_and_reads_the_true_value() {
    in_private_jack(
        "a_remote_client_sets_a_preamp_gain_and_reads_the_true_value",
        "preamp",
        |_| {
            let root = DataRoot::new();
            let device = FakePreamps::with_ramp(2, Duration::ZERO);
            let (host, mut server, mut client) = start(&root, &device);

            let owner = HostChange::PreampOwner(vec![fake_target(0)]);
            let Response::HostSettings { settings, .. } =
                client.request(Request::Host(HostRequest::Change(vec![owner])))
            else {
                panic!("the owner setting was refused");
            };
            assert_eq!(settings.preamp_owner, [fake_target(0)]);

            let Response::Subscribed(subscribed) = client.request(Request::Subscribe(Subscribe {
                state: StateMode::Snapshot,
                ..Subscribe::default()
            })) else {
                panic!("the subscription failed");
            };
            let id = PreampId::generate();
            let edits = vec![
                Edit::AddPreamp(Preamp {
                    id,
                    target: fake_target(0),
                    values: PreampValues::default(),
                    link: Vec::new(),
                }),
                Edit::SetPreamp {
                    preamp: id,
                    value: PreampValue::Gain(75.0),
                },
            ];
            assert!(matches!(
                client.request(Request::Transaction(Transaction {
                    base: subscribed.revision,
                    edits,
                })),
                Response::Accepted(_)
            ));
            let report = client.expect(|message| match message {
                EngineMessage::Host(report) => report
                    .preamps
                    .first()
                    .filter(|preamp| preamp.state.is_some_and(|state| state.gain_db == 68.6))
                    .cloned(),
                _ => None,
            });
            assert!(report.owner);
            assert_eq!(report.inputs, [lambda_model::IoChannel(0)]);
            assert_eq!(device.values(0).map(|values| values.gain_db), Some(68.6));

            let Response::Subscribed(subscribed) = client.request(Request::Subscribe(Subscribe {
                state: StateMode::Snapshot,
                ..Subscribe::default()
            })) else {
                panic!("the subscription failed");
            };
            let show = subscribed.snapshot.unwrap();
            assert_eq!(show.preamp(id).unwrap().values.gain_db, 75.0);

            drop(client);
            server.stop().unwrap();
            host.shutdown();
        },
    );
}

/// Plan F2 end to end: another controller steps the gain of a preamp that
/// this engine does not own; the host report gives the input's offset.
/// `ClearCompensation` takes it away.
#[test]
fn a_step_by_another_controller_shows_an_offset_until_it_is_cleared() {
    in_private_jack(
        "a_step_by_another_controller_shows_an_offset_until_it_is_cleared",
        "compensation",
        |_| {
            let root = DataRoot::new();
            let device = FakePreamps::with_ramp(2, Duration::ZERO);
            let (host, mut server, mut client) = start(&root, &device);
            device.step_gain(1, 6.0, 4_800);
            let offsets = client.expect(|message| match message {
                EngineMessage::Host(report) => report
                    .compensation
                    .as_ref()
                    .map(|compensation| compensation.offsets.clone()),
                _ => None,
            });
            assert_eq!(
                offsets,
                [InputOffset {
                    input: IoChannel(1),
                    db: -6.0
                }]
            );
            assert_eq!(
                client.request(Request::Host(HostRequest::ClearCompensation(IoChannel(1)))),
                Response::Done
            );
            client.expect(|message| match message {
                EngineMessage::Host(report) => report.compensation.is_none().then_some(()),
                _ => None,
            });

            drop(client);
            server.stop().unwrap();
            host.shutdown();
        },
    );
}

/// A clockless host on `root` with the fake `device`, its server on
/// loopback, and a remote client that has paired and said hello.
fn start(root: &DataRoot, device: &FakePreamps) -> (Host, Server, TestClient<RemoteLink>) {
    let config = root.config(Calibration::Never);
    let paths = Paths::open(&config.data).unwrap();
    let mut settings = Settings::load(&paths).unwrap();
    settings.workers = Some(NonZeroU16::MIN);
    settings.save(&paths).unwrap();
    let show = Show::new(
        ShowId::generate(),
        "Preamps",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    ShowStore::open(paths.shows())
        .unwrap()
        .write_running(&cbor::encode(&show))
        .unwrap();
    let host = Host::start(HostConfig {
        fake_preamps: Some(device.clone()),
        ..config
    })
    .unwrap();
    let server = Server::start(
        host.hub(),
        ServerConfig {
            bind: Ipv4Addr::LOCALHOST,
            advertise: false,
            pairing: true,
            data_dir: root.0.join("server"),
            port: 0,
            engine_name: "Preamp test".into(),
            engine_id: settings.engine,
            web: None,
        },
    )
    .unwrap();
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, server.local_addr().port()));
    let store = FileStore::new(root.0.join("client"));
    assert!(matches!(
        RemoteLink::connect(address, None, "Operator", &store),
        Err(RemoteError::PairingRequired)
    ));
    let code = server.recv_pairing_timeout(support::TIMEOUT).unwrap().code;
    // The operator gives the code full access in the prompt.
    server
        .set_pairing_access(lambda_protocol::Access::Full)
        .unwrap();
    let link = RemoteLink::connect(address, Some(code), "Operator", &store).unwrap();
    let (client, _) = TestClient::hello(link);
    (host, server, client)
}
