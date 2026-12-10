//! The bass enhancer.

use crate::{ParamDesc, Unit};

/// The parameters of [`FxKind::BassEnhancer`](crate::FxKind::BassEnhancer).
pub const BASS_ENHANCER_PARAMS: &[ParamDesc] = &[
    ParamDesc::log(1, "freq_hz", "Frequency", Unit::Hz, 30.0, 250.0, 100.0),
    ParamDesc::linear(
        2,
        "sub_db",
        "Sub",
        Unit::Db,
        f32::NEG_INFINITY,
        12.0,
        f32::NEG_INFINITY,
    ),
    ParamDesc::linear(
        3,
        "harmonics_db",
        "Harmonics",
        Unit::Db,
        f32::NEG_INFINITY,
        12.0,
        f32::NEG_INFINITY,
    ),
    ParamDesc::linear(4, "dry_db", "Dry", Unit::Db, f32::NEG_INFINITY, 0.0, 0.0),
    ParamDesc::linear(5, "output_db", "Output", Unit::Db, -24.0, 12.0, 0.0),
];
