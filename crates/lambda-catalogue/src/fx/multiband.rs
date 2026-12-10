//! The dynamic EQ and the multiband compressor.

use crate::meter::BAND_CHANGES;
use crate::{MeterDesc, ParamDesc, Unit};

use super::eq::{DEFAULT_Q, SHAPES};

macro_rules! dynamic_eq_params {
    ($(($band:literal, $freq_hz:literal)),+ $(,)?) => {
        &[$(
            ParamDesc::choice(
                $band * 16 + 1,
                concat!("band", $band, "_shape"),
                concat!("Band ", $band, " shape"),
                SHAPES,
                0,
            ).in_group(concat!("Band ", $band), $band),
            ParamDesc::log(
                $band * 16 + 2,
                concat!("band", $band, "_freq_hz"),
                concat!("Band ", $band, " frequency"),
                Unit::Hz, 20.0, 20_000.0, $freq_hz,
            ).in_group(concat!("Band ", $band), $band),
            ParamDesc::linear(
                $band * 16 + 3,
                concat!("band", $band, "_gain_db"),
                concat!("Band ", $band, " gain"),
                Unit::Db, -18.0, 18.0, 0.0,
            ).in_group(concat!("Band ", $band), $band),
            ParamDesc::log(
                $band * 16 + 4,
                concat!("band", $band, "_q"),
                concat!("Band ", $band, " Q"),
                Unit::None, 0.1, 10.0, DEFAULT_Q,
            ).in_group(concat!("Band ", $band), $band),
            ParamDesc::toggle(
                $band * 16 + 5,
                concat!("band", $band, "_enabled"),
                concat!("Band ", $band, " enabled"),
                true,
            ).in_group(concat!("Band ", $band), $band),
            ParamDesc::linear(
                $band * 16 + 6,
                concat!("band", $band, "_threshold_db"),
                concat!("Band ", $band, " threshold"),
                Unit::Db, -60.0, 0.0, -30.0,
            ).in_group(concat!("Band ", $band), $band),
            ParamDesc::log(
                $band * 16 + 7,
                concat!("band", $band, "_ratio"),
                concat!("Band ", $band, " ratio"),
                Unit::Ratio, 1.0, 20.0, 3.0,
            ).in_group(concat!("Band ", $band), $band),
            ParamDesc::linear(
                $band * 16 + 8,
                concat!("band", $band, "_range_db"),
                concat!("Band ", $band, " dynamic range"),
                Unit::Db, -18.0, 18.0, 0.0,
            ).in_group(concat!("Band ", $band), $band),
            ParamDesc::log(
                $band * 16 + 9,
                concat!("band", $band, "_attack_ms"),
                concat!("Band ", $band, " attack"),
                Unit::Ms, 0.1, 100.0, 5.0,
            ).in_group(concat!("Band ", $band), $band),
            ParamDesc::log(
                $band * 16 + 10,
                concat!("band", $band, "_release_ms"),
                concat!("Band ", $band, " release"),
                Unit::Ms, 10.0, 2_000.0, 100.0,
            ).in_group(concat!("Band ", $band), $band),
        )+]
    };
}
macro_rules! multiband_params {
    ($($band:literal),+ $(,)?) => {
        &[
            ParamDesc::log(1, "xover1_freq_hz", "Crossover 1", Unit::Hz, 20.0, 20_000.0, 120.0),
            ParamDesc::log(2, "xover2_freq_hz", "Crossover 2", Unit::Hz, 20.0, 20_000.0, 1_000.0),
            ParamDesc::log(3, "xover3_freq_hz", "Crossover 3", Unit::Hz, 20.0, 20_000.0, 6_000.0),
            ParamDesc::linear(4, "knee_db", "Knee", Unit::Db, 0.0, 24.0, 3.0),
            ParamDesc::linear(5, "output_db", "Output", Unit::Db, -24.0, 24.0, 0.0),
            $(
                ParamDesc::linear(
                    $band * 16 + 1,
                    concat!("band", $band, "_threshold_db"),
                    concat!("Band ", $band, " threshold"),
                    Unit::Db, -60.0, 0.0, -20.0,
                ).in_group(concat!("Band ", $band), $band),
                ParamDesc::log(
                    $band * 16 + 2,
                    concat!("band", $band, "_ratio"),
                    concat!("Band ", $band, " ratio"),
                    Unit::Ratio, 1.0, 20.0, 2.0,
                ).in_group(concat!("Band ", $band), $band),
                ParamDesc::log(
                    $band * 16 + 3,
                    concat!("band", $band, "_attack_ms"),
                    concat!("Band ", $band, " attack"),
                    Unit::Ms, 0.1, 100.0, 10.0,
                ).in_group(concat!("Band ", $band), $band),
                ParamDesc::log(
                    $band * 16 + 4,
                    concat!("band", $band, "_release_ms"),
                    concat!("Band ", $band, " release"),
                    Unit::Ms, 10.0, 2_000.0, 150.0,
                ).in_group(concat!("Band ", $band), $band),
                ParamDesc::linear(
                    $band * 16 + 5,
                    concat!("band", $band, "_gain_db"),
                    concat!("Band ", $band, " gain"),
                    Unit::Db, -18.0, 18.0, 0.0,
                ).in_group(concat!("Band ", $band), $band),
                ParamDesc::toggle(
                    $band * 16 + 6,
                    concat!("band", $band, "_bypass"),
                    concat!("Band ", $band, " bypass"),
                    false,
                ).in_group(concat!("Band ", $band), $band),
            )+
        ]
    };
}

/// The parameters of [`FxKind::DynamicEq`](crate::FxKind::DynamicEq).
pub const DYNAMIC_EQ_PARAMS: &[ParamDesc] =
    dynamic_eq_params![(1, 120.0), (2, 480.0), (3, 2_000.0), (4, 8_500.0),];

/// The meter values of [`FxKind::DynamicEq`](crate::FxKind::DynamicEq).
pub const DYNAMIC_EQ_METERS: &[MeterDesc] = BAND_CHANGES;

/// The parameters of [`FxKind::Multiband`](crate::FxKind::Multiband).
pub const MULTIBAND_PARAMS: &[ParamDesc] = multiband_params![1, 2, 3, 4];

/// The meter values of [`FxKind::Multiband`](crate::FxKind::Multiband).
pub const MULTIBAND_METERS: &[MeterDesc] = BAND_CHANGES;
