//! The gated reverb.

use crate::{ParamDesc, Unit};

/// The model choices.
pub const MODELS: &[&str] = &["Classic", "Panned", "Heavy"];
/// The longest pre-delay, in milliseconds.
pub const MAX_PREDELAY_MS: f32 = 100.0;
/// A low-pass at this value is off.
pub const LOW_PASS_OFF_HZ: f32 = 20_000.0;

/// The parameters of [`FxKind::GatedReverb`](crate::FxKind::GatedReverb).
pub const GATED_REVERB_PARAMS: &[ParamDesc] = &[
    ParamDesc::choice(1, "model", "Model", MODELS, 0),
    ParamDesc::linear(
        2,
        "predelay_ms",
        "Pre-delay",
        Unit::Ms,
        0.0,
        MAX_PREDELAY_MS,
        5.0,
    ),
    ParamDesc::log(3, "gate_ms", "Gate time", Unit::Ms, 20.0, 1_000.0, 250.0),
    ParamDesc::log(4, "release_ms", "Release", Unit::Ms, 1.0, 500.0, 30.0),
    ParamDesc::linear(5, "threshold_db", "Threshold", Unit::Db, -60.0, 0.0, -30.0),
    ParamDesc::linear(
        6,
        "density_percent",
        "Density",
        Unit::Percent,
        0.0,
        100.0,
        75.0,
    ),
    ParamDesc::log(
        7,
        "high_cut_hz",
        "High cut",
        Unit::Hz,
        500.0,
        LOW_PASS_OFF_HZ,
        10_000.0,
    ),
    ParamDesc::linear(8, "low_cut_hz", "Low cut", Unit::Hz, 0.0, 1_000.0, 100.0),
    ParamDesc::linear(9, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
];
