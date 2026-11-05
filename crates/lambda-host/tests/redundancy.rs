//! A main and a backup host in one process, on loopback: the backup pairs
//! with the main as an operator would, follows it over the remote-client
//! link, refuses edits on standby, and stays on standby when the main
//! stops. Both run without a clock (a Tunnel show without Tunnel
//! interfaces), in a child process with a JACK server name that does not
//! exist, so no test touches the user's audio server.

#[allow(dead_code, reason = "this test starts no private jackd")]
mod support;

use std::net::Ipv4Addr;
use std::num::NonZeroU16;

use lambda_engine::store::ShowStore;
use lambda_host::redundancy::{Role, pair_main};
use lambda_host::server::{Server, ServerConfig, local};
use lambda_host::{Calibration, Host, Paths, Settings};
use lambda_model::{ClockSource, Edit, SampleRate, Show, ShowId, cbor};
use lambda_protocol::{
    EngineMessage, Failure, NotReady, RedundancyState, Request, Response, StateMode, Subscribe,
    Transaction,
};
use support::{DataRoot, TestClient, in_private_jack, wait_for};

const GROUP: NonZeroU16 = NonZeroU16::new(7).unwrap();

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
/// network link: a paired backup follows the main's edits, reports its
/// state, refuses client edits with `NotInControl`, and the loss of the
/// main is not a takeover.
#[test]
fn a_backup_host_follows_its_main_over_the_network() {
    in_private_jack(
        "a_backup_host_follows_its_main_over_the_network",
        "backup",
        |_| {
            let (main_root, main_paths, main_settings) = data(Role::Main { group: GROUP }, "Main");
            let main = Host::start(main_root.config(Calibration::Never)).unwrap();
            let mut server = Server::start(
                main.hub(),
                ServerConfig {
                    bind: Ipv4Addr::LOCALHOST,
                    advertise: false,
                    pairing: false,
                    data_dir: main_paths.root().to_owned(),
                    port: 0,
                    engine_name: main_settings.name.clone(),
                    engine_id: main_settings.engine,
                },
            )
            .unwrap();
            server.listen_local().unwrap();
            let address = format!("127.0.0.1:{}", server.local_addr().port());

            // The operator flow: `lambda-engine pair` on the main, then
            // `lambda-engine pair-main --code` on the backup.
            let (backup_root, backup_paths, backup_settings) = data(
                Role::Backup {
                    group: GROUP,
                    main: address,
                },
                "Backup",
            );
            let code = local::open_pairing(main_paths.root()).unwrap().code;
            pair_main(&backup_paths, &backup_settings, code).unwrap();
            let backup = Host::start(backup_root.config(Calibration::Never)).unwrap();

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
            assert_eq!(report.state, RedundancyState::Standby);
            assert_eq!(report.group, GROUP);
            client.expect(|message| match message {
                EngineMessage::Host(report) => report.redundancy.clone(),
                _ => None,
            });
            assert_eq!(
                main.status().redundancy.unwrap().state,
                RedundancyState::Main
            );

            assert_eq!(
                rename(&mut client, "Edited on the backup"),
                Response::Failed(Failure::NotInControl)
            );

            // The main stops. The backup loses its link and stays on standby.
            server.stop().unwrap();
            main.shutdown();
            let report = wait_for("the backup to see the main go", || {
                backup
                    .status()
                    .redundancy
                    .filter(|report| matches!(report.not_ready.first(), Some(NotReady::Link(_))))
            });
            assert_eq!(report.state, RedundancyState::Standby);
            assert_eq!(
                rename(&mut client, "Edited on the backup"),
                Response::Failed(Failure::NotInControl)
            );
            assert_eq!(show_name(&mut client), "Followed");
            backup.shutdown();
        },
    );
}
