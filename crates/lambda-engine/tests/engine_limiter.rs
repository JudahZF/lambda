//! A limiter on a bus through the offline runner (architecture section 5):
//! the declared latency includes its look-ahead, the compiler delays a
//! second path to stay aligned with it, and no limited output sample is
//! above the ceiling.

#![allow(
    clippy::cast_precision_loss,
    reason = "test signals use small frame counts"
)]

use std::num::NonZeroU16;

use lambda_dsp::{FxKind, FxLatency, ParamId, SampleRate, Width, db_to_gain};
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, FxId, FxInstance,
    InputPatch, IoChannel, OutputPatch, OutputSource, Show, ShowId, SourceSide, Tap,
};

const BLOCK: u16 = 64;
const CEILING_DB: f32 = -3.0;

/// Input 0 → `vox` → main (with a limiter, if `limited`) → output 0, and
/// `vox` → an aux with no insert → output 1.
fn show(limited: bool) -> Show {
    let mut show = Show::new(
        ShowId::generate(),
        "Limiter",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let mut main = Bus::new(
        BusId::generate(),
        BusPreset::Main,
        Width::Mono,
        BusProfile::In32,
    );
    let aux = Bus::new(
        BusId::generate(),
        BusPreset::Aux,
        Width::Mono,
        BusProfile::In32,
    );
    let mut vox = Channel::new(ChannelId::generate(), "vox", Width::Mono);
    vox.sends.push(BusSend::new(main.id, Tap::PostFader));
    vox.sends.push(BusSend::new(aux.id, Tap::PostFader));
    if limited {
        let mut insert = FxInstance::new(FxId::generate(), FxKind::Limiter, Width::Mono);
        insert.params.0.insert(ParamId(2), CEILING_DB);
        main.inserts[0] = Some(insert.id);
        show.fx.push(insert);
    }
    show.patch.inputs.push(InputPatch {
        channel: vox.id,
        side: SourceSide::A,
        input: IoChannel(0),
    });
    show.patch.outputs.extend([
        OutputPatch {
            source: OutputSource::Bus(main.id),
            output: IoChannel(0),
            group: None,
        },
        OutputPatch {
            source: OutputSource::Bus(aux.id),
            output: IoChannel(1),
            group: None,
        },
    ]);
    show.channels.push(vox);
    show.buses.extend([main, aux]);
    show.validate().expect("the test show is valid");
    show
}

fn offline(show: Show) -> Offline {
    let config = OfflineConfig {
        block: BlockFrames::new(BLOCK).expect("a valid block size"),
        io: IoChannels {
            inputs: 1,
            outputs: 2,
        },
        workers: NonZeroU16::new(2).expect("two workers"),
        fx: lambda_engine::FxKinds::default(),
    };
    Offline::new(show, config).expect("the test show starts")
}

/// A 1 kHz sine of peak `amplitude`, `frames` long.
fn sine(amplitude: f32, frames: usize) -> Planar {
    let mut input = Planar::new(1, frames);
    for (n, sample) in input.iter_mut().flatten().enumerate() {
        *sample = amplitude * (std::f32::consts::TAU * 1_000.0 * n as f32 / 48_000.0).sin();
    }
    input
}

#[test]
fn a_bus_limiter_is_compensated_and_holds_its_ceiling() {
    let look_ahead = FxKind::Limiter.latency(lambda_dsp::SampleRate::Hz48000);
    assert_eq!(look_ahead, 72);
    let plain = offline(show(false)).control().latency();
    let mut engine = offline(show(true));
    let latency = engine.control().latency();
    assert_eq!(latency, plain + look_ahead, "the look-ahead is declared");
    let latency = usize::try_from(latency).expect("a small latency");

    // Below the ceiling the limiter passes the signal bit for bit, so the
    // compensated aux path plays the same samples at the same time.
    let quiet = engine.render(&sine(0.25, 4_800));
    let mut outputs = quiet.iter();
    let (main, aux) = (outputs.next().expect("main"), outputs.next().expect("aux"));
    assert!(main[..latency].iter().all(|&sample| sample == 0.0));
    assert!(main[latency..].iter().any(|&sample| sample.abs() > 0.2));
    assert_eq!(main, aux, "the two paths are aligned");

    // 12 dB over full scale: the aux plays it, the main bus stays at or
    // below the ceiling on every sample.
    let loud = engine.render(&sine(4.0, 9_600));
    let mut outputs = loud.iter();
    let (main, aux) = (outputs.next().expect("main"), outputs.next().expect("aux"));
    let ceiling = db_to_gain(CEILING_DB);
    let peak = main
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    assert!(peak <= ceiling, "{peak} is above the ceiling {ceiling}");
    assert!(peak > 0.99 * ceiling, "the limiter reaches its ceiling");
    assert!(aux.iter().any(|sample| sample.abs() > 3.9));
}
