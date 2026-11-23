//! Plug-in CPU in the rack report and in admission, with the in-process
//! fake worker (architecture section 5.1, "Admission"):
//!
//! - The rack report gives the rack's window and the worker's time for a
//!   block over the last period, from a slow fake worker.
//! - A rack that holds one plug-in gives its measured time after
//!   [`MEASURE_BLOCKS`] blocks, for the host to store as its cost.
//! - Admission counts the stored costs: a rack whose cost does not fit its
//!   window is refused with the plug-in and the numbers; the same rack with
//!   no stored cost is admitted and its plug-in is "not measured".
//! - Admission takes the cost of the version that the host runs for the
//!   show's reference, not the cost of the show's version.

use std::num::NonZeroU16;
use std::time::Duration;

use lambda_dsp::{SampleRate, Width};
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels};
use lambda_engine::rack::fake::{FakeRacks, fake_catalog};
use lambda_engine::rack::{
    MEASURE_BLOCKS, PluginCost, PluginVersions, Qualification, RackConfig, RackRules,
};
use lambda_engine::{FxKinds, StartError};
use lambda_model::{
    Channel, ChannelId, ClockSource, DirectTap, FxId, FxInstance, InputPatch, IoChannel, ObjectRef,
    OutputPatch, OutputSource, PluginPlatform, Show, ShowId, SourceSide,
};
use lambda_protocol::{EditorMode, Limit, RackState, RackTime};

const BLOCK: u16 = 32;
const FRAMES: usize = BLOCK as usize;
/// One block of 32 frames at 48 kHz; the offline engine's rack window.
const PERIOD_NS: u32 = 666_666;
/// The blocks of one report period: one second at 48 kHz.
const PERIOD_BLOCKS: usize = 48_000 / FRAMES;

/// One mono channel, input 0 to output 0, with the native fake plug-in in
/// insert 1.
fn show() -> (Show, FxId) {
    let mut show = Show::new(
        ShowId::generate(),
        "Rack cost",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let mut channel = Channel::new(ChannelId::generate(), "A", Width::Mono);
    let fx = FxInstance::plugin(FxId::generate(), Width::Mono, fake_catalog()[0].clone());
    let id = fx.id;
    channel.inserts[0] = Some(id);
    show.fx.push(fx);
    show.patch.inputs.push(InputPatch {
        channel: channel.id,
        side: SourceSide::A,
        input: IoChannel(0),
    });
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Direct {
            channel: channel.id,
            tap: DirectTap::PreFader,
        },
        output: IoChannel(0),
        group: None,
    });
    show.channels.push(channel);
    show.validate().expect("a valid show");
    (show, id)
}

/// Native racks at 32 frames with a 100 µs floor, and `costs`.
fn rules(costs: Vec<PluginCost>) -> RackRules {
    RackRules {
        qualified: vec![Qualification {
            platform: PluginPlatform::Native,
            block: BlockFrames::new(BLOCK).unwrap(),
            floor: Duration::from_micros(100),
        }],
        mixed: Vec::new(),
        vm: Vec::new(),
        max_workers: 16,
        worker_cores: true,
        costs,
        versions: None,
    }
}

/// The stored cost `time` of the native fake plug-in at 32 frames, 48 kHz.
fn cost(time: Duration) -> PluginCost {
    let plugin = &fake_catalog()[0];
    PluginCost {
        class_id: plugin.class_id.clone(),
        version: plugin.version.clone(),
        platform: plugin.platform,
        vm: false,
        block: BlockFrames::new(BLOCK).unwrap(),
        rate: SampleRate::Hz48000,
        time,
    }
}

fn start(show: Show, rules: RackRules) -> Result<(Offline, FakeRacks), StartError> {
    let fake = FakeRacks::new();
    let racks = RackConfig {
        host: Box::new(fake.clone()),
        rules,
        editors: Some(EditorMode::Screen),
    };
    let config = OfflineConfig {
        block: BlockFrames::new(BLOCK).unwrap(),
        io: IoChannels {
            inputs: 1,
            outputs: 1,
        },
        workers: NonZeroU16::new(1).unwrap(),
        fx: FxKinds::default(),
    };
    Offline::with_racks(show, config, Some(racks)).map(|offline| (offline, fake))
}

fn render(offline: &mut Offline, blocks: usize) {
    let input = [0.5_f32; FRAMES];
    let mut output = [0.0_f32; FRAMES];
    for _ in 0..blocks {
        offline.render_block(&[&input], &mut [&mut output]);
    }
}

/// Spec: the rack report gives the rack's window and, after one period of
/// about one second, the 99th percentile and the largest of the worker's
/// block times. A worker that gives no time has none; a block time over
/// the window is a miss.
#[test]
fn a_slow_rack_reports_its_time_and_window() {
    let (show, id) = show();
    let (mut offline, fake) = start(show, rules(Vec::new())).expect("the engine starts");
    render(&mut offline, PERIOD_BLOCKS + 1);
    let report = offline.control().racks().remove(0);
    assert_eq!(report.state, RackState::Running);
    assert_eq!(report.window_ns, PERIOD_NS);
    assert_eq!(report.time, None, "the fake gives no time by default");

    let rack = fake.rack(id).expect("the engine opened the rack");
    rack.set_time(Duration::from_micros(500));
    render(&mut offline, 2 * PERIOD_BLOCKS);
    let report = offline.control().racks().remove(0);
    assert_eq!(
        report.time,
        Some(RackTime {
            p99_ns: 500_000,
            max_ns: 500_000
        }),
    );
    assert_eq!(report.misses, 0);

    rack.set_time(Duration::from_micros(700));
    render(&mut offline, 2);
    let report = offline.control().racks().remove(0);
    assert_eq!(report.misses, 1, "700 µs is over the 667 µs window");
    assert_eq!(
        report.state,
        RackState::Fallback(lambda_protocol::RackFault::Miss)
    );
}

/// Spec: a rack that holds one plug-in gives the 99th percentile of each
/// span of [`MEASURE_BLOCKS`] timed blocks, for the host's stored cost; not
/// before.
#[test]
fn a_rack_of_one_plugin_gives_its_measured_time_after_the_measurement_span() {
    let (show, id) = show();
    let (mut offline, fake) = start(show, rules(Vec::new())).expect("the engine starts");
    render(&mut offline, 10);
    fake.rack(id).unwrap().set_time(Duration::from_micros(150));
    // The first read after the change returns a block that the worker
    // made before it, with no time: `span` blocks give `span − 1` times.
    let span = usize::try_from(MEASURE_BLOCKS).unwrap();
    render(&mut offline, span);
    assert_eq!(offline.control().rack_measurements(), []);
    render(&mut offline, 1);
    assert_eq!(
        offline.control().rack_measurements(),
        [(id, Duration::from_micros(150))]
    );
}

/// Spec (decision 4): a rack needs (segments − 1) × hop margin + floor +
/// Σ stored cost × 1.25 in its window. A stored cost over the window
/// refuses the show with `PluginCost`, the plug-in and the numbers; the
/// same rack with no stored cost is admitted and reports its plug-in as
/// not measured. A cost that fits is admitted and the plug-in is measured.
#[test]
fn a_stored_cost_over_the_window_refuses_the_rack_and_no_cost_admits_it() {
    let (show, id) = show();
    let Err(StartError::Rejected(reasons)) =
        start(show.clone(), rules(vec![cost(Duration::from_micros(500))]))
    else {
        panic!("a rack whose cost is over its window must be refused");
    };
    assert_eq!(reasons.len(), 1, "{reasons:?}");
    assert_eq!(reasons[0].limit, Limit::PluginCost);
    assert_eq!(reasons[0].needed, 100_000 + 625_000);
    assert_eq!(reasons[0].available, u64::from(PERIOD_NS));
    assert_eq!(reasons[0].objects, [ObjectRef::Fx(id)]);

    let (offline, _) = start(show.clone(), rules(Vec::new())).expect("no cost: admitted");
    assert_eq!(offline.control().racks()[0].unmeasured, [id]);

    let (offline, _) =
        start(show, rules(vec![cost(Duration::from_micros(400))])).expect("a cost that fits");
    assert_eq!(offline.control().racks()[0].unmeasured, []);
}

/// Spec (architecture 5.1, "Plug-in cost"; review of 14 November, finding
/// 4): the show refers to version 1.0.0 and the host runs a newer build,
/// 2.0.0, for it. Admission counts the cost of 2.0.0: its 500 µs refuses
/// the rack although the 1.0.0 cost (100 µs) fits. With no cost for the
/// version that runs, the plug-in is not measured, also when the show's
/// version has one. Without an answer from the host, the show's version
/// counts.
#[test]
fn admission_counts_the_cost_of_the_version_that_the_host_runs() {
    let (show, id) = show();
    let newer = |time| PluginCost {
        version: "2.0.0".into(),
        ..cost(time)
    };
    let runs_newer = || {
        Some(PluginVersions::new(|plugin, vm| {
            (!vm && plugin.class_id == fake_catalog()[0].class_id).then(|| "2.0.0".to_owned())
        }))
    };
    let both = vec![
        cost(Duration::from_micros(100)),
        newer(Duration::from_micros(500)),
    ];
    let Err(StartError::Rejected(reasons)) = start(
        show.clone(),
        RackRules {
            versions: runs_newer(),
            ..rules(both.clone())
        },
    ) else {
        panic!("the cost of the version that runs must refuse the rack");
    };
    assert_eq!(reasons[0].limit, Limit::PluginCost);
    assert_eq!(reasons[0].needed, 100_000 + 625_000);

    let only_old = RackRules {
        versions: runs_newer(),
        ..rules(vec![cost(Duration::from_micros(100))])
    };
    let (offline, _) = start(show.clone(), only_old).expect("no cost for 2.0.0: admitted");
    assert_eq!(offline.control().racks()[0].unmeasured, [id]);

    assert!(
        start(show, rules(both)).is_ok(),
        "no answer: the show's version, 1.0.0, counts"
    );
}
