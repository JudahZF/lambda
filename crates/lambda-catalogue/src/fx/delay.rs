//! The delay.

use crate::{ParamDesc, Unit};

/// The note division choices of the tempo sync.
pub const DIVISIONS: &[&str] = &[
    "1/2",
    "dotted 1/4",
    "1/4",
    "1/4 triplet",
    "dotted 1/8",
    "1/8",
    "1/8 triplet",
    "dotted 1/16",
    "1/16",
    "1/16 triplet",
    "1/32",
];
/// The longest delay time, in milliseconds.
pub const MAX_TIME_MS: f32 = 2_000.0;
/// A low-pass at this value is off.
pub const LOW_PASS_OFF_HZ: f32 = 20_000.0;
/// The character choices.
pub const CHARACTERS: &[&str] = &["Digital", "BBD Echo", "Tape Echo"];
/// The age of a new delay, in percent.
pub const DEFAULT_AGE_PERCENT: f32 = 25.0;

/// The parameters of [`FxKind::Delay`](crate::FxKind::Delay).
pub const DELAY_PARAMS: &[ParamDesc] = &[
    ParamDesc::log(1, "time_ms", "Time", Unit::Ms, 1.0, MAX_TIME_MS, 350.0),
    ParamDesc::linear(
        2,
        "feedback_percent",
        "Feedback",
        Unit::Percent,
        0.0,
        95.0,
        30.0,
    ),
    ParamDesc::log(
        3,
        "high_cut_hz",
        "High cut",
        Unit::Hz,
        20.0,
        LOW_PASS_OFF_HZ,
        8_000.0,
    ),
    ParamDesc::linear(4, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
    ParamDesc::toggle(5, "sync", "Sync", false),
    ParamDesc::linear(6, "tempo_bpm", "Tempo", Unit::Bpm, 30.0, 300.0, 120.0),
    ParamDesc::choice(7, "division", "Division", DIVISIONS, 2),
    ParamDesc::linear(8, "low_cut_hz", "Low cut", Unit::Hz, 0.0, 2_000.0, 120.0),
    ParamDesc::toggle(9, "ping_pong", "Ping-pong", false),
    ParamDesc::choice(10, "character", "Character", CHARACTERS, 0),
    ParamDesc::linear(
        11,
        "age_percent",
        "Age",
        Unit::Percent,
        0.0,
        100.0,
        DEFAULT_AGE_PERCENT,
    ),
    ParamDesc::toggle(12, "noise", "Noise", false),
];
