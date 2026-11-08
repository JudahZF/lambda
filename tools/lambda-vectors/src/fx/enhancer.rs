//! Vector points for `TransientShaper`, `BassEnhancer`. See `spec/dsp/enhancer.md`.

use lambda_dsp::{FxKind, SampleRate, Width};

use super::{AutomationPoint, Point, Schedule, render_input};
use crate::{
    Error,
    data::{Case, Check},
    stimulus::Stimulus,
};

const OFF: f32 = f32::NEG_INFINITY;

/// The named parameter points. The first point gets every stimulus family.
pub(super) fn points(kind: FxKind) -> Vec<(&'static str, Vec<(u16, f32)>)> {
    match kind {
        FxKind::TransientShaper => vec![
            ("attack12_sustain_minus12", vec![(1, 12.0), (2, -12.0)]),
            ("defaults", vec![]),
            (
                "attack_minus12_sustain12_time5_mix50",
                vec![(1, -12.0), (2, 12.0), (3, 5.0), (5, 50.0)],
            ),
        ],
        FxKind::BassEnhancer => vec![
            ("sub0_harmonics_minus6", vec![(2, 0.0), (3, -6.0)]),
            ("defaults", vec![]),
            ("sub_only_150hz", vec![(1, 150.0), (2, 0.0), (4, OFF)]),
            (
                "harmonics_only_60hz_output6",
                vec![(1, 60.0), (3, 0.0), (4, OFF), (5, 6.0)],
            ),
        ],
        _ => Vec::new(),
    }
}

/// The checks for a case at `changes`.
pub(super) fn checks(kind: FxKind, changes: &[(u16, f32)]) -> Vec<Check> {
    if changes.is_empty() {
        // Both kinds are exact at their defaults.
        return vec![Check::ExactSamples];
    }
    match kind {
        FxKind::TransientShaper => vec![
            Check::SampleError {
                absolute: 1e-5,
                relative: 2e-3,
            },
            Check::MeterDb { tolerance_db: 0.1 },
        ],
        FxKind::BassEnhancer => vec![
            Check::SampleError {
                absolute: 2e-5,
                relative: 2e-3,
            },
            Check::RmsError {
                absolute: 5e-6,
                relative: 2e-3,
            },
        ],
        _ => Vec::new(),
    }
}

/// Extra cases beyond the named points.
pub(super) fn special_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    match kind {
        FxKind::TransientShaper => transient_cases(rate, width, cases),
        FxKind::BassEnhancer => bass_cases(rate, width, cases),
        _ => Ok(()),
    }
}

/// A 1 kHz tone burst from 10 ms to 70 ms, at `level_db`, then silence.
fn burst(rate: SampleRate, width: Width, level_db: f32, frames: u32) -> Vec<Vec<f32>> {
    let mut input = Stimulus::Sine {
        frequency_hz: 1000,
        amplitude: lambda_dsp::db_to_gain(level_db),
    }
    .render(rate, width, frames);
    let on = rate.hz() / 100..7 * rate.hz() / 100;
    for channel in &mut input {
        for (n, sample) in (0_u32..).zip(channel.iter_mut()) {
            if !on.contains(&n) {
                *sample = 0.0;
            }
        }
    }
    input
}

fn transient_cases(rate: SampleRate, width: Width, cases: &mut Vec<Case>) -> Result<(), Error> {
    let kind = FxKind::TransientShaper;
    for level in [-30.0, -10.0] {
        let point = Point {
            name: "level_independence",
            changes: vec![(1, 12.0), (2, -12.0)],
        };
        let input = burst(rate, width, level, rate.hz() / 10);
        let mut case = render_input(kind, rate, width, &point, Schedule::default(), &input)?;
        case.name = format!("level_independence-{level}dbfs");
        case.stimulus = format!("1 kHz sine, peak {level} dBFS, on from 10 ms to 70 ms, else zero");
        "The applied gain y/x is the same at both levels within 1e-3 dB; compare the two cases."
            .clone_into(&mut case.note);
        cases.push(case);
    }

    let onset = rate.hz() / 100;
    let point = Point {
        name: "onset_step",
        changes: vec![(1, 12.0), (3, 5.0)],
    };
    let frames = onset + rate.hz() / 4;
    let mut input = vec![vec![0.0; frames as usize]; width.channels()];
    for channel in &mut input {
        channel[onset as usize..].fill(0.25);
    }
    let mut case = render_input(kind, rate, width, &point, Schedule::default(), &input)?;
    "onset_step-attack12-time5ms".clone_into(&mut case.name);
    "constant 0 then 0.25 from 10 ms".clone_into(&mut case.stimulus);
    case.checks.extend([
        // One attack time after the onset, the boost is near 12/e dB.
        Check::ReductionDb {
            first_frame: onset + rate.hz() / 200,
            frames: 1,
            target_db: -12.0 / std::f32::consts::E,
            tolerance_db: 0.5,
        },
        Check::ReductionDb {
            first_frame: frames - 64,
            frames: 64,
            target_db: 0.0,
            tolerance_db: 0.05,
        },
    ]);
    cases.push(case);
    Ok(())
}

fn bass_cases(rate: SampleRate, width: Width, cases: &mut Vec<Case>) -> Result<(), Error> {
    let kind = FxKind::BassEnhancer;
    let warm_up = 2048 * rate.hz() / 48_000;
    let window = rate.hz() / 10;
    // The generator runs on the mid signal, so the spectra are mono only.
    // They are 48 kHz only, to keep the file small; the named points cover
    // 96 kHz.
    let spectra = if width == Width::Mono && rate == SampleRate::Hz48000 {
        &[
            (
                "sub_octave_100hz",
                &[(1, 150.0), (2, 0.0), (4, OFF)][..],
                100,
                &[50.0, 150.0][..],
            ),
            (
                "harmonics_60hz",
                &[(1, 100.0), (3, 0.0), (4, OFF)][..],
                60,
                &[120.0, 180.0, 240.0][..],
            ),
        ][..]
    } else {
        &[]
    };
    for &(name, changes, frequency_hz, measured) in spectra {
        let point = Point {
            name,
            changes: changes.to_vec(),
        };
        let stimulus = Stimulus::Sine {
            frequency_hz,
            amplitude: 0.5,
        };
        let input = stimulus.render(rate, width, warm_up + window);
        let mut case = render_input(kind, rate, width, &point, Schedule::default(), &input)?;
        case.stimulus = stimulus.describe();
        for &frequency_hz in measured {
            case.checks.push(Check::ResponseDb {
                frequency_hz,
                first_frame: warm_up,
                frames: window,
                tolerance_db: 0.5,
            });
        }
        "Reset at targets. Discard the warm-up and measure A(f) by complex projection over the next 0.1 s, as for saturation spectra."
            .clone_into(&mut case.note);
        cases.push(case);
    }

    let point = Point {
        name: "maximum_noise",
        changes: vec![(1, 30.0), (2, 12.0), (3, 12.0), (5, 12.0)],
    };
    let input = Stimulus::Noise.render(rate, width, 2048 * rate.hz() / 48_000);
    let mut case = render_input(kind, rate, width, &point, Schedule::default(), &input)?;
    case.stimulus = Stimulus::Noise.describe();
    case.seed = Some(crate::stimulus::NOISE_SEED);
    case.checks.push(Check::FinitePeak {
        exclusive_limit: 64.0,
    });
    cases.push(case);
    Ok(())
}

/// The live-automation case, if the kind has one.
pub(super) fn automation(kind: FxKind) -> Option<AutomationPoint> {
    match kind {
        FxKind::TransientShaper => Some(AutomationPoint {
            initial: vec![],
            first_targets: vec![(1, 12.0), (2, -12.0), (4, -6.0), (5, 70.0)],
            retargets: vec![(1, -12.0), (3, 5.0)],
            stimulus: Stimulus::Levels,
        }),
        FxKind::BassEnhancer => Some(AutomationPoint {
            initial: vec![(2, 0.0)],
            first_targets: vec![(1, 200.0), (3, 0.0), (4, -6.0)],
            retargets: vec![(1, 40.0), (2, OFF)],
            stimulus: Stimulus::Sine {
                frequency_hz: 80,
                amplitude: 0.5,
            },
        }),
        _ => None,
    }
}
