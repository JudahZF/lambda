//! The phaser.

use crate::{ParamDesc, Unit};

use super::SHAPES;

/// The stage count choices.
pub const STAGES: &[&str] = &["4", "8", "12"];

/// The parameters of [`FxKind::Phaser`](crate::FxKind::Phaser).
pub const PHASER_PARAMS: &[ParamDesc] = &[
    ParamDesc::choice(1, "stages", "Stages", STAGES, 0),
    ParamDesc::log(2, "rate_hz", "Rate", Unit::Hz, 0.02, 10.0, 0.5),
    ParamDesc::linear(3, "depth_percent", "Depth", Unit::Percent, 0.0, 100.0, 70.0),
    ParamDesc::log(4, "centre_hz", "Centre", Unit::Hz, 100.0, 5_000.0, 800.0),
    ParamDesc::linear(
        5,
        "feedback_percent",
        "Feedback",
        Unit::Percent,
        -95.0,
        95.0,
        30.0,
    ),
    ParamDesc::linear(
        6,
        "stereo_phase_deg",
        "Stereo phase",
        Unit::Degrees,
        0.0,
        180.0,
        90.0,
    ),
    ParamDesc::linear(7, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 50.0),
    ParamDesc::choice(8, "shape", "LFO shape", SHAPES, 0),
];
