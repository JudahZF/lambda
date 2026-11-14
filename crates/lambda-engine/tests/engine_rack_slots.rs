//! Disable, enable and bypass inside a running plug-in rack, with the
//! in-process fake worker (architecture section 5.1, "Slots that are off"
//! and "Bypass"):
//!
//! - A disabled plug-in stays in its rack as a slot that is off: disable
//!   and enable keep the rack, its counters and the declared latency. The
//!   strip dips with the strip fade and has no step and no dry block, also
//!   when the switch of the slot takes blocks.
//! - A show with a disabled plug-in plays as before this rule.
//! - A whole-rack bypass crossfades with no step in both directions.
//!
//! The input is DC, so every step on the output comes from a fade, and the
//! bound is the fade's own increment. Each render is bit-identical for 1, 2
//! and 8 workers.

#![allow(clippy::float_cmp, reason = "the fake makes exact values")]

use std::num::NonZeroU16;
use std::time::Duration;

use lambda_dsp::{SampleRate, Width};
use lambda_engine::FxKinds;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_engine::rack::fake::{FAKE_GAIN, FakeRacks, fake_catalog};
use lambda_engine::rack::{Qualification, RackConfig, RackRules};
use lambda_model::{
    Channel, ChannelId, ClockSource, DirectTap, Edit, FxId, FxInstance, InputPatch, IoChannel,
    OutputPatch, OutputSource, ParamRef, ParamSet, ParamValue, PluginPlatform, Show, ShowId,
    SourceSide,
};
use lambda_protocol::{EditorMode, RackReport, RackState, Request, Response, Transaction};

const BLOCK: u16 = 64;
const FRAMES: usize = BLOCK as usize;
/// The DC input of the rack's channel.
const INPUT: f32 = 0.25;
/// Blocks before an edit and from an edit until every fade is over.
const SETTLE: usize = 40;
/// Frames of the strip fade (5 ms) and of the bypass crossfade (10 ms).
const STRIP_FADE: f32 = 240.0;
const CROSSFADE: f32 = 480.0;

/// Channel A (input 0) with one fake plug-in per gain value in its first
/// inserts, to output 0 (direct, pre-fader: after the inserts). Returns the
/// show and the plug-in IDs.
fn show(values: &[f32]) -> (Show, Vec<FxId>) {
    let mut show = Show::new(
        ShowId::generate(),
        "Slots",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let mut a = Channel::new(ChannelId::generate(), "A", Width::Mono);
    let reference = fake_catalog()
        .into_iter()
        .find(|plugin| plugin.platform == PluginPlatform::Native)
        .unwrap();
    let mut ids = Vec::new();
    for (slot, value) in a.inserts.iter_mut().zip(values) {
        let mut fx = FxInstance::plugin(FxId::generate(), Width::Mono, reference.clone());
        fx.plugin
            .as_mut()
            .unwrap()
            .values
            .0
            .insert(FAKE_GAIN, *value);
        *slot = Some(fx.id);
        ids.push(fx.id);
        show.fx.push(fx);
    }
    show.patch.inputs.push(InputPatch {
        channel: a.id,
        side: SourceSide::A,
        input: IoChannel(0),
    });
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Direct {
            channel: a.id,
            tap: DirectTap::PreFader,
        },
        output: IoChannel(0),
        group: None,
    });
    show.channels = vec![a];
    show.validate().unwrap();
    (show, ids)
}

/// The engine with the fake worker and `workers` DSP workers.
fn start(show: Show, workers: u16) -> (Offline, FakeRacks) {
    let fake = FakeRacks::new();
    let block = BlockFrames::new(BLOCK).unwrap();
    let rules = RackRules {
        qualified: vec![Qualification {
            platform: PluginPlatform::Native,
            block,
            floor: Duration::ZERO,
        }],
        mixed: Vec::new(),
        max_workers: 16,
        worker_cores: true,
        costs: Vec::new(),
    };
    let config = OfflineConfig {
        block,
        io: IoChannels {
            inputs: 1,
            outputs: 1,
        },
        workers: NonZeroU16::new(workers).unwrap(),
        fx: FxKinds::default(),
    };
    let racks = RackConfig {
        host: Box::new(fake.clone()),
        rules,
        editors: Some(EditorMode::Screen),
    };
    let offline = Offline::with_racks(show, config, Some(racks)).unwrap();
    (offline, fake)
}

/// Renders `blocks` blocks of DC and appends output 0 to `out`.
fn render(offline: &mut Offline, blocks: usize, out: &mut Vec<f32>) {
    let mut input = Planar::new(1, blocks * FRAMES);
    input.channel_mut(0).fill(INPUT);
    out.extend_from_slice(offline.render(&input).channel(0));
}

fn commit(offline: &mut Offline, edits: Vec<Edit>) -> u32 {
    let response = offline.request(Request::Transaction(Transaction {
        base: offline.control().revision(),
        edits,
    }));
    let Response::Accepted(accepted) = response else {
        panic!("{response:?}");
    };
    accepted.latency
}

fn set(offline: &mut Offline, target: ParamRef, value: ParamValue) {
    let response = offline.request(Request::Set(vec![ParamSet {
        target,
        value,
        ramp: None,
    }]));
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
}

/// The largest step between neighbour samples.
fn largest_step(samples: &[f32]) -> f32 {
    samples
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

fn report(offline: &Offline) -> RackReport {
    let mut racks = offline.control().racks();
    assert_eq!(racks.len(), 1, "one rack");
    racks.remove(0)
}

/// What one disable and enable run saw.
struct Run {
    output: Vec<f32>,
    /// The declared latency at start, after the disable, after the enable.
    latencies: [u32; 3],
    report: RackReport,
    opened: usize,
    switches: u64,
}

/// Plays a rack of two gains (×1.5, then ×2), disables the first, sets its
/// gain to ×1.2 while it is disabled, and enables it again. Each switch of
/// the slot takes `switch_wait` blocks.
fn disable_and_enable(workers: u16, switch_wait: u32) -> (Run, Vec<FxId>) {
    let (show, ids) = show(&[0.75, 1.0]);
    let (mut offline, fake) = start(show, workers);
    let rack = fake.rack(ids[1]).unwrap();
    rack.set_switch_wait(switch_wait);
    let mut output = Vec::new();
    let start = offline.control().latency();
    render(&mut offline, SETTLE, &mut output);

    let disabled = commit(
        &mut offline,
        vec![Edit::SetFxDisabled {
            fx: ids[0],
            disabled: true,
        }],
    );
    render(&mut offline, SETTLE, &mut output);
    assert_eq!(rack.off(), 0b01, "the worker runs the first slot off");
    set(
        &mut offline,
        ParamRef::Plugin(ids[0], FAKE_GAIN),
        ParamValue::Number(0.6),
    );
    render(&mut offline, 2, &mut output);

    let enabled = commit(
        &mut offline,
        vec![Edit::SetFxDisabled {
            fx: ids[0],
            disabled: false,
        }],
    );
    render(&mut offline, SETTLE, &mut output);
    assert_eq!(rack.off(), 0, "both slots run");
    let run = Run {
        output,
        latencies: [start, disabled, enabled],
        report: report(&offline),
        opened: fake.opened(),
        switches: rack.switches(),
    };
    (run, ids)
}

/// Spec (architecture 5.1, "Slots that are off"; the faults and console
/// features plan, item A2 and decision 2): disabling and enabling one
/// plug-in of a two-plug-in rack keeps the rack. No new rack opens, no
/// fallback, miss, fault or replacement; the declared latency stays; the
/// worker switches the slot twice. The neighbour's wet audio has no gap
/// and no dry block: the strip dips with the 5 ms fade only, so no step is
/// larger than the fade's own increment (a dry block would step by the
/// dry level), and the levels before, between and after are exact. The
/// value set while the plug-in was disabled plays after the enable. A slow
/// switch (four blocks) keeps the strip down until the worker runs it.
#[test]
fn disable_and_enable_in_a_rack_keep_the_rack_with_no_step() {
    for switch_wait in [0, 4] {
        let renders: Vec<_> = [1, 2, 8]
            .into_iter()
            .map(|workers| disable_and_enable(workers, switch_wait))
            .collect();
        let (run, ids) = &renders[0];
        for (other, _) in &renders[1..] {
            let same =
                (other.output.iter().zip(&run.output)).all(|(a, b)| a.to_bits() == b.to_bits());
            assert!(same, "the same output for 1, 2 and 8 workers");
        }
        assert_eq!(run.opened, 1, "no new rack");
        assert_eq!(run.switches, 2);
        let [start, disabled, enabled] = run.latencies;
        assert_eq!((disabled, enabled), (start, start), "no latency moves");
        let report = &run.report;
        assert_eq!(report.fx, *ids, "the rack keeps both plug-ins");
        assert_eq!(report.state, RackState::Running);
        let counts = [
            report.misses,
            report.faults,
            report.fallbacks,
            report.replacements,
        ];
        assert_eq!(counts, [0; 4], "no fallback and no new worker");

        let block = |n: usize| &run.output[n * FRAMES..(n + 1) * FRAMES];
        let level = |n: usize| block(n)[0];
        assert!(
            block(SETTLE - 1).iter().all(|s| *s == INPUT * 3.0),
            "both gains"
        );
        let between = 2 * SETTLE - 1;
        assert!(
            block(between).iter().all(|s| *s == INPUT * 2.0),
            "the second gain only"
        );
        assert_eq!(
            level(between + 2),
            INPUT * 2.0,
            "the disabled value is not heard"
        );
        let end = run.output.len() / FRAMES - 1;
        assert!(
            block(end).iter().all(|s| *s == INPUT * 2.4),
            "the new value plays"
        );
        let bound = INPUT * 3.0 / STRIP_FADE + 1e-6;
        // From the settled rack on: the start has the new rack's fallback.
        let step = largest_step(&run.output[(SETTLE - 1) * FRAMES..]);
        assert!(
            step <= bound,
            "switch wait {switch_wait}: a step of {step}, bound {bound}"
        );
    }
}

/// Spec (a show from before item A2): a disabled plug-in that is a slot
/// that is off passes audio untouched, so a show with one plays the same
/// samples as before, when the disabled plug-in was out of the rack: here
/// the show without it. With a reserve of 0 the latency is the same too.
#[test]
fn a_show_with_a_disabled_plugin_plays_as_before() {
    let (mut with, ids) = show(&[0.75, 1.0]);
    with.fx[0].disabled = true;
    let (without, _) = show(&[1.0]);
    let mut outputs = Vec::new();
    for show in [with, without] {
        let (mut offline, _) = start(show, 2);
        let mut output = Vec::new();
        render(&mut offline, 10, &mut output);
        outputs.push((output, offline.control().latency(), report(&offline).fx));
    }
    let [(with, with_latency, with_fx), (without, without_latency, _)] =
        <[_; 2]>::try_from(outputs).unwrap();
    assert_eq!(with_fx, ids, "the disabled plug-in is a slot of the rack");
    assert_eq!(with_latency, without_latency);
    let same = (with.iter().zip(&without)).all(|(a, b)| a.to_bits() == b.to_bits());
    assert!(same, "the same samples");
}

/// Spec (architecture 5.1, "Bypass"; review of 13 November): a settled
/// gain rack doubles DC of 0.25. Bypass crosses to the delayed dry signal
/// over 10 ms, and the worker gets the bypass only after that, so no step
/// is larger than the crossfade's own increment, |wet − dry| / 480. Bypass
/// off tells the worker at once and crosses back only when its wet output
/// arrives. Steady, the rack plays exactly dry when bypassed and exactly
/// wet when not.
#[test]
fn a_whole_rack_bypass_crossfades_with_no_step() {
    let renders: Vec<Vec<f32>> = [1, 2, 8]
        .into_iter()
        .map(|workers| {
            let (show, ids) = show(&[1.0]);
            let (mut offline, _) = start(show, workers);
            let mut output = Vec::new();
            render(&mut offline, SETTLE, &mut output);
            for bypass in [true, false] {
                set(
                    &mut offline,
                    ParamRef::FxBypass(ids[0]),
                    ParamValue::Switch(bypass),
                );
                render(&mut offline, SETTLE, &mut output);
            }
            output
        })
        .collect();
    for other in &renders[1..] {
        let same = (other.iter().zip(&renders[0])).all(|(a, b)| a.to_bits() == b.to_bits());
        assert!(same, "the same output for 1, 2 and 8 workers");
    }
    let output = &renders[0];
    let block = |n: usize| &output[n * FRAMES..(n + 1) * FRAMES];
    assert!(block(SETTLE - 1).iter().all(|s| *s == 2.0 * INPUT), "wet");
    assert!(block(2 * SETTLE - 1).iter().all(|s| *s == INPUT), "dry");
    assert!(
        block(3 * SETTLE - 1).iter().all(|s| *s == 2.0 * INPUT),
        "wet again"
    );
    let bound = INPUT / CROSSFADE + 1e-6;
    for (edge, what) in [(SETTLE, "bypass on"), (2 * SETTLE, "bypass off")] {
        let step = largest_step(&output[edge * FRAMES - 1..(edge + SETTLE) * FRAMES]);
        assert!(step <= bound, "{what}: a step of {step}, bound {bound}");
    }
}
