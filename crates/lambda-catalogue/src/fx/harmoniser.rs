//! The vocal harmoniser.

use crate::{MeterDesc, MeterId, MeterRead, ParamDesc, Unit};

use super::ROOTS;

/// The largest voice delay.
pub const MAX_DELAY_MS: f32 = 100.0;

/// The mode choices.
pub const MODES: &[&str] = &["AutoKey", "Fixed"];
/// The scale choices.
pub const SCALES: &[&str] = &[
    "Major",
    "Minor",
    "Pent. major",
    "Pent. minor",
    "Dorian",
    "Mixolydian",
];
macro_rules! voice_params {
    ($(($n:literal, $interval:literal, $level:expr, $pan:literal, $delay:literal, $detune:literal)),+ $(,)?) => {
        &[
            ParamDesc::choice(1, "mode", "Mode", MODES, 0),
            ParamDesc::choice(2, "root", "Root", ROOTS, 0),
            ParamDesc::choice(3, "scale", "Scale", SCALES, 0),
            ParamDesc::linear(4, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 50.0),
            $(
                ParamDesc::linear(
                    $n * 16 + 1,
                    concat!("voice", $n, "_interval"),
                    concat!("Voice ", $n, " interval"),
                    Unit::Semitones, -12.0, 12.0, $interval,
                ).in_group(concat!("Voice ", $n), $n).with_step(1.0),
                ParamDesc::linear(
                    $n * 16 + 2,
                    concat!("voice", $n, "_level_db"),
                    concat!("Voice ", $n, " level"),
                    Unit::Db, f32::NEG_INFINITY, 0.0, $level,
                ).in_group(concat!("Voice ", $n), $n),
                ParamDesc::linear(
                    $n * 16 + 3,
                    concat!("voice", $n, "_pan_percent"),
                    concat!("Voice ", $n, " pan"),
                    Unit::Percent, -100.0, 100.0, $pan,
                ).in_group(concat!("Voice ", $n), $n),
                ParamDesc::linear(
                    $n * 16 + 4,
                    concat!("voice", $n, "_delay_ms"),
                    concat!("Voice ", $n, " delay"),
                    Unit::Ms, 0.0, MAX_DELAY_MS, $delay,
                ).in_group(concat!("Voice ", $n), $n),
                ParamDesc::linear(
                    $n * 16 + 5,
                    concat!("voice", $n, "_detune_cents"),
                    concat!("Voice ", $n, " detune"),
                    Unit::Cents, -25.0, 25.0, $detune,
                ).in_group(concat!("Voice ", $n), $n),
            )+
        ]
    };
}

/// The parameters of [`FxKind::Harmoniser`](crate::FxKind::Harmoniser).
pub const HARMONISER_PARAMS: &[ParamDesc] = voice_params![
    (1, 2.0, -3.0, -50.0, 8.0, 4.0),
    (2, -3.0, -3.0, 50.0, 14.0, -4.0),
    (3, 4.0, f32::NEG_INFINITY, -85.0, 20.0, 7.0),
    (4, 7.0, f32::NEG_INFINITY, 85.0, 26.0, -7.0),
];

/// The meter values of [`FxKind::Harmoniser`](crate::FxKind::Harmoniser).
pub const HARMONISER_METERS: &[MeterDesc] = &[MeterDesc {
    id: MeterId(1),
    key: "detected_midi",
    name: "Detected note",
    unit: Unit::None,
    read: MeterRead::Last,
    group: None,
}];
