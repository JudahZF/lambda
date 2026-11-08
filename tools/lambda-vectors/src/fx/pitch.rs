//! Vector points for `PitchShift` (`pitch.md`) and `Rotary` (`rotary.md`).

use lambda_dsp::{FxKind, SampleRate, Width};

use super::{AutomationPoint, Point, Schedule, render_input};
use crate::{
    Error,
    data::{Case, Check, Event},
    stimulus::Stimulus,
};

/// Both voices shifted, panned apart, with feedback.
const SHIFT_FEEDBACK: &[(u16, f32)] = &[
    (1, 100.0),
    (2, 50.0),
    (17, 12.0),
    (18, 0.0),
    (19, 0.0),
    (21, -50.0),
    (33, -7.0),
    (34, 0.0),
    (35, 0.0),
    (37, 50.0),
];

/// Voice A at no shift and no delay, voice B off: an exact copy delayed by
/// half the window.
const UNITY: &[(u16, f32)] = &[
    (1, 100.0),
    (17, 0.0),
    (18, 0.0),
    (19, 0.0),
    (21, -100.0),
    (36, f32::NEG_INFINITY),
];

/// The named parameter points. The first point gets every stimulus family.
pub(super) fn points(kind: FxKind) -> Vec<(&'static str, Vec<(u16, f32)>)> {
    match kind {
        FxKind::PitchShift => vec![
            ("doubler_defaults", vec![]),
            ("shift_feedback", SHIFT_FEEDBACK.to_vec()),
        ],
        FxKind::Rotary => vec![
            ("slow_defaults", vec![]),
            ("fast_wide", vec![(2, 1.0), (8, 100.0)]),
        ],
        _ => Vec::new(),
    }
}

/// The checks for a case at `changes`.
pub(super) fn checks(kind: FxKind, _changes: &[(u16, f32)]) -> Vec<Check> {
    match kind {
        FxKind::PitchShift | FxKind::Rotary => vec![
            Check::SampleError {
                absolute: 1e-4,
                relative: 0.0,
            },
            Check::FinitePeak {
                exclusive_limit: 8.0,
            },
        ],
        _ => Vec::new(),
    }
}

/// Extra cases beyond the named points: sines long enough to pass the
/// pitch shifter's wet delay, and a rotor spin-up.
pub(super) fn special_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let scale = rate.hz() / 48_000;
    let sine = Stimulus::Sine {
        frequency_hz: 1000,
        amplitude: 0.1,
    };
    match kind {
        FxKind::PitchShift => {
            for (name, changes) in [("shift_feedback", SHIFT_FEEDBACK), ("unity", UNITY)] {
                let point = Point {
                    name,
                    changes: changes.to_vec(),
                };
                let input = sine.render(rate, width, 2_400 * scale);
                let mut case =
                    render_input(kind, rate, width, &point, Schedule::default(), &input)?;
                case.name = format!("{name}-sine_long");
                case.stimulus = sine.describe();
                if name == "unity" {
                    // The wet path is the input delayed by exactly 15 ms.
                    case.checks = vec![
                        Check::SampleError {
                            absolute: 1e-6,
                            relative: 0.0,
                        },
                        Check::ZeroReferenceError { absolute: 1e-7 },
                    ];
                    if width == Width::Stereo {
                        case.checks.push(Check::SilentChannel { channel: 1 });
                    }
                }
                cases.push(case);
            }
        }
        FxKind::Rotary => {
            let point = Point {
                name: "spin_up",
                changes: vec![(8, 100.0)],
            };
            let schedule = Schedule {
                events: vec![Event {
                    frame: 0,
                    id: 2,
                    value: 1.0,
                }],
                expected_first_frame: 0,
            };
            let input = sine.render(rate, width, 4_800 * scale);
            let mut case = render_input(kind, rate, width, &point, schedule, &input)?;
            "spin_up-sine".clone_into(&mut case.name);
            case.stimulus = sine.describe();
            "Reset at Slow; set Fast at frame 0 without reset. The rotors accelerate with the horn and drum time constants.".clone_into(&mut case.note);
            cases.push(case);
        }
        _ => {}
    }
    Ok(())
}

/// The live-automation case, if the kind has one. The pitch shifter jumps
/// to +12 semitones, then returns to 0/0, which starts the one-tap hold.
/// Rotary has none: its 4096-frame case does not fit the size budget, and
/// `spin_up` covers a live change.
pub(super) fn automation(kind: FxKind) -> Option<AutomationPoint> {
    (kind == FxKind::PitchShift).then(|| AutomationPoint {
        initial: vec![(1, 100.0), (19, 0.0), (35, 0.0)],
        first_targets: vec![(17, 12.0), (33, -12.0), (2, 40.0)],
        retargets: vec![(17, 0.0), (18, 0.0), (21, 100.0)],
        stimulus: Stimulus::Sine {
            frequency_hz: 1000,
            amplitude: 0.1,
        },
    })
}
