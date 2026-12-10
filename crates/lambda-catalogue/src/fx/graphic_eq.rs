//! The 31-band graphic EQ.

use crate::{ParamDesc, Unit};

/// The parameter ID of the output trim. Band `n` (1..=31) has ID `n`.
pub const OUTPUT_ID: u16 = 32;
/// The parameter ID of the curve choice.
pub const CURVE_ID: u16 = 33;
/// The band curve choices.
pub const CURVES: &[&str] = &["Constant Q", "Proportional Q", "Digi-Q", "Hybrid"];

macro_rules! graphic_params {
    ($(($id:literal, $key:literal, $name:literal)),+ $(,)?) => {
        &[
            $(ParamDesc::linear(
                $id,
                concat!("gain_", $key, "_db"),
                $name,
                Unit::Db,
                -12.0,
                12.0,
                0.0,
            ).in_group(concat!("Band ", $id), $id),)+
            ParamDesc::linear(OUTPUT_ID, "output_db", "Output", Unit::Db, -12.0, 12.0, 0.0),
            ParamDesc::choice(CURVE_ID, "curve", "Curve", CURVES, 0),
        ]
    };
}

/// The parameters of [`FxKind::GraphicEq`](crate::FxKind::GraphicEq).
pub const GRAPHIC_EQ_PARAMS: &[ParamDesc] = graphic_params![
    (1, "20hz", "20 Hz"),
    (2, "25hz", "25 Hz"),
    (3, "31_5hz", "31.5 Hz"),
    (4, "40hz", "40 Hz"),
    (5, "50hz", "50 Hz"),
    (6, "63hz", "63 Hz"),
    (7, "80hz", "80 Hz"),
    (8, "100hz", "100 Hz"),
    (9, "125hz", "125 Hz"),
    (10, "160hz", "160 Hz"),
    (11, "200hz", "200 Hz"),
    (12, "250hz", "250 Hz"),
    (13, "315hz", "315 Hz"),
    (14, "400hz", "400 Hz"),
    (15, "500hz", "500 Hz"),
    (16, "630hz", "630 Hz"),
    (17, "800hz", "800 Hz"),
    (18, "1khz", "1 kHz"),
    (19, "1_25khz", "1.25 kHz"),
    (20, "1_6khz", "1.6 kHz"),
    (21, "2khz", "2 kHz"),
    (22, "2_5khz", "2.5 kHz"),
    (23, "3_15khz", "3.15 kHz"),
    (24, "4khz", "4 kHz"),
    (25, "5khz", "5 kHz"),
    (26, "6_3khz", "6.3 kHz"),
    (27, "8khz", "8 kHz"),
    (28, "10khz", "10 kHz"),
    (29, "12_5khz", "12.5 kHz"),
    (30, "16khz", "16 kHz"),
    (31, "20khz", "20 kHz"),
];
