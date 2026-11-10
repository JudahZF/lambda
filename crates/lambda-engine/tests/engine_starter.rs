//! First sound: a new Front of house show is silent, and plays input 1 on
//! outputs 1 and 2 when the operator raises the fader of channel 1.

#![allow(clippy::float_cmp, reason = "silence and default faders are exact")]

use std::f32::consts::FRAC_1_SQRT_2;
use std::num::NonZeroU16;

use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_model::{ClockSource, SampleRate, Show, ShowId, Starter};

const FRAMES: usize = 4096;

#[test]
fn front_of_house_starter_plays_input_one_when_its_fader_is_raised() {
    let mut show = Show::new(
        ShowId::generate(),
        "First sound",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    show.apply(&Starter::FrontOfHouse.edits(2, 2).unwrap())
        .unwrap();
    // Every channel fader starts off, so no input sounds until the
    // operator raises one; the buses are at 0 dB.
    assert!(
        show.channels
            .iter()
            .all(|channel| channel.fader_db == f32::NEG_INFINITY)
    );
    assert!(show.buses.iter().all(|bus| bus.fader_db == 0.0));

    let config = OfflineConfig {
        fx: lambda_engine::FxKinds::default(),
        block: BlockFrames::new(64).unwrap(),
        io: IoChannels {
            inputs: 2,
            outputs: 2,
        },
        workers: NonZeroU16::MIN,
    };
    // A 1 kHz sine on input 1, silence on input 2.
    let mut input = Planar::new(2, FRAMES);
    for (n, sample) in input.iter_mut().next().unwrap().iter_mut().enumerate() {
        let n = f32::from(u16::try_from(n).unwrap());
        *sample = 0.5 * (std::f32::consts::TAU * 1000.0 * n / 48_000.0).sin();
    }

    // As it starts, the show is silent.
    let mut silent = Offline::new(show.clone(), config).unwrap();
    let output = silent.render(&input);
    assert!(output.iter().all(|side| side.iter().all(|s| *s == 0.0)));

    // The operator raises the fader of channel 1.
    show.channels[0].fader_db = 0.0;
    let mut offline = Offline::new(show, config).unwrap();
    let latency = usize::try_from(offline.control().latency()).unwrap();
    let output = offline.render(&input);

    // The mono channel is centred: the constant-power pan law gives each
    // side 1/sqrt(2) (-3 dB). The post-fader send, the main bus and its
    // balance are at unity, and the flat EQ and the bypassed inserts pass
    // the signal unchanged.
    let source = input.iter().next().unwrap();
    for (index, side) in output.iter().enumerate() {
        assert!(side[..latency].iter().all(|s| *s == 0.0), "output {index}");
        for (n, sample) in side[latency..].iter().enumerate() {
            let expected = source[n] * FRAC_1_SQRT_2;
            assert!(
                (sample - expected).abs() < 1e-4,
                "output {index}, frame {n}: {sample} is not {expected}"
            );
        }
    }
}
