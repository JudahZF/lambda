//! The parametric EQs and the high-pass or low-pass filter.

use crate::{ParamDesc, Unit};

/// The shapes of an EQ band.
pub const SHAPES: &[&str] = &["Bell", "Low shelf", "High shelf"];
/// The shapes of an `Eq12` band: the three band shapes, then two cuts.
const CUT_SHAPES: &[&str] = &["Bell", "Low shelf", "High shelf", "High-pass", "Low-pass"];
/// The Q of a new EQ band.
pub const DEFAULT_Q: f32 = 0.707;

macro_rules! band_params {
    ($shapes:expr; $(($band:literal, $freq_hz:literal)),+ $(,)?) => {
        &[$(
            ParamDesc::choice(
                $band * 16 + 1,
                concat!("band", $band, "_shape"),
                concat!("Band ", $band, " shape"),
                $shapes,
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
        )+]
    };
}

/// The parameters of [`FxKind::EqBand`](crate::FxKind::EqBand).
pub const EQ_BAND_PARAMS: &[ParamDesc] = &[
    ParamDesc::choice(1, "shape", "Shape", SHAPES, 0),
    ParamDesc::log(2, "freq_hz", "Frequency", Unit::Hz, 20.0, 20_000.0, 1_000.0),
    ParamDesc::linear(3, "gain_db", "Gain", Unit::Db, -18.0, 18.0, 0.0),
    ParamDesc::log(4, "q", "Q", Unit::None, 0.1, 10.0, DEFAULT_Q),
    ParamDesc::toggle(5, "enabled", "Enabled", true),
];

/// The parameters of [`FxKind::Eq4`](crate::FxKind::Eq4).
pub const EQ4_PARAMS: &[ParamDesc] =
    band_params![SHAPES; (1, 120.0), (2, 480.0), (3, 2_000.0), (4, 8_500.0)];

/// The parameters of [`FxKind::Eq8`](crate::FxKind::Eq8).
pub const EQ8_PARAMS: &[ParamDesc] = band_params![
    SHAPES;
    (1, 60.0),
    (2, 120.0),
    (3, 250.0),
    (4, 500.0),
    (5, 1_000.0),
    (6, 2_000.0),
    (7, 4_000.0),
    (8, 8_000.0),
];

/// The parameters of [`FxKind::Eq12`](crate::FxKind::Eq12).
pub const EQ12_PARAMS: &[ParamDesc] = band_params![
    CUT_SHAPES;
    (1, 40.0),
    (2, 63.0),
    (3, 100.0),
    (4, 160.0),
    (5, 250.0),
    (6, 400.0),
    (7, 630.0),
    (8, 1_000.0),
    (9, 1_600.0),
    (10, 2_500.0),
    (11, 4_000.0),
    (12, 8_000.0),
];

/// The parameters of [`FxKind::HpLp`](crate::FxKind::HpLp).
pub const HP_LP_PARAMS: &[ParamDesc] = &[
    ParamDesc::choice(1, "mode", "Mode", &["High-pass", "Low-pass"], 0),
    ParamDesc::choice(2, "slope", "Slope", &["12 dB/oct", "24 dB/oct"], 0),
    ParamDesc::log(3, "freq_hz", "Frequency", Unit::Hz, 10.0, 20_000.0, 80.0),
];
