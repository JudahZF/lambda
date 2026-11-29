//! Messages between a mixer and the Dante module of its Port B Plus Dante card
//! (`DanteSPIMessage` in the firmware's log strings).
//!
//! `"DNTE"` is the magic of the Dante module's SPI packets, not an A&H tag: the DT
//! controller firmware (D) reads "Brooklyn-II SPI slave packets" with the same magic and
//! big-endian length (`FUN_08012218`). On a DT, bytes 6..8 are `00 00` and the payload is a
//! COBS-encoded Audinate host-interface packet; the mixer writes `00 01` and a plain body.
//! What `00 01` selects in the module is inferred (another packet type), not proven.
//!
//! | Bytes | Field |
//! |---|---|
//! | 0..4 | [`MAGIC`] |
//! | 4..6 | body length, big-endian |
//! | 6..8 | `00 01` from the host; the receiver ignores these bytes |
//! | 8 | body 0: `00` from the host; dropped by the receiver |
//! | 9 | body 1: command |
//! | 10..12 | body 2..4: `00 00` from the host; dropped by the receiver |
//! | 12.. | body 4..: data ([`DATA_OFFSET`]) |
//!
//! The host writes a message in one command. The card's messages arrive as 4-byte words,
//! one per [`crate::CardCommand::ReadWord`]; [`Receiver`] reassembles them.
//!
//! The command numbers here (0 set, 1 state, 2 channel status, 3 version) are the mixer's,
//! not the DT's ([`crate::dt`]). The set data (channel, gain LE, flags) is byte-identical to
//! the DT's set data, so the card module most likely relays it; the relay itself is in the
//! module's firmware, which is not in any image here.

use crate::error::{Error, Result};
use crate::preamp::{Gain, Preamp};

/// First word of every message (`"DNTE"`; compared with `strncmp(…, 4)` in the receiver, M
/// `002e904c`, A `004ba930`).
pub const MAGIC: [u8; 4] = *b"DNTE";

/// Where the data starts in a body. A global byte that holds 4 (A `0x02ad1a31`) is the
/// offset every card-message handler adds.
pub const DATA_OFFSET: usize = 4;

/// Channels per card. The record table is 128 x 6 bytes (M `FUN_002e5670`). A 64-channel
/// card links only channels 0..64 to preamps (`FUN_002e558c`).
pub const CHANNELS: u8 = 128;

const SET_MIC_PRE: u8 = 0;
const MIC_PRE: u8 = 1;
const CHANNEL_STATUS: u8 = 2;
const VERSION: u8 = 3;

/// A Dante channel of the card, `0..128`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Channel(u8);

impl Channel {
    /// Checks the range.
    ///
    /// # Errors
    /// [`Error::BadChannel`] for 128 or more.
    pub const fn new(n: u8) -> Result<Self> {
        if n < CHANNELS {
            Ok(Self(n))
        } else {
            Err(Error::BadChannel(n))
        }
    }

    /// The number, `0..128`.
    pub const fn get(self) -> u8 {
        self.0
    }
}

/// One card channel's settings.
///
/// The mixer stores the `AHNet` gain word (`0x1001 + ch`) unchanged, so [`Preamp::gain`] is in
/// the units [`Gain`] documents. Flags bit 0 is record byte 2 (`AHNet` `0x1081 + ch`) and bit 1
/// record byte 3 (`0x1101 + ch`); the bit meanings (pad, 48 V) are proven on the DT side.
/// The host links `0x1081 + ch` to `0x1004` and `0x1101 + ch` to `0x1003` of "`StageBox` Port B
/// `TSnake` Analogue Input, Slot n, Number %02d" (M `FUN_002e558c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MicPre {
    /// Dante channel of the card.
    pub channel: Channel,
    /// Gain, pad and 48 V.
    pub preamp: Preamp,
}

/// A message the host sends to the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Request {
    /// Command 0, `cPortBPlusDante::SendMicPre(UBYTE)` (M `002e1c08`, A `004a72b0`). Data:
    /// channel, gain **little-endian**, flags. (The card's [`Reply::MicPre`] carries the
    /// gain big-endian.)
    SetMicPre(MicPre),
    /// Command 2, `cPortBPlusDante::GetDanteChannelStatus()` (M `002e1b20`, A `004a7200`).
    /// No data. No caller was found in M or A; the card's [`Reply::ChannelStatus`] is
    /// handled all the same.
    GetChannelStatus,
}

impl Request {
    /// The full message, 16 or 12 bytes.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the data is at most 4 bytes, so the length fits"
    )]
    pub fn encode(&self) -> Vec<u8> {
        let (command, data) = match self {
            Self::SetMicPre(m) => {
                let [lo, hi, flags] = m.preamp.to_le_bytes();
                (SET_MIC_PRE, vec![m.channel.0, lo, hi, flags])
            }
            Self::GetChannelStatus => (CHANNEL_STATUS, Vec::new()),
        };
        // At most 8, so the length always fits.
        let len = (DATA_OFFSET + data.len()) as u16;
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&[0x00, 0x01, 0x00, command, 0x00, 0x00]);
        out.extend_from_slice(&data);
        out
    }
}

/// Firmware version of the card's Dante side (command 3, M `002e598c`, A `004a7990`). The host
/// shows it as `"UF V<major>.<minor>"` on `AHNet` parameter `0x1000`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Version {
    /// Data byte 0.
    pub major: u8,
    /// Data byte 1.
    pub minor: u8,
}

/// Channel status bits (command 2, M `002e5ef4`, A `004a8320`): 128 bits, channel `c` is bit
/// `c % 8` of byte `c / 8`.
///
/// For each channel the host sets the Port B input socket type to 2 when the bit is set
/// and to 0 when it is clear (`cPortBSocketType::SetInputSocketType`). Inferred meaning:
/// the channel has a remote mic pre (the gigaACE path sets the same socket types from a
/// "Has mic pre" share).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChannelStatus(pub [u8; 16]);

impl ChannelStatus {
    /// Bit of `channel`. Inferred meaning: a remote preamp is there.
    pub const fn has_preamp(&self, channel: Channel) -> bool {
        self.0[(channel.0 / 8) as usize] & (1 << (channel.0 % 8)) != 0
    }
}

/// A message from the card, decoded from a body that [`Receiver`] returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reply {
    /// Command 1 (M `002e5a2c`, A `004a7a20`): the state of one channel. Data: channel, gain
    /// **big-endian**, flags. The host copies each changed field to its `AHNet` parameter.
    MicPre(MicPre),
    /// Command 2.
    ChannelStatus(ChannelStatus),
    /// Command 3.
    Version(Version),
}

impl Reply {
    /// Decodes a body: `body[1]` is the command, the data starts at [`DATA_OFFSET`].
    /// Bytes past the data a command needs are ignored, as the host does.
    ///
    /// # Errors
    /// [`Error::TooShort`], [`Error::BadChannel`], [`Error::HostCommand`],
    /// [`Error::UnknownCommand`].
    pub fn decode(body: &[u8]) -> Result<Self> {
        let command = *body.get(1).ok_or(Error::TooShort {
            need: 2,
            got: body.len(),
        })?;
        Ok(match command {
            SET_MIC_PRE => return Err(Error::HostCommand),
            MIC_PRE => {
                let [ch, hi, lo, flags] = data(body)?;
                Self::MicPre(MicPre {
                    channel: Channel::new(ch)?,
                    preamp: Preamp::from_flags(Gain(u16::from_be_bytes([hi, lo])), flags),
                })
            }
            CHANNEL_STATUS => Self::ChannelStatus(ChannelStatus(data(body)?)),
            VERSION => {
                let [major, minor] = data(body)?;
                Self::Version(Version { major, minor })
            }
            other => return Err(Error::UnknownCommand(other)),
        })
    }
}

/// The first `N` data bytes of a body.
fn data<const N: usize>(body: &[u8]) -> Result<[u8; N]> {
    body.get(DATA_OFFSET..DATA_OFFSET + N)
        .and_then(|d| d.try_into().ok())
        .ok_or(Error::TooShort {
            need: DATA_OFFSET + N,
            got: body.len(),
        })
}

/// Reassembles card messages from the 4-byte words of [`crate::CardCommand::ReadWord`]
/// replies, as the stock receiver does (M `002e904c`, A `004ba930`):
///
/// 1. Words are skipped until one equals [`MAGIC`].
/// 2. The next word holds the body length, big-endian, in bytes 0..2.
/// 3. Body bytes follow. The message is complete on the word that holds its last byte;
///    the rest of that word is dropped. A body of length 0 completes on the next word,
///    which is dropped.
///
/// The stock receiver keeps only body bytes 1 and 4.. (the others are always 0 from the
/// host); this one returns the whole body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Receiver {
    state: RxState,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum RxState {
    #[default]
    Hunting,
    Length,
    Body {
        len: usize,
        body: Vec<u8>,
    },
}

impl Receiver {
    /// A receiver waiting for [`MAGIC`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes one word. Returns the body when a message is complete.
    pub fn push(&mut self, word: [u8; 4]) -> Option<Vec<u8>> {
        match &mut self.state {
            RxState::Hunting => {
                if word == MAGIC {
                    self.state = RxState::Length;
                }
                return None;
            }
            RxState::Length => {
                let len = usize::from(u16::from_be_bytes([word[0], word[1]]));
                self.state = RxState::Body {
                    len,
                    body: Vec::with_capacity(len),
                };
                return None;
            }
            RxState::Body { len, body } => {
                let take = (*len - body.len()).min(4);
                body.extend_from_slice(&word[..take]);
                if body.len() < *len {
                    return None;
                }
            }
        }
        match core::mem::take(&mut self.state) {
            RxState::Body { body, .. } => Some(body),
            RxState::Hunting | RxState::Length => None,
        }
    }
}
