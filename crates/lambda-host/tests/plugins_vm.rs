//! A Windows plug-in rack in the real host, routed to the Windows plug-in VM
//! (`plans/2026-11-06-windows-plugin-vm.html`), on a private JACK server.
//!
//! It needs the phase V0 VM in agent mode with the Lambda test plug-in
//! (`tools/vm-v0`, `V0_MODE=agent`): `LAMBDA_TEST_VM_DIR` names its directory.
//! The host gets no local plug-in helpers, so the VM is its only plug-in
//! runtime.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
mod support;

use std::ffi::OsString;
use std::time::{Duration, Instant};

use lambda_host::plugin_settings::{PluginSettings, parse_row};
use lambda_host::{Calibration, Host, HostConfig, Paths};
use lambda_model::{
    Channel, ChannelId, ClockSource, Edit, FxId, FxInstance, InsertCount, InsertSlot,
    PluginPlatform, PluginRef, SampleRate, Show, ShowId, StripRef, Width,
};
use lambda_protocol::{
    PluginRequest, RackState, Request, Response, RuntimeKind, StateMode, Subscribe, Transaction,
};
use support::{DataRoot, Jackd, TestClient, in_private_jack_with, wait_for_clock, wait_long};

const PERIOD: u32 = 128;
const START: Duration = Duration::from_mins(2);

fn empty_show(device: String) -> Show {
    Show::new(
        ShowId::generate(),
        "VM racks",
        SampleRate::Hz48000,
        ClockSource::Local(device),
    )
}

#[test]
#[ignore = "requires jackd and the phase V0 VM in agent mode (LAMBDA_TEST_VM_DIR)"]
fn a_windows_rack_runs_in_the_vm_through_the_whole_host() {
    let vm_dir = std::env::var_os("LAMBDA_TEST_VM_DIR").expect("LAMBDA_TEST_VM_DIR is not set");
    let helpers = std::env::temp_dir().join(format!("lambda-vm-helpers-{}", std::process::id()));
    std::fs::create_dir_all(&helpers).unwrap();
    // The V0 VM: two ports, one Windows vCPU, any D: image.
    let env: Vec<(&'static str, OsString)> = vec![
        ("LAMBDA_VM_RUN", vm_dir),
        ("LAMBDA_VM_PORTS", "2".into()),
        ("LAMBDA_VM_WINDOWS_VCPUS", "1".into()),
    ];
    in_private_jack_with(
        "a_windows_rack_runs_in_the_vm_through_the_whole_host",
        "vm-racks",
        &env,
        |server| {
            let (_jack, device) = Jackd::start_with(server, SampleRate::Hz48000, PERIOD);
            let data = DataRoot::new();
            let paths = Paths::open(&lambda_host::DataDir::At(data.0.clone())).unwrap();
            // No plug-in cores: a show with only VM racks needs none.
            PluginSettings {
                table: Some(vec![parse_row("windows-vm:128:300").unwrap()]),
                ..PluginSettings::default()
            }
            .save(&paths)
            .unwrap();
            lambda_engine::store::ShowStore::open(paths.shows())
                .unwrap()
                .write_running(&lambda_model::cbor::encode(&empty_show(device)))
                .unwrap();
            let host = Host::start(HostConfig {
                plugins: Some(helpers.clone()),
                ..data.config(Calibration::Never)
            })
            .unwrap();
            wait_for_clock(&host);
            let (mut client, _) = TestClient::hello(host.attach());

            let fixture: PluginRef = wait_long("the VM catalogue", START, || {
                match client.request(Request::Plugin(PluginRequest::Catalog)) {
                    Response::Plugins(catalog) => catalog.into_iter().find(|plugin| {
                        plugin.name == "Lambda Test FX"
                            && plugin.platform == PluginPlatform::Windows
                    }),
                    _ => None,
                }
            });

            let channel = Channel::new(ChannelId::generate(), "VM", Width::Mono, InsertCount::Four);
            let edits = vec![
                Edit::AddChannel {
                    channel: channel.clone(),
                    at: 0,
                },
                Edit::CreateFx {
                    fx: FxInstance::plugin(FxId::generate(), Width::Mono, fixture),
                    slot: InsertSlot {
                        strip: StripRef::Channel(channel.id),
                        index: 0,
                    },
                },
            ];
            let Response::Subscribed(subscribed) = client.request(Request::Subscribe(Subscribe {
                state: StateMode::Snapshot,
                meters: Vec::new(),
                telemetry: false,
                midi: false,
            })) else {
                panic!("subscribe failed");
            };
            let accepted = client.request(Request::Transaction(Transaction {
                base: subscribed.revision,
                edits,
            }));
            assert!(
                matches!(accepted, Response::Accepted(_)),
                "the VM rack was not accepted: {accepted:?}"
            );

            let deadline = Instant::now() + START;
            loop {
                let racks = host.status().racks;
                if let [rack] = racks.as_slice()
                    && rack.state == RackState::Running
                {
                    assert_eq!(rack.runtime, RuntimeKind::Vm, "{rack:?}");
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "the VM rack did not run: {racks:?}; notes {:?}",
                    host.plugins().map(|plugins| plugins.notes(0))
                );
                std::thread::sleep(Duration::from_millis(50));
            }
            // Ten seconds of 128-frame blocks at 48 kHz: no miss, no fault.
            std::thread::sleep(Duration::from_secs(10));
            let racks = host.status().racks;
            assert!(
                racks.iter().all(|rack| rack.state == RackState::Running
                    && rack.misses == 0
                    && rack.faults == 0),
                "{racks:?}"
            );
            host.shutdown();
        },
    );
    let _ = std::fs::remove_dir_all(helpers);
}
