//! Vector points for `GatedReverb`. See `spec/dsp/gated_reverb.md`.

use lambda_dsp::{FxKind, SampleRate, Width};

use super::{AutomationPoint, Point, render_case};
use crate::{
    Error,
    data::{Case, Check},
    stimulus::Stimulus,
};

/// The named parameter points. The first point gets every stimulus family.
/// The FDN tail starts after these short cases, so they check the dry path
/// and the silent onset. The gate cases below carry the tail.
pub(super) fn points(kind: FxKind) -> Vec<(&'static str, Vec<(u16, f32)>)> {
    match kind {
        FxKind::GatedReverb => vec![
            ("classic_mix50", vec![(2, 0.0), (9, 50.0)]),
            ("heavy_predelay", vec![(1, 2.0), (2, 4.0)]),
        ],
        _ => Vec::new(),
    }
}

/// The checks for a case at `changes`.
pub(super) fn checks(_kind: FxKind, _changes: &[(u16, f32)]) -> Vec<Check> {
    vec![
        Check::SampleError {
            absolute: 2e-4,
            relative: 2e-3,
        },
        Check::RelativeRmsError { limit: 0.005 },
        Check::ZeroReferenceError { absolute: 1e-7 },
    ]
}

/// One gated hit per model, through the gate close, and one hit below the
/// threshold.
pub(super) fn special_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let frames = 8 * rate.hz() / 100;
    for (name, model) in [("classic", 0.0), ("panned", 1.0), ("heavy", 2.0)] {
        let point = Point {
            name,
            changes: vec![(1, model), (2, 0.0), (3, 50.0), (4, 10.0)],
        };
        let mut case = render_case(
            kind,
            rate,
            width,
            &point,
            Stimulus::Impulse {
                amplitude: 0.5,
                side: 0,
            },
            frames,
        )?;
        case.name = format!("{name}-gate50_release10");
        case.checks.push(Check::FinitePeak {
            exclusive_limit: 8.0,
        });
        "Hit at frame 0. The gate holds 50 ms and fades over 10 ms; the output is exactly zero from frame 0.06*Fs - 1.".clone_into(&mut case.note);
        cases.push(case);
    }
    let point = Point {
        name: "below_threshold",
        changes: vec![(2, 0.0), (5, -30.0)],
    };
    let mut case = render_case(
        kind,
        rate,
        width,
        &point,
        Stimulus::Impulse {
            amplitude: lambda_dsp::db_to_gain(-31.0),
            side: 0,
        },
        frames,
    )?;
    "below_threshold-minus31db".clone_into(&mut case.name);
    "A -31 dBFS hit under a -30 dB threshold never opens the gate.".clone_into(&mut case.note);
    cases.push(case);
    Ok(())
}

/// The live-automation case: model, density, cuts and gate time move while
/// a noise burst rings.
pub(super) fn automation(kind: FxKind) -> Option<AutomationPoint> {
    (kind == FxKind::GatedReverb).then(|| AutomationPoint {
        initial: vec![(2, 0.0), (3, 60.0)],
        first_targets: vec![(2, 20.0), (6, 20.0), (7, 3_000.0), (8, 0.0)],
        retargets: vec![(1, 1.0), (3, 30.0)],
        stimulus: Stimulus::Noise,
    })
}
