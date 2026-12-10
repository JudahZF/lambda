//! The chorus.

use crate::{ParamDesc, Unit};

use super::HIGH_CUT_OFF_HZ;

/// The model choices.
pub const MODELS: &[&str] = &["Chorus", "Ensemble", "Dim Chorus", "ADT Doubler"];
/// The longest delay, in milliseconds.
pub const MAX_DELAY_MS: f32 = 50.0;

/// The parameters of [`FxKind::Chorus`](crate::FxKind::Chorus).
pub const CHORUS_PARAMS: &[ParamDesc] = &[
    ParamDesc::choice(1, "model", "Model", MODELS, 0),
    ParamDesc::log(2, "rate_hz", "Rate", Unit::Hz, 0.05, 10.0, 0.8),
    ParamDesc::linear(3, "depth_percent", "Depth", Unit::Percent, 0.0, 100.0, 50.0),
    ParamDesc::log(4, "delay_ms", "Delay", Unit::Ms, 1.0, MAX_DELAY_MS, 8.0),
    ParamDesc::linear(
        5,
        "width_percent",
        "Width",
        Unit::Percent,
        0.0,
        100.0,
        100.0,
    ),
    ParamDesc::log(
        6,
        "high_cut_hz",
        "High cut",
        Unit::Hz,
        1_000.0,
        HIGH_CUT_OFF_HZ,
        12_000.0,
    ),
    ParamDesc::linear(7, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 50.0),
];
