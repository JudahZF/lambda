//! Vector points for `DualExpander`. See the specs named in `render`.

use lambda_dsp::{FxKind, SampleRate, Width, db_to_gain};

use super::{AutomationPoint, Point, Schedule, render_case, render_input};
use crate::{
    Error,
    data::{Case, Check},
    stimulus::Stimulus,
};

/// Upper -30 dBFS at 2:1, lower -50 dBFS at 4:1, range 60 dB, no hold.
const TWO_SLOPES: [(u16, f32); 8] = [
    (1, -30.0),
    (2, 2.0),
    (3, -50.0),
    (4, 4.0),
    (5, 60.0),
    (6, 2.0),
    (7, 0.0),
    (8, 100.0),
];

/// The named parameter points. The first point gets every stimulus family.
pub(super) fn points(kind: FxKind) -> Vec<(&'static str, Vec<(u16, f32)>)> {
    match kind {
        FxKind::DualExpander => vec![
            ("defaults", vec![]),
            ("two_slopes", TWO_SLOPES.to_vec()),
            (
                "key_band_limited",
                vec![(9, 1.0), (10, 200.0), (11, 1.0), (12, 5000.0)],
            ),
        ],
        _ => Vec::new(),
    }
}

/// The checks for a case at `changes`.
pub(super) fn checks(kind: FxKind, _changes: &[(u16, f32)]) -> Vec<Check> {
    match kind {
        FxKind::DualExpander => vec![
            Check::SampleError {
                absolute: 1e-5,
                relative: 2e-3,
            },
            Check::MeterDb { tolerance_db: 0.05 },
        ],
        _ => Vec::new(),
    }
}

/// Settled points on both slopes and the range, and the attack and release
/// time constants.
pub(super) fn special_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    if kind != FxKind::DualExpander {
        return Ok(());
    }
    let point = Point {
        name: "two_slopes",
        changes: TWO_SLOPES.to_vec(),
    };
    // 0 above the upper threshold, 2:1 between, 4:1 below, then the range.
    for (level, target) in [(-20.0, 0.0), (-40.0, 10.0), (-55.0, 35.0), (-70.0, 60.0)] {
        // From reset the lift only rises, so attack sets the warm-up.
        let frames = rate.hz() / 4 + 64;
        let mut case = render_case(
            kind,
            rate,
            width,
            &point,
            Stimulus::Constant(db_to_gain(level)),
            frames,
        )?;
        case.name = format!("two_slopes-static-{level}dbfs");
        case.checks.push(Check::ReductionDb {
            first_frame: frames - 64,
            frames: 64,
            target_db: target,
            tolerance_db: 0.2,
        });
        "Signed constant samples; includes reset startup. The lift rises from reset, so 250 ms is above 12*attack."
            .clone_into(&mut case.note);
        cases.push(case);
    }
    let frames = 3 * rate.hz() / 4;
    let high = db_to_gain(-10.0);
    let low = db_to_gain(-80.0);
    let mut input = vec![vec![0.0; frames as usize]; width.channels()];
    for (side, channel) in input.iter_mut().enumerate() {
        for (n, sample) in (0_u32..).zip(channel.iter_mut()) {
            let value = if (rate.hz() / 4..rate.hz() / 2).contains(&n) {
                high
            } else {
                low
            };
            *sample = if side == 0 { value } else { -0.5 * value };
        }
    }
    let mut case = render_input(kind, rate, width, &point, Schedule::default(), &input)?;
    "two_slopes-attack_release".clone_into(&mut case.name);
    "signed constant -80 dBFS -> -10 dBFS at 250 ms -> -80 dBFS at 500 ms"
        .clone_into(&mut case.stimulus);
    let e = std::f32::consts::E.recip();
    case.checks.extend([
        Check::TimeConstant {
            first_frame: rate.hz() / 4,
            crossing_db: 60.0 * e,
            rising: false,
            expected_frames: rate.hz() / 500,
            fraction_tolerance: 0.1,
        },
        Check::TimeConstant {
            first_frame: rate.hz() / 2,
            crossing_db: 60.0 * (1.0 - e),
            rising: true,
            expected_frames: rate.hz() / 10,
            fraction_tolerance: 0.1,
        },
    ]);
    cases.push(case);
    Ok(())
}

/// The live-automation case, if the kind has one.
pub(super) fn automation(kind: FxKind) -> Option<AutomationPoint> {
    (kind == FxKind::DualExpander).then(|| AutomationPoint {
        initial: vec![],
        first_targets: vec![(1, -30.0), (3, -50.0), (5, 40.0)],
        retargets: vec![(2, 3.0), (5, 20.0)],
        stimulus: Stimulus::Levels,
    })
}
