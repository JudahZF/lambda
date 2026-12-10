//! The rotary speaker.

use crate::{ParamDesc, Unit};

/// The speed choices.
pub const SPEEDS: &[&str] = &["Slow", "Fast", "Stop"];

/// The parameters of [`FxKind::Rotary`](crate::FxKind::Rotary).
pub const ROTARY_PARAMS: &[ParamDesc] = &[
    ParamDesc::linear(1, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
    ParamDesc::choice(2, "speed", "Speed", SPEEDS, 0),
    ParamDesc::log(
        3,
        "horn_accel_ms",
        "Horn acceleration",
        Unit::Ms,
        10.0,
        10_000.0,
        160.0,
    )
    .in_group("Horn", 1),
    ParamDesc::log(
        4,
        "horn_brake_ms",
        "Horn braking",
        Unit::Ms,
        10.0,
        10_000.0,
        320.0,
    )
    .in_group("Horn", 1),
    ParamDesc::log(
        5,
        "drum_accel_ms",
        "Drum acceleration",
        Unit::Ms,
        10.0,
        10_000.0,
        4_000.0,
    )
    .in_group("Drum", 2),
    ParamDesc::log(
        6,
        "drum_brake_ms",
        "Drum braking",
        Unit::Ms,
        10.0,
        10_000.0,
        1_400.0,
    )
    .in_group("Drum", 2),
    ParamDesc::linear(
        7,
        "balance_percent",
        "Drum/horn balance",
        Unit::Percent,
        -100.0,
        100.0,
        0.0,
    ),
    ParamDesc::linear(
        8,
        "spread_percent",
        "Mic spread",
        Unit::Percent,
        0.0,
        100.0,
        50.0,
    ),
];
