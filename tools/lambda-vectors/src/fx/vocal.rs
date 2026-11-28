//! Vector points for `VocalTuner` (`vocal_tuner.md`) and `Harmoniser`
//! (`harmoniser.md`).

use lambda_dsp::{FxKind, SampleRate, Width};

use super::{AutomationPoint, Point, Schedule, render_input};
use crate::{
    Error,
    data::{Case, Check},
    stimulus::Stimulus,
};

/// The tuner in Gridder mode, C major, with a formant shift.
const TUNER_GRIDDER: &[(u16, f32)] = &[(1, 1.0), (3, 1.0), (7, 4.0)];
/// The harmoniser in Fixed mode: a fourth up, a fifth down, a voice at
/// −6 dB an octave down and a voice at −6 dB at unison with detune.
const HARMONY_FIXED: &[(u16, f32)] = &[
    (1, 1.0),
    (17, 5.0),
    (33, -7.0),
    (49, -12.0),
    (50, -6.0),
    (65, 0.0),
    (66, -6.0),
];

/// The named parameter points. The first point gets every stimulus family.
pub(super) fn points(kind: FxKind) -> Vec<(&'static str, Vec<(u16, f32)>)> {
    match kind {
        FxKind::VocalTuner => vec![
            ("defaults", vec![]),
            ("gridder_major_formant", TUNER_GRIDDER.to_vec()),
        ],
        FxKind::Harmoniser => vec![
            ("defaults", vec![]),
            ("fixed_intervals", HARMONY_FIXED.to_vec()),
        ],
        _ => Vec::new(),
    }
}

/// The checks for a case at `changes`. The detector decides at fixed
/// frames, so a second implementation that follows the spec order gives
/// the same notes; the bound covers rounding in the difference sums.
pub(super) fn checks(_kind: FxKind, _changes: &[(u16, f32)]) -> Vec<Check> {
    vec![
        Check::SampleError {
            absolute: 1e-3,
            relative: 0.0,
        },
        Check::FinitePeak {
            exclusive_limit: 8.0,
        },
    ]
}

/// Sines long enough for the detector's first analyses (32 ms) and the
/// correction or harmony that follows.
pub(super) fn special_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let scale = rate.hz() / 48_000;
    let (name, changes, frequency_hz): (&'static str, &[(u16, f32)], u32) = match kind {
        // A sharp A4 (+39 cents), pulled to A4 at the Gridder speed.
        FxKind::VocalTuner => ("sharp_a4_gridder", &[(1, 1.0)], 450),
        // D4 in C major: voice 1 moves from E4 (the C4 guess) to F4.
        FxKind::Harmoniser => ("autokey_d4", &[(4, 100.0)], 294),
        _ => return Ok(()),
    };
    let stimulus = Stimulus::Sine {
        frequency_hz,
        amplitude: 0.25,
    };
    let point = Point {
        name,
        changes: changes.to_vec(),
    };
    let input = stimulus.render(rate, width, 3_200 * scale);
    let mut case = render_input(kind, rate, width, &point, Schedule::default(), &input)?;
    case.name = format!("{name}-sine_long");
    case.stimulus = stimulus.describe();
    cases.push(case);
    Ok(())
}

/// No live-automation case: one long enough to reach the detector does not
/// fit the size budget. The kernel tests cover live changes.
pub(super) fn automation(_kind: FxKind) -> Option<AutomationPoint> {
    None
}
