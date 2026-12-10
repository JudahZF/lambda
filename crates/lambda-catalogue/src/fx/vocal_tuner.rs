//! The vocal tuner.

use crate::{MeterDesc, MeterId, MeterRead, ParamDesc, Unit};

use super::ROOTS;

/// The mode choices.
pub const MODES: &[&str] = &["Natural", "Gridder"];
/// The scale choices.
pub const SCALES: &[&str] = &[
    "Chromatic",
    "Major",
    "Minor",
    "Pent. major",
    "Pent. minor",
    "Dorian",
    "Mixolydian",
];

/// The parameters of [`FxKind::VocalTuner`](crate::FxKind::VocalTuner).
pub const VOCAL_TUNER_PARAMS: &[ParamDesc] = &[
    ParamDesc::choice(1, "mode", "Mode", MODES, 0),
    ParamDesc::choice(2, "root", "Root", ROOTS, 0),
    ParamDesc::choice(3, "scale", "Scale", SCALES, 0),
    ParamDesc::log(4, "speed_ms", "Speed", Unit::Ms, 1.0, 200.0, 35.0),
    ParamDesc::linear(
        5,
        "amount_percent",
        "Amount",
        Unit::Percent,
        0.0,
        100.0,
        100.0,
    ),
    ParamDesc::linear(
        6,
        "humanise_percent",
        "Humanise",
        Unit::Percent,
        0.0,
        100.0,
        20.0,
    ),
    ParamDesc::linear(
        7,
        "formant_semitones",
        "Formant",
        Unit::Semitones,
        -12.0,
        12.0,
        0.0,
    ),
    ParamDesc::linear(8, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
];

/// The meter values of [`FxKind::VocalTuner`](crate::FxKind::VocalTuner).
pub const VOCAL_TUNER_METERS: &[MeterDesc] = &[
    MeterDesc {
        id: MeterId(1),
        key: "detected_midi",
        name: "Detected note",
        unit: Unit::None,
        read: MeterRead::Last,
        group: None,
    },
    MeterDesc {
        id: MeterId(2),
        key: "target_midi",
        name: "Target note",
        unit: Unit::None,
        read: MeterRead::Last,
        group: None,
    },
    MeterDesc {
        id: MeterId(3),
        key: "correction_cents",
        name: "Correction",
        unit: Unit::Cents,
        read: MeterRead::Last,
        group: None,
    },
];
