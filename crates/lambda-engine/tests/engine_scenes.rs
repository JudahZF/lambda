//! Scene Undo in a running engine: a ramped recall, then Undo, brings a
//! fader back to its level before the recall, in the audio.

use std::num::NonZeroU16;

use lambda_dsp::{SampleRate, Width};
use lambda_engine::FxKinds;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, GroupSet,
    InputPatch, IoChannel, OutputPatch, OutputSource, ParamGroup, Ramp, RecallScope, SceneId,
    ScopeRule, Show, ShowId, SourceSide, StripSet, Tap,
};
use lambda_protocol::{Request, Response, SceneRequest};

/// 300 ms at 48 kHz: past the 200 ms ramp of the scene.
const SETTLE: usize = 14_400;

/// A 1 kHz tone on input 0 through a channel at 0 dB to a mono main on
/// output 0, and a scene that stores the fader at -20 dB with a 200 ms
/// ramp.
fn show() -> (Show, SceneId) {
    let mut show = Show::new(
        ShowId::generate(),
        "Undo",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let channel = ChannelId::generate();
    let main = BusId::generate();
    let mut ch = Channel::new(channel, "Tone", Width::Mono);
    ch.sends.push(BusSend::new(main, Tap::PostFader));
    ch.fader_db = -20.0;
    show.channels.push(ch);
    show.buses.push(Bus::new(
        main,
        BusPreset::Main,
        Width::Mono,
        BusProfile::In32,
    ));
    show.patch.inputs.push(InputPatch {
        channel,
        side: SourceSide::A,
        input: IoChannel(0),
    });
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Bus(main),
        output: IoChannel(0),
        group: None,
    });
    let scope = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
    }]);
    let scene = SceneId::generate();
    let ramp = Ramp::from_ms(200).unwrap();
    let down = show.capture_scene(scene, 1, "Down", ramp, scope).unwrap();
    show.scenes.push(down);
    show.channels[0].fader_db = 0.0;
    show.validate().unwrap();
    (show, scene)
}

/// Renders `frames` of the tone, continuing at `start`, and returns the RMS
/// level of output 0 over the last quarter, in dB.
fn render(offline: &mut Offline, start: usize, frames: usize) -> f64 {
    let mut input = Planar::new(1, frames);
    for (n, sample) in input.channel_mut(0).iter_mut().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "frames stay below 2^24")]
        let t = (start + n) as f32 / 48_000.0;
        *sample = 0.5 * (std::f32::consts::TAU * 1_000.0 * t).sin();
    }
    let output = offline.render(&input);
    let tail = &output.channel(0)[frames * 3 / 4..];
    #[allow(clippy::cast_precision_loss, reason = "a short block")]
    let mean = tail.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / tail.len() as f64;
    10.0 * mean.log10()
}

#[test]
fn undo_after_a_ramped_recall_brings_the_fader_level_back() {
    let (show, scene) = show();
    let mut offline = Offline::new(
        show,
        OfflineConfig {
            block: BlockFrames::new(64).unwrap(),
            io: IoChannels {
                inputs: 1,
                outputs: 1,
            },
            workers: NonZeroU16::new(1).unwrap(),
            fx: FxKinds::default(),
        },
    )
    .unwrap();
    let before = render(&mut offline, 0, SETTLE);
    assert!(before > -20.0, "the tone plays: {before} dB");

    let recall = offline.request(Request::Scene(SceneRequest::Recall(scene)));
    assert!(matches!(recall, Response::Committed(_)), "{recall:?}");
    let recalled = render(&mut offline, SETTLE, SETTLE);
    assert!(
        (recalled - (before - 20.0)).abs() < 0.1,
        "the recall takes the fader to -20 dB: {before} dB to {recalled} dB"
    );

    let undo = offline.request(Request::Scene(SceneRequest::Undo));
    assert!(matches!(undo, Response::Committed(_)), "{undo:?}");
    // Halfway through the 200 ms ramp, the level is between the two.
    let halfway = render(&mut offline, 2 * SETTLE, 4_800);
    assert!(
        halfway > recalled + 1.0 && halfway < before - 1.0,
        "the undo ramps: {halfway} dB"
    );
    let undone = render(&mut offline, 2 * SETTLE + 4_800, SETTLE);
    assert!(
        (undone - before).abs() < 0.01,
        "Undo brings the level back: {before} dB, then {undone} dB"
    );
}
