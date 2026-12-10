//! The signal generator: its kinds, its ranges and its parameters. The
//! contract is `spec/dsp/generator.md`.

use crate::{ParamDesc, Unit};

/// The lowest sine frequency, in hertz.
pub const MIN_FREQ_HZ: f32 = 20.0;
/// The highest sine frequency, in hertz.
pub const MAX_FREQ_HZ: f32 = 20_000.0;
/// The sine frequency of a new generator, in hertz.
pub const DEFAULT_FREQ_HZ: f32 = 1_000.0;
/// The lowest level, in dBFS: the sine peak, or the noise RMS.
pub const MIN_LEVEL_DB: f32 = -60.0;
/// The highest level, in dBFS. At this level no kind passes full scale
/// (`spec/dsp/generator.md`, "Level and peak bound").
pub const MAX_LEVEL_DB: f32 = -18.0;
/// The level of a new generator, in dBFS.
pub const DEFAULT_LEVEL_DB: f32 = -20.0;

/// What the generator plays. The code is the value of parameter 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GeneratorKind {
    /// A sine at the set frequency. The level is its peak.
    #[default]
    Sine,
    /// White noise: flat power per hertz. The level is its RMS.
    White,
    /// Pink noise: −3 dB per octave. The level is its RMS.
    Pink,
}

impl GeneratorKind {
    /// Every kind, in code order.
    pub const ALL: [Self; 3] = [Self::Sine, Self::White, Self::Pink];

    /// The code: 0 sine, 1 white, 2 pink.
    pub const fn code(self) -> u8 {
        match self {
            Self::Sine => 0,
            Self::White => 1,
            Self::Pink => 2,
        }
    }

    /// The kind with `code`, or `None` above 2.
    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.get(usize::from(code)).copied()
    }

    /// The kind whose code is the number `value` (a parameter value), or
    /// `None` if no code is exactly equal.
    pub fn from_number(value: f32) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| f32::from(kind.code()).to_bits() == value.to_bits())
    }
}

/// The parameters of the generator, by ID.
pub const PARAMS: &[ParamDesc] = &[
    ParamDesc::choice(1, "kind", "Kind", &["Sine", "White noise", "Pink noise"], 0),
    ParamDesc::log(
        2,
        "freq_hz",
        "Frequency",
        Unit::Hz,
        MIN_FREQ_HZ,
        MAX_FREQ_HZ,
        DEFAULT_FREQ_HZ,
    ),
    ParamDesc::linear(
        3,
        "level_db",
        "Level",
        Unit::Db,
        MIN_LEVEL_DB,
        MAX_LEVEL_DB,
        DEFAULT_LEVEL_DB,
    ),
    ParamDesc::toggle(4, "on", "On", false),
];
