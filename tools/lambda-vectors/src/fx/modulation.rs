//! Vector points for `Chorus`, `Flanger`, `Phaser`. See `spec/dsp/modulation.md`.

use lambda_dsp::{FxKind, SampleRate, Width};

use super::{AutomationPoint, Point, render_case};
use crate::{
    Error,
    data::{Case, Check},
    stimulus::{NOISE_SEED, Stimulus},
};

/// The named parameter points. The first point gets every stimulus family.
pub(super) fn points(kind: FxKind) -> Vec<(&'static str, Vec<(u16, f32)>)> {
    match kind {
        FxKind::Chorus => vec![
            ("defaults", vec![]),
            (
                "rest_1ms",
                vec![(3, 0.0), (4, 1.0), (6, 20_000.0), (7, 100.0)],
            ),
            ("ensemble", vec![(1, 1.0), (3, 100.0)]),
            ("dimension", vec![(1, 2.0), (2, 3.0), (7, 100.0)]),
            ("doubler", vec![(1, 3.0), (2, 4.0), (4, 20.0)]),
            ("mix_zero", vec![(3, 100.0), (7, 0.0)]),
        ],
        FxKind::Flanger => vec![
            ("defaults", vec![]),
            ("rest_1ms", vec![(3, 0.0), (4, 1.0), (5, 0.0), (7, 50.0)]),
            ("soft_negative", vec![(1, 0.0), (2, 2.0), (5, -70.0)]),
            ("through_zero", vec![(1, 2.0), (2, 4.0), (7, 100.0)]),
            ("sine_fast", vec![(2, 10.0), (3, 100.0), (8, 0.0)]),
            ("mix_zero", vec![(5, 95.0), (7, 0.0)]),
        ],
        FxKind::Phaser => vec![
            ("defaults", vec![]),
            ("rest_1khz", vec![(3, 0.0), (4, 1_000.0), (5, 0.0)]),
            ("stages12", vec![(1, 2.0), (2, 4.0), (5, 80.0), (8, 1.0)]),
            ("mix_zero", vec![(1, 2.0), (5, 95.0), (7, 0.0)]),
        ],
        _ => Vec::new(),
    }
}

/// The checks for a case at `changes`.
pub(super) fn checks(kind: FxKind, changes: &[(u16, f32)]) -> Vec<Check> {
    let mix = changes
        .iter()
        .find_map(|&(id, value)| (id == 7).then_some(value));
    let at_rest = changes.contains(&(3, 0.0));
    if mix == Some(0.0) {
        // Mix 0 copies the dry input.
        return vec![Check::ExactSamples];
    }
    match kind {
        FxKind::Chorus | FxKind::Flanger if at_rest => vec![
            Check::SampleError {
                absolute: 2e-6,
                relative: 0.0,
            },
            Check::ZeroReferenceError { absolute: 1e-7 },
        ],
        FxKind::Phaser if at_rest => vec![Check::SampleError {
            absolute: 1e-5,
            relative: 1e-4,
        }],
        _ => vec![
            Check::SampleError {
                absolute: 2e-4,
                relative: 2e-3,
            },
            Check::RelativeRmsError { limit: 2e-3 },
        ],
    }
}

/// Extra cases beyond the named points: dimension cross-feed, the
/// through-zero null and feedback stability.
pub(super) fn special_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let scale = rate.hz() / 48_000;
    match kind {
        FxKind::Chorus if width == Width::Stereo => {
            let point = Point {
                name: "dimension_rest",
                changes: vec![(1, 2.0), (3, 0.0), (4, 1.0), (6, 20_000.0), (7, 100.0)],
            };
            for side in 0..2 {
                let stimulus = Stimulus::Impulse {
                    amplitude: 1.0,
                    side,
                };
                let mut case = render_case(kind, rate, width, &point, stimulus, 128 * scale)?;
                case.name = format!("dimension_rest-side{side}");
                case.checks.push(Check::PeakFrame {
                    channel: u8::from(side != 0),
                    frame: 48 * scale,
                });
                cases.push(case);
            }
        }
        FxKind::Flanger => {
            let point = Point {
                name: "through_zero_null",
                changes: vec![(1, 2.0), (3, 0.0), (5, 0.0), (7, 100.0)],
            };
            let mut case = render_case(kind, rate, width, &point, Stimulus::Sweep, 512 * scale)?;
            "through_zero_null-sweep".clone_into(&mut case.name);
            case.checks = (0..width.channels())
                .map(|channel| Check::SilentChannel {
                    channel: u8::try_from(channel).unwrap_or(0),
                })
                .collect();
            cases.push(case);
            feedback_cases(kind, rate, width, cases, &[(4, 0.1)])?;
        }
        FxKind::Phaser => feedback_cases(kind, rate, width, cases, &[(1, 2.0), (4, 5_000.0)])?,
        _ => {}
    }
    Ok(())
}

/// A noise burst and its tail at both feedback limits, full depth and the
/// fastest rate.
fn feedback_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
    extra: &[(u16, f32)],
) -> Result<(), Error> {
    for feedback in [-95.0, 95.0] {
        let mut changes = vec![(2, 10.0), (3, 100.0), (5, feedback), (7, 100.0)];
        changes.extend_from_slice(extra);
        let point = Point {
            name: "max_feedback",
            changes,
        };
        let frames = 512 * rate.hz() / 48_000;
        let mut case = render_case(kind, rate, width, &point, Stimulus::Noise, frames)?;
        case.name = format!("max_feedback{feedback}-noise");
        case.seed = Some(NOISE_SEED);
        case.checks.push(Check::FinitePeak {
            exclusive_limit: 64.0,
        });
        cases.push(case);
    }
    Ok(())
}

/// The live-automation case, if the kind has one.
pub(super) fn automation(kind: FxKind) -> Option<AutomationPoint> {
    let (first_targets, retargets, stimulus) = match kind {
        FxKind::Chorus => (
            vec![(3, 100.0), (4, 20.0), (5, 0.0), (7, 100.0)],
            vec![(3, 10.0), (6, 4_000.0)],
            Stimulus::Sine {
                frequency_hz: 1000,
                amplitude: 0.1,
            },
        ),
        FxKind::Flanger => (
            vec![(4, 3.0), (5, -80.0), (6, 180.0)],
            vec![(5, 60.0)],
            Stimulus::Sweep,
        ),
        FxKind::Phaser => (
            vec![(4, 2_000.0), (5, -80.0), (6, 0.0)],
            vec![(4, 300.0)],
            Stimulus::Sweep,
        ),
        _ => return None,
    };
    // The phaser automation case also covers the 8-stage chain.
    let mut initial = vec![(2, 4.0)];
    if kind == FxKind::Phaser {
        initial.push((1, 1.0));
    }
    Some(AutomationPoint {
        initial,
        first_targets,
        retargets,
        stimulus,
    })
}
