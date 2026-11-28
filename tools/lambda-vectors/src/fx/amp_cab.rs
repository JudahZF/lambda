//! Vector points for `AmpCab`. See `spec/dsp/amp_cab.md`.

use lambda_dsp::{FxKind, SampleRate, Width};

use super::{AutomationPoint, Point, render_case};
use crate::{
    Error,
    data::{Case, Check},
    stimulus::Stimulus,
};

const KIND: FxKind = FxKind::AmpCab;

/// The named parameter points. The first point gets every stimulus family.
pub(super) fn points() -> Vec<(&'static str, Vec<(u16, f32)>)> {
    vec![
        ("defaults", vec![]),
        (
            "lead_stack_boosts",
            vec![(1, 2.0), (2, 30.0), (3, 6.0), (5, 6.0), (6, 6.0), (7, 3.0)],
        ),
        (
            "clean_no_cab_mix50",
            vec![(1, 0.0), (2, 0.0), (7, 0.0), (9, 50.0)],
        ),
        ("bass_4x10_mid_cut", vec![(1, 3.0), (4, -9.0), (7, 4.0)]),
    ]
}

/// The checks for a case at `changes`. The bound follows `ToneSaturation`:
/// `tanh` of the platform maths library differs in the last bits.
pub(super) fn checks(_changes: &[(u16, f32)]) -> Vec<Check> {
    vec![
        Check::SampleError {
            absolute: 1e-5,
            relative: 1e-4,
        },
        Check::FinitePeak {
            exclusive_limit: 8.0,
        },
    ]
}

/// The latency cases: a small impulse peaks at frame 32 with the cab off,
/// fully wet and fully dry.
pub(super) fn special_cases(
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    for mix in [0.0, 100.0] {
        let point = Point {
            name: "latency32",
            changes: vec![(7, 0.0), (9, mix)],
        };
        let stimulus = Stimulus::Impulse {
            amplitude: 1e-4,
            side: 0,
        };
        let mut case = render_case(KIND, rate, width, &point, stimulus, 128)?;
        case.name = format!("latency32-mix{mix}");
        case.checks.push(Check::PeakFrame {
            channel: 0,
            frame: 32,
        });
        if width == Width::Stereo {
            case.checks.push(Check::SilentChannel { channel: 1 });
        }
        cases.push(case);
    }
    Ok(())
}

/// The live-automation case: drive, the tone and the mix move, then the
/// drive and treble again, half way through the ramps.
pub(super) fn automation() -> AutomationPoint {
    AutomationPoint {
        initial: vec![(7, 2.0)],
        first_targets: vec![(2, 30.0), (3, 9.0), (6, -6.0), (9, 70.0)],
        retargets: vec![(2, 6.0), (5, 9.0)],
        stimulus: Stimulus::Sine {
            frequency_hz: 1000,
            amplitude: 0.25,
        },
    }
}
