//! The VM path below the host, with a real Windows worker: the agent, a port and its lane
//! at the block size of the gate (32 frames at 96 kHz), with the worst round trip. It needs
//! the phase V0 VM in agent mode (`tools/vm-v0`, `V0_MODE=agent`, with the Lambda test
//! plug-in installed). `tests/plugins_vm.rs` runs the same VM through the whole host, at a
//! block size that the JACK dummy driver can pace.
//!
//! `LAMBDA_TEST_VM_DIR=~/.local/share/lambda-vm-v0 cargo test -p lambda-host vm::e2e --
//! --ignored --nocapture`

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sp_protocol::control::{BankIdentity, ControlOperation, ControlTarget, RackIdentity};
use sp_protocol::payload::{Bypass, ControlPayloadCodec, PluginSlotConfiguration, RackTopology};
use sp_rack_lane::GateOutcome;
use sp_shared_memory_os::{MonotonicClock, RackRecoverySignal, port_bank_name};

use super::super::supervisor::{request, slot, worker_arguments};
use super::{VmConfig, VmHost};

const FRAMES: u32 = 32;
const RATE: u32 = 96_000;

#[test]
#[ignore = "needs the phase V0 VM in agent mode"]
#[allow(
    clippy::too_many_lines,
    clippy::float_cmp,
    reason = "one end-to-end run; a pass-through returns the same samples"
)]
fn a_windows_worker_in_the_vm_runs_the_test_plugin_through_a_vm_port() {
    let dir = PathBuf::from(std::env::var("LAMBDA_TEST_VM_DIR").expect("LAMBDA_TEST_VM_DIR"));
    let catalogue = std::env::temp_dir().join(format!("lambda-vm-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&catalogue).expect("catalogue directory");
    // The V0 layout: vCPU 0 runs Windows, vCPUs 1 and 2 are the ports' real-time vCPUs.
    let config = VmConfig {
        run: dir,
        ports: 2,
        windows_vcpus: 1,
        image_id: None,
    };
    let mut vm = VmHost::new(config, &catalogue).expect("VM host");
    let deadline = Instant::now() + Duration::from_mins(1);
    while !vm.service(Instant::now()).connected {
        assert!(Instant::now() < deadline, "the agent did not answer");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(vm.ready(Instant::now()));
    let fixture = vm
        .entries()
        .iter()
        .find(|entry| entry.plugin.name == "Lambda Test FX")
        .expect("the guest has the Lambda test plug-in")
        .clone();
    let bundle = fixture.bundle_argument();
    let class_id = fixture.plugin.class_id.clone();

    let port = vm.claim_port(1).expect("a free port");
    let clock = MonotonicClock::new().expect("clock");
    let mut lane = vm
        .open_lane(port, clock, 1, Arc::new(RackRecoverySignal::new()))
        .expect("lane");
    let target = ControlTarget::new(
        RackIdentity::new(1, 1).expect("rack"),
        BankIdentity::new(0, 1).expect("bank"),
    );
    let arguments = worker_arguments(
        &port_bank_name(port, 0),
        1,
        target,
        RATE,
        &bundle,
        &class_id,
    );
    let started = Instant::now();
    let mut session = vm.launch(port, &arguments, target).expect("worker");
    println!("worker answered after {:?}", started.elapsed());
    let topology = RackTopology {
        slots: vec![PluginSlotConfiguration {
            slot: 0,
            input_channels: 2,
            output_channels: 2,
            event_input_active: false,
            sidechain_active: false,
            bundle_path: bundle.clone(),
            class_id: Some(class_id.clone()),
        }],
    };
    request(
        &mut session,
        ControlOperation::RebuildRack,
        None,
        &topology.encode().expect("topology"),
    )
    .expect("rebuild rack");
    let off = Bypass { enabled: false }.encode().expect("bypass");
    request(
        &mut session,
        ControlOperation::SetSlotBypass,
        Some(slot(0).expect("slot")),
        &off,
    )
    .expect("bypass off");

    let period = Duration::from_secs_f64(f64::from(FRAMES) / f64::from(RATE));
    let mut worst = Duration::ZERO;
    for block in 1..=3000_u64 {
        lane.begin_block(block);
        let value = f32::from(u16::try_from(block % 1000).unwrap_or_default()) / 1000.0;
        let published = Instant::now();
        assert!(
            lane.publish(block, None, |slot| {
                slot.input_audio[0][..FRAMES as usize].fill(value);
                slot.input_audio[1][..FRAMES as usize].fill(-value);
                sp_protocol::BlockRequest {
                    frame_count: FRAMES,
                    input_channel_count: 2,
                    output_channel_count: 2,
                    midi_event_count: 0,
                    event_count: 0,
                    flags: 0,
                    sidechain_slots: 0,
                }
            }),
            "block {block} was not published"
        );
        lane.wake();
        while lane.poll(block) == GateOutcome::Awaiting {
            assert!(
                published.elapsed() < Duration::from_secs(1),
                "block {block}: no completion"
            );
            std::hint::spin_loop();
        }
        worst = worst.max(published.elapsed());
        let wet = lane
            .wet()
            .unwrap_or_else(|| panic!("block {block}: {:?}", lane.outcome()));
        assert_eq!(
            (wet[0], wet[1]),
            (value, -value),
            "block {block}: not a pass-through"
        );
        lane.end_block();
        std::thread::sleep(period.saturating_sub(published.elapsed()));
    }
    println!("3000 blocks of {FRAMES} frames; worst round trip {worst:?}");
    vm.release(port);
    assert!(
        vm.report(Instant::now(), false).dead_ports.is_empty(),
        "the worker did not exit"
    );
    let _ = std::fs::remove_dir_all(&catalogue);
}
