//! Vector points for `DynamicEq`, `Multiband`. See `spec/dsp/multiband.md`.

use lambda_dsp::{FxKind, SampleRate, Width, db_to_gain};

use super::{AutomationPoint, Point, Schedule, render_case, render_input};
use crate::{
    Error,
    data::{Case, Check},
    stimulus::Stimulus,
};

/// The flat-response window at 48 kHz: 25 periods of 1 kHz, 250 of 10 kHz.
const FLAT_WINDOW: u32 = 1_200;

/// Multiband bands 2 to 4 at ratio 1, so band 1 alone sets the meter.
const UPPER_BANDS_UNITY: [(u16, f32); 3] = [(34, 1.0), (50, 1.0), (66, 1.0)];

/// The named parameter points. The first point gets every stimulus family.
pub(super) fn points(kind: FxKind) -> Vec<(&'static str, Vec<(u16, f32)>)> {
    match kind {
        FxKind::DynamicEq => vec![
            ("defaults", vec![]),
            (
                "bell_1khz_cut12",
                vec![
                    (18, 1000.0),
                    (20, 2.0),
                    (22, -30.0),
                    (23, 4.0),
                    (24, -12.0),
                    (25, 1.0),
                    (26, 50.0),
                ],
            ),
            (
                "low_shelf_200hz_boost6",
                vec![
                    (17, 1.0),
                    (18, 200.0),
                    (19, -3.0),
                    (22, -40.0),
                    (23, 2.0),
                    (24, 6.0),
                ],
            ),
        ],
        FxKind::Multiband => {
            let mut squeeze = Vec::new();
            for band in 1..=4_u16 {
                let base = band * 16;
                squeeze.extend([
                    (base + 1, -40.0),
                    (base + 2, 4.0),
                    (base + 3, 1.0),
                    (base + 5, 3.0),
                ]);
            }
            vec![("defaults", vec![]), ("four_band_squeeze", squeeze)]
        }
        _ => Vec::new(),
    }
}

/// The checks for a case at `changes`.
pub(super) fn checks(kind: FxKind, changes: &[(u16, f32)]) -> Vec<Check> {
    if kind == FxKind::DynamicEq && changes.is_empty() {
        // Flat bands keep the input bits.
        return vec![Check::ExactSamples];
    }
    vec![
        Check::SampleError {
            absolute: 1e-5,
            relative: 2e-3,
        },
        Check::MeterDb { tolerance_db: 0.05 },
    ]
}

/// Extra cases beyond the named points: settled responses, a static curve
/// and the detector time constants.
pub(super) fn special_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    match kind {
        FxKind::DynamicEq => dynamic_eq_cases(rate, width, cases),
        FxKind::Multiband => multiband_cases(rate, width, cases),
        _ => Ok(()),
    }
}

fn dynamic_eq_cases(rate: SampleRate, width: Width, cases: &mut Vec<Case>) -> Result<(), Error> {
    let point = Point {
        name: "bell_1khz_full_cut12",
        changes: vec![
            (18, 1000.0),
            (20, 2.0),
            (22, -20.0),
            (23, 20.0),
            (24, -12.0),
            (25, 1.0),
            (26, 2000.0),
        ],
    };
    let scale = rate.hz() / 48_000;
    let mut case = render_case(
        FxKind::DynamicEq,
        rate,
        width,
        &point,
        Stimulus::Sine {
            frequency_hz: 1000,
            amplitude: 0.5,
        },
        4_800 * scale,
    )?;
    "bell_1khz_full_cut12-settled".clone_into(&mut case.name);
    "The -6 dBFS sine is 14 dB over threshold, so the cut is the full -12 dB range at the bell centre and the meter reads 12 dB once settled.".clone_into(&mut case.note);
    cases.push(case);

    // A fast, damped low-shelf key passes constant levels to the detector.
    let point = Point {
        name: "low_shelf_key",
        changes: vec![
            (17, 1.0),
            (18, 5000.0),
            (20, 0.5),
            (22, -20.0),
            (23, 4.0),
            (24, -18.0),
            (25, 2.0),
            (26, 100.0),
        ],
    };
    if width == Width::Mono {
        cases.push(level_steps(FxKind::DynamicEq, rate, &point)?);
    }
    Ok(())
}

fn multiband_cases(rate: SampleRate, width: Width, cases: &mut Vec<Case>) -> Result<(), Error> {
    let scale = rate.hz() / 48_000;
    let unity = Point {
        name: "unity",
        changes: (1..=4_u16).map(|band| (band * 16 + 2, 1.0)).collect(),
    };
    // Mono only: the channels share the coefficients, and stereo would
    // double a large, poorly compressible file.
    let flat = if width == Width::Mono {
        [(1000, 1000.0), (10_000, 10_000.0)].as_slice()
    } else {
        &[]
    };
    for &(frequency_hz, frequency) in flat {
        let mut case = render_case(
            FxKind::Multiband,
            rate,
            width,
            &unity,
            Stimulus::Sine {
                frequency_hz,
                amplitude: 0.25,
            },
            2 * FLAT_WINDOW * scale,
        )?;
        case.name = format!("unity-flat_{frequency_hz}hz");
        case.checks.push(Check::ResponseDb {
            frequency_hz: frequency,
            first_frame: FLAT_WINDOW * scale,
            frames: FLAT_WINDOW * scale,
            tolerance_db: 0.01,
        });
        "Every band at ratio 1: the bands sum to an all-pass, so the response is 0 dB. Measure the second half: whole periods.".clone_into(&mut case.note);
        cases.push(case);
    }

    let mut changes = vec![(4, 0.0), (17, -20.0), (18, 4.0), (19, 1.0), (20, 10.0)];
    changes.extend(UPPER_BANDS_UNITY);
    let point = Point {
        name: "band1_hard_knee",
        changes,
    };
    let frames = rate.hz() / 2;
    let mut case = render_case(
        FxKind::Multiband,
        rate,
        width,
        &point,
        Stimulus::Constant(db_to_gain(-10.0)),
        frames,
    )?;
    "band1_hard_knee-static-minus10dbfs".clone_into(&mut case.name);
    case.checks.push(Check::ReductionDb {
        first_frame: frames - 64,
        frames: 64,
        target_db: 7.5,
        tolerance_db: 0.2,
    });
    "A constant level is all in band 1: T=-20, r=4, knee 0 at -10 dBFS gives 7.5 dB. Stereo right is opposite polarity at half amplitude.".clone_into(&mut case.note);
    cases.push(case);

    // Fast crossovers keep the band-1 step response short.
    let mut changes = vec![
        (1, 4000.0),
        (2, 8000.0),
        (3, 16_000.0),
        (4, 0.0),
        (17, -20.0),
        (18, 4.0),
        (19, 2.0),
        (20, 100.0),
    ];
    changes.extend(UPPER_BANDS_UNITY);
    let point = Point {
        name: "band1_fast_crossovers",
        changes,
    };
    if width == Width::Mono {
        cases.push(level_steps(FxKind::Multiband, rate, &point)?);
    }
    Ok(())
}

/// Signed constant levels -40 dBFS for 0.1 s, -10 dBFS for 0.2 s, then
/// -40 dBFS for 0.2 s, on a curve of T=-20 and r=4 with 2 ms attack and
/// 100 ms release. Mono only: the slow release does not compress well, and
/// other cases cover the stereo link.
///
/// Output/input is the band gain only away from a step: a step passes the
/// filters' own transient (and, in `Multiband`, the crossover all-pass) at
/// once. So only the `DynamicEq` attack gets a crossing check; the kernel
/// tests check the other time constants on the meter.
fn level_steps(kind: FxKind, rate: SampleRate, point: &Point) -> Result<Case, Error> {
    let low = db_to_gain(-40.0);
    let high = db_to_gain(-10.0);
    let tenth = rate.hz() / 10;
    let (rise, fall) = (tenth as usize, 3 * tenth as usize);
    let input = vec![
        (0..5 * tenth as usize)
            .map(|n| if (rise..fall).contains(&n) { high } else { low })
            .collect(),
    ];
    let mut case = render_input(kind, rate, Width::Mono, point, Schedule::default(), &input)?;
    case.name = format!("{}-attack_release", point.name);
    "signed constant low -> high at 0.1 s -> low at 0.3 s".clone_into(&mut case.stimulus);
    case.checks.push(Check::ReductionDb {
        first_frame: 3 * tenth - 64,
        frames: 64,
        target_db: 7.5,
        tolerance_db: 0.2,
    });
    if kind == FxKind::DynamicEq {
        case.checks.push(Check::TimeConstant {
            first_frame: tenth,
            crossing_db: 7.5 * (1.0 - std::f32::consts::E.recip()),
            rising: true,
            expected_frames: rate.hz() / 500,
            fraction_tolerance: 0.1,
        });
    }
    Ok(case)
}

/// The live-automation case, if the kind has one.
pub(super) fn automation(kind: FxKind) -> Option<AutomationPoint> {
    match kind {
        FxKind::DynamicEq => Some(AutomationPoint {
            initial: vec![(18, 1000.0), (22, -30.0), (23, 4.0), (24, -12.0)],
            first_targets: vec![(17, 2.0), (18, 3000.0), (19, 4.0)],
            retargets: vec![(24, 6.0), (18, 700.0)],
            stimulus: Stimulus::Sine {
                frequency_hz: 1000,
                amplitude: 0.5,
            },
        }),
        FxKind::Multiband => Some(AutomationPoint {
            initial: vec![],
            first_targets: vec![(2, 3000.0), (5, -6.0), (33, -40.0)],
            retargets: vec![(2, 300.0), (37, 6.0), (38, 1.0)],
            stimulus: Stimulus::Sine {
                frequency_hz: 1000,
                amplitude: 0.5,
            },
        }),
        _ => None,
    }
}
