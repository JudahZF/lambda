//! Vector points for `GraphicEq` and `ConsoleEq`. See `spec/dsp/graphic_eq.md`
//! and `spec/dsp/console_eq.md`.

use lambda_dsp::{FxKind, SampleRate, Width};

use super::{AutomationPoint, Point, Schedule, render_case, render_input};
use crate::{
    Error,
    data::{Case, Check},
    stimulus::Stimulus,
};

/// The `ConsoleEq` drive parameter.
const DRIVE_ID: u16 = 8;

/// The named parameter points. The first point gets every stimulus family.
pub(super) fn points(kind: FxKind) -> Vec<(&'static str, Vec<(u16, f32)>)> {
    match kind {
        FxKind::GraphicEq => {
            let smile = (1..=31_u16)
                .filter_map(|id| match id {
                    1..=7 | 28..=31 => Some((id, 6.0)),
                    8..=11 => Some((id, 3.0)),
                    21..=24 => Some((id, -3.0)),
                    _ => None,
                })
                .collect();
            let alternate = (1..=31_u16)
                .map(|id| (id, if id % 2 == 1 { 12.0 } else { -12.0 }))
                .chain([(32, -6.0)])
                .collect();
            vec![
                ("flat_defaults", vec![]),
                ("smile", smile),
                ("alternate_plus12_minus12", alternate),
            ]
        }
        FxKind::ConsoleEq => vec![
            ("flat_defaults", vec![]),
            (
                "vocal_drive6",
                vec![
                    (1, 2.0),
                    (2, 3.0),
                    (3, -3.0),
                    (4, 3.0),
                    (5, 4.0),
                    (7, 3.0),
                    (8, 6.0),
                ],
            ),
            (
                "full_boost_high_q",
                vec![
                    (2, 2.0),
                    (3, 16.0),
                    (4, 2.0),
                    (5, 18.0),
                    (6, 1.0),
                    (7, 16.0),
                    (9, -12.0),
                ],
            ),
            (
                "full_cut_high_pass_300",
                vec![
                    (1, 4.0),
                    (2, 4.0),
                    (3, -16.0),
                    (4, 0.0),
                    (5, -18.0),
                    (7, -16.0),
                ],
            ),
            ("drive24_output6", vec![(8, 24.0), (9, 6.0)]),
        ],
        _ => Vec::new(),
    }
}

/// The checks for a case at `changes`.
pub(super) fn checks(kind: FxKind, changes: &[(u16, f32)]) -> Vec<Check> {
    let flat = changes.iter().all(|&(_, value)| value == 0.0);
    match kind {
        _ if flat => vec![Check::SampleError {
            absolute: 2e-6,
            relative: 0.0,
        }],
        FxKind::GraphicEq => vec![Check::SampleError {
            absolute: 5e-5,
            relative: 5e-5,
        }],
        FxKind::ConsoleEq
            if changes
                .iter()
                .any(|&(id, value)| id == DRIVE_ID && value > 0.0) =>
        {
            // The 24-bit step at the largest linear gain in the case, as for
            // ToneSaturation. Shelf overshoot adds at most 2 dB.
            let boost_db: f32 = changes
                .iter()
                .filter(|&&(id, _)| matches!(id, 3 | 5 | 7 | 9))
                .map(|&(_, value)| value.max(0.0))
                .sum();
            let q_gain = lambda_dsp::db_to_gain(boost_db + 2.0) / 8_388_608.0;
            vec![
                Check::SampleError {
                    absolute: 2e-5 + q_gain,
                    relative: 2e-3,
                },
                Check::RmsError {
                    absolute: 5e-6 + q_gain,
                    relative: 2e-3,
                },
            ]
        }
        FxKind::ConsoleEq => vec![Check::SampleError {
            absolute: 2e-5,
            relative: 2e-5,
        }],
        _ => Vec::new(),
    }
}

/// Extra cases beyond the named points: latency, settled band responses
/// and drive spectra. Response cases are mono only, to keep the files small.
pub(super) fn special_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    match kind {
        FxKind::GraphicEq if width == Width::Mono => {
            for response in GRAPHIC_RESPONSES {
                response_case(kind, rate, response, cases)?;
            }
        }
        FxKind::ConsoleEq => {
            for drive in [0.0, 24.0] {
                let point = Point {
                    name: "latency32",
                    changes: vec![(DRIVE_ID, drive)],
                };
                let stimulus = Stimulus::Impulse {
                    amplitude: 1e-4,
                    side: 0,
                };
                let mut case = render_case(kind, rate, width, &point, stimulus, 128)?;
                case.name = format!("latency32-drive{drive}");
                case.checks.push(Check::PeakFrame {
                    channel: 0,
                    frame: 32,
                });
                if width == Width::Stereo {
                    case.checks.push(Check::SilentChannel { channel: 1 });
                }
                cases.push(case);
            }
            if width == Width::Stereo {
                return Ok(());
            }
            for response in CONSOLE_RESPONSES {
                response_case(kind, rate, response, cases)?;
            }
            for drive in [6.0, 12.0, 24.0] {
                let point = Point {
                    name: "distortion_1khz",
                    changes: vec![(DRIVE_ID, drive)],
                };
                let stimulus = Stimulus::Sine {
                    frequency_hz: 1000,
                    amplitude: 0.25,
                };
                let mut case =
                    render_case(kind, rate, width, &point, stimulus, 4096 + rate.hz() / 10)?;
                case.name = format!("distortion_1khz-drive{drive}");
                for frequency in [1000.0, 3000.0, 5000.0, 7000.0] {
                    case.checks.push(Check::ResponseDb {
                        frequency_hz: frequency,
                        first_frame: 4096,
                        frames: rate.hz() / 10,
                        tolerance_db: 0.5,
                    });
                }
                "Spectral amplitudes after 4096 frames, as for ToneSaturation."
                    .clone_into(&mut case.note);
                cases.push(case);
            }
        }
        _ => {}
    }
    Ok(())
}

/// A settled sine response and its value from the spec.
struct Response {
    name: &'static str,
    changes: &'static [(u16, f32)],
    frequency_hz: u16,
    expected_db: f64,
}

const GRAPHIC_RESPONSES: &[Response] = &[
    Response {
        name: "band_1khz_plus12",
        changes: &[(18, 12.0)],
        frequency_hz: 1000,
        expected_db: 12.0,
    },
    Response {
        name: "bands_1k_1k25_plus12_between",
        changes: &[(18, 12.0), (19, 12.0)],
        frequency_hz: 1120,
        expected_db: 12.04,
    },
    Response {
        name: "band_10khz_minus12",
        changes: &[(28, -12.0)],
        frequency_hz: 10_000,
        expected_db: -12.0,
    },
];

const CONSOLE_RESPONSES: &[Response] = &[
    Response {
        name: "mid_1k6_plus12",
        changes: &[(4, 2.0), (5, 12.0)],
        frequency_hz: 1600,
        expected_db: 12.0,
    },
    Response {
        name: "mid_3k2_minus12_high_q",
        changes: &[(4, 3.0), (5, -12.0), (6, 1.0)],
        frequency_hz: 3200,
        expected_db: -12.0,
    },
    Response {
        name: "high_pass_160",
        changes: &[(1, 3.0)],
        frequency_hz: 160,
        expected_db: -3.0103,
    },
    Response {
        name: "high_shelf_plus16",
        changes: &[(7, 16.0)],
        frequency_hz: 12_000,
        expected_db: 8.0,
    },
];

/// The mono stimulus of a response case. 50 ms of warm-up, then a 50 ms
/// window; each frequency has a whole number of periods in the window.
fn response_input(rate: SampleRate, response: &Response) -> (Stimulus, Vec<Vec<f32>>) {
    let stimulus = Stimulus::Sine {
        frequency_hz: u32::from(response.frequency_hz),
        amplitude: 0.1,
    };
    (stimulus, stimulus.render(rate, Width::Mono, rate.hz() / 10))
}

fn response_case(
    kind: FxKind,
    rate: SampleRate,
    response: &Response,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let (stimulus, input) = response_input(rate, response);
    let point = Point {
        name: response.name,
        changes: response.changes.to_vec(),
    };
    let mut case = render_input(kind, rate, Width::Mono, &point, Schedule::default(), &input)?;
    case.name = format!("{}-settled_response", point.name);
    case.stimulus = stimulus.describe();
    case.checks.push(Check::ResponseDb {
        frequency_hz: f32::from(response.frequency_hz),
        first_frame: rate.hz() / 20,
        frames: rate.hz() / 20,
        tolerance_db: 0.05,
    });
    case.note = format!(
        "Reset at targets; discard 50 ms and measure the next 50 ms. The spec value is {} dB.",
        response.expected_db
    );
    cases.push(case);
    Ok(())
}

/// The live-automation case, if the kind has one.
pub(super) fn automation(kind: FxKind) -> Option<AutomationPoint> {
    match kind {
        FxKind::GraphicEq => Some(AutomationPoint {
            initial: vec![(18, 3.0)],
            first_targets: vec![(1, 12.0), (10, -12.0), (18, 6.0), (31, 12.0), (32, -6.0)],
            retargets: vec![(10, 0.0), (18, -6.0)],
            stimulus: Stimulus::Sweep,
        }),
        FxKind::ConsoleEq => Some(AutomationPoint {
            initial: vec![(5, 3.0), (DRIVE_ID, 3.0)],
            first_targets: vec![
                (1, 2.0),
                (2, 1.0),
                (3, 10.0),
                (4, 4.0),
                (5, -8.0),
                (6, 1.0),
                (7, 6.0),
                (DRIVE_ID, 12.0),
                (9, -3.0),
            ],
            retargets: vec![(2, 0.0), (4, 0.0), (DRIVE_ID, 0.0)],
            stimulus: Stimulus::Sweep,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use lambda_dsp::{Fx, KernelConfig, MAX_BLOCK_FRAMES, ParamId};

    use super::*;

    /// The response cases measure the value that their note and the spec state.
    #[test]
    fn response_cases_meet_their_spec_values() {
        for (kind, table) in [
            (FxKind::GraphicEq, GRAPHIC_RESPONSES),
            (FxKind::ConsoleEq, CONSOLE_RESPONSES),
        ] {
            for rate in SampleRate::ALL {
                for response in table {
                    let config =
                        KernelConfig::new(rate, Width::Mono, MAX_BLOCK_FRAMES).expect("config");
                    let mut fx = Fx::new(kind, &config).expect("kernel");
                    for &(id, value) in response.changes {
                        fx.set_param(ParamId(id), value);
                    }
                    fx.reset();
                    let (_, mut input) = response_input(rate, response);
                    let mut output = input.remove(0);
                    let input = output.clone();
                    for block in output.chunks_mut(MAX_BLOCK_FRAMES) {
                        fx.process(&mut [block]);
                    }
                    let window = rate.hz() as usize / 20;
                    let power = |s: &[f32]| s.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>();
                    let measured = 10.0
                        * (power(&output[window..]) / power(&input[window..2 * window])).log10();
                    assert!(
                        (measured - response.expected_db).abs() < 0.05,
                        "{} {rate:?}: {measured} dB",
                        response.name
                    );
                }
            }
        }
    }
}
