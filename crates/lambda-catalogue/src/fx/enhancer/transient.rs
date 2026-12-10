//! The transient shaper.

use crate::{ParamDesc, Unit};

/// The parameters of [`FxKind::TransientShaper`](crate::FxKind::TransientShaper).
pub const TRANSIENT_SHAPER_PARAMS: &[ParamDesc] = &[
    ParamDesc::linear(1, "attack_db", "Attack", Unit::Db, -24.0, 24.0, 0.0),
    ParamDesc::linear(2, "sustain_db", "Sustain", Unit::Db, -24.0, 24.0, 0.0),
    ParamDesc::log(
        3,
        "attack_time_ms",
        "Attack time",
        Unit::Ms,
        1.0,
        100.0,
        15.0,
    ),
    ParamDesc::linear(4, "output_db", "Output", Unit::Db, -24.0, 12.0, 0.0),
    ParamDesc::linear(5, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
];
