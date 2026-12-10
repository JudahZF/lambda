//! The console-style EQ.

use crate::{ParamDesc, Unit};

/// The parameters of [`FxKind::ConsoleEq`](crate::FxKind::ConsoleEq).
pub const CONSOLE_EQ_PARAMS: &[ParamDesc] = &[
    ParamDesc::choice(
        1,
        "high_pass",
        "High-pass",
        &["Off", "50 Hz", "80 Hz", "160 Hz", "300 Hz"],
        0,
    )
    .in_group("High-pass", 1),
    ParamDesc::choice(
        2,
        "low_freq",
        "Low frequency",
        &["Off", "35 Hz", "60 Hz", "110 Hz", "220 Hz"],
        3,
    )
    .in_group("Low", 2),
    ParamDesc::linear(3, "low_gain_db", "Low gain", Unit::Db, -16.0, 16.0, 0.0).in_group("Low", 2),
    ParamDesc::choice(
        4,
        "mid_freq",
        "Mid frequency",
        &[
            "360 Hz", "700 Hz", "1.6 kHz", "3.2 kHz", "4.8 kHz", "7.2 kHz",
        ],
        2,
    )
    .in_group("Mid", 3),
    ParamDesc::linear(5, "mid_gain_db", "Mid gain", Unit::Db, -18.0, 18.0, 0.0).in_group("Mid", 3),
    ParamDesc::toggle(6, "mid_high_q", "Mid high Q", false).in_group("Mid", 3),
    ParamDesc::linear(7, "high_gain_db", "High gain", Unit::Db, -16.0, 16.0, 0.0)
        .in_group("High", 4),
    ParamDesc::linear(8, "drive_db", "Drive", Unit::Db, 0.0, 24.0, 0.0),
    ParamDesc::linear(9, "output_db", "Output", Unit::Db, -12.0, 12.0, 0.0),
];
