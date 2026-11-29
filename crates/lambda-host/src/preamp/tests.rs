//! The control thread's preamp part against the fake device, and against
//! a scripted backend that sends what a hostile or odd device could.

#![allow(clippy::float_cmp, reason = "the fake device's values are exact")]

use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use lambda_dsp::SampleRate;
use lambda_engine::runtime::{GainAt, InputGain};
use lambda_model::{IoChannel, Preamp, PreampId, PreampTarget, PreampValue, PreampValues};
use lambda_protocol::InputOffset;

use super::fake::{fake_target, phonon_offer};
use super::{
    BackendKey, CONFIRM_WAIT, FakePreamps, GainStep, Holder, PHANTOM_WINDOW, PreampBackend,
    PreampInfo, PreampState, Preamps,
};

/// A show preamp on fake input `index`.
fn preamp(index: u16, values: PreampValues) -> Preamp {
    Preamp {
        id: PreampId::generate(),
        target: fake_target(index),
        values,
        link: Vec::new(),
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
    let part = Preamps::new(vec![(BackendKey::Fake, Box::new(device.clone()))]);
    (device, part)
}

/// The pass `part.follow(show, owners, true)` at `now`, a few times, as
/// the control loop runs it: a value that a pass sends shows in the
/// device's report at the next.
fn settle(part: &mut Preamps, show: &[Preamp], owners: &[PreampTarget], now: Instant) {
    for _ in 0..4 {
        part.follow(show, owners, true, now);
    }
}

/// The values of preamp 0 that the device received.
fn sent(device: &FakePreamps) -> Vec<PreampValue> {
    (device.received().into_iter())
        .filter(|(index, _)| *index == 0)
        .map(|(_, value)| value)
        .collect()
}

/// Review of plan F1, finding 1. A show load reaches an owned target's
/// gain, pad and high-pass, and only once; it never switches phantom
/// power: the report gives "48 V differs" with the show's value. The
/// other target, with no owner setting, receives nothing.
#[test]
fn a_show_load_pushes_gain_pad_and_high_pass_but_never_phantom() {
    let (device, mut part) = rig();
    let show = [preamp(0, SHOW), preamp(1, SHOW)];
    let owners = [fake_target(0)];
    let now = Instant::now();
    settle(&mut part, &show, &owners, now);
    assert_eq!(
        sent(&device),
        [
            PreampValue::Gain(39.6),
            PreampValue::Pad(false),
            PreampValue::HighPass(Some(80.0)),
        ]
    );
    assert!(!device.values(0).unwrap().phantom);
    let report = &part.report()[0];
    assert!(report.owner);
    assert_eq!(report.phantom_differs, Some(true));
    assert!(report.unconfirmed.is_empty());
    assert_eq!(
        report.state,
        Some(PreampValues {
            phantom: false,
            ..SHOW
        })
    );
    assert!(!part.report()[1].owner);
    assert_eq!(part.report()[1].phantom_differs, None);
    assert!(device.received().iter().all(|(index, _)| *index == 0));
}

/// Finding 1: only an operator's own phantom action switches the device,
/// and only while this engine pushes the target. An action while this
/// engine follows does nothing; turning phantom off is an action too.
#[test]
fn only_an_operators_phantom_action_switches_phantom_power() {
    let (device, mut part) = rig();
    let owners = [fake_target(0)];
    let now = Instant::now();
    let show = [preamp(0, SHOW)];
    settle(&mut part, &show, &owners, now);
    part.phantom_action(fake_target(0), true);
    part.follow(&show, &owners, false, now);
    part.follow(&show, &owners, false, now);
    assert!(
        !device.values(0).unwrap().phantom,
        "a follower switches nothing"
    );

    part.phantom_action(fake_target(0), true);
    settle(&mut part, &show, &owners, now);
    assert!(device.values(0).unwrap().phantom);
    assert_eq!(part.report()[0].phantom_differs, None);

    let off = [Preamp {
        values: PreampValues {
            phantom: false,
            ..SHOW
        },
        ..show[0].clone()
    }];
    settle(&mut part, &off, &owners, now);
    assert!(
        device.values(0).unwrap().phantom,
        "a show change is no action"
    );
    assert_eq!(part.report()[0].phantom_differs, Some(false));
    part.phantom_action(fake_target(0), false);
    settle(&mut part, &off, &owners, now);
    assert!(!device.values(0).unwrap().phantom);
}

/// Finding 1 (b): a device that reboots gets back the phantom power that
/// this engine had confirmed on it, after gain, pad and high-pass. A
/// device whose phantom power this engine never confirmed stays off.
#[test]
fn a_rebooted_device_gets_back_only_the_phantom_power_that_was_confirmed() {
    let (device, mut part) = rig();
    let show = [preamp(0, SHOW), preamp(1, SHOW)];
    let owners = [fake_target(0), fake_target(1)];
    let now = Instant::now();
    settle(&mut part, &show, &owners, now);
    part.phantom_action(fake_target(0), true);
    settle(&mut part, &show, &owners, now);
    assert!(device.values(0).unwrap().phantom);
    assert!(!device.values(1).unwrap().phantom);
    let before = device.received().len();

    device.reboot();
    settle(&mut part, &show, &owners, now);
    let again: Vec<_> = device.received().split_off(before);
    let input_0: Vec<_> = again
        .iter()
        .filter(|(i, _)| *i == 0)
        .map(|(_, v)| *v)
        .collect();
    assert_eq!(
        input_0,
        [
            PreampValue::Gain(39.6),
            PreampValue::Pad(false),
            PreampValue::HighPass(Some(80.0)),
            PreampValue::Phantom(true),
        ],
        "phantom last"
    );
    assert_eq!(device.values(0), Some(SHOW));
    assert!(
        !device.values(1).unwrap().phantom,
        "never confirmed: stays off"
    );
    assert_eq!(part.report()[1].phantom_differs, Some(true));
}

/// Review of plan F1, finding 2. The device applies a gain 30 ms after
/// its set, the pad at once. A recall lowers the gain by 20 dB and takes
/// the pad out: the pad waits until the device reports the lower gain, so
/// the level never rises above both its start and its end. The other way
/// round (gain up, pad in), the pad goes in first.
#[test]
fn the_change_that_lowers_the_level_goes_first_and_is_confirmed() {
    let device = FakePreamps::with_ramp(1, Duration::ZERO);
    device.set_gain_lead(Duration::from_millis(30));
    let mut part = Preamps::new(vec![(BackendKey::Fake, Box::new(device.clone()))]);
    let owners = [fake_target(0)];
    let loud = PreampValues {
        gain_db: 45.6,
        pad: true,
        phantom: false,
        high_pass_hz: None,
    };
    let run = |part: &mut Preamps, values: PreampValues| {
        let show = [preamp(0, values)];
        let end = Instant::now() + Duration::from_secs(5);
        while device.values(0) != Some(values) && Instant::now() < end {
            part.follow(&show, &owners, true, Instant::now());
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(device.values(0), Some(values));
    };
    run(&mut part, loud);
    // The level of the signal: the gain, less 20 dB with the pad in.
    let level = |values: &PreampValues| values.gain_db - if values.pad { 20.0 } else { 0.0 };
    let start = device.applied().len();
    let quiet = PreampValues {
        gain_db: 25.6,
        pad: false,
        ..loud
    };
    run(&mut part, quiet);
    let ceiling = level(&loud).max(level(&quiet));
    for (_, values) in device.applied().split_off(start) {
        assert!(
            level(&values) <= ceiling,
            "{values:?} rose above {ceiling} dB"
        );
    }

    let before = device.received().len();
    run(&mut part, loud);
    assert_eq!(
        device.received().split_off(before),
        [(0, PreampValue::Pad(true)), (0, PreampValue::Gain(45.6))],
        "pad in before gain up"
    );
}

/// Finding 2: while the device does not confirm the change that lowers
/// the level, the change that raises it stays unsent, and the report
/// lists both as not confirmed.
#[test]
fn an_unconfirmed_lowering_change_holds_the_raising_one() {
    let device = FakePreamps::with_ramp(1, Duration::ZERO);
    let mut part = Preamps::new(vec![(BackendKey::Fake, Box::new(device.clone()))]);
    let owners = [fake_target(0)];
    let start = PreampValues {
        gain_db: 45.6,
        pad: true,
        phantom: false,
        high_pass_hz: None,
    };
    let now = Instant::now();
    settle(&mut part, &[preamp(0, start)], &owners, now);
    assert_eq!(device.values(0), Some(start));
    device.set_losing(true);
    let quiet = [preamp(
        0,
        PreampValues {
            gain_db: 25.6,
            pad: false,
            ..start
        },
    )];
    settle(&mut part, &quiet, &owners, now);
    assert_eq!(part.report()[0].unconfirmed, []);
    part.follow(&quiet, &owners, true, now + CONFIRM_WAIT);
    assert_eq!(
        part.report()[0].unconfirmed,
        [PreampValue::Gain(25.6), PreampValue::Pad(false)]
    );
    device.set_losing(false);
    // The back-off: sent at 0 s, again at 1 s, then 2 s later.
    part.follow(&quiet, &owners, true, now + CONFIRM_WAIT * 3);
    assert_eq!(
        sent(&device).split_off(1),
        [PreampValue::Gain(25.6)],
        "the lowering change again after its back-off, the pad not yet"
    );
}

/// Review of plan F1, finding 9: an operator turns phantom off while every
/// set is lost. The host reports it not confirmed and sends it again with
/// a back-off until the device's report shows it off.
#[test]
fn a_lost_phantom_off_is_sent_again_until_the_device_confirms_it() {
    let (device, mut part) = rig();
    let show = [preamp(0, SHOW)];
    let owners = [fake_target(0)];
    let now = Instant::now();
    settle(&mut part, &show, &owners, now);
    part.phantom_action(fake_target(0), true);
    settle(&mut part, &show, &owners, now);
    assert!(device.values(0).unwrap().phantom);

    let off = [Preamp {
        values: PreampValues {
            phantom: false,
            ..SHOW
        },
        ..show[0].clone()
    }];
    device.set_losing(true);
    part.phantom_action(fake_target(0), false);
    settle(&mut part, &off, &owners, now);
    part.follow(&off, &owners, true, now + CONFIRM_WAIT);
    assert_eq!(part.report()[0].unconfirmed, [PreampValue::Phantom(false)]);
    assert!(device.values(0).unwrap().phantom);
    device.set_losing(false);
    // The back-off: sent at 0 s, again at 1 s, then 2 s later.
    part.follow(&off, &owners, true, now + CONFIRM_WAIT * 2);
    assert!(device.values(0).unwrap().phantom, "not before its back-off");
    part.follow(&off, &owners, true, now + CONFIRM_WAIT * 3);
    part.follow(&off, &owners, true, now + CONFIRM_WAIT * 3);
    assert!(!device.values(0).unwrap().phantom, "sent again");
    assert_eq!(part.report()[0].unconfirmed, []);
    assert_eq!(part.report()[0].phantom_differs, None);
}

/// Finding 9: an action that the device never confirms stops after
/// [`PHANTOM_WINDOW`]: a switch long after the press would surprise. The
/// report then gives the difference.
#[test]
fn a_phantom_action_lapses_after_its_window() {
    let (device, mut part) = rig();
    let show = [preamp(0, SHOW)];
    let owners = [fake_target(0)];
    let now = Instant::now();
    settle(&mut part, &show, &owners, now);
    device.set_losing(true);
    part.phantom_action(fake_target(0), true);
    settle(&mut part, &show, &owners, now);
    part.follow(&show, &owners, true, now + PHANTOM_WINDOW);
    device.set_losing(false);
    settle(&mut part, &show, &owners, now + PHANTOM_WINDOW * 2);
    assert!(!device.values(0).unwrap().phantom);
    assert_eq!(part.report()[0].phantom_differs, Some(true));
}

/// While another controller holds the device, or this engine follows in
/// its protected pair, the host sends nothing and reports the target
/// read-only.
#[test]
fn a_target_held_elsewhere_receives_nothing_and_is_read_only() {
    let (device, mut part) = rig();
    let show = [preamp(0, SHOW)];
    let owners = [fake_target(0)];
    let now = Instant::now();
    part.follow(&show, &owners, false, now);
    assert!(!part.report()[0].owner);
    device.set_taken(true);
    part.follow(&show, &owners, true, now);
    assert_eq!(device.received(), []);
    assert!(!part.report()[0].owner);
    assert_ne!(part.report()[0].state, Some(SHOW));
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
    let now = Instant::now();
    settle(&mut part, &[preamp(0, loud)], &owners, now);
    let state = part.report()[0].state.unwrap();
    assert_eq!(state.gain_db, 68.6);
    assert_eq!(state.high_pass_hz, Some(400.0));
    assert_eq!(part.report()[0].unconfirmed, [], "a clamp confirms");

    device.set_refusing(true);
    let lower = [preamp(
        0,
        PreampValues {
            gain_db: 20.0,
            ..loud
        },
    )];
    settle(&mut part, &lower, &owners, now);
    part.follow(&lower, &owners, true, now + CONFIRM_WAIT);
    assert_eq!(part.report()[0].state.unwrap().gain_db, 68.6);
    assert_eq!(
        part.report()[0].unconfirmed,
        [PreampValue::Gain(19.6)],
        "the offered value nearest to the show's"
    );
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
    let now = Instant::now();
    part.follow(&show, &owners, true, now);
    assert!(part.take_gains(SampleRate::Hz48000).is_empty());
    device.step_gain(0, 6.0, 4800);
    device.step_gain(1, 6.0, 4800);
    assert!(part.follow(&show, &owners, true, now));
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
    part.follow(&show, &owners, true, now);
    assert_eq!(part.take_gains(SampleRate::Hz48000)[0].gain, 1.0);
    assert_eq!(
        part.compensation(0, 0),
        None,
        "steps that cancel leave none"
    );
}

/// Review of plan F2, finding 4: another controller raised the gain by
/// 12 dB; the control link fails while audio goes on, and comes back with
/// the same hardware gain. The −12 dB offset stays. Only a reboot (a new
/// boot number) clears it. A clear sets it back over 10 ms; a new engine
/// starts with none.
#[test]
fn an_outage_keeps_the_offset_and_only_a_reboot_or_a_clear_resets_it() {
    let (device, mut part) = rig();
    let show = [preamp(0, SHOW)];
    let now = Instant::now();
    part.follow(&show, &[], true, now);
    device.step_gain(0, 12.0, 100);
    part.follow(&show, &[], true, now);
    part.take_gains(SampleRate::Hz48000);
    let offset = |part: &Preamps| part.compensation(0, 0).map(|report| report.offsets);
    let twelve = Some(vec![InputOffset {
        input: IoChannel(0),
        db: -12.0,
    }]);
    device.set_online(false);
    part.follow(&show, &[], true, now);
    assert_eq!(part.report()[0].state, None);
    device.set_online(true);
    part.follow(&show, &[], true, now);
    assert_eq!(offset(&part), twelve, "the link outage keeps the offset");
    assert!(part.take_gains(SampleRate::Hz48000).is_empty());

    device.reboot();
    part.follow(&show, &[], true, now);
    assert_eq!(offset(&part), None, "a reboot clears it");
    assert_eq!(
        part.take_gains(SampleRate::Hz48000),
        [InputGain {
            input: IoChannel(0),
            gain: 1.0,
            at: GainAt::Next,
            ramp: 480,
        }]
    );

    device.step_gain(0, 3.0, 300);
    part.follow(&show, &[], true, now);
    assert!(part.clear(IoChannel(0)));
    assert!(!part.clear(IoChannel(0)), "the offset is gone");
    device.step_gain(0, 3.0, 400);
    part.follow(&show, &[], true, now);
    part.engine_started();
    assert_eq!(part.compensation(2, 40).unwrap().offsets, []);
    assert!(part.take_gains(SampleRate::Hz48000).is_empty());
}

/// What a scripted backend holds; the test and the part share it.
#[derive(Default)]
struct Script {
    targets: Vec<PreampInfo>,
    /// Targets that the next poll makes current: a route change that the
    /// backend learns while it polls.
    next_targets: Option<Vec<PreampInfo>>,
    reports: Vec<(PreampTarget, PreampState)>,
    sets: Vec<(PreampTarget, PreampValue)>,
    /// True: the backend numbers its requests from 1, as a driver does.
    numbered: bool,
    seq: u64,
    voids: usize,
}

#[derive(Clone, Default)]
struct Scripted(Arc<Mutex<Script>>);

impl Scripted {
    fn script(&self) -> std::sync::MutexGuard<'_, Script> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl PreampBackend for Scripted {
    fn targets(&self) -> Vec<PreampInfo> {
        self.script().targets.clone()
    }

    fn set(&mut self, target: &PreampTarget, value: PreampValue) -> Option<u64> {
        let mut script = self.script();
        script.sets.push((target.clone(), value));
        script.seq += 1;
        let seq = script.seq;
        script.numbered.then_some(seq)
    }

    fn poll(&mut self) -> Vec<(PreampTarget, PreampState)> {
        let mut script = self.script();
        if let Some(targets) = script.next_targets.take() {
            script.targets = targets;
        }
        std::mem::take(&mut script.reports)
    }

    fn void_pending(&mut self) {
        self.script().voids += 1;
    }
}

/// Target `index` on a Phonon, feeding `inputs`.
fn info(index: u16, inputs: &[u16]) -> PreampInfo {
    PreampInfo {
        target: target(index),
        name: format!("In {}", index + 1),
        inputs: inputs.iter().copied().map(IoChannel).collect(),
        offer: phonon_offer(),
    }
}

fn target(index: u16) -> PreampTarget {
    PreampTarget::Tunnel {
        endpoint: [6; 16],
        input: index,
    }
}

/// A report of `values` held by `holder`, with an optional step.
fn report(values: PreampValues, holder: Holder, step: Option<(f32, f32)>) -> PreampState {
    PreampState {
        values: Some(values),
        holder,
        boot: Some(7),
        step: step.map(|(old_db, new_db)| GainStep {
            old_db,
            new_db,
            frame: 960,
        }),
        restore: false,
        voided: false,
        done: None,
    }
}

fn scripted(targets: Vec<PreampInfo>) -> (Scripted, Preamps) {
    let backend = Scripted::default();
    backend.script().targets = targets;
    let part = Preamps::new(vec![(BackendKey::PhononDraft, Box::new(backend.clone()))]);
    (backend, part)
}

/// Review of plan F2, finding 3: a step of a malformed report (20000 to
/// 0 dB, not finite, or outside the offer) is dropped and counted, and
/// no offset leaves the device's gain span (63 dB for Phonon), so every
/// record is a finite gain.
#[test]
fn a_report_outside_the_offer_is_dropped_and_an_offset_stays_in_the_span() {
    let (backend, mut part) = scripted(vec![info(0, &[3])]);
    let at = |gain_db| PreampValues { gain_db, ..SHOW };
    let now = Instant::now();
    backend.script().reports = vec![
        (
            target(0),
            report(at(39.6), Holder::Other, Some((2000.0, 0.0))),
        ),
        (
            target(0),
            report(at(39.6), Holder::Other, Some((f32::NAN, 9.6))),
        ),
        (target(0), report(at(f32::INFINITY), Holder::Other, None)),
        (
            target(0),
            report(
                PreampValues {
                    high_pass_hz: Some(5000.0),
                    ..SHOW
                },
                Holder::Other,
                None,
            ),
        ),
        (target(9), report(SHOW, Holder::Other, None)),
    ];
    part.follow(&[], &[], true, now);
    assert!(part.take_gains(SampleRate::Hz48000).is_empty());
    let report_part = part.compensation(0, 0).unwrap();
    assert_eq!(report_part.rejected, 5);
    assert_eq!(report_part.offsets, []);
    assert_eq!(part.report()[0].state, None, "no dropped values show");

    // Steps that each fit the offer but would add up past its span.
    backend.script().reports = (0..3)
        .map(|_| (target(0), report(at(5.6), Holder::Other, Some((68.6, 5.6)))))
        .collect();
    part.follow(&[], &[], true, now);
    let gains = part.take_gains(SampleRate::Hz48000);
    assert_eq!(gains.len(), 3);
    assert!(gains.iter().all(|gain| gain.gain.is_finite()));
    assert_eq!(
        part.compensation(0, 0).unwrap().offsets,
        [InputOffset {
            input: IoChannel(3),
            db: 63.0,
        }]
    );
}

/// Review of plan F2, finding 5: a protected pair is one owner. A report
/// of a step on a target that the pair holds, or that no controller holds
/// and the settings name, is no step to follow: neither the engine in
/// control nor the one that follows compensates it.
#[test]
fn neither_engine_of_a_pair_compensates_a_step_of_the_pair() {
    for (holder, owners, in_control) in [
        (Holder::Us, vec![target(0)], false),
        (Holder::Us, vec![], false),
        (Holder::Nobody, vec![target(0)], false),
        (Holder::Us, vec![target(0)], true),
    ] {
        let (backend, mut part) = scripted(vec![info(0, &[3])]);
        let step = report(SHOW, holder, Some((33.6, 39.6)));
        backend.script().reports = vec![(target(0), step)];
        part.follow(&[], &owners, in_control, Instant::now());
        assert!(
            part.take_gains(SampleRate::Hz48000).is_empty(),
            "{holder:?}, owners {owners:?}, in control {in_control}"
        );
    }
    let (backend, mut part) = scripted(vec![info(0, &[3])]);
    let step = report(SHOW, Holder::Other, Some((33.6, 39.6)));
    backend.script().reports = vec![(target(0), step)];
    part.follow(&[], &[target(0)], false, Instant::now());
    assert_eq!(
        part.take_gains(SampleRate::Hz48000).len(),
        1,
        "another owner's step"
    );
}

/// Review of plan F2, finding 6: engine input 4 has +20 dB from Phonon
/// input 1. A route change that the backend learns while it polls gives
/// the input another source: its offset clears in that same pass, and a
/// step of the old source in that pass does not reach it.
#[test]
fn a_route_change_clears_the_offset_in_the_pass_that_sees_it() {
    let (backend, mut part) = scripted(vec![info(0, &[3]), info(1, &[])]);
    let now = Instant::now();
    part.follow(&[], &[], true, now);
    backend.script().reports = vec![(
        target(0),
        report(
            PreampValues {
                gain_db: 19.6,
                ..SHOW
            },
            Holder::Other,
            Some((39.6, 19.6)),
        ),
    )];
    part.follow(&[], &[], true, now);
    part.take_gains(SampleRate::Hz48000);
    assert_eq!(part.compensation(0, 0).unwrap().offsets[0].db, 20.0);

    {
        let mut script = backend.script();
        script.next_targets = Some(vec![info(0, &[]), info(1, &[3])]);
        script.reports = vec![(
            target(0),
            report(
                PreampValues {
                    gain_db: 9.6,
                    ..SHOW
                },
                Holder::Other,
                Some((19.6, 9.6)),
            ),
        )];
    }
    part.follow(&[], &[], true, now);
    assert_eq!(part.compensation(0, 0), None);
    assert_eq!(
        part.take_gains(SampleRate::Hz48000),
        [InputGain {
            input: IoChannel(3),
            gain: 1.0,
            at: GainAt::Next,
            ramp: 480,
        }]
    );
}

/// Finding 4: a restore (the owner's first gain after a boot) is the new
/// reference: the offset clears.
#[test]
fn a_restore_step_clears_the_offset() {
    let (backend, mut part) = scripted(vec![info(0, &[3])]);
    let now = Instant::now();
    backend.script().reports = vec![(target(0), report(SHOW, Holder::Other, Some((33.6, 39.6))))];
    part.follow(&[], &[], true, now);
    assert!(part.compensation(0, 0).is_some());
    let mut restore = report(SHOW, Holder::Other, None);
    restore.restore = true;
    backend.script().reports = vec![(target(0), restore)];
    part.follow(&[], &[], true, now);
    assert_eq!(part.compensation(0, 0), None);
}

/// Review of plan F2, finding 8: without its backend the part keeps no
/// offset: each clears.
#[test]
fn removing_the_backend_clears_every_offset() {
    let (backend, mut part) = scripted(vec![info(0, &[3])]);
    backend.script().reports = vec![(target(0), report(SHOW, Holder::Other, Some((33.6, 39.6))))];
    part.follow(&[], &[], true, Instant::now());
    part.take_gains(SampleRate::Hz48000);
    assert!(part.remove_backend(&BackendKey::PhononDraft));
    assert_eq!(part.compensation(0, 0), None);
    assert_eq!(part.take_gains(SampleRate::Hz48000)[0].gain, 1.0);
    assert!(!part.follow(&[], &[], true, Instant::now()));
    assert!(backend.script().sets.is_empty());
}

/// Re-read after the review: a device that reboots while its preamp is
/// out of the show, and a preamp that comes back with phantom on (an undo,
/// a show load), switch nothing: the confirmed phantom state went with the
/// preamp.
#[test]
fn a_preamp_back_in_the_show_after_a_reboot_switches_no_phantom() {
    let (device, mut part) = rig();
    let show = [preamp(0, SHOW)];
    let owners = [fake_target(0)];
    let now = Instant::now();
    settle(&mut part, &show, &owners, now);
    part.phantom_action(fake_target(0), true);
    settle(&mut part, &show, &owners, now);
    assert!(device.values(0).unwrap().phantom);
    settle(&mut part, &[], &owners, now);
    device.reboot();
    settle(&mut part, &[], &owners, now);
    settle(&mut part, &show, &owners, now);
    assert!(!device.values(0).unwrap().phantom);
    assert_eq!(part.report()[0].phantom_differs, Some(true));
}

/// Input `index` of the box "BOX" of driver "example".
fn driver_target(index: u16) -> PreampTarget {
    PreampTarget::Driver {
        driver: "example".into(),
        device: "BOX".into(),
        input: index,
    }
}

/// The offer of the example driver's box: whole dB from 5 to 60, a pad
/// that settles in 100 ms, phantom power, no high-pass filter.
fn dt_offer() -> lambda_protocol::PreampOffer {
    lambda_protocol::PreampOffer {
        gain: vec![lambda_protocol::GainSpan {
            min: 5.0,
            max: 60.0,
            step: 1.0,
        }],
        pad: true,
        phantom: true,
        high_pass: None,
        pad_settle_ms: 100,
    }
}

fn driver_info(index: u16) -> PreampInfo {
    PreampInfo {
        target: driver_target(index),
        name: format!("Box · In {}", index + 1),
        inputs: Vec::new(),
        offer: dt_offer(),
    }
}

/// A box's state as a driver reports it: no holder, no boot number.
fn box_state(gain_db: f32, pad: bool, phantom: bool) -> PreampState {
    PreampState {
        values: Some(PreampValues {
            gain_db,
            pad,
            phantom,
            high_pass_hz: None,
        }),
        ..PreampState::default()
    }
}

/// A show preamp on `target` with `values`, linked to `link`.
fn linked(target: PreampTarget, values: PreampValues, link: &[u16]) -> Preamp {
    Preamp {
        id: PreampId::generate(),
        target,
        values,
        link: link.iter().copied().map(IoChannel).collect(),
    }
}

/// A scripted driver backend with `targets`, and the part that drives it.
fn driver_rig(targets: Vec<PreampInfo>) -> (Scripted, Preamps) {
    let backend = Scripted::default();
    backend.script().targets = targets;
    let part = Preamps::new(vec![(
        BackendKey::Driver("example".into()),
        Box::new(backend.clone()),
    )]);
    (backend, part)
}

/// The values that the backend received for `target`, and clears them.
fn sets_to(backend: &Scripted, target: &PreampTarget) -> Vec<PreampValue> {
    let mut script = backend.script();
    let sets = std::mem::take(&mut script.sets);
    sets.into_iter()
        .filter(|(to, _)| to == target)
        .map(|(_, value)| value)
        .collect()
}

const BOX_SHOW: PreampValues = PreampValues {
    gain_db: 30.0,
    pad: false,
    phantom: true,
    high_pass_hz: None,
};

/// Plan section 04, offers and range (new). A driver's offer is checked
/// before use: an input whose offer is refused leaves the report, is
/// listed with its fault, and takes no value. A gain in range that is not
/// an offered value shows as the box reports it and counts as a fault of
/// the driver. A driver target feeds the engine inputs of its show link.
#[test]
fn a_bad_offer_takes_no_value_and_a_gain_off_the_offer_is_shown_and_counted() {
    let mut bad = driver_info(1);
    bad.offer.gain[0].step = f32::NAN;
    let (backend, mut part) = driver_rig(vec![driver_info(0), bad]);
    let show = [
        linked(driver_target(0), BOX_SHOW, &[4, 5]),
        linked(driver_target(1), BOX_SHOW, &[6]),
    ];
    let owners = [driver_target(0), driver_target(1)];
    backend.script().reports = vec![
        (driver_target(0), box_state(20.5, false, false)),
        (driver_target(1), box_state(20.0, false, false)),
    ];
    part.follow(&show, &owners, true, Instant::now());
    assert_eq!(part.report().len(), 1, "the bad offer is left out");
    let report = &part.report()[0];
    assert_eq!(report.state.unwrap().gain_db, 20.5, "shown as reported");
    assert_eq!(report.inputs, [IoChannel(4), IoChannel(5)], "the link");
    let faults = part.driver_faults("example");
    assert_eq!(faults.off_offer, 1);
    assert_eq!(faults.dropped, 0);
    assert_eq!(
        faults.bad_offers,
        [lambda_protocol::BadOffer {
            device: "BOX".into(),
            input: 1,
            fault: lambda_protocol::OfferFault::NotFinite,
        }]
    );
    assert_eq!(
        sets_to(&backend, &driver_target(0)),
        [PreampValue::Gain(30.0)]
    );
    assert_eq!(sets_to(&backend, &driver_target(1)), []);
    assert_eq!(
        part.compensation(0, 0),
        None,
        "a driver's faults are its own"
    );
}

/// Plan section 04, order (new): after the device confirms a pad change,
/// the change that raises the level waits the offer's settle time.
#[test]
fn the_raising_change_waits_the_pad_settle_time_after_the_pad_is_confirmed() {
    let (backend, mut part) = driver_rig(vec![driver_info(0)]);
    let owners = [driver_target(0)];
    let t0 = Instant::now();
    let show = [linked(
        driver_target(0),
        PreampValues {
            gain_db: 50.0,
            pad: true,
            ..BOX_SHOW
        },
        &[0],
    )];
    backend.script().reports = vec![(driver_target(0), box_state(40.0, false, true))];
    part.follow(&show, &owners, true, t0);
    assert_eq!(
        sets_to(&backend, &driver_target(0)),
        [PreampValue::Pad(true)],
        "pad in first"
    );
    backend.script().reports = vec![(driver_target(0), box_state(40.0, true, true))];
    let ms = Duration::from_millis;
    for at in [10, 60, 109] {
        part.follow(&show, &owners, true, t0 + ms(at));
        assert_eq!(sets_to(&backend, &driver_target(0)), [], "at {at} ms");
    }
    part.follow(&show, &owners, true, t0 + ms(111));
    assert_eq!(
        sets_to(&backend, &driver_target(0)),
        [PreampValue::Gain(50.0)]
    );
}

/// Plan section 04, confirmation (new): when the wanted value changes
/// while an earlier set is not confirmed, the new value goes as a set, also
/// when the box shows it already, so that it replaces the set that waits
/// in the driver: a gain that changes back, an operator's 48 V on and then
/// off, and a raising gain that a lowering pad must now precede (the box's
/// own gain replaces it).
#[test]
fn a_newer_wanted_value_replaces_a_set_that_waits() {
    let (backend, mut part) = driver_rig(vec![driver_info(0)]);
    let owners = [driver_target(0)];
    let now = Instant::now();
    let id = PreampId::generate();
    let at = |gain_db, pad, phantom| {
        [Preamp {
            id,
            ..linked(
                driver_target(0),
                PreampValues {
                    gain_db,
                    pad,
                    phantom,
                    high_pass_hz: None,
                },
                &[0],
            )
        }]
    };
    backend.script().reports = vec![(driver_target(0), box_state(20.0, false, false))];
    part.follow(&at(30.0, false, false), &owners, true, now);
    assert_eq!(
        sets_to(&backend, &driver_target(0)),
        [PreampValue::Gain(30.0)]
    );
    part.follow(&at(20.0, false, false), &owners, true, now);
    assert_eq!(
        sets_to(&backend, &driver_target(0)),
        [PreampValue::Gain(20.0)],
        "back to the box's value: sent to replace 30 dB"
    );
    part.follow(&at(20.0, false, false), &owners, true, now);
    assert_eq!(sets_to(&backend, &driver_target(0)), [], "once");

    part.phantom_action(driver_target(0), true);
    part.follow(&at(20.0, false, true), &owners, true, now);
    assert_eq!(
        sets_to(&backend, &driver_target(0)),
        [PreampValue::Phantom(true)]
    );
    part.phantom_action(driver_target(0), false);
    part.follow(&at(20.0, false, false), &owners, true, now);
    assert_eq!(
        sets_to(&backend, &driver_target(0)),
        [PreampValue::Phantom(false)],
        "48 V off replaces the 48 V on that waits"
    );

    part.follow(&at(30.0, false, false), &owners, true, now);
    assert_eq!(
        sets_to(&backend, &driver_target(0)),
        [PreampValue::Gain(30.0)]
    );
    part.follow(&at(30.0, true, false), &owners, true, now);
    assert_eq!(
        sets_to(&backend, &driver_target(0)),
        [PreampValue::Gain(20.0), PreampValue::Pad(true)],
        "the box's gain replaces the waiting gain up; then pad in"
    );
}

/// Plan section 04, phantom: a box without a boot number that comes back
/// with 48 V off, also after its driver stopped (which voids an action
/// that waits), never gets 48 V from the host; gain and pad follow the
/// show. The follower sends nothing.
#[test]
fn a_box_without_a_boot_number_never_gets_phantom_again() {
    let (backend, mut part) = driver_rig(vec![driver_info(0)]);
    let owners = [driver_target(0)];
    let now = Instant::now();
    let show = [linked(driver_target(0), BOX_SHOW, &[0])];
    backend.script().reports = vec![(driver_target(0), box_state(30.0, false, true))];
    part.follow(&show, &owners, true, now);
    assert_eq!(sets_to(&backend, &driver_target(0)), []);
    assert_eq!(part.report()[0].phantom_differs, None, "confirmed on");

    backend.script().reports = vec![(driver_target(0), box_state(5.0, true, false))];
    for _ in 0..3 {
        part.follow(&show, &owners, true, now);
    }
    assert_eq!(
        sets_to(&backend, &driver_target(0)),
        [PreampValue::Gain(30.0), PreampValue::Pad(false)],
        "gain and pad follow the show; no phantom"
    );
    assert_eq!(part.report()[0].phantom_differs, Some(true));

    // An action that waits, then the driver stops and comes back.
    part.phantom_action(driver_target(0), true);
    backend.script().reports = vec![(driver_target(0), box_state(30.0, false, false))];
    part.follow(&show, &owners, true, now);
    assert_eq!(
        sets_to(&backend, &driver_target(0)),
        [PreampValue::Phantom(true)]
    );
    let stopped = PreampState {
        voided: true,
        ..PreampState::default()
    };
    backend.script().reports = vec![(driver_target(0), stopped)];
    part.follow(&show, &owners, true, now);
    assert_eq!(part.report()[0].state, None, "Offline");
    backend.script().reports = vec![(driver_target(0), box_state(30.0, false, false))];
    for _ in 0..3 {
        part.follow(&show, &owners, true, now);
    }
    assert_eq!(sets_to(&backend, &driver_target(0)), [], "the action ended");

    backend.script().reports = vec![(driver_target(0), box_state(5.0, true, false))];
    for _ in 0..3 {
        part.follow(&show, &owners, false, now);
    }
    assert_eq!(sets_to(&backend, &driver_target(0)), [], "the follower");
}

/// Plan decision 5: a preamp that moves to a spare reports the move, so
/// the host moves its owner entry; the spare gets gain and pad, and 48 V
/// stays as the spare has it.
#[test]
fn a_move_to_a_spare_is_reported_and_sends_gain_and_pad_but_no_phantom() {
    let (backend, mut part) = driver_rig(vec![driver_info(0), driver_info(8)]);
    let now = Instant::now();
    let mut show = [linked(driver_target(0), BOX_SHOW, &[0])];
    backend.script().reports = vec![
        (driver_target(0), box_state(30.0, false, true)),
        (driver_target(8), box_state(20.0, true, false)),
    ];
    part.follow(&show, &[driver_target(0)], true, now);
    assert_eq!(part.take_moves(), []);
    show[0].target = driver_target(8);
    part.follow(&show, &[driver_target(0)], true, now);
    assert_eq!(part.take_moves(), [(driver_target(0), driver_target(8))]);
    sets_to(&backend, &driver_target(8));
    for _ in 0..3 {
        part.follow(&show, &[driver_target(8)], true, now);
    }
    assert_eq!(
        sets_to(&backend, &driver_target(8)),
        [PreampValue::Gain(30.0), PreampValue::Pad(false)],
        "both raise: both go, once within the back-off; no phantom"
    );
    assert_eq!(part.report()[1].phantom_differs, Some(true));
}

/// Plan P2: backends come and go by key. Removing the Phonon draft's
/// backend clears the offsets that it made and leaves the fake device and
/// a driver as they are: their report entries, device states and offsets.
#[test]
fn removing_one_backend_leaves_the_others_as_they_are() {
    let fake = FakePreamps::with_ramp(1, Duration::ZERO);
    let phonon = Scripted::default();
    phonon.script().targets = vec![info(0, &[3])];
    let driver = Scripted::default();
    driver.script().targets = vec![driver_info(0)];
    let mut part = Preamps::new(vec![
        (
            BackendKey::Driver("example".into()),
            Box::new(driver.clone()),
        ),
        (BackendKey::Fake, Box::new(fake.clone())),
        (BackendKey::PhononDraft, Box::new(phonon.clone())),
    ]);
    let show = [linked(driver_target(0), BOX_SHOW, &[7])];
    let now = Instant::now();
    fake.step_gain(0, 6.0, 0);
    phonon.script().reports = vec![(target(0), report(SHOW, Holder::Other, Some((33.6, 39.6))))];
    driver.script().reports = vec![(driver_target(0), box_state(30.0, false, true))];
    part.follow(&show, &[], true, now);
    let before: Vec<_> = (part.report().iter())
        .filter(|report| report.target != target(0))
        .cloned()
        .collect();
    assert_eq!(before.len(), 2);
    assert_eq!(part.compensation(0, 0).unwrap().offsets.len(), 2);
    part.take_gains(SampleRate::Hz48000);

    assert!(part.remove_backend(&BackendKey::PhononDraft));
    assert!(!part.remove_backend(&BackendKey::PhononDraft));
    assert_eq!(
        part.compensation(0, 0).unwrap().offsets,
        [InputOffset {
            input: IoChannel(0),
            db: -6.0
        }],
        "only the draft's offset clears"
    );
    assert_eq!(part.take_gains(SampleRate::Hz48000)[0].input, IoChannel(3));
    part.follow(&show, &[], true, now);
    assert_eq!(part.report(), before, "the fake and the driver stay");
    assert!(part.has_backend(&BackendKey::Fake));
    assert!(part.has_backend(&BackendKey::Driver("example".into())));
}

/// A box's state with its `done`, as the driver crate reports it.
fn done_state(gain_db: f32, pad: bool, phantom: bool, done: u64) -> PreampState {
    PreampState {
        done: Some(done),
        ..box_state(gain_db, pad, phantom)
    }
}

/// A numbered driver backend with input 0, and the part that drives it.
fn numbered_rig() -> (Scripted, Preamps) {
    let (backend, part) = driver_rig(vec![driver_info(0)]);
    backend.script().numbered = true;
    (backend, part)
}

/// Review finding 1: a 48 V off that follows a 48 V on during the box's
/// mute is not confirmed by a state that is older than it, also when that
/// state shows off. The host shows it "not confirmed" and sends it again
/// with its back-off; when a state's `done` reaches it and shows 48 V on
/// (it was dropped behind the on's turn), the host sends it again at once;
/// only a state that shows off with a `done` that reaches the newest off
/// confirms it.
#[test]
fn an_early_phantom_off_is_confirmed_only_by_a_state_after_it() {
    let (backend, mut part) = numbered_rig();
    let owners = [driver_target(0)];
    let t0 = Instant::now();
    let ms = Duration::from_millis;
    let id = PreampId::generate();
    let show = |phantom| {
        [Preamp {
            id,
            ..linked(
                driver_target(0),
                PreampValues {
                    phantom,
                    ..BOX_SHOW
                },
                &[0],
            )
        }]
    };
    // A pass at `at` ms with the show's phantom power, after the
    // operator's action `phantom` when it is an action.
    let mut pass = |phantom, state, at, action: bool| {
        if action {
            part.phantom_action(driver_target(0), phantom);
        }
        backend.script().reports = vec![(driver_target(0), state)];
        part.follow(&show(phantom), &owners, true, t0 + ms(at));
        let report = part.report()[0].clone();
        (sets_to(&backend, &driver_target(0)), report)
    };
    pass(false, done_state(30.0, false, false, 0), 0, false);
    let (sets, _) = pass(true, done_state(30.0, false, false, 0), 0, true);
    assert_eq!(sets, [PreampValue::Phantom(true)], "number 1");
    let (sets, _) = pass(false, done_state(30.0, false, false, 0), 0, true);
    assert_eq!(
        sets,
        [PreampValue::Phantom(false)],
        "number 2 replaces the on"
    );

    let (sets, report) = pass(false, done_state(30.0, false, false, 0), 500, false);
    assert_eq!(sets, [], "the off is open");
    let (sets, report_late) = pass(false, done_state(30.0, false, false, 1), 1200, false);
    assert_eq!(
        sets,
        [PreampValue::Phantom(false)],
        "number 3, after the back-off: a state that shows off but is older does not confirm"
    );
    assert!(report.unconfirmed.is_empty(), "not late yet");
    assert_eq!(report_late.unconfirmed, [PreampValue::Phantom(false)]);

    let (sets, report) = pass(false, done_state(30.0, false, true, 3), 2100, false);
    assert_eq!(
        sets,
        [PreampValue::Phantom(false)],
        "over and not taken: number 4 at once"
    );
    assert_eq!(report.unconfirmed, [PreampValue::Phantom(false)]);
    let (sets, _) = pass(false, done_state(30.0, false, true, 3), 2150, false);
    assert_eq!(sets, [], "once");
    let (sets, report) = pass(false, done_state(30.0, false, false, 4), 4500, false);
    assert_eq!(sets, []);
    assert!(report.unconfirmed.is_empty(), "confirmed");
    assert_eq!(report.phantom_differs, None);

    // A state without `done` confirms no numbered request.
    let (sets, _) = pass(false, done_state(30.0, false, false, 4), 4600, false);
    assert_eq!(sets, []);
    let lower = [linked(
        driver_target(0),
        PreampValues {
            gain_db: 20.0,
            ..BOX_SHOW
        },
        &[0],
    )];
    backend.script().reports = vec![(driver_target(0), box_state(30.0, false, false))];
    part.follow(&lower, &owners, true, t0 + ms(4700));
    assert_eq!(
        sets_to(&backend, &driver_target(0)),
        [PreampValue::Gain(20.0)]
    );
    backend.script().reports = vec![(driver_target(0), box_state(20.0, false, false))];
    part.follow(&lower, &owners, true, t0 + ms(5800));
    assert_eq!(
        sets_to(&backend, &driver_target(0)),
        [PreampValue::Gain(20.0)],
        "no done: not confirmed, sent again after the back-off"
    );
    assert_eq!(part.report()[0].unconfirmed, [PreampValue::Gain(20.0)]);
}

/// Review finding 2: a replacement pad set goes through the order of any
/// change. Pad in is written and still mutes (the state shows pad out);
/// the wanted values change to pad out and a lower gain. The gain goes
/// first; pad out waits until the gain is confirmed and the pad in has
/// settled, so the level never rises before it falls.
#[test]
fn a_replacement_pad_out_waits_for_the_lower_gain() {
    let (backend, mut part) = numbered_rig();
    let owners = [driver_target(0)];
    let t0 = Instant::now();
    let ms = Duration::from_millis;
    let id = PreampId::generate();
    let show = |gain_db, pad| {
        [Preamp {
            id,
            ..linked(
                driver_target(0),
                PreampValues {
                    gain_db,
                    pad,
                    phantom: false,
                    high_pass_hz: None,
                },
                &[0],
            )
        }]
    };
    let mut pass = |gain_db, pad, state, at| {
        backend.script().reports = vec![(driver_target(0), state)];
        part.follow(&show(gain_db, pad), &owners, true, t0 + ms(at));
        sets_to(&backend, &driver_target(0))
    };
    assert_eq!(pass(30.0, false, done_state(30.0, false, false, 0), 0), []);
    assert_eq!(
        pass(30.0, true, done_state(30.0, false, false, 0), 0),
        [PreampValue::Pad(true)],
        "number 1"
    );
    assert_eq!(
        pass(20.0, false, done_state(30.0, false, false, 0), 10),
        [PreampValue::Gain(20.0)],
        "gain down first; pad out waits"
    );
    assert_eq!(
        pass(20.0, false, done_state(30.0, true, false, 1), 120),
        [],
        "pad in landed; the gain is not confirmed"
    );
    assert_eq!(
        pass(20.0, false, done_state(20.0, true, false, 2), 150),
        [],
        "the pad in settles 100 ms"
    );
    assert_eq!(
        pass(20.0, false, done_state(20.0, true, false, 2), 230),
        [PreampValue::Pad(false)]
    );
}

/// Review finding 12: every number of a state is checked for being
/// finite, whatever the offer. A pad-and-phantom-only input that reports
/// a gain that is not a number is dropped and counted, and the report
/// stays equal to itself.
#[test]
fn a_state_with_a_gain_that_is_not_finite_is_dropped_without_a_gain_offer() {
    let mut info = driver_info(0);
    info.offer.gain.clear();
    let (backend, mut part) = driver_rig(vec![info]);
    let good = box_state(0.0, false, false);
    backend.script().reports = vec![(driver_target(0), good)];
    part.follow(&[], &[], true, Instant::now());
    for gain_db in [f32::NAN, f32::INFINITY] {
        backend.script().reports = vec![(driver_target(0), box_state(gain_db, true, true))];
        part.follow(&[], &[], true, Instant::now());
        assert_eq!(part.report()[0].state, good.values, "dropped");
        assert!(
            !part.follow(&[], &[], true, Instant::now()),
            "the report is stable"
        );
    }
    assert_eq!(part.driver_faults("example").dropped, 2);
}

/// Removing a show preamp while a driver holds queued writes must cancel
/// any pending phantom action and void the driver's queued writes before
/// the next pass, even while the target stays owned.
#[test]
fn removing_a_show_preamp_voids_queued_writes_and_phantom_action() {
    let (backend, mut part) = numbered_rig();
    let target = driver_target(0);
    let owners = [target.clone()];
    let t0 = Instant::now();
    let ms = Duration::from_millis;

    let show = [linked(target.clone(), BOX_SHOW, &[0])];
    backend.script().reports = vec![(target.clone(), done_state(30.0, false, false, 0))];
    part.follow_moves(&show);
    part.follow(&show, &owners, true, t0);
    assert_eq!(sets_to(&backend, &target), []);

    // Queue a phantom-on write on the owned target.
    part.phantom_action(target.clone(), true);
    part.follow(&show, &owners, true, t0 + ms(10));
    assert_eq!(sets_to(&backend, &target), [PreampValue::Phantom(true)]);
    assert_eq!(backend.script().voids, 0);

    // Operator removes the show preamp while the hardware target remains owned.
    part.follow_moves(&[]);
    part.follow(&[], &owners, true, t0 + ms(20));
    assert_eq!(backend.script().voids, 1, "queued writes must be voided");
    assert_eq!(
        sets_to(&backend, &target),
        [],
        "no phantom write may be pushed after removal"
    );
}

/// Driver routes (`plan_routes`): a route to the show's clock device adds
/// and links the box input with its true values, and the host owns it.
mod routes {
    use std::collections::HashMap;

    use lambda_dsp::SampleRate;
    use lambda_model::{
        ClockSource, Edit, IoChannel, Preamp, PreampId, PreampTarget, Show, ShowId,
    };
    use lambda_preamp_driver::Route;
    use lambda_protocol::PreampReport;

    use super::super::fake::phonon_offer;
    use super::super::plan_routes;
    use super::SHOW;

    const DVS: &str = "AUDINATE-DVS-UID";

    fn target(input: u16) -> PreampTarget {
        PreampTarget::Driver {
            driver: "ah-dt".into(),
            device: "00:04:c4:17:c7:16".into(),
            input,
        }
    }

    fn show() -> Show {
        Show::new(
            ShowId::generate(),
            "Routes",
            SampleRate::Hz48000,
            ClockSource::Local(DVS.into()),
        )
    }

    fn report(input: u16, known: bool) -> PreampReport {
        PreampReport {
            target: target(input),
            name: format!("WB-DT168 · In {}", input + 1),
            inputs: Vec::new(),
            offer: phonon_offer(),
            state: known.then_some(SHOW),
            owner: false,
            unconfirmed: Vec::new(),
            phantom_differs: None,
        }
    }

    fn route(input: u16, device: &str, channel: u16) -> (PreampTarget, Route) {
        let route = Route {
            device: device.into(),
            channel,
        };
        (target(input), route)
    }

    #[test]
    fn a_new_route_adds_the_true_values_linked_and_owned() {
        let actions = plan_routes(
            &show(),
            &[report(0, true)],
            &[route(0, DVS, 4)],
            &HashMap::new(),
        );
        assert_eq!(actions.len(), 1);
        assert!(actions[0].own);
        assert_eq!(actions[0].input, IoChannel(4));
        let [Edit::AddPreamp(preamp)] = actions[0].edits.as_slice() else {
            panic!("{:?}", actions[0].edits);
        };
        assert_eq!(
            (&preamp.target, preamp.values, &preamp.link[..]),
            (&target(0), SHOW, &[IoChannel(4)][..])
        );
    }

    #[test]
    fn a_route_waits_for_true_values_and_the_clock_device() {
        let unknown = plan_routes(
            &show(),
            &[report(0, false)],
            &[route(0, DVS, 4)],
            &HashMap::new(),
        );
        assert!(unknown.is_empty());
        let other = plan_routes(
            &show(),
            &[report(0, true)],
            &[route(0, "BlackHole64ch_UID", 4)],
            &HashMap::new(),
        );
        assert!(other.is_empty());
    }

    #[test]
    fn a_route_acts_once_until_it_changes() {
        let applied = HashMap::from([(target(0), IoChannel(4))]);
        assert!(plan_routes(&show(), &[report(0, true)], &[route(0, DVS, 4)], &applied).is_empty());

        let mut show = show();
        let id = PreampId::generate();
        show.preamps.push(Preamp {
            id,
            target: target(0),
            values: SHOW,
            link: vec![IoChannel(4)],
        });
        let moved = plan_routes(&show, &[report(0, true)], &[route(0, DVS, 6)], &applied);
        assert_eq!(
            moved[0].edits,
            [Edit::SetPreampLink {
                preamp: id,
                link: vec![IoChannel(6)],
            }]
        );
    }

    #[test]
    fn an_input_that_another_preamp_links_is_left_and_not_owned() {
        let mut show = show();
        show.preamps.push(Preamp {
            id: PreampId::generate(),
            target: target(9),
            values: SHOW,
            link: vec![IoChannel(4)],
        });
        let actions = plan_routes(
            &show,
            &[report(0, true)],
            &[route(0, DVS, 4)],
            &HashMap::new(),
        );
        assert_eq!(actions.len(), 1);
        assert!(!actions[0].own && actions[0].edits.is_empty());
    }
}
