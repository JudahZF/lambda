//! The control thread's preamp part against the fake device.

#![allow(clippy::float_cmp, reason = "the fake device's values are exact")]

use std::time::Duration;

use lambda_dsp::SampleRate;
use lambda_engine::runtime::{GainAt, InputGain};
use lambda_model::{IoChannel, Preamp, PreampId, PreampValue, PreampValues};
use lambda_protocol::InputOffset;

use super::fake::fake_target;
use super::{FakePreamps, Preamps};

/// A show preamp on fake input `index`.
fn preamp(index: u16, values: PreampValues) -> Preamp {
    Preamp {
        id: PreampId::generate(),
        target: fake_target(index),
        values,
    }
}

/// Values that the fake device offers, so its true values equal them.
const SHOW: PreampValues = PreampValues {
    gain_db: 39.6,
    pad: false,
    phantom: true,
    high_pass_hz: Some(80.0),
};

/// A fake device of two preamps with no phantom ramp, and the part that
/// drives it.
fn rig() -> (FakePreamps, Preamps) {
    let device = FakePreamps::with_ramp(2, Duration::ZERO);
    let part = Preamps::new(Some(Box::new(device.clone())));
    (device, part)
}

/// The show's values reach an owned target, phantom last, and only once;
/// the other target, with no owner setting, receives nothing. The report
/// gives the true values and the owner flag.
#[test]
fn an_owned_target_receives_the_show_values_phantom_last() {
    let (device, mut part) = rig();
    let show = [preamp(0, SHOW), preamp(1, SHOW)];
    let owners = [fake_target(0)];
    part.follow(&show, &owners, true);
    assert_eq!(
        device.received(),
        [
            (0, PreampValue::Gain(39.6)),
            (0, PreampValue::Pad(false)),
            (0, PreampValue::HighPass(Some(80.0))),
            (0, PreampValue::Phantom(true)),
        ]
    );
    part.follow(&show, &owners, true);
    assert_eq!(device.received().len(), 4, "nothing is pushed twice");
    let report = part.report();
    assert_eq!(report[0].state, Some(SHOW));
    assert!(report[0].owner);
    assert!(!report[1].owner);
    assert_eq!(report[1].state, device.values(1));
}

/// While another controller holds the device, or this engine follows in
/// its protected pair, the host sends nothing and reports the target
/// read-only.
#[test]
fn a_target_held_elsewhere_receives_nothing_and_is_read_only() {
    let (device, mut part) = rig();
    let show = [preamp(0, SHOW)];
    let owners = [fake_target(0)];
    part.follow(&show, &owners, false);
    assert!(!part.report()[0].owner);
    device.set_taken(true);
    part.follow(&show, &owners, true);
    assert_eq!(device.received(), []);
    assert!(!part.report()[0].owner);
    assert_ne!(part.report()[0].state, Some(SHOW));
}

/// A device that goes away reads Offline; when it comes back at its boot
/// state, the owner pushes every value again with phantom last.
#[test]
fn a_device_that_returns_gets_the_values_again_with_phantom_last() {
    let (device, mut part) = rig();
    let show = [preamp(0, SHOW)];
    let owners = [fake_target(0)];
    part.follow(&show, &owners, true);
    device.set_online(false);
    assert!(part.follow(&show, &owners, true));
    assert_eq!(part.report()[0].state, None);
    device.set_online(true);
    part.follow(&show, &owners, true);
    let again: Vec<_> = device.received().split_off(4);
    assert_eq!(
        again,
        [
            (0, PreampValue::Gain(39.6)),
            (0, PreampValue::Pad(false)),
            (0, PreampValue::HighPass(Some(80.0))),
            (0, PreampValue::Phantom(true)),
        ]
    );
    part.follow(&show, &owners, true);
    assert_eq!(part.report()[0].state, Some(SHOW));
}

/// The device clamps a value that it does not offer, and keeps its value
/// when it refuses one: the report carries the device's true values.
#[test]
fn the_report_carries_the_true_values_when_the_device_clamps_or_refuses() {
    let (device, mut part) = rig();
    let owners = [fake_target(0)];
    let loud = PreampValues {
        gain_db: 75.0,
        high_pass_hz: Some(1000.0),
        ..SHOW
    };
    part.follow(&[preamp(0, loud)], &owners, true);
    part.follow(&[preamp(0, loud)], &owners, true);
    let state = part.report()[0].state.unwrap();
    assert_eq!(state.gain_db, 68.6);
    assert_eq!(state.high_pass_hz, Some(400.0));

    device.set_refusing(true);
    part.follow(
        &[preamp(
            0,
            PreampValues {
                gain_db: 20.0,
                ..loud
            },
        )],
        &owners,
        true,
    );
    part.follow(
        &[preamp(
            0,
            PreampValues {
                gain_db: 20.0,
                ..loud
            },
        )],
        &owners,
        true,
    );
    assert_eq!(part.report()[0].state.unwrap().gain_db, 68.6);
}

/// `db` as the engine's linear gain.
fn gain_of(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

/// Another controller steps the gain by +6 dB at frame 4800: an engine
/// that does not own the preamp keeps −6 dB for its input from that
/// frame, and the report lists it. The owner does not compensate.
#[test]
fn a_step_by_another_controller_becomes_an_offset_from_its_frame() {
    let (device, mut part) = rig();
    let show = [preamp(0, SHOW), preamp(1, SHOW)];
    let owners = [fake_target(1)];
    part.follow(&show, &owners, true);
    assert!(part.take_gains(SampleRate::Hz48000).is_empty());
    device.step_gain(0, 6.0, 4800);
    device.step_gain(1, 6.0, 4800);
    assert!(part.follow(&show, &owners, true));
    assert_eq!(
        part.take_gains(SampleRate::Hz48000),
        [InputGain {
            input: IoChannel(0),
            gain: gain_of(-6.0),
            at: GainAt::Frame(4800),
            ramp: 0,
        }],
        "only the preamp that this engine does not own"
    );
    let report = part.compensation(0, 0).unwrap();
    assert_eq!(
        report.offsets,
        [InputOffset {
            input: IoChannel(0),
            db: -6.0
        }]
    );
    device.step_gain(0, -6.0, 9600);
    part.follow(&show, &owners, true);
    assert_eq!(part.take_gains(SampleRate::Hz48000)[0].gain, 1.0);
    assert_eq!(
        part.compensation(0, 0),
        None,
        "steps that cancel leave none"
    );
}

/// A clear sets the offset back to unity over 10 ms (480 frames at
/// 48 kHz). A device that comes back is a new reference: its inputs'
/// offsets clear. A new engine starts with none.
#[test]
fn a_clear_a_returning_device_and_a_new_engine_reset_the_offsets() {
    let (device, mut part) = rig();
    let show = [preamp(0, SHOW)];
    part.follow(&show, &[], true);
    device.step_gain(0, 3.0, 100);
    part.follow(&show, &[], true);
    part.take_gains(SampleRate::Hz48000);
    assert!(part.clear(IoChannel(0)));
    assert!(!part.clear(IoChannel(0)), "the offset is gone");
    assert_eq!(
        part.take_gains(SampleRate::Hz48000),
        [InputGain {
            input: IoChannel(0),
            gain: 1.0,
            at: GainAt::Next,
            ramp: 480,
        }]
    );

    device.step_gain(0, 3.0, 200);
    part.follow(&show, &[], true);
    device.set_online(false);
    part.follow(&show, &[], true);
    device.set_online(true);
    part.follow(&show, &[], true);
    assert_eq!(part.compensation(0, 0), None);
    assert_eq!(
        part.take_gains(SampleRate::Hz48000).last().unwrap().gain,
        1.0
    );

    device.step_gain(0, 3.0, 300);
    part.follow(&show, &[], true);
    part.engine_started();
    assert_eq!(part.compensation(2, 40).unwrap().offsets, []);
    assert!(part.take_gains(SampleRate::Hz48000).is_empty());
}
