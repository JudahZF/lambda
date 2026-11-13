//! Vector points for `CharacterCompressor`. See `spec/dsp/character.md`.

use lambda_dsp::{FxKind, SampleRate, Width, db_to_gain};

use super::{AutomationPoint, Point, Schedule, render_case, render_input};
use crate::{
    Error,
    data::{Case, Check},
    stimulus::Stimulus,
};

/// The model choice indices, in label order.
const MODELS: [(&str, f32); 8] = [
    ("vca", 0.0),
    ("vca_vu", 1.0),
    ("bus", 2.0),
    ("fet", 3.0),
    ("opto", 4.0),
    ("opto_tube", 5.0),
    ("vari_mu", 6.0),
    ("distortion", 7.0),
];

/// Static points from the spec: model, ratio parameter, input level and the
/// settled reduction, all at a -20 dB threshold.
const STATIC: [(f32, f32, f32, f32); 8] = [
    (0.0, 4.0, -5.0, 11.25),
    (1.0, 4.0, -5.0, 11.25),
    (2.0, 3.0, -5.0, 11.25),
    (3.0, 6.0, -5.0, 13.125),
    (4.0, 3.0, 0.0, 13.333_333),
    (5.0, 3.0, 0.0, 13.333_333),
    (6.0, 4.0, -10.0, 3.033_599),
    (7.0, 4.0, -5.0, 11.25),
];

/// The named parameter points. The first point gets every stimulus family.
pub(super) fn points(kind: FxKind) -> Vec<(&'static str, Vec<(u16, f32)>)> {
    if kind != FxKind::CharacterCompressor {
        return Vec::new();
    }
    // VCA has its own static, time and spectrum cases; the defaults are VCA.
    let mut points = vec![("vca_defaults", vec![])];
    points.extend(MODELS[1..].iter().map(|&(name, model)| {
        (
            name,
            vec![
                (1, model),
                (2, -30.0),
                (3, 4.0),
                (4, 1.0),
                (5, 50.0),
                (8, 50.0),
            ],
        )
    }));
    points
}

/// The checks for a case at `changes`.
pub(super) fn checks(_kind: FxKind, _changes: &[(u16, f32)]) -> Vec<Check> {
    vec![
        Check::SampleError {
            absolute: 5e-5,
            relative: 2e-3,
        },
        Check::RmsError {
            absolute: 1e-5,
            relative: 2e-3,
        },
        Check::MeterDb { tolerance_db: 0.05 },
    ]
}

/// Extra cases: latency, each model's static point, time constants and
/// colour spectra. Only latency uses both widths; static points and spectra
/// use 48 kHz only. This keeps the file small.
pub(super) fn special_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    if kind != FxKind::CharacterCompressor {
        return Ok(());
    }
    latency_cases(kind, rate, width, cases)?;
    if width == Width::Mono {
        time_cases(kind, rate, width, cases)?;
        if rate == SampleRate::Hz48000 {
            static_cases(kind, rate, width, cases)?;
            colour_cases(kind, rate, width, cases)?;
        }
    }
    Ok(())
}

fn latency_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    for mix in [0.0, 100.0] {
        let point = Point {
            name: "latency32",
            changes: vec![(8, 100.0), (9, mix)],
        };
        let stimulus = Stimulus::Impulse {
            amplitude: 1e-4,
            side: 0,
        };
        let mut case = render_case(kind, rate, width, &point, stimulus, 128)?;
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

fn static_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    for (&(name, _), &(model, ratio, level, target)) in MODELS.iter().zip(&STATIC) {
        let point = Point {
            name,
            changes: vec![
                (1, model),
                (2, -20.0),
                (3, ratio),
                (4, 1.0),
                (5, 50.0),
                (8, 0.0),
            ],
        };
        let frames = rate.hz() * 3 / 20 + 64;
        let mut case = render_case(
            kind,
            rate,
            width,
            &point,
            Stimulus::Constant(db_to_gain(level)),
            frames,
        )?;
        case.name = format!("{name}-static-{level}dbfs");
        case.checks.push(Check::ReductionDb {
            first_frame: frames - 64,
            frames: 64,
            target_db: target,
            tolerance_db: 0.05,
        });
        "Constant samples, colour 0; includes reset startup and 0.15 s warm-up."
            .clone_into(&mut case.note);
        cases.push(case);
    }
    Ok(())
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "expected crossings are small positive frame counts"
)]
fn time_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let hz = f64::from(rate.hz());
    let rise = rate.hz() / 50;
    let fall = rate.hz() * 7 / 100;
    // The FET release crossing is at about 121 ms.
    let frames = rate.hz() * 7 / 50;
    let high = db_to_gain(-10.0);
    let low = db_to_gain(-40.0);
    let mut input = vec![vec![0.0; frames as usize]; width.channels()];
    for (side, channel) in input.iter_mut().enumerate() {
        for (n, sample) in channel.iter_mut().enumerate() {
            let value = if (rise as usize..fall as usize).contains(&n) {
                high
            } else {
                low
            };
            *sample = if side == 0 { value } else { -0.5 * value };
        }
    }
    let e = std::f32::consts::E.recip();
    // FET: the closed loop pole is 1 - ratio * min(step, 1/ratio).
    let fet_step = (-(-1_000.0 / (0.8 * hz)).exp_m1()).min(0.25);
    let fet_attack = (-1.0 / (1.0 - 4.0 * fet_step).ln()).ceil() as u32;
    let points = [
        ("vca", 0.0, 2.0, 20.0, 7.5, (2.0 * hz / 1_000.0) as u32),
        ("fet", 3.0, 0.8, 50.0, 7.5, fet_attack),
    ];
    for (name, model, attack, release, reduction, attack_frames) in points {
        let point = Point {
            name,
            changes: vec![
                (1, model),
                (2, -20.0),
                (3, 4.0),
                (4, attack),
                (5, release),
                (8, 0.0),
            ],
        };
        let mut case = render_input(kind, rate, width, &point, Schedule::default(), &input)?;
        case.name = format!("{name}-attack_release");
        "constant -40 dBFS -> -10 dBFS at 20 ms -> -40 dBFS at 70 ms"
            .clone_into(&mut case.stimulus);
        "Colour 0. Crossings start 32 frames after each step, the fixed latency."
            .clone_into(&mut case.note);
        case.checks.extend([
            Check::TimeConstant {
                first_frame: rise + 32,
                crossing_db: reduction * (1.0 - e),
                rising: true,
                expected_frames: attack_frames,
                fraction_tolerance: 0.1,
            },
            Check::TimeConstant {
                first_frame: fall + 32,
                crossing_db: reduction * e,
                rising: false,
                expected_frames: (f64::from(release) * hz / 1_000.0) as u32,
                fraction_tolerance: 0.1,
            },
        ]);
        cases.push(case);
    }
    Ok(())
}

/// Opto tube at colour 100%: odd and even harmonics. Distortion spectra are
/// in its sine point at colour 50%.
fn colour_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let point = Point {
        name: "opto_tube",
        changes: vec![(1, 5.0), (3, 1.0), (8, 100.0)],
    };
    let stimulus = Stimulus::Sine {
        frequency_hz: 1000,
        amplitude: 0.25,
    };
    let window = rate.hz() / 50;
    let mut case = render_case(kind, rate, width, &point, stimulus, 4096 + window)?;
    "opto_tube-colour100_1khz".clone_into(&mut case.name);
    for frequency in [1000.0, 2000.0, 3000.0, 5000.0] {
        case.checks.push(Check::ResponseDb {
            frequency_hz: frequency,
            first_frame: 4096,
            frames: window,
            tolerance_db: 0.5,
        });
    }
    "Ratio 1:1, colour 100%; spectra after 4096 frames over a coherent 20 ms window."
        .clone_into(&mut case.note);
    cases.push(case);
    Ok(())
}

/// The live-automation case: ramps with auto release, key high-pass and
/// parallel mix, then a model change at half the ramp.
pub(super) fn automation(kind: FxKind) -> Option<AutomationPoint> {
    (kind == FxKind::CharacterCompressor).then(|| AutomationPoint {
        initial: vec![],
        first_targets: vec![
            (2, -30.0),
            (3, 8.0),
            (6, 1.0),
            (7, 6.0),
            (8, 60.0),
            (9, 70.0),
            (10, 1.0),
            (11, 300.0),
        ],
        retargets: vec![(1, 3.0), (2, -24.0)],
        stimulus: Stimulus::Levels,
    })
}
