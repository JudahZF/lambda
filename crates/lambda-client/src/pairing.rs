//! The six-digit pairing code that the engine operator reads.

use std::fmt;
use std::str::FromStr;

/// Six ASCII decimal digits. Debug output hides the value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PairingCode([u8; 6]);

impl PairingCode {
    /// The six ASCII digits.
    pub const fn digits(self) -> [u8; 6] {
        self.0
    }
}

impl fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingCode(..)")
    }
}

impl fmt::Display for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for digit in self.0 {
            write!(f, "{}", char::from(digit))?;
        }
        Ok(())
    }
}

/// A pairing code must contain exactly six decimal digits.
#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("a pairing code must contain six decimal digits")]
pub struct InvalidPairingCode;

impl TryFrom<[u8; 6]> for PairingCode {
    type Error = InvalidPairingCode;

    fn try_from(digits: [u8; 6]) -> Result<Self, Self::Error> {
        if digits.iter().all(u8::is_ascii_digit) {
            Ok(Self(digits))
        } else {
            Err(InvalidPairingCode)
        }
    }
}

impl FromStr for PairingCode {
    type Err = InvalidPairingCode;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let digits: [u8; 6] = value
            .as_bytes()
            .try_into()
            .map_err(|_| InvalidPairingCode)?;
        Self::try_from(digits)
    }
}
