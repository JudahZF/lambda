//! The wideband de-esser.

use crate::{MeterDesc, ParamDesc, Unit};

/// The parameters of [`FxKind::DeEsser`](crate::FxKind::DeEsser).
pub const DE_ESSER_PARAMS: &[ParamDesc] = &[
    ParamDesc::log(
        1,
        "freq_hz",
        "Frequency",
        Unit::Hz,
        2_000.0,
        16_000.0,
        6_500.0,
    ),
    ParamDesc::linear(2, "threshold_db", "Threshold", Unit::Db, -60.0, 0.0, -22.0),
    ParamDesc::linear(3, "amount_db", "Amount", Unit::Db, 0.0, 24.0, 6.0),
    ParamDesc::log(4, "q", "Q", Unit::None, 0.25, 12.0, 2.0),
    ParamDesc::log(5, "attack_ms", "Attack", Unit::Ms, 0.1, 50.0, 1.0),
    ParamDesc::log(6, "release_ms", "Release", Unit::Ms, 5.0, 1_000.0, 80.0),
];

/// The meter values of [`FxKind::DeEsser`](crate::FxKind::DeEsser).
pub const DE_ESSER_METERS: &[MeterDesc] = &[MeterDesc::DETECTOR];
