//! The pitch shifter.

use crate::{ParamDesc, Unit};

/// The largest feedback. With at most 1.25 of Hermite gain, the loop stays below unity.
pub const MAX_FEEDBACK: f32 = 0.75;
/// The largest voice delay parameter.
pub const MAX_DELAY_MS: f32 = 500.0;

macro_rules! voice_params {
    ($(($base:literal, $key:literal, $name:literal, $cents:literal, $delay_ms:literal, $pan:literal)),+ $(,)?) => {
        &[
            ParamDesc::linear(1, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 50.0),
            ParamDesc::linear(
                2, "feedback_percent", "Feedback", Unit::Percent, 0.0, MAX_FEEDBACK * 100.0, 0.0,
            ),
            $(
                ParamDesc::linear(
                    $base + 1,
                    concat!("voice_", $key, "_semitones"),
                    concat!("Voice ", $name, " pitch"),
                    Unit::Semitones, -12.0, 12.0, 0.0,
                ).in_group(concat!("Voice ", $name), $base / 16),
                ParamDesc::linear(
                    $base + 2,
                    concat!("voice_", $key, "_fine_cents"),
                    concat!("Voice ", $name, " fine"),
                    Unit::Cents, -50.0, 50.0, $cents,
                ).in_group(concat!("Voice ", $name), $base / 16),
                ParamDesc::linear(
                    $base + 3,
                    concat!("voice_", $key, "_delay_ms"),
                    concat!("Voice ", $name, " delay"),
                    Unit::Ms, 0.0, MAX_DELAY_MS, $delay_ms,
                ).in_group(concat!("Voice ", $name), $base / 16),
                ParamDesc::linear(
                    $base + 4,
                    concat!("voice_", $key, "_level_db"),
                    concat!("Voice ", $name, " level"),
                    Unit::Db, f32::NEG_INFINITY, 0.0, 0.0,
                ).in_group(concat!("Voice ", $name), $base / 16),
                ParamDesc::linear(
                    $base + 5,
                    concat!("voice_", $key, "_pan_percent"),
                    concat!("Voice ", $name, " pan"),
                    Unit::Percent, -100.0, 100.0, $pan,
                ).in_group(concat!("Voice ", $name), $base / 16),
            )+
        ]
    };
}

/// The parameters of [`FxKind::PitchShift`](crate::FxKind::PitchShift).
pub const PITCH_SHIFT_PARAMS: &[ParamDesc] = voice_params![
    (16, "a", "A", 9.0, 0.0, -60.0),
    (32, "b", "B", -9.0, 10.0, 60.0),
];
