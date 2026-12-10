//! The reverb.

use crate::{ParamDesc, Unit};

/// The mode choices.
pub const MODES: &[&str] = &["Room", "Hall", "Plate 140", "Hall 224", "Ambience"];
/// The high cut at this value or above is off.
pub const HIGH_CUT_OFF_HZ: f32 = 20_000.0;

/// The parameters of [`FxKind::Reverb`](crate::FxKind::Reverb).
pub const REVERB_PARAMS: &[ParamDesc] = &[
    ParamDesc::choice(1, "mode", "Mode", MODES, 1),
    ParamDesc::linear(2, "predelay_ms", "Pre-delay", Unit::Ms, 0.0, 200.0, 20.0),
    ParamDesc::log(3, "decay_ms", "Decay", Unit::Ms, 200.0, 10_000.0, 1_800.0),
    ParamDesc::linear(5, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
    ParamDesc::linear(6, "size_percent", "Size", Unit::Percent, 50.0, 200.0, 100.0),
    ParamDesc::linear(
        7,
        "width_percent",
        "Width",
        Unit::Percent,
        0.0,
        100.0,
        100.0,
    ),
    // ID 4 belonged to the removed damping_hz draft. Do not reuse it.
    ParamDesc::linear(
        8,
        "damping_percent",
        "Damping",
        Unit::Percent,
        0.0,
        100.0,
        50.0,
    ),
    ParamDesc::linear(9, "low_cut_hz", "Low cut", Unit::Hz, 0.0, 1_000.0, 0.0),
    ParamDesc::log(
        10,
        "high_cut_hz",
        "High cut",
        Unit::Hz,
        500.0,
        HIGH_CUT_OFF_HZ,
        HIGH_CUT_OFF_HZ,
    ),
    ParamDesc::linear(
        11,
        "early_percent",
        "Early reflections",
        Unit::Percent,
        0.0,
        100.0,
        0.0,
    ),
    ParamDesc::linear(12, "bass_decay", "Bass decay", Unit::Ratio, 0.5, 2.0, 1.0),
];
