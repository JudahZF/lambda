//! Host-to-FPGA commands of the Port B Plus Dante card. The host `fwrite`s them to the card's
//! FPGA device file (`cPortBPlusDante` is a `cUSBManager` driver) and `fread`s the reply.
//!
//! The framing is the one `ah_snake::fpga` documents for the tSnake and gigaACE FPGAs:
//!
//! | Byte | Field |
//! |---|---|
//! | 0..2 | total length, big-endian |
//! | 2 | `0x02` |
//! | 3..7 | `total - 10`, big-endian |
//! | 7 | port: the FPGA index (see [`CardCommand::encode`]) |
//! | 8 | [`Endpoint`] |
//! | 9 | `0x00` |
//! | 10.. | payload |
//!
//! Unlike the tSnake FPGA, replies have no 4-byte prefix: the host reads exactly
//! [`CardCommand::reply_len`] bytes.

use crate::error::{Error, Result};
use crate::message::Request;

/// Bytes 0..10.
pub const HEADER_LEN: usize = 10;

/// Byte 8 of a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Endpoint {
    /// `0x15`: commands without a reply (`SetupProgReg`, `SendMicPre`,
    /// `GetDanteChannelStatus`). Also `cPortBPlusGigaACE::ProgRegSPITransaction`.
    Write = 0x15,
    /// `0x14`: commands whose reply the host reads.
    Read = 0x14,
}

/// The value of `cPortBPlusDante::SetupProgReg(UBYTE)`. The stock driver writes only these
/// two. What the bits do in the FPGA is unknown; the names say when the driver uses them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ProgReg {
    /// `0x19`: written before the first SPI transfer of a burst (a read or a mic pre write).
    Open = 0x19,
    /// `0x99`: written when a burst ends, and as the very first command.
    Close = 0x99,
}

/// One host-to-FPGA command. Byte layouts: M (dLive `MixRack`) and A (Avantis) build the same
/// bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardCommand {
    /// `SetupProgReg(v)` (M `002e191c`, A `004a7020`): endpoint `0x15`, payload `v`.
    SetProgReg(ProgReg),
    /// `ReadInternalNetworkBridgeSwitchAndDataAvailable()` (M `002e19c8`, A `004a70c0`):
    /// endpoint `0x14`, payload `00 v` with the last [`ProgReg`] written. Reply: 2 bytes,
    /// [`CardStatus`].
    ReadStatus(ProgReg),
    /// `DanteSPITransaction()` (M `002e1a70`, A `004a7160`): endpoint `0x14`, payload
    /// `00 00 00 00`. Reply: the next 4-byte word of a card message, for
    /// [`crate::Receiver`].
    ReadWord,
    /// A [`Request`] (`SendMicPre`, `GetDanteChannelStatus`): endpoint `0x15`, payload the
    /// message.
    Send(Request),
}

impl CardCommand {
    /// Byte 8.
    pub const fn endpoint(&self) -> Endpoint {
        match self {
            Self::SetProgReg(_) | Self::Send(_) => Endpoint::Write,
            Self::ReadStatus(_) | Self::ReadWord => Endpoint::Read,
        }
    }

    /// Bytes the host reads after this command, or `None` when it reads nothing.
    pub const fn reply_len(&self) -> Option<usize> {
        match self {
            Self::ReadStatus(_) => Some(CardStatus::LEN),
            Self::ReadWord => Some(4),
            Self::SetProgReg(_) | Self::Send(_) => None,
        }
    }

    /// The full command for FPGA `port`.
    ///
    /// The stock driver keeps two index bytes and uses one per command: [`SetProgReg`] and
    /// [`ReadStatus`] take the constructor's second argument (M field `0x18`, A `0x24`), the
    /// others the `cUSBManager` driver index (M `0x0d`, A `0x19`). How the two values
    /// relate is not known.
    ///
    /// [`SetProgReg`]: Self::SetProgReg
    /// [`ReadStatus`]: Self::ReadStatus
    #[expect(
        clippy::cast_possible_truncation,
        reason = "payloads are at most 16 bytes, so both lengths fit"
    )]
    pub fn encode(&self, port: u8) -> Vec<u8> {
        let payload = match self {
            Self::SetProgReg(v) => vec![*v as u8],
            Self::ReadStatus(v) => vec![0x00, *v as u8],
            Self::ReadWord => vec![0x00; 4],
            Self::Send(request) => request.encode(),
        };
        // Payloads are at most 16 bytes, so both lengths always fit.
        let total = (HEADER_LEN + payload.len()) as u16;
        let mut out = Vec::with_capacity(usize::from(total));
        out.extend_from_slice(&total.to_be_bytes());
        out.push(0x02);
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&[port, self.endpoint() as u8, 0x00]);
        out.extend_from_slice(&payload);
        out
    }
}

/// Reply to [`CardCommand::ReadStatus`] (M `002e9160`, A `004baab0`). Byte 0 is not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CardStatus {
    /// Byte 1 bit 5: the card has message words to read.
    pub data_available: bool,
    /// Byte 1 bit 6: the "internal network bridge switch". The host copies a change into
    /// its Ethernet switch set-up (`FUN_000ad570`); what the switch does is unknown.
    pub network_bridge: bool,
}

impl CardStatus {
    /// Reply length.
    pub const LEN: usize = 2;

    /// Decodes a reply.
    ///
    /// # Errors
    /// [`Error::TooShort`].
    pub fn decode(reply: &[u8]) -> Result<Self> {
        let b = *reply.get(1).ok_or(Error::TooShort {
            need: Self::LEN,
            got: reply.len(),
        })?;
        Ok(Self {
            data_available: b & 0x20 != 0,
            network_bridge: b & 0x40 != 0,
        })
    }
}
