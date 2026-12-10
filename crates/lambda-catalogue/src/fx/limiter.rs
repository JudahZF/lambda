//! The look-ahead limiter.

use crate::{MeterDesc, MeterId, MeterRead, ParamDesc, Unit};

/// The labels of the `detect` choice.
pub const DETECT_LABELS: &[&str] = &["Sample", "True peak"];

/// The parameters of [`FxKind::Limiter`](crate::FxKind::Limiter).
pub const LIMITER_PARAMS: &[ParamDesc] = &[
    ParamDesc::linear(1, "drive_db", "Drive", Unit::Db, 0.0, 24.0, 0.0),
    ParamDesc::linear(2, "ceiling_db", "Ceiling", Unit::Db, -12.0, 0.0, -1.0),
    ParamDesc::log(3, "release_ms", "Release", Unit::Ms, 10.0, 1_000.0, 100.0),
    ParamDesc::choice(4, "detect", "Detect", DETECT_LABELS, 0),
];

/// The meter values of [`FxKind::Limiter`](crate::FxKind::Limiter).
pub const LIMITER_METERS: &[MeterDesc] = &[
    MeterDesc::DETECTOR,
    MeterDesc {
        id: MeterId(2),
        key: "detected_peak_db",
        name: "Detected peak",
        unit: Unit::Db,
        read: MeterRead::Max,
        group: None,
    },
];
