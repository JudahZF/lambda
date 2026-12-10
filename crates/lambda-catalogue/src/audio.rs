//! Sample rates and channel widths.

use std::fmt;

/// A system sample rate. Lambda runs at 48 kHz or 96 kHz only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SampleRate {
    /// 48 000 Hz.
    Hz48000,
    /// 96 000 Hz.
    Hz96000,
}

impl SampleRate {
    /// Every supported rate, lowest first.
    pub const ALL: [Self; 2] = [Self::Hz48000, Self::Hz96000];

    /// The rate in hertz.
    pub const fn hz(self) -> u32 {
        match self {
            Self::Hz48000 => 48_000,
            Self::Hz96000 => 96_000,
        }
    }
}

/// A rate in hertz that Lambda does not support.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnsupportedRate(pub u32);

impl fmt::Display for UnsupportedRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unsupported sample rate {} Hz", self.0)
    }
}

impl std::error::Error for UnsupportedRate {}

impl TryFrom<u32> for SampleRate {
    type Error = UnsupportedRate;

    fn try_from(hz: u32) -> Result<Self, Self::Error> {
        Self::ALL
            .into_iter()
            .find(|rate| rate.hz() == hz)
            .ok_or(UnsupportedRate(hz))
    }
}

/// The channel count of a strip, bus or FX instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Width {
    /// One channel.
    Mono,
    /// Two channels: left, then right.
    Stereo,
}

impl Width {
    /// Both widths, mono first.
    pub const ALL: [Self; 2] = [Self::Mono, Self::Stereo];

    /// The number of planar channels.
    pub const fn channels(self) -> usize {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
        }
    }
}
