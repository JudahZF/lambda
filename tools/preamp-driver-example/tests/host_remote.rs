//! A remote client on loopback turns two driver packages on, owns a
//! driver preamp, sets its gain and 48 V, and moves it to a spare, through
//! a real host whose data directory holds the example driver twice. The
//! host runs without a clock (a Tunnel show without Tunnel interfaces), in
//! a child process with a JACK server name that does not exist, so no test
//! touches the user's audio server.

#![allow(clippy::float_cmp, reason = "the box's gains are whole dB")]

#[allow(dead_code, reason = "this test needs no control line")]
mod install;
#[allow(dead_code, reason = "this test starts no private jackd")]
#[path = "../../../crates/lambda-host/tests/support/mod.rs"]
mod support;

use std::net::{Ipv4Addr, SocketAddr};
use std::num::NonZeroU16;

use install::{SCALE, install, target, writes};
use lambda_client::{FileStore, RemoteError, RemoteLink};
use lambda_engine::store::ShowStore;
use lambda_host::server::{Server, ServerConfig};
use lambda_host::{Calibration, Host, HostConfig, Paths, Settings};
use lambda_model::{
    ClockSource, Edit, IoChannel, Preamp, PreampId, PreampValue, PreampValues, SampleRate, Show,
    ShowId, cbor,
};
use lambda_protocol::{
    DriverState, EngineMessage, HostChange, HostReport, HostRequest, PreampReport, Request,
    Response, StateMode, Subscribe, Transaction,
};
use support::{DataRoot, TestClient, in_private_jack};

/// Plan P2, "Done when": `DriverSetting`, `DriverOn` and `StartDriver`
/// from a remote client; a gain set by the client is confirmed through the
/// driver process and reads back in the host report; the operator's 48 V
/// switches the box; a move to a spare moves this host's owner entry, and
/// the spare gets gain and pad but no 48 V.
#[test]
fn a_remote_client_drives_a_driver_preamp_and_moves_it_to_a_spare() {
    in_private_jack(
        "a_remote_client_drives_a_driver_preamp_and_moves_it_to_a_spare",
        "driver",
        |_| {
            let root = DataRoot::new();
            install(&root.0, "example");
            install(&root.0, "spare");
            let (host, mut server, mut client) = start(&root);

            turn_on(&mut client);
            assert!(matches!(
                client.request(Request::Host(HostRequest::StartDriver("none".into()))),
                Response::HostRefused(_)
            ));
            assert_eq!(
                client.request(Request::Host(HostRequest::StartDriver("example".into()))),
                Response::Done
            );

            let id = PreampId::generate();
            let values = PreampValues {
                gain_db: 30.0,
                pad: true,
                phantom: false,
                high_pass_hz: None,
            };
            commit(
                &mut client,
                vec![Edit::AddPreamp(Preamp {
                    id,
                    target: target("example", 0),
                    values: PreampValues::default(),
                    link: vec![IoChannel(0)],
                })],
            );
            commit(
                &mut client,
                vec![Edit::SetPreamp {
                    preamp: id,
                    value: PreampValue::Gain(30.0),
                }],
            );
            let first = preamp(&mut client, "example", |report| {
                report.state == Some(values)
            });
            assert!(first.owner);
            assert_eq!(first.inputs, [IoChannel(0)]);
            commit(
                &mut client,
                vec![Edit::SetPreamp {
                    preamp: id,
                    value: PreampValue::Phantom(true),
                }],
            );
            preamp(&mut client, "example", |report| {
                report.state.is_some_and(|state| state.phantom)
            });

            commit(
                &mut client,
                vec![Edit::MovePreamp {
                    preamp: id,
                    target: target("spare", 0),
                }],
            );
            let spare = preamp(&mut client, "spare", |report| {
                report.owner && report.state == Some(values)
            });
            assert_eq!(spare.phantom_differs, Some(true), "48 V stays off");
            let Response::HostSettings { settings, .. } =
                client.request(Request::Host(HostRequest::Read))
            else {
                panic!("no settings");
            };
            assert_eq!(settings.preamp_owner, [target("spare", 0)]);
            let spare_writes = writes(&root.0, "spare");
            assert!(!spare_writes.is_empty(), "gain and pad");
            assert!(spare_writes.iter().all(|write| !write.phantom), "no 48 V");

            drop(client);
            server.stop().unwrap();
            host.shutdown();
        },
    );
}

/// Turns both drivers on at the test's time scale, makes this engine the
/// owner of input 0 of "example", and waits until both drivers run. The
/// host hashes a package off its control thread: the hash is in the
/// settings once the driver starts, not in the answer to the change.
fn turn_on(client: &mut TestClient<RemoteLink>) {
    client.expect(|message| report(message).filter(|report| report.drivers.len() == 2));
    let mut changes = Vec::new();
    for name in ["example", "spare"] {
        changes.push(HostChange::DriverSetting {
            name: name.into(),
            key: "time-scale".into(),
            value: SCALE.to_string(),
        });
        changes.push(HostChange::DriverOn {
            name: name.into(),
            on: true,
        });
    }
    changes.push(HostChange::PreampOwner(vec![target("example", 0)]));
    let Response::HostSettings { settings, .. } =
        client.request(Request::Host(HostRequest::Change(changes)))
    else {
        panic!("the driver settings were refused");
    };
    assert_eq!(settings.drivers.len(), 2);
    client.expect(|message| {
        report(message).filter(|report| {
            report.drivers.len() == 2
                && (report.drivers.iter()).all(|driver| driver.state == DriverState::Running)
        })
    });
    let Response::HostSettings { settings, .. } = client.request(Request::Host(HostRequest::Read))
    else {
        panic!("no settings");
    };
    assert!(settings.drivers.iter().all(|driver| driver.on.is_some()));
}

fn report(message: &EngineMessage) -> Option<HostReport> {
    match message {
        EngineMessage::Host(report) => Some((**report).clone()),
        _ => None,
    }
}

/// Waits for a host report in which input 0 of `driver` passes `ready`.
fn preamp(
    client: &mut TestClient<RemoteLink>,
    driver: &str,
    ready: impl Fn(&PreampReport) -> bool,
) -> PreampReport {
    let target = target(driver, 0);
    client.expect(|message| {
        report(message)?
            .preamps
            .into_iter()
            .find(|report| report.target == target && ready(report))
    })
}

/// Commits `edits` as one transaction on the current revision.
fn commit(client: &mut TestClient<RemoteLink>, edits: Vec<Edit>) {
    let Response::Subscribed(subscribed) = client.request(Request::Subscribe(Subscribe {
        state: StateMode::Snapshot,
        ..Subscribe::default()
    })) else {
        panic!("the subscription failed");
    };
    let answer = client.request(Request::Transaction(Transaction {
        base: subscribed.revision,
        edits,
    }));
    assert!(
        matches!(answer, Response::Accepted(_) | Response::Committed(_)),
        "{answer:?}"
    );
}

/// A clockless host on `root` whose drivers run 10 times faster, its
/// server on loopback, and a remote client that has paired and said hello.
fn start(root: &DataRoot) -> (Host, Server, TestClient<RemoteLink>) {
    let config = root.config(Calibration::Never);
    let paths = Paths::open(&config.data).unwrap();
    let mut settings = Settings::load(&paths).unwrap();
    settings.workers = Some(NonZeroU16::MIN);
    settings.save(&paths).unwrap();
    let show = Show::new(
        ShowId::generate(),
        "Drivers",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    ShowStore::open(paths.shows())
        .unwrap()
        .write_running(&cbor::encode(&show))
        .unwrap();
    let host = Host::start(HostConfig {
        driver_time_scale: SCALE,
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
            engine_name: "Driver test".into(),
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
