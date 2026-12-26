//! The base strip: its stereo modes and its parameters. The signal contract
//! is `spec/dsp/base.md`.

use crate::{ParamDesc, Unit};

/// The largest alignment delay of a channel on the PC engine, in
/// milliseconds. An engine states its own maximum in its capabilities; one
/// that states none runs 10 ms.
pub const MAX_ALIGNMENT_MS: f32 = 340.0;

/// How a stereo channel reads its two input sides. The code is the wire
/// value of the model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StereoMode {
    /// Left to left, right to right.
    #[default]
    LeftRight,
    /// The sides swapped.
    RightLeft,
    /// Both sides get the mean of the two.
    Mono,
    /// Both sides get the left side.
    LeftLeft,
    /// Both sides get the right side.
    RightRight,
    /// The left input is mid, the right input is side; the output is
    /// left and right.
    MidSide,
}

impl StereoMode {
    /// Every mode, by code.
    pub const ALL: [Self; 6] = [
        Self::LeftRight,
        Self::RightLeft,
        Self::Mono,
        Self::LeftLeft,
        Self::RightRight,
        Self::MidSide,
    ];

    /// The code: 0 to 5.
    pub const fn code(self) -> u8 {
        match self {
            Self::LeftRight => 0,
            Self::RightLeft => 1,
            Self::Mono => 2,
            Self::LeftLeft => 3,
            Self::RightRight => 4,
            Self::MidSide => 5,
        }
    }

    /// The mode with `code`, or `None` above 5.
    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.get(usize::from(code)).copied()
    }

    /// The mode whose code is the number `value` (a parameter value), or
    /// `None` if no code is exactly equal.
    pub fn from_number(value: f32) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|mode| f32::from(mode.code()).to_bits() == value.to_bits())
    }
}

/// The parameters of the base strip. The base is not an FX kind.
pub const PARAMS: &[ParamDesc] = &[
    ParamDesc::linear(1, "trim_db", "Trim", Unit::Db, -24.0, 24.0, 0.0),
    ParamDesc::toggle(2, "polarity_invert", "Polarity invert (mono/left)", false),
    ParamDesc::linear(
        3,
        "delay_ms",
        "Alignment delay",
        Unit::Ms,
        0.0,
        MAX_ALIGNMENT_MS,
        0.0,
    ),
    ParamDesc::toggle(4, "mute", "Mute", false),
    ParamDesc::linear(
        5,
        "fader_db",
        "Fader",
        Unit::Db,
        f32::NEG_INFINITY,
        10.0,
        0.0,
    ),
    ParamDesc::linear(
        6,
        "pan_percent",
        "Pan or balance",
        Unit::Percent,
        -100.0,
        100.0,
        0.0,
    ),
    ParamDesc::toggle(7, "polarity_invert_right", "Polarity invert (right)", false),
];
