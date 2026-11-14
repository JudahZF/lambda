//! The control thread's preamp part against the fake device.

#![allow(clippy::float_cmp, reason = "the fake device's values are exact")]

use std::time::Duration;

use lambda_model::{Preamp, PreampId, PreampValue, PreampValues};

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
