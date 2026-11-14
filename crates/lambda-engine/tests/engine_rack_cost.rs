//! Plug-in CPU in the rack report, with the in-process fake worker
//! (architecture section 5.1, "Report"): the rack report gives the rack's
//! window and the worker's time for a block over the last period, from a
//! slow fake worker.

use std::num::NonZeroU16;
use std::time::Duration;

use lambda_dsp::{SampleRate, Width};
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels};
use lambda_engine::rack::fake::{FakeRacks, fake_catalog};
use lambda_engine::rack::{Qualification, RackConfig, RackRules};
use lambda_engine::{FxKinds, StartError};
use lambda_model::{
    Channel, ChannelId, ClockSource, DirectTap, FxId, FxInstance, InputPatch, IoChannel,
    OutputPatch, OutputSource, PluginPlatform, Show, ShowId, SourceSide,
};
use lambda_protocol::{EditorMode, RackState, RackTime};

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
    });
    show.channels.push(channel);
    show.validate().expect("a valid show");
    (show, id)
}

/// Native racks at 32 frames with a 100 µs floor.
fn rules() -> RackRules {
    RackRules {
        qualified: vec![Qualification {
            platform: PluginPlatform::Native,
            block: BlockFrames::new(BLOCK).unwrap(),
            floor: Duration::from_micros(100),
        }],
        mixed: Vec::new(),
        max_workers: 16,
        worker_cores: true,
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
    let (mut offline, fake) = start(show, rules()).expect("the engine starts");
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
