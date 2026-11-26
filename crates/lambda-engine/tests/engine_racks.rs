//! Plug-in racks in the engine, with the in-process fake worker
//! (`lambda_engine::rack`, architecture section 5):
//!
//! - A rack declares one block plus its reserve, and the compiler
//!   compensates it. A plug-in latency change inside the reserve is silent.
//! - A crash, a hang and a latency change beyond the reserve follow
//!   Superposition's live rules: fallback at once, a new worker, wet audio
//!   after three valid blocks.
//! - Outputs that do not depend on a faulted rack stay bit-identical.
//! - Admission refuses rack shows with the right reason.
//! - The host's runtime of each rack (Linux, VM, none) decides its checks
//!   and its lane: none plays the fallback and never refuses, VM racks
//!   count against the live VM ports, and a new runtime opens a new lane.
//! - Without racks, a plug-in is a pass-through placeholder.

#![allow(clippy::float_cmp, reason = "the fake makes exact values")]

use std::num::NonZeroU16;
use std::sync::Arc;
use std::time::Duration;

use lambda_dsp::{FxKind, SampleRate, Width};
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels};
use lambda_engine::rack::fake::{FAKE_GAIN, FakeRack, FakeRacks, fake_catalog};
use lambda_engine::rack::{
    MixedQualification, NoRuntime, Qualification, RackConfig, RackRules, RackRuntime, RuntimeKind,
    VmQualification,
};
use lambda_engine::{FxKinds, StartError};
use lambda_model::{
    Channel, ChannelId, ClockSource, DirectTap, Edit, FxId, FxInstance, InputPatch, InsertSlot,
    IoChannel, ObjectRef, OutputPatch, OutputSource, ParamRef, ParamSet, ParamValue, PluginParamId,
    PluginPlatform, PluginState, Show, ShowId, SourceSide, StripRef,
};
use lambda_protocol::{
    Chunk, EditorMode, Failure, Limit, PluginRequest, RackFault, RackReport, RackState, Reason,
    Request, Response, Transaction,
};

const BLOCK: u16 = 32;
const FRAMES: usize = BLOCK as usize;

/// A plug-in of the fake catalogue with a reserve and a gain value.
#[derive(Clone, Copy)]
struct Plug {
    platform: PluginPlatform,
    reserve: u32,
    gain: Option<f32>,
}

const NATIVE: Plug = Plug {
    platform: PluginPlatform::Native,
    reserve: 0,
    gain: None,
};

/// Channel A (input 0) with `plugins` in its first inserts, to output 0
/// (direct, pre-fader: after the inserts). Channel B (input 1) without
/// plug-ins, to output 1. Returns the show and the plug-in IDs.
fn show(plugins: &[Plug]) -> (Show, Vec<FxId>) {
    let mut show = Show::new(
        ShowId::generate(),
        "Racks",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let mut a = Channel::new(ChannelId::generate(), "A", Width::Mono);
    let b = Channel::new(ChannelId::generate(), "B", Width::Mono);
    let mut ids = Vec::new();
    for (slot, plug) in a.inserts.iter_mut().zip(plugins) {
        let reference = fake_catalog()
            .into_iter()
            .find(|plugin| plugin.platform == plug.platform)
            .expect("the fake has both platforms");
        let mut fx = FxInstance::plugin(FxId::generate(), Width::Mono, reference);
        let data = fx.plugin.as_mut().expect("a plug-in");
        data.reserve = plug.reserve;
        if let Some(gain) = plug.gain {
            data.values.0.insert(FAKE_GAIN, gain);
        }
        *slot = Some(fx.id);
        ids.push(fx.id);
        show.fx.push(fx);
    }
    for (input, channel) in [&a, &b].into_iter().enumerate() {
        show.patch.inputs.push(InputPatch {
            channel: channel.id,
            side: SourceSide::A,
            input: IoChannel(u16::try_from(input).unwrap()),
        });
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Direct {
                channel: channel.id,
                tap: DirectTap::PreFader,
            },
            output: IoChannel(u16::try_from(input).unwrap()),
            group: None,
        });
    }
    show.channels = vec![a, b];
    show.validate().expect("a valid show");
    (show, ids)
}

fn config(workers: u16, block: u16) -> OfflineConfig {
    OfflineConfig {
        block: BlockFrames::new(block).unwrap(),
        io: IoChannels {
            inputs: 2,
            outputs: 2,
        },
        workers: NonZeroU16::new(workers).unwrap(),
        fx: FxKinds::default(),
    }
}

const WINDOWS: Plug = Plug {
    platform: PluginPlatform::Windows,
    ..NATIVE
};

/// Both platforms, mixed racks and VM racks qualified at `block`, with no
/// window floor.
fn rules(block: u16) -> RackRules {
    let block = BlockFrames::new(block).unwrap();
    RackRules {
        qualified: [PluginPlatform::Native, PluginPlatform::Windows]
            .map(|platform| Qualification {
                platform,
                block,
                floor: Duration::ZERO,
            })
            .to_vec(),
        mixed: vec![MixedQualification {
            block,
            floor: Duration::ZERO,
        }],
        vm: vec![VmQualification {
            block,
            floor: Duration::ZERO,
        }],
        max_workers: 16,
        worker_cores: true,
        costs: Vec::new(),
        versions: None,
    }
}

fn start(show: Show, workers: u16, rules: RackRules) -> (Offline, FakeRacks) {
    let fake = FakeRacks::new();
    let racks = RackConfig {
        host: Box::new(fake.clone()),
        rules,
        editors: Some(EditorMode::Screen),
    };
    let offline =
        Offline::with_racks(show, config(workers, BLOCK), Some(racks)).expect("the engine starts");
    (offline, fake)
}

/// Renders one block per entry of `inputs` (a value per input channel, or
/// a function of the frame), and returns each output block, two channels.
struct Rig {
    offline: Offline,
    frame: usize,
}

impl Rig {
    /// Renders `blocks` blocks. `input(channel, frame)` gives each sample.
    fn render(&mut self, blocks: usize, input: impl Fn(usize, usize) -> f32) -> Vec<[Vec<f32>; 2]> {
        (0..blocks)
            .map(|_| {
                let frame = self.frame;
                let ins: [Vec<f32>; 2] =
                    [0, 1].map(|ch| (0..FRAMES).map(|i| input(ch, frame + i)).collect());
                let mut outs = [vec![0.0; FRAMES], vec![0.0; FRAMES]];
                {
                    let [left, right] = &mut outs;
                    self.offline.render_block(
                        &[&ins[0], &ins[1]],
                        &mut [left.as_mut_slice(), right.as_mut_slice()],
                    );
                }
                self.frame += FRAMES;
                outs
            })
            .collect()
    }

    fn report(&self) -> RackReport {
        self.offline.control().racks().remove(0)
    }
}

/// DC: 1.0 on input 0 (the rack), 0.25 on input 1.
fn dc(channel: usize, _: usize) -> f32 {
    if channel == 0 { 1.0 } else { 0.25 }
}

fn all(block: &[f32], value: f32) -> bool {
    block.iter().all(|sample| *sample == value)
}

/// The fake rack of the first plug-in.
fn fake_rack(fake: &FakeRacks, ids: &[FxId]) -> Arc<FakeRack> {
    fake.rack(ids[0]).expect("the engine opened the rack")
}

/// Spec: a rack is pipelined by one block; its declared latency is one
/// block plus the sum of its plug-ins' reserves, and the compiler aligns
/// every output to it. The wet output is delayed by reserve − reported
/// latency, so a change inside the reserve is silent. Output does not
/// depend on the worker count.
#[test]
fn a_rack_declares_one_block_plus_its_reserve_and_hides_changes_inside_it() {
    let plugins = [
        Plug {
            reserve: 3,
            ..NATIVE
        },
        Plug {
            platform: PluginPlatform::Windows,
            reserve: 5,
            gain: None,
        },
    ];
    let declared = 2 * FRAMES + 8;
    let impulses = [20 * FRAMES + 7, 40 * FRAMES + 3];
    let mut renders = Vec::new();
    for workers in [1, 3] {
        let (show, ids) = show(&plugins);
        let (offline, fake) = start(show, workers, rules(BLOCK));
        assert_eq!(
            offline.control().latency(),
            u32::try_from(declared).unwrap()
        );
        assert_eq!(fake.opened(), 1, "one rack for the contiguous plug-ins");
        let rack = fake_rack(&fake, &ids);
        assert_eq!(rack.ids(), ids);
        rack.set_latency(5);
        let mut rig = Rig { offline, frame: 0 };
        let impulse = |_: usize, frame: usize| f32::from(u8::from(impulses.contains(&frame)));
        let mut output = rig.render(30, impulse);
        rack.set_latency(8);
        output.extend(rig.render(30, impulse));
        let report = rig.report();
        assert_eq!((report.state, report.latency), (RackState::Running, 8));
        for side in 0..2 {
            let samples: Vec<f32> = output
                .iter()
                .flat_map(|block| block[side].clone())
                .collect();
            let peaks: Vec<usize> = (samples.iter().enumerate())
                .filter(|(_, sample)| **sample != 0.0)
                .map(|(frame, _)| frame)
                .collect();
            assert_eq!(
                peaks,
                impulses.map(|frame| frame + declared),
                "output {side}"
            );
            assert!(peaks.iter().all(|&frame| samples[frame] == 1.0));
        }
        renders.push(output);
    }
    assert_eq!(renders[0], renders[1], "one or three workers");
}

/// Renders the reference: the same show and inputs with no fault.
fn reference(plugins: &[Plug], blocks: usize) -> Vec<[Vec<f32>; 2]> {
    let (show, _) = show(plugins);
    let (offline, _) = start(show, 2, rules(BLOCK));
    Rig { offline, frame: 0 }.render(blocks, dc)
}

/// Runs a fault: plays wet, applies `fault`, checks the fallback from
/// render `first` after it, waits, replaces the worker and checks the
/// recovery. Checks that output 1 (no rack) is bit-identical to a run
/// without a fault.
fn fault_and_recover(fault: impl Fn(&FakeRack), expected: RackFault, first: usize) -> RackReport {
    let plugins = [Plug {
        gain: Some(0.25),
        ..NATIVE
    }];
    let (show, ids) = show(&plugins);
    let (offline, fake) = start(show, 2, rules(BLOCK));
    let rack = fake_rack(&fake, &ids);
    let mut rig = Rig { offline, frame: 0 };
    let mut output = rig.render(10, dc);
    assert!(all(&output[9][0], 0.5), "wet: gain 0.5");
    assert_eq!(rig.report().state, RackState::Running);

    fault(&rack);
    let faulted = rig.render(6, dc);
    // Each render plays the block before it.
    assert!(faulted[..first].iter().all(|block| all(&block[0], 0.5)));
    assert!(
        faulted[first..].iter().all(|block| all(&block[0], 1.0)),
        "the delayed dry fallback at once, until a new worker"
    );
    let report = rig.report();
    assert_eq!(report.state, RackState::Fallback(expected));
    assert_eq!(report.fallbacks, 1);
    output.extend(faulted);

    rack.replace();
    let recovery = rig.render(6, dc);
    // Block r takes the worker and publishes; r+1, r+2 and r+3 read valid
    // blocks; wet fades in during r+3. Each plays one render later.
    assert!(recovery[..4].iter().all(|block| all(&block[0], 1.0)));
    let fade_in = &recovery[4][0];
    assert_eq!(fade_in[0], 0.5 / 16.0 + 15.0 / 16.0);
    assert_eq!(fade_in[FRAMES - 1], 0.5);
    assert!(all(&recovery[5][0], 0.5));
    let report = rig.report();
    assert_eq!((report.state, report.replacements), (RackState::Running, 1));
    output.extend(recovery);

    let clean = reference(&plugins, output.len());
    for (block, (faulted, clean)) in output.iter().zip(&clean).enumerate() {
        let bits = |samples: &[f32]| samples.iter().map(|s| s.to_bits()).collect::<Vec<_>>();
        assert_eq!(
            bits(&faulted[1]),
            bits(&clean[1]),
            "output 1, block {block}"
        );
    }
    report
}

/// Spec: a worker crash closes the rack at once; it plays its fallback
/// until a new worker runs, then wet audio returns after three valid
/// blocks. Other outputs do not change.
#[test]
fn a_crash_falls_back_until_a_new_worker_then_recovers_after_three_blocks() {
    // The next block's read faults.
    let report = fault_and_recover(FakeRack::crash, RackFault::Worker, 1);
    assert_eq!((report.faults, report.misses), (1, 0));
}

/// Spec: a hung worker is a missed read, which closes the rack at once:
/// there is no tolerance, because the abandoned slot cannot be reused.
#[test]
fn a_hang_is_a_miss_that_closes_the_rack_at_once() {
    // The next block reads the request from before the hang; the block
    // after it misses.
    let report = fault_and_recover(FakeRack::hang, RackFault::Miss, 2);
    assert_eq!((report.faults, report.misses), (0, 1));
}

/// Spec: a reported latency above the reserve sends the rack to its
/// fallback and tells the operator (the report). A larger reserve
/// recompiles the rack with the same worker; wet audio returns after three
/// valid blocks at the new declared latency.
#[test]
fn a_latency_change_beyond_the_reserve_falls_back_until_the_reserve_covers_it() {
    let plugins = [Plug {
        reserve: 8,
        gain: Some(0.25),
        ..NATIVE
    }];
    let (show, ids) = show(&plugins);
    let (offline, fake) = start(show, 2, rules(BLOCK));
    let rack = fake_rack(&fake, &ids);
    rack.set_latency(4);
    let mut rig = Rig { offline, frame: 0 };
    let output = rig.render(10, dc);
    assert!(all(&output[9][0], 0.5));

    rack.set_latency(20);
    let output = rig.render(5, dc);
    // The worker reports 20 at the read after the next wake.
    assert!(output[3..].iter().all(|block| all(&block[0], 1.0)));
    let report = rig.report();
    assert_eq!(
        (report.state, report.latency, report.fallbacks),
        (RackState::Fallback(RackFault::Latency), 20, 1)
    );

    let revision = rig.offline.control().revision();
    let response = rig.offline.request(Request::Transaction(Transaction {
        base: revision,
        edits: vec![Edit::SetLatencyReserve {
            fx: ids[0],
            frames: 24,
        }],
    }));
    let Response::Accepted(accepted) = response else {
        panic!("{response:?}");
    };
    assert_eq!(accepted.latency, 2 * u32::from(BLOCK) + 24);
    let output = rig.render(20, dc);
    assert!(all(&output[19][0], 0.5), "wet again");
    assert_eq!(fake.opened(), 1, "the rack kept its worker");
    let report = rig.report();
    assert_eq!(
        (report.state, report.replacements, report.fallbacks),
        (RackState::Running, 0, 1)
    );
}

fn refusal(plugins: &[Plug], rules: RackRules, block: u16) -> Vec<Reason> {
    let (show, _) = show(plugins);
    let racks = RackConfig {
        host: Box::new(FakeRacks::new()),
        rules,
        editors: Some(EditorMode::Screen),
    };
    match Offline::with_racks(show, config(1, block), Some(racks)) {
        Err(StartError::Rejected(reasons)) => reasons,
        Err(error) => panic!("{error}"),
        Ok(_) => panic!("the show must be refused"),
    }
}

fn limits(reasons: &[Reason]) -> Vec<Limit> {
    reasons.iter().map(|reason| reason.limit).collect()
}

/// Spec: admission refuses a rack show with the reason: an unqualified
/// platform, a window below (segments − 1) × hop margin + floor, more
/// worker processes than the cap, no plug-in cores, a block over 256
/// frames, and more than 64 racks.
#[test]
fn refused_rack_shows_give_the_reason_and_the_plugins() {
    let windows = Plug {
        platform: PluginPlatform::Windows,
        ..NATIVE
    };
    let mut native_only = rules(BLOCK);
    native_only
        .qualified
        .retain(|q| q.platform == PluginPlatform::Native);
    let reasons = refusal(&[NATIVE, windows], native_only, BLOCK);
    assert_eq!(limits(&reasons), [Limit::PluginPlatform]);
    assert_eq!((reasons[0].needed, reasons[0].available), (32, 0));
    assert_eq!(reasons[0].objects.len(), 2);

    // Mixed racks qualify on their own: both platforms alone are not enough.
    let mut no_mixed = rules(BLOCK);
    no_mixed.mixed.clear();
    let reasons = refusal(&[NATIVE, windows], no_mixed, BLOCK);
    assert_eq!(limits(&reasons), [Limit::PluginPlatform]);

    // A mixed rack has two segments: one hop margin (100 µs) plus the
    // mixed floor.
    let period = Duration::from_nanos(666_666);
    let mut slow = rules(BLOCK);
    slow.mixed[0].floor = period.checked_sub(Duration::from_micros(99)).unwrap();
    let reasons = refusal(&[NATIVE, windows], slow, BLOCK);
    assert_eq!(limits(&reasons), [Limit::RackWindow]);
    assert_eq!(reasons[0].needed, 100_000 + 666_666 - 99_000);
    assert_eq!(reasons[0].available, 666_666);

    let mut one_worker = rules(BLOCK);
    one_worker.max_workers = 1;
    let reasons = refusal(&[NATIVE, windows], one_worker, BLOCK);
    assert_eq!(limits(&reasons), [Limit::PluginWorkers]);
    assert_eq!((reasons[0].needed, reasons[0].available), (2, 1));

    let mut no_cores = rules(BLOCK);
    no_cores.worker_cores = false;
    assert_eq!(
        limits(&refusal(&[NATIVE], no_cores, BLOCK)),
        [Limit::PluginCores]
    );

    let reasons = refusal(&[NATIVE], rules(512), 512);
    assert_eq!(limits(&reasons), [Limit::RackBlock]);
    assert_eq!((reasons[0].needed, reasons[0].available), (512, 256));

    // 65 channels with one plug-in each: 65 racks.
    let (mut many_racks, _) = show(&[]);
    for _ in 0..65 {
        let mut channel = Channel::new(ChannelId::generate(), "P", Width::Mono);
        let fx = FxInstance::plugin(FxId::generate(), Width::Mono, fake_catalog()[0].clone());
        channel.inserts[0] = Some(fx.id);
        many_racks.fx.push(fx);
        many_racks.channels.push(channel);
    }
    let mut many = rules(BLOCK);
    many.max_workers = 65;
    let racks = RackConfig {
        host: Box::new(FakeRacks::new()),
        rules: many,
        editors: Some(EditorMode::Screen),
    };
    let Err(StartError::Rejected(reasons)) =
        Offline::with_racks(many_racks.clone(), config(1, BLOCK), Some(racks))
    else {
        panic!("65 racks must be refused");
    };
    assert_eq!(limits(&reasons), [Limit::Racks]);
    assert_eq!((reasons[0].needed, reasons[0].available), (65, 64));
    assert_eq!(reasons[0].objects, [ObjectRef::Fx(many_racks.fx[64].id)]);
}

/// Spec: a transaction that adds a refused rack is rejected and changes
/// nothing; the running rack keeps playing.
#[test]
fn a_transaction_with_an_unqualified_rack_is_rejected() {
    let mut native_only = rules(BLOCK);
    native_only
        .qualified
        .retain(|q| q.platform == PluginPlatform::Native);
    let (show, _) = show(&[NATIVE]);
    let channel = show.channels[1].id;
    let (offline, fake) = start(show, 1, native_only);
    let mut rig = Rig { offline, frame: 0 };
    let before = rig.offline.control().show().clone();
    let reference = fake_catalog()
        .into_iter()
        .find(|plugin| plugin.platform == PluginPlatform::Windows)
        .unwrap();
    let fx = FxInstance::plugin(FxId::generate(), Width::Mono, reference);
    let response = rig.offline.request(Request::Transaction(Transaction {
        base: rig.offline.control().revision(),
        edits: vec![Edit::CreateFx {
            fx: fx.clone(),
            slot: lambda_model::InsertSlot {
                strip: lambda_model::StripRef::Channel(channel),
                index: 0,
            },
        }],
    }));
    let Response::Rejected(rejected) = response else {
        panic!("{response:?}");
    };
    assert_eq!(limits(&rejected.reasons), [Limit::PluginPlatform]);
    assert_eq!(rejected.reasons[0].objects, [ObjectRef::Fx(fx.id)]);
    assert_eq!(rig.offline.control().show(), &before);
    assert_eq!(fake.opened(), 1, "no lane for a refused rack");
    let output = rig.render(10, dc);
    assert!(all(&output[9][0], 1.0), "the running rack plays on");
}

/// Spec: an engine that does not run plug-ins keeps them as placeholders:
/// settings kept, audio passed through bit-exactly, no latency. The Qubit
/// role relies on this.
/// Spec (model rule): on an engine whose host does not run Windows
/// plug-ins (macOS), a Windows plug-in is a placeholder. The show is not
/// refused although Windows racks are not qualified; the plug-in makes no
/// rack and no latency, passes audio and keeps its settings. A native
/// plug-in on the same strip still runs in a rack.
#[test]
fn plugins_of_a_platform_that_does_not_run_are_placeholders() {
    let windows = Plug {
        platform: PluginPlatform::Windows,
        reserve: 64,
        gain: Some(0.1),
    };
    let (show, ids) = show(&[NATIVE, windows]);
    let mut rules = rules(BLOCK);
    rules
        .qualified
        .retain(|row| row.platform == PluginPlatform::Native);
    rules.mixed.clear();
    let fake = FakeRacks::new();
    let racks = RackConfig {
        host: Box::new(fake.clone()),
        rules,
        editors: Some(EditorMode::Screen),
    };
    let config = OfflineConfig {
        fx: FxKinds::default().with_platform(PluginPlatform::Windows, false),
        ..config(2, BLOCK)
    };
    let offline = Offline::with_racks(show, config, Some(racks)).expect("not refused");
    let mut rig = Rig { offline, frame: 0 };
    assert_eq!(rig.offline.control().latency(), 2 * u32::from(BLOCK));
    assert_eq!(rig.report().fx, [ids[0]], "one rack, of the native plug-in");
    assert_eq!(fake.opened(), 1);
    assert!(
        all(&rig.render(10, dc)[9][0], 1.0),
        "the placeholder passes audio"
    );
    let data = (rig.offline.control().show().fx(ids[1]).unwrap().plugin)
        .clone()
        .unwrap();
    assert_eq!((data.reserve, data.values.0[&FAKE_GAIN]), (64, 0.1));
}

#[test]
fn without_racks_a_plugin_is_a_pass_through_placeholder() {
    let plugins = [Plug {
        reserve: 64,
        gain: Some(0.1),
        ..NATIVE
    }];
    let (with_plugin, ids) = show(&plugins);
    let (without, _) = show(&[]);
    let mut placeholder = Offline::new(with_plugin.clone(), config(2, BLOCK)).unwrap();
    let mut plain = Offline::new(without, config(2, BLOCK)).unwrap();
    assert_eq!(placeholder.control().latency(), u32::from(BLOCK));
    assert!(placeholder.control().racks().is_empty());
    let capabilities = placeholder.control().capabilities();
    assert!(capabilities.fx.iter().all(|fx| fx.kind != FxKind::Plugin));
    assert_eq!(
        placeholder.request(Request::Plugin(PluginRequest::Catalog)),
        Response::Plugins(vec![])
    );
    assert_eq!(
        placeholder.request(Request::Plugin(PluginRequest::Params(ids[0]))),
        Response::Failed(Failure::Unsupported)
    );
    let set = placeholder.request(Request::Set(vec![ParamSet {
        target: ParamRef::Plugin(ids[0], PluginParamId(9)),
        value: ParamValue::Number(0.75),
        ramp: None,
    }]));
    assert!(matches!(set, Response::Committed(_)), "{set:?}");
    let data = placeholder
        .control()
        .show()
        .fx(ids[0])
        .unwrap()
        .plugin
        .clone()
        .unwrap();
    assert_eq!(data.values.0[&PluginParamId(9)], 0.75);
    assert_eq!(data.reserve, 64);

    let input = lambda_engine::plan::Planar::new(2, FRAMES * 8);
    let mut input = input;
    for (i, sample) in input.iter_mut().flatten().enumerate() {
        *sample = f32::from(u8::try_from(i % 23).unwrap()) / 64.0 - 0.17;
    }
    let bits = |planar: &lambda_engine::plan::Planar| {
        planar
            .iter()
            .flatten()
            .map(|s| s.to_bits())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        bits(&placeholder.render(&input)),
        bits(&plain.render(&input))
    );
}

/// Spec: the catalogue and parameter list come from the host; a plug-in
/// value reaches the worker; a state request saves the worker's state into
/// the show; a state edit goes to the worker.
#[test]
fn plugin_requests_reach_the_host_and_values_reach_the_worker() {
    let (show, ids) = show(&[NATIVE]);
    let (offline, fake) = start(show, 2, rules(BLOCK));
    let mut rig = Rig { offline, frame: 0 };
    assert_eq!(
        rig.offline.request(Request::Plugin(PluginRequest::Catalog)),
        Response::Plugins(fake_catalog())
    );
    let Response::PluginParams(params) = rig
        .offline
        .request(Request::Plugin(PluginRequest::Params(ids[0])))
    else {
        panic!("a parameter list");
    };
    assert_eq!(params[0].id, FAKE_GAIN);

    assert!(all(&rig.render(10, dc)[9][0], 1.0), "unity gain");
    let set = rig.offline.request(Request::Set(vec![ParamSet {
        target: ParamRef::Plugin(ids[0], FAKE_GAIN),
        value: ParamValue::Number(0.25),
        ramp: None,
    }]));
    assert!(matches!(set, Response::Committed(_)));
    assert_eq!(fake.values(), [(ids[0], FAKE_GAIN, 0.25)]);
    assert!(all(&rig.render(4, dc)[3][0], 0.5));

    fake_rack(&fake, &ids).edit_state(ids[0], b"edited");
    let revision = rig.offline.control().revision();
    assert_eq!(
        rig.offline
            .request(Request::Plugin(PluginRequest::State(ids[0]))),
        Response::PluginState(PluginState::from(&b"edited"[..]))
    );
    assert_eq!(rig.offline.control().revision(), revision.next());
    let saved = rig.offline.control().show().fx(ids[0]).unwrap();
    assert_eq!(
        saved.plugin.as_ref().unwrap().state,
        PluginState::from(&b"edited"[..])
    );
    assert!(fake.states().is_empty(), "a saved state is not sent back");

    // A client sends a new state up first, then names it.
    let Response::PluginState(preset) =
        rig.offline
            .request(Request::Plugin(PluginRequest::PutState(Chunk {
                offset: 0,
                total: 6,
                data: b"preset".to_vec(),
            })))
    else {
        panic!("the uploaded state's reference");
    };
    assert_eq!(preset, PluginState::from(&b"preset"[..]));
    assert_eq!(preset.bytes(), None, "by reference");
    let response = rig.offline.request(Request::Transaction(Transaction {
        base: rig.offline.control().revision(),
        edits: vec![Edit::SetPluginState {
            fx: ids[0],
            state: preset,
        }],
    }));
    assert!(matches!(response, Response::Accepted(_)), "{response:?}");
    assert_eq!(fake.states(), [(ids[0], b"preset".to_vec())]);
    assert_eq!(fake.opened(), 1);
}

const VM: RackRuntime = RackRuntime {
    kind: RuntimeKind::Vm,
    epoch: 0,
};

/// Starts `show` on one worker with `fake` as the host, or gives the
/// reasons of the refusal.
fn try_start(show: Show, rules: RackRules, fake: &FakeRacks) -> Result<Offline, Vec<Reason>> {
    let racks = RackConfig {
        host: Box::new(fake.clone()),
        rules,
        editors: None,
    };
    match Offline::with_racks(show, config(1, BLOCK), Some(racks)) {
        Ok(offline) => Ok(offline),
        Err(StartError::Rejected(reasons)) => Err(reasons),
        Err(error) => panic!("{error}"),
    }
}

/// Spec (plug-in VM plan, section 08): a rack with no runtime skips the
/// platform, window, worker and core checks, gets no lane and plays its
/// fallback; the report gives the reason. A host-started recompile that
/// the engine refuses keeps the running plan.
#[test]
fn a_rack_with_no_runtime_plays_its_fallback_and_never_refuses_the_show() {
    let (show, ids) = show(&[Plug {
        gain: Some(0.25),
        ..NATIVE
    }]);
    let fake = FakeRacks::new();
    let none = RackRuntime {
        kind: RuntimeKind::None(NoRuntime::NotInstalled),
        epoch: 0,
    };
    fake.set_runtime(ids[0], none);
    let nothing_qualified = RackRules::default();
    let offline = try_start(show, nothing_qualified, &fake).expect("none never refuses");
    let mut rig = Rig { offline, frame: 0 };
    assert_eq!(fake.opened(), 0, "no lane");
    let output = rig.render(10, dc);
    assert!(all(&output[9][0], 1.0), "the dry fallback, not the wet 0.5");
    let report = rig.report();
    assert_eq!(
        (report.state, report.runtime),
        (RackState::Starting, none.kind)
    );

    // A promotion that does not fit is refused and changes nothing.
    fake.set_runtime(ids[0], RackRuntime::LINUX);
    let revision = rig.offline.control().revision();
    let reasons = rig.offline.recompile_racks().unwrap_err();
    assert_eq!(
        limits(&reasons),
        [
            Limit::PluginPlatform,
            Limit::PluginWorkers,
            Limit::PluginCores
        ]
    );
    assert_eq!(rig.offline.control().revision(), revision);
    assert_eq!(fake.opened(), 0);
    assert_eq!(rig.report().runtime, none.kind);
}

/// Spec (plug-in VM plan, sections 08 and 11): a rack carries its lane
/// over a recompile only when its runtime kind and epoch are unchanged. A
/// host-started recompile applies the host's new runtimes and keeps the
/// show and the revision.
#[test]
fn a_new_runtime_kind_or_epoch_opens_a_new_lane_and_an_unchanged_one_carries_it() {
    let (show, ids) = show(&[Plug {
        gain: Some(0.25),
        ..WINDOWS
    }]);
    let (offline, fake) = start(show, 1, rules(BLOCK));
    fake.set_vm_ports(1);
    let mut rig = Rig { offline, frame: 0 };
    let revision = rig.offline.control().revision();
    let mut recompile = |runtime: RackRuntime| {
        fake.set_runtime(ids[0], runtime);
        rig.offline.recompile_racks().expect("the recompile fits");
        fake.opened()
    };
    assert_eq!(recompile(RackRuntime::LINUX), 1, "unchanged: carried");
    assert_eq!(recompile(VM), 2, "a new kind");
    assert_eq!(recompile(VM), 2, "unchanged: carried");
    assert_eq!(recompile(RackRuntime { epoch: 1, ..VM }), 3, "a new epoch");
    let none = RackRuntime {
        kind: RuntimeKind::None(NoRuntime::DeadPort),
        epoch: 1,
    };
    assert_eq!(recompile(none), 3, "no lane for none");
    assert_eq!(recompile(RackRuntime { epoch: 2, ..VM }), 4);
    assert_eq!(rig.offline.control().revision(), revision);
    let rack = fake_rack(&fake, &ids);
    assert_eq!(rack.runtime(), RackRuntime { epoch: 2, ..VM });
    let output = rig.render(10, dc);
    assert!(all(&output[9][0], 0.5), "the new lane plays wet");
    assert_eq!(rig.report().runtime, RuntimeKind::Vm);
}

/// Spec (plug-in VM plan, section 08): a VM rack needs the windows-vm
/// qualification row at the block size and a window for one segment. It
/// needs no Linux qualification, worker processes or plug-in cores.
#[test]
fn a_vm_rack_needs_a_vm_row_but_no_linux_workers_or_cores() {
    let vm_start = |rules: RackRules| {
        let (show, ids) = show(&[WINDOWS, WINDOWS]);
        let fake = FakeRacks::new();
        fake.set_runtime(ids[0], VM);
        fake.set_vm_ports(1);
        try_start(show, rules, &fake).map(|_| fake.opened())
    };
    let block = BlockFrames::new(BLOCK).unwrap();
    let vm_only = |floor: Duration| RackRules {
        vm: vec![VmQualification { block, floor }],
        ..RackRules::default()
    };
    let period = Duration::from_nanos(666_666);
    assert_eq!(
        vm_start(vm_only(period)),
        Ok(1),
        "a floor of the whole period"
    );

    let reasons = vm_start(vm_only(period + Duration::from_nanos(1))).unwrap_err();
    assert_eq!(limits(&reasons), [Limit::RackWindow]);
    assert_eq!(
        (reasons[0].needed, reasons[0].available),
        (666_667, 666_666),
        "one segment: no hop margin"
    );

    let mut no_vm_row = rules(BLOCK);
    no_vm_row.vm.clear();
    let reasons = vm_start(no_vm_row).unwrap_err();
    assert_eq!(limits(&reasons), [Limit::PluginPlatform]);
    assert_eq!((reasons[0].needed, reasons[0].available), (32, 0));
}

/// Spec (plug-in VM plan, sections 08 and 11): with 4 live VM ports, a
/// fifth VM rack is refused with `VmPorts`, and the four keep their lanes.
/// An unrelated edit is accepted and keeps the four. The host hears of the
/// racks of each built plan, and not of a refused candidate.
#[test]
fn a_fifth_vm_rack_on_four_ports_is_refused_and_an_unrelated_edit_keeps_the_four() {
    let (mut show, _) = show(&[]);
    let fake = FakeRacks::new();
    fake.set_vm_ports(4);
    for _ in 0..4 {
        let mut channel = Channel::new(ChannelId::generate(), "VM", Width::Mono);
        let fx = FxInstance::plugin(FxId::generate(), Width::Mono, fake_catalog()[1].clone());
        channel.inserts[0] = Some(fx.id);
        fake.set_runtime(fx.id, VM);
        show.fx.push(fx);
        show.channels.push(channel);
    }
    let strip = StripRef::Channel(show.channels[1].id);
    let mut offline = try_start(show, rules(BLOCK), &fake).expect("four VM racks fit");
    assert_eq!(fake.opened(), 4);
    let mut create = |platform: usize, runtime: RackRuntime| {
        let fx = FxInstance::plugin(
            FxId::generate(),
            Width::Mono,
            fake_catalog()[platform].clone(),
        );
        fake.set_runtime(fx.id, runtime);
        let response = offline.request(Request::Transaction(Transaction {
            base: offline.control().revision(),
            edits: vec![Edit::CreateFx {
                fx,
                slot: InsertSlot { strip, index: 0 },
            }],
        }));
        (response, fake.opened())
    };

    let (response, opened) = create(1, VM);
    let Response::Rejected(rejected) = response else {
        panic!("{response:?}");
    };
    assert_eq!(limits(&rejected.reasons), [Limit::VmPorts]);
    assert_eq!(
        (rejected.reasons[0].needed, rejected.reasons[0].available),
        (5, 4)
    );
    assert_eq!(rejected.reasons[0].objects.len(), 5);
    assert_eq!(opened, 4, "no lane for a refused rack");
    assert_eq!(
        fake.planned().len(),
        4,
        "a refused candidate is not planned"
    );

    let (response, opened) = create(0, RackRuntime::LINUX);
    assert!(matches!(response, Response::Accepted(_)), "{response:?}");
    assert_eq!(opened, 5, "one new Linux lane; the four VM racks carry");
    let planned = fake.planned();
    assert_eq!(planned.len(), 5, "every rack of the built plan");
    assert_eq!(planned.iter().filter(|(_, run)| *run == VM).count(), 4);
}

/// The detail meters of `fx` in the meter frames to `client`, in order.
fn plugin_frames(
    messages: Vec<lambda_engine::control::Outgoing>,
    client: lambda_engine::control::ClientId,
    fx: FxId,
) -> Vec<lambda_protocol::PluginLive> {
    messages
        .into_iter()
        .filter(|message| message.to == client)
        .filter_map(|message| match message.message {
            lambda_protocol::EngineMessage::Meters(frame) => frame
                .fx
                .into_iter()
                .find(|meters| meters.fx == fx)
                .and_then(|meters| meters.plugin),
            _ => None,
        })
        .collect()
}

/// Spec (architecture section 8.9, "Editors"): an editor request reaches
/// the host; the live state in the detail meters says whether the window
/// is open, and a new worker closes it. A value changed in the window
/// becomes a show value, and the state saved when the window closes
/// replaces the show's state when the show holds one. Display texts come
/// once, then only when they change.
#[test]
fn plugin_editor_state_and_window_edits_reach_the_show() {
    use lambda_engine::control::ClientId;
    use lambda_protocol::{EditorState, Subscribe};

    let (mut show, ids) = show(&[NATIVE]);
    show.fx[0].plugin.as_mut().unwrap().state = PluginState::from(&b"stored"[..]);
    let (offline, fake) = start(show, 2, rules(BLOCK));
    let mut rig = Rig { offline, frame: 0 };
    let client = ClientId(1);
    let subscribed = rig.offline.client(
        client,
        Request::Subscribe(Subscribe {
            fx: vec![ids[0]],
            ..Subscribe::default()
        }),
    );
    assert!(matches!(subscribed, Response::Subscribed(_)));
    assert_eq!(
        rig.offline.control().capabilities().plugin_editors,
        Some(EditorMode::Screen)
    );
    // About two meter frames.
    let frames = |rig: &mut Rig| {
        rig.render(110, dc);
        plugin_frames(rig.offline.take_messages(), client, ids[0])
    };

    let live = frames(&mut rig);
    assert_eq!(live[0].editor, EditorState::Closed);
    assert_eq!(live[0].texts.len(), 1, "every text in the first frame");
    assert_eq!(live[0].texts[0].text, "0.50");
    assert!(live[1].texts.is_empty(), "no change, no text");

    assert_eq!(
        rig.offline
            .request(Request::Plugin(PluginRequest::OpenEditor(ids[0]))),
        Response::Done
    );
    assert_eq!(frames(&mut rig)[0].editor, EditorState::Open);

    fake_rack(&fake, &ids).window_edit(ids[0], 0.25);
    let live = frames(&mut rig);
    let value = rig.offline.control().show().fx(ids[0]).unwrap();
    assert_eq!(value.plugin.as_ref().unwrap().values.0[&FAKE_GAIN], 0.25);
    assert_eq!(live[0].texts[0].text, "0.25");
    assert!(all(&rig.render(4, dc)[3][0], 0.5), "the plug-in plays it");

    fake_rack(&fake, &ids).edit_state(ids[0], b"edited");
    assert_eq!(
        rig.offline
            .request(Request::Plugin(PluginRequest::CloseEditor(ids[0]))),
        Response::Done
    );
    assert_eq!(frames(&mut rig)[0].editor, EditorState::Closed);
    let saved = rig.offline.control().show().fx(ids[0]).unwrap();
    assert_eq!(
        saved.plugin.as_ref().unwrap().state,
        PluginState::from(&b"edited"[..])
    );
    assert!(fake.states().is_empty(), "a saved state is not sent back");

    rig.offline
        .request(Request::Plugin(PluginRequest::OpenEditor(ids[0])));
    assert!(fake_rack(&fake, &ids).editor_open(ids[0]));
    fake_rack(&fake, &ids).replace();
    assert_eq!(frames(&mut rig)[0].editor, EditorState::Closed);
}

/// Spec (architecture section 8.2, the message limit): a change after
/// which the snapshot would not fit one message is refused with the
/// reason, and a client still subscribes; before, the engine took it and
/// the server dropped every client at its snapshot. A state that the
/// engine refuses at a window close shows in the plug-in's live state,
/// and the show keeps the earlier state.
#[test]
fn a_change_too_large_for_a_snapshot_is_refused_and_a_refused_state_is_reported() {
    use lambda_engine::control::ClientId;
    use lambda_model::{MAX_PLUGIN_STATE_BYTES, ModelError};
    use lambda_protocol::{MAX_MESSAGE_BYTES, StateRefusal, Subscribe};

    let (mut show, ids) = show(&[NATIVE]);
    show.fx[0].plugin.as_mut().unwrap().state = PluginState::from(&b"stored"[..]);
    let (offline, fake) = start(show, 2, rules(BLOCK));
    let mut rig = Rig { offline, frame: 0 };
    rig.render(2, dc);

    // About 10 bytes for each new plug-in value: 1.2 MiB of them.
    let sets: Vec<ParamSet> = (1..130_000)
        .map(|param| ParamSet {
            target: ParamRef::Plugin(ids[0], PluginParamId(param)),
            value: ParamValue::Number(0.5),
            ramp: None,
        })
        .collect();
    let revision = rig.offline.control().revision();
    let Response::Rejected(rejected) = rig.offline.request(Request::Set(sets)) else {
        panic!("the sets are refused");
    };
    assert_eq!(rejected.reasons[0].limit, Limit::Message);
    assert!(rejected.reasons[0].needed > MAX_MESSAGE_BYTES as u64);
    assert_eq!(rejected.reasons[0].objects, [ObjectRef::Fx(ids[0])]);
    assert_eq!(
        rig.offline.control().revision(),
        revision,
        "nothing changed"
    );
    let client = ClientId(1);
    let Response::Subscribed(subscribed) = rig.offline.client(
        client,
        Request::Subscribe(Subscribe {
            state: lambda_protocol::StateMode::Snapshot,
            fx: vec![ids[0]],
            ..Subscribe::default()
        }),
    ) else {
        panic!("a snapshot");
    };
    let snapshot = lambda_model::cbor::encode(&subscribed.snapshot.expect("a snapshot"));
    assert!(snapshot.len() < MAX_MESSAGE_BYTES);

    let large = vec![1; MAX_PLUGIN_STATE_BYTES + 1];
    rig.offline
        .request(Request::Plugin(PluginRequest::OpenEditor(ids[0])));
    fake_rack(&fake, &ids).edit_state(ids[0], &large);
    rig.offline
        .request(Request::Plugin(PluginRequest::CloseEditor(ids[0])));
    rig.render(110, dc);
    let live = plugin_frames(rig.offline.take_messages(), client, ids[0]);
    let size = ModelError::PluginStateSize {
        fx: ids[0],
        bytes: u32::try_from(large.len()).unwrap(),
    };
    assert_eq!(
        live.last().unwrap().refused,
        Some(StateRefusal::Invalid(size))
    );
    let kept = rig.offline.control().show().fx(ids[0]).unwrap();
    assert_eq!(
        kept.plugin.as_ref().unwrap().state,
        PluginState::from(&b"stored"[..])
    );

    // A state that the engine keeps clears the refusal.
    fake_rack(&fake, &ids).edit_state(ids[0], b"smaller");
    assert_eq!(
        rig.offline
            .request(Request::Plugin(PluginRequest::State(ids[0]))),
        Response::PluginState(PluginState::from(&b"smaller"[..]))
    );
    rig.render(110, dc);
    let live = plugin_frames(rig.offline.take_messages(), client, ids[0]);
    assert_eq!(live.last().unwrap().refused, None);
}

/// Spec: an engine whose host cannot show editors refuses an editor
/// request, and says so in its capabilities.
#[test]
fn plugin_editor_needs_the_capability() {
    let (show, ids) = show(&[NATIVE]);
    let fake = FakeRacks::new();
    let racks = RackConfig {
        host: Box::new(fake.clone()),
        rules: rules(BLOCK),
        editors: None,
    };
    let mut offline =
        Offline::with_racks(show, config(2, BLOCK), Some(racks)).expect("the engine starts");
    assert_eq!(offline.control().capabilities().plugin_editors, None);
    assert_eq!(
        offline.request(Request::Plugin(PluginRequest::OpenEditor(ids[0]))),
        Response::Failed(Failure::Unsupported)
    );
    assert!(!fake_rack(&fake, &ids).editor_open(ids[0]));
}

/// Commits one transaction and returns the accepted latency.
fn transact(rig: &mut Rig, edits: Vec<Edit>) -> u32 {
    let response = rig.offline.request(Request::Transaction(Transaction {
        base: rig.offline.control().revision(),
        edits,
    }));
    let Response::Accepted(accepted) = response else {
        panic!("{response:?}");
    };
    accepted.latency
}

fn set_disabled(fx: FxId, disabled: bool) -> Vec<Edit> {
    vec![Edit::SetFxDisabled { fx, disabled }]
}

/// Spec (architecture 5.1): a disabled plug-in stays in its rack as a slot
/// that is off, here the middle one of three. Enabling and disabling it
/// switch the worker's slot and keep the rack and the latency (one block
/// plus the reserves). The bypass of the enabled plug-ins goes by slot: a
/// bypass of the third plug-in bypasses slot 2, not slot 1.
#[test]
fn a_disabled_plugin_stays_in_its_rack_as_a_slot_that_is_off() {
    let gain = |value| Plug {
        gain: Some(value),
        ..NATIVE
    };
    let (mut show, ids) = show(&[NATIVE, gain(0.25), gain(1.0)]);
    show.fx[1].disabled = true;
    let (offline, fake) = start(show, 2, rules(BLOCK));
    let mut rig = Rig { offline, frame: 0 };
    let latency = 2 * u32::from(BLOCK);
    assert_eq!(rig.offline.control().latency(), latency);
    assert_eq!((fake.opened(), rig.report().fx), (1, ids.clone()));
    let rack = fake_rack(&fake, &ids);
    assert_eq!(rack.off(), 0b010);
    assert!(
        all(&rig.render(10, dc)[9][0], 2.0),
        "the disabled gain is out"
    );

    let bypass = ParamRef::FxBypass(ids[2]);
    let set = |rig: &mut Rig, value: bool| {
        let response = rig.offline.request(Request::Set(vec![ParamSet {
            target: bypass,
            value: ParamValue::Switch(value),
            ramp: None,
        }]));
        assert!(matches!(response, Response::Committed(_)), "{response:?}");
    };
    set(&mut rig, true);
    // Two enabled plug-ins: the worker bypasses the third slot itself.
    assert!(
        all(&rig.render(4, dc)[3][0], 1.0),
        "the third slot is bypassed"
    );
    set(&mut rig, false);

    assert_eq!(transact(&mut rig, set_disabled(ids[1], false)), latency);
    assert_eq!(rack.off(), 0b010, "the switch waits for the strip fade");
    // The strip fades down before the switch (8 blocks of 32).
    assert!(all(&rig.render(20, dc)[19][0], 1.0), "enabled, it plays");
    assert_eq!((fake.opened(), rack.off()), (1, 0));

    assert_eq!(transact(&mut rig, set_disabled(ids[1], true)), latency);
    assert!(all(&rig.render(20, dc)[19][0], 2.0));
    assert_eq!((fake.opened(), rack.off()), (1, 0b010));
}

/// Spec: a disabled FX stays in scenes. A recall sets its values in the
/// show while it is disabled (the plan has no slot for them), and enabling
/// it runs those values.
#[test]
fn a_recall_sets_a_disabled_plugin_and_enabling_plays_the_recalled_value() {
    let (mut show, ids) = show(&[Plug {
        gain: Some(0.25),
        ..NATIVE
    }]);
    show.fx[0].disabled = true;
    let scene = lambda_model::SceneId::generate();
    let stored = show
        .capture_scene(
            scene,
            1,
            "Half",
            lambda_model::Ramp::ZERO,
            lambda_model::RecallScope::everything(),
        )
        .unwrap();
    show.scenes.push(stored);
    let (offline, fake) = start(show, 2, rules(BLOCK));
    let mut rig = Rig { offline, frame: 0 };
    assert_eq!(fake.opened(), 0, "no rack for a disabled plug-in");

    let gain = ParamRef::Plugin(ids[0], FAKE_GAIN);
    let set = rig.offline.request(Request::Set(vec![ParamSet {
        target: gain,
        value: ParamValue::Number(0.5),
        ramp: None,
    }]));
    assert!(matches!(set, Response::Committed(_)), "{set:?}");
    let recall = rig
        .offline
        .request(Request::Scene(lambda_protocol::SceneRequest::Recall(scene)));
    assert!(matches!(recall, Response::Committed(_)), "{recall:?}");
    assert_eq!(
        rig.offline.control().show().param(&gain).unwrap().0,
        ParamValue::Number(0.25)
    );
    assert!(all(&rig.render(4, dc)[3][0], 1.0), "still disabled");

    transact(&mut rig, set_disabled(ids[0], false));
    assert_eq!(fake.opened(), 1);
    // The strip fades down before the new rack installs (8 blocks of 32).
    assert!(
        all(&rig.render(20, dc)[19][0], 0.5),
        "the recalled gain plays"
    );
}

/// Review finding E4: an engine that follows committed what its own
/// plug-ins reported (a window's value, a saved state), so its show moved
/// apart from the engine in control's. While it follows, its show stays,
/// and the plug-in gets the show's value and state back.
#[test]
fn a_following_engine_keeps_its_show_when_its_plugin_reports_a_value() {
    let (mut show, ids) = show(&[Plug {
        gain: Some(0.5),
        ..NATIVE
    }]);
    show.fx[0].plugin.as_mut().unwrap().state = PluginState::from(&b"stored"[..]);
    let (offline, fake) = start(show, 2, rules(BLOCK));
    let mut rig = Rig { offline, frame: 0 };
    rig.render(4, dc);
    rig.offline.control_mut().set_following(true);
    let before = rig.offline.control().show().clone();
    let revision = rig.offline.control().revision();
    let sent = fake.values().len();

    fake_rack(&fake, &ids).window_edit(ids[0], 0.25);
    fake_rack(&fake, &ids).edit_state(ids[0], b"edited");
    let saved = rig
        .offline
        .request(Request::Plugin(PluginRequest::State(ids[0])));
    assert_eq!(
        saved,
        Response::PluginState(PluginState::from(&b"stored"[..]))
    );
    rig.render(110, dc);
    assert_eq!(rig.offline.control().show(), &before);
    assert_eq!(rig.offline.control().revision(), revision);
    assert!(
        fake.values()[sent..].contains(&(ids[0], FAKE_GAIN, 0.5)),
        "the show's value goes back to the plug-in"
    );
}
