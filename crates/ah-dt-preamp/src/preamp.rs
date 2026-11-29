//! Preamp settings shared by both paths: the gain word and the pad / 48 V flags.
//!
//! Tags: **D** = DT firmware V1.4 (`DT Box 1604` and `DT Box 1608` controller apps inside DT
//! Preamp Control V1.21), **P** = the DT Preamp Control V1.21 app, **M** = dLive `MixRack` V2.12.

/// Preamp gain: 1/256 dB, offset-binary (`0x8000` = 0 dB).
///
/// D `FUN_08010ed4` XORs the word with `0x8000`, clamps it per channel and keeps the high
/// byte: a DT applies whole dB only, by indexing a 61-entry (0..=60 dB) table. P's gain
/// control runs from [`Gain::MIN`] to [`Gain::MAX`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Gain(pub u16);

impl Gain {
    /// +5 dB: the lowest gain P offers (`cDTPreampGainAdaptingDriver`, `FUN_14000b5b0`), and
    /// the M Dante card's BBSRAM reset value (`FUN_002e5670`).
    pub const MIN: Self = Self(0x8500);
    /// +60 dB: the highest gain P offers (`FUN_14000b5b0`), the last entry of D's table.
    pub const MAX: Self = Self(0xbc00);
    /// +28 dB: what a DT sets on a channel with no saved state (D `FUN_080112b4`).
    pub const DT_DEFAULT: Self = Self(0x9c00);

    /// From whole dB.
    pub const fn from_db(db: i8) -> Self {
        Self::from_db_256((db as i16) << 8)
    }

    /// From signed 1/256 dB.
    pub const fn from_db_256(v: i16) -> Self {
        Self(v.cast_unsigned() ^ 0x8000)
    }

    /// To signed 1/256 dB.
    pub const fn db_256(self) -> i16 {
        (self.0 ^ 0x8000).cast_signed()
    }

    /// The whole dB a DT applies (rounded down; D keeps the high byte only).
    pub const fn whole_db(self) -> i8 {
        (self.db_256() >> 8) as i8
    }
}

/// One channel's settings. On the wire: the gain word and a flags byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Preamp {
    /// Gain. With the pad on, the input level is 20 dB lower (P's help text and its gain
    /// display offset of -20).
    pub gain: Gain,
    /// Flags bit 0: the -20 dB pad. P builds the byte as `pad + 2 * 48v` (`FUN_1400100d0`).
    /// A change mutes the DT channel for 100 ms (D `FUN_08010af0`).
    pub pad: bool,
    /// Flags bit 1: +48 V phantom power. A change mutes the DT channel for 2 s.
    pub phantom: bool,
}

impl Preamp {
    /// Flags byte: bit 0 pad, bit 1 48 V.
    pub const fn flags(&self) -> u8 {
        (self.pad as u8) | ((self.phantom as u8) << 1)
    }

    /// From the gain and a flags byte. Other bits are ignored, as D does.
    pub const fn from_flags(gain: Gain, flags: u8) -> Self {
        Self {
            gain,
            pad: flags & 1 != 0,
            phantom: flags & 2 != 0,
        }
    }

    /// Gain little-endian, then flags: the data of a DT set and of an M `SendMicPre`.
    pub const fn to_le_bytes(&self) -> [u8; 3] {
        let [lo, hi] = self.gain.0.to_le_bytes();
        [lo, hi, self.flags()]
    }

    /// From [`to_le_bytes`](Self::to_le_bytes) order.
    pub const fn from_le_bytes([lo, hi, flags]: [u8; 3]) -> Self {
        Self::from_flags(Gain(u16::from_le_bytes([lo, hi])), flags)
    }
}
