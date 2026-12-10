//! The flanger.

use crate::{ParamDesc, Unit};

use super::SHAPES;

/// The model choices.
pub const MODELS: &[&str] = &["Soft", "Vintage", "Through-zero"];
/// The largest manual delay, in milliseconds.
pub const MAX_MANUAL_MS: f32 = 10.0;

/// The parameters of [`FxKind::Flanger`](crate::FxKind::Flanger).
pub const FLANGER_PARAMS: &[ParamDesc] = &[
    ParamDesc::choice(1, "model", "Model", MODELS, 1),
    ParamDesc::log(2, "rate_hz", "Rate", Unit::Hz, 0.02, 10.0, 0.25),
    ParamDesc::linear(3, "depth_percent", "Depth", Unit::Percent, 0.0, 100.0, 70.0),
    ParamDesc::log(4, "delay_ms", "Manual", Unit::Ms, 0.1, MAX_MANUAL_MS, 1.0),
    ParamDesc::linear(
        5,
        "feedback_percent",
        "Feedback",
        Unit::Percent,
        -95.0,
        95.0,
        50.0,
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
    ParamDesc::choice(8, "shape", "LFO shape", SHAPES, 1),
];
