//! Vector points for `Limiter`. See `spec/dsp/limiter.md`.

use lambda_dsp::{FxKind, FxLatency, SampleRate, Width, db_to_gain};

use super::{AutomationPoint, Point, Schedule, render_input};
use crate::{
    Error,
    data::{Case, Check},
    stimulus::Stimulus,
};

const KIND: FxKind = FxKind::Limiter;
/// The strongest point: full drive, the lowest ceiling, the fastest release.
const HARD: [(u16, f32); 3] = [(1, 24.0), (2, -12.0), (3, 10.0)];

/// The named parameter points. The first point gets every stimulus family.
pub(super) fn points() -> Vec<(&'static str, Vec<(u16, f32)>)> {
    vec![
        ("defaults", vec![]),
        ("drive24_ceiling_minus12_release10", HARD.to_vec()),
        ("drive6_ceiling_minus6", vec![(1, 6.0), (2, -6.0)]),
        ("true_peak", vec![(4, 1.0)]),
    ]
}

/// The linear ceiling of a point.
fn ceiling(changes: &[(u16, f32)]) -> f32 {
    db_to_gain(
        changes
            .iter()
            .find_map(|&(id, value)| (id == 2).then_some(value))
            .unwrap_or(-1.0),
    )
}

/// The checks for a case at `changes`. Every case checks the ceiling.
pub(super) fn checks(changes: &[(u16, f32)]) -> Vec<Check> {
    vec![
        Check::SampleError {
            absolute: 1e-5,
            relative: 2e-3,
        },
        Check::FinitePeak {
            exclusive_limit: ceiling(changes) * (1.0 + 2.0_f32.powi(-20)),
        },
        Check::MeterDb { tolerance_db: 0.05 },
    ]
}

/// A case of `input` on the left; the right input is the left inverted and
/// halved.
fn case(
    rate: SampleRate,
    width: Width,
    name: &'static str,
    changes: &[(u16, f32)],
    left: Vec<f32>,
) -> Result<Case, Error> {
    let right: Vec<f32> = left.iter().map(|x| -0.5 * x).collect();
    let input = [left, right][..width.channels()].to_vec();
    let point = Point {
        name,
        changes: changes.to_vec(),
    };
    render_input(KIND, rate, width, &point, Schedule::default(), &input)
}

fn ms(rate: SampleRate, milliseconds: u32) -> usize {
    (rate.hz() * milliseconds / 1_000) as usize
}

/// The latency, pass-through, ceiling, static level and release cases.
pub(super) fn special_cases(
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let look_ahead = KIND.latency(rate);
    let span = look_ahead as usize;

    let mut impulse = vec![0.0; 4 * span];
    impulse[0] = 0.5;
    let mut latency = case(rate, width, "latency", &[], impulse)?;
    "impulse of 0.5 at frame 0 on the left; right is -0.25".clone_into(&mut latency.stimulus);
    latency.checks.extend([
        Check::PeakFrame {
            channel: 0,
            frame: look_ahead,
        },
        Check::ExactSamples,
    ]);
    cases.push(latency);

    let sine = Stimulus::Sine {
        frequency_hz: 1000,
        amplitude: 0.5,
    }
    .render(rate, Width::Mono, 4096)
    .remove(0);
    let mut pass = case(rate, width, "pass_through", &[], sine)?;
    "1 kHz sine of peak 0.5 on the left; right is -0.5 times left".clone_into(&mut pass.stimulus);
    pass.checks.push(Check::ExactSamples);
    "Below the ceiling at drive 0 dB the output is the input delayed by L frames, bit for bit."
        .clone_into(&mut pass.note);
    cases.push(pass);

    for (point, changes) in [("defaults", &[][..]), ("hard", &HARD[..])] {
        let mut step = vec![0.0; ms(rate, 10)];
        step.extend(std::iter::repeat_n(1.0, ms(rate, 40)));
        step.extend(std::iter::repeat_n(-1.0, ms(rate, 40)));
        let mut full = case(rate, width, "ceiling_step", changes, step)?;
        full.name = format!("ceiling_step-{point}");
        "0 for 10 ms, +1.0 for 40 ms, -1.0 for 40 ms".clone_into(&mut full.stimulus);
        cases.push(full);

        let mut train = vec![0.0; ms(rate, 40)];
        for spacing in [1, span, span + 1] {
            let first = train.len();
            train.extend(std::iter::repeat_n(0.0, ms(rate, 20)));
            for (count, n) in (first..first + ms(rate, 15)).step_by(spacing).enumerate() {
                train[n] = if count % 2 == 0 { 4.0 } else { -4.0 };
            }
        }
        let mut impulses = case(rate, width, "ceiling_impulses", changes, train)?;
        impulses.name = format!("ceiling_impulses-{point}");
        "impulses of +4.0 and -4.0 in turn, every 1, L and L+1 frames for 15 ms each, 5 ms apart, after 40 ms of zeros".clone_into(&mut impulses.stimulus);
        cases.push(impulses);

        let on = ms(rate, 20);
        let mut burst = Stimulus::Sine {
            frequency_hz: 1000,
            amplitude: 4.0 * ceiling(changes),
        }
        .render(
            rate,
            Width::Mono,
            u32::try_from(4 * on).map_err(|_| Error::TooManyFrames)?,
        )
        .remove(0);
        for (n, sample) in burst.iter_mut().enumerate() {
            if (n / on) % 2 == 1 {
                *sample = 0.0;
            }
        }
        let mut sine_burst = case(rate, width, "ceiling_burst", changes, burst)?;
        sine_burst.name = format!("ceiling_burst-{point}");
        "1 kHz sine 12 dB over the ceiling, on and off for 20 ms in turn, twice"
            .clone_into(&mut sine_burst.stimulus);
        cases.push(sine_burst);
    }

    // A constant 6 dBFS input at the defaults settles to the ceiling.
    let window = span + 1;
    let level = vec![2.0; 4 * window + span];
    let mut settled = case(rate, width, "static_level", &[], level)?;
    "constant 2.0 (+6.02 dBFS) on the left; right is -1.0".clone_into(&mut settled.stimulus);
    settled.checks.push(Check::ReductionDb {
        first_frame: u32::try_from(2 * window + span).map_err(|_| Error::TooManyFrames)?,
        frames: u32::try_from(2 * window).map_err(|_| Error::TooManyFrames)?,
        target_db: 20.0 * 2.0_f32.log10() + 1.0,
        tolerance_db: 0.001,
    });
    cases.push(settled);

    // A settled 12.04 dB reduction, then a constant 30 dB below the ceiling.
    let top = ceiling(&[]);
    let step = ms(rate, 50);
    let mut release_input = vec![4.0 * top; step];
    release_input.extend(std::iter::repeat_n(top * db_to_gain(-30.0), ms(rate, 250)));
    let mut release = case(rate, width, "release_100ms", &[], release_input)?;
    "constant 4 times the ceiling for 50 ms, then 30 dB below the ceiling"
        .clone_into(&mut release.stimulus);
    release.checks.push(Check::TimeConstant {
        first_frame: u32::try_from(step + span).map_err(|_| Error::TooManyFrames)?,
        crossing_db: 20.0 * 4.0_f32.log10() / std::f32::consts::E,
        rising: false,
        expected_frames: rate.hz() / 10 + look_ahead / 2,
        fraction_tolerance: 0.1,
    });
    "The transition is the frame where the quiet signal reaches the output (50 ms + L)."
        .clone_into(&mut release.note);
    cases.push(release);
    Ok(())
}

/// The live-automation case: drive and ceiling move, then the release and
/// the ceiling again, half way through the drive ramp.
pub(super) fn automation() -> AutomationPoint {
    AutomationPoint {
        initial: vec![],
        first_targets: vec![(1, 12.0), (2, -6.0)],
        retargets: vec![(3, 10.0), (2, -3.0)],
        stimulus: Stimulus::Sine {
            frequency_hz: 1000,
            amplitude: 0.5,
        },
    }
}
