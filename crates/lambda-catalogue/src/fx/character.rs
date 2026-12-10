//! The character compressor.

use crate::{MeterDesc, ParamDesc, Unit};

/// The circuit model choices.
pub const MODEL_LABELS: &[&str] = &[
    "VCA 160",
    "VU 60",
    "Console Bus",
    "FET 76",
    "Opto 2A",
    "Blue Opto",
    "Vari-Mu 67",
    "Stress VCA",
];

/// The parameters of [`FxKind::CharacterCompressor`](crate::FxKind::CharacterCompressor).
pub const CHARACTER_COMPRESSOR_PARAMS: &[ParamDesc] = &[
    ParamDesc::choice(1, "model", "Model", MODEL_LABELS, 0),
    ParamDesc::linear(2, "threshold_db", "Threshold", Unit::Db, -60.0, 0.0, -18.0),
    ParamDesc::log(3, "ratio", "Ratio", Unit::Ratio, 1.0, 20.0, 4.0),
    ParamDesc::log(4, "attack_ms", "Attack", Unit::Ms, 0.02, 100.0, 10.0),
    ParamDesc::log(5, "release_ms", "Release", Unit::Ms, 10.0, 4_000.0, 150.0),
    ParamDesc::toggle(6, "auto_release", "Auto release", false),
    ParamDesc::linear(7, "makeup_db", "Make-up gain", Unit::Db, 0.0, 24.0, 0.0),
    ParamDesc::linear(
        8,
        "colour_percent",
        "Colour",
        Unit::Percent,
        0.0,
        100.0,
        25.0,
    ),
    ParamDesc::linear(9, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
    ParamDesc::toggle(10, "key_hp_enabled", "Key high-pass", false).in_group("Key filter", 1),
    ParamDesc::log(
        11,
        "key_hp_freq_hz",
        "Key high-pass frequency",
        Unit::Hz,
        20.0,
        2_000.0,
        80.0,
    )
    .in_group("Key filter", 1),
];

/// The meter values of [`FxKind::CharacterCompressor`](crate::FxKind::CharacterCompressor).
pub const CHARACTER_COMPRESSOR_METERS: &[MeterDesc] = &[MeterDesc::DETECTOR];
