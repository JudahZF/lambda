//! A main and a backup host in one process, on loopback: each pairs with
//! the other as an operator would, the backup follows the main over the
//! remote-client link, refuses edits while it follows, and keeps following
//! when the main stops. The hand-over command works on the local socket.
//! Both run without a clock (a Tunnel show without Tunnel interfaces), in a
//! child process with a JACK server name that does not exist, so no test
//! touches the user's audio server.

#[allow(dead_code, reason = "this test starts no private jackd")]
mod support;

use std::net::Ipv4Addr;
use std::num::NonZeroU16;

use lambda_engine::store::ShowStore;
use lambda_host::redundancy::{Role, pair_peer};
use lambda_host::server::{Server, ServerConfig, local};
use lambda_host::tunnel::protect::Side;
use lambda_host::{Calibration, Host, Paths, Settings};
use lambda_model::{ClockSource, Edit, SampleRate, Show, ShowId, cbor};
use lambda_protocol::{
    EngineMessage, Failure, NotReady, RedundancyState, Request, Response, StateMode, Subscribe,
    Transaction,
};
use support::{DataRoot, TestClient, in_private_jack, wait_for};

const GROUP: NonZeroU16 = NonZeroU16::new(7).unwrap();

/// The role of `side` in the test group.
fn protected(side: Side, peer: String) -> Role {
    Role::Protected {
        group: GROUP,
        side,
        peer: Some(peer),
    }
}

/// A server for `host` on a loopback `port` (0: a free one), with the
/// local socket.
fn serve(host: &Host, paths: &Paths, settings: &Settings, port: u16) -> Server {
    let mut server = Server::start(
        host.hub(),
        ServerConfig {
            bind: Ipv4Addr::LOCALHOST,
            advertise: false,
            pairing: false,
            data_dir: paths.root().to_owned(),
            port,
            engine_name: settings.name.clone(),
            engine_id: settings.engine,
            web: None,
        },
    )
    .unwrap();
    server.listen_local().unwrap();
    server
}

/// The port of a free loopback socket, for an engine that starts later.
fn free_port() -> u16 {
    std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A data directory with `role` and a Tunnel show.
fn data(role: Role, name: &str) -> (DataRoot, Paths, Settings) {
    let root = DataRoot::new();
    let paths = Paths::open(&root.config(Calibration::Never).data).unwrap();
    let mut settings = Settings::load(&paths).unwrap();
    settings.role = role;
    settings.name = name.into();
    settings.workers = Some(NonZeroU16::MIN);
    settings.save(&paths).unwrap();
    let show = Show::new(
        ShowId::generate(),
        "Show",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    ShowStore::open(paths.shows())
        .unwrap()
        .write_running(&cbor::encode(&show))
        .unwrap();
    (root, paths, settings)
}

fn snapshot() -> Request {
    Request::Subscribe(Subscribe {
        state: StateMode::Snapshot,
        meters: Vec::new(),
        telemetry: false,
        midi: false,
        ..Subscribe::default()
    })
}

fn rename<L: support::Link>(client: &mut TestClient<L>, name: &str) -> Response {
    let Response::Subscribed(subscribed) = client.request(snapshot()) else {
        panic!("the subscription failed");
    };
    client.request(Request::Transaction(Transaction {
        base: subscribed.revision,
        edits: vec![Edit::RenameShow(name.into())],
    }))
}

fn show_name<L: support::Link>(client: &mut TestClient<L>) -> String {
    let Response::Subscribed(subscribed) = client.request(snapshot()) else {
        panic!("the subscription failed");
    };
    subscribed.snapshot.unwrap().name
}

/// Architecture section 8.8 and plan section 08, end to end on the
/// network link: the two engines pair with each other, the backup follows
/// the main's edits, reports its state, refuses client edits with
/// `NotInControl`, the main refuses a hand-over to a backup that is not
/// ready, and the loss of the main is not a takeover.
#[test]
fn a_backup_host_follows_its_main_over_the_network() {
    in_private_jack(
        "a_backup_host_follows_its_main_over_the_network",
        "backup",
        |_| {
            let backup_port = free_port();
            let (main_root, main_paths, main_settings) = data(
                protected(Side::Main, format!("127.0.0.1:{backup_port}")),
                "Main",
            );
            let main = Host::start(main_root.config(Calibration::Never)).unwrap();
            let mut main_server = serve(&main, &main_paths, &main_settings, 0);
            let address = format!("127.0.0.1:{}", main_server.local_addr().port());

            let (backup_root, backup_paths, mut backup_settings) =
                data(protected(Side::Backup, address), "Backup");
            backup_settings.port = backup_port;
            backup_settings.save(&backup_paths).unwrap();
            let backup = Host::start(backup_root.config(Calibration::Never)).unwrap();
            let mut backup_server = serve(&backup, &backup_paths, &backup_settings, backup_port);

            // The operator flow on each machine: `lambda-engine pair` on
            // one engine, then `lambda-engine pair-peer --code` on the
            // other.
            let code = local::open_pairing(main_paths.root(), &local::PairFor::Full)
                .unwrap()
                .code;
            pair_peer(&backup_paths, &backup_settings, code).unwrap();
            let code = local::open_pairing(backup_paths.root(), &local::PairFor::Full)
                .unwrap()
                .code;
            pair_peer(&main_paths, &main_settings, code).unwrap();

            let (mut operator, _) = TestClient::hello(main.attach());
            assert!(matches!(
                rename(&mut operator, "Followed"),
                Response::Accepted(_)
            ));
            let (mut client, _) = TestClient::hello(backup.attach());
            wait_for("the backup to follow the edit", || {
                (show_name(&mut client) == "Followed").then_some(())
            });
            let report = wait_for("the backup's ready state", || {
                backup
                    .status()
                    .redundancy
                    .filter(|report| report.not_ready == [NotReady::Inputs])
            });
            assert_eq!(report.state, RedundancyState::Following);
            assert_eq!(report.side, Side::Backup);
            assert_eq!(report.group, GROUP);
            client.expect(|message| match message {
                EngineMessage::Host(report) => report.redundancy.clone(),
                _ => None,
            });
            // The main can still hold an older status of the backup (for
            // example `[Syncing, Inputs]`) for a moment, so wait for the
            // status that the backup reports now.
            let report = wait_for("the main to see the backup's status", || {
                main.status()
                    .redundancy
                    .filter(|report| report.peer.as_deref() == Some(&[NotReady::Inputs]))
            });
            assert_eq!(report.state, RedundancyState::InControl);

            assert_eq!(
                rename(&mut client, "Edited on the backup"),
                Response::Failed(Failure::NotInControl)
            );

            // `lambda-engine hand-over` on each machine.
            assert!(matches!(
                local::hand_over(main_paths.root()),
                Err(local::LocalError::NotReady(reason)) if reason.contains("clock")
            ));
            assert!(matches!(
                local::hand_over(backup_paths.root()),
                Err(local::LocalError::NotInControl)
            ));

            // The main stops. The backup loses its link and keeps following.
            main_server.stop().unwrap();
            main.shutdown();
            let report = wait_for("the backup to see the main go", || {
                backup
                    .status()
                    .redundancy
                    .filter(|report| matches!(report.not_ready.first(), Some(NotReady::Link(_))))
            });
            assert_eq!(report.state, RedundancyState::Following);
            assert_eq!(
                rename(&mut client, "Edited on the backup"),
                Response::Failed(Failure::NotInControl)
            );
            assert_eq!(show_name(&mut client), "Followed");
            backup_server.stop().unwrap();
            backup.shutdown();
        },
    );
}
