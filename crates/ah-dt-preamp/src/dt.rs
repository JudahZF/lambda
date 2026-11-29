//! Direct control of a DT expander over the Dante network: the bodies of A&H's `ConMon`
//! vendor control messages. This is how DT Preamp Control talks to a DT168 or DT164-W.
//!
//! Transport (proven in P, the DT Preamp Control V1.21 app): each [`Request`] body goes to
//! one device, by Dante device name, through Audinate's `conmon_client_send_control_message`
//! with vendor ID [`VENDOR_ID`] (`FUN_14000d780`). The app reads replies from `ConMon` messages
//! whose vendor ID is [`VENDOR_ID`] (`FUN_14000d210`). The `ConMon` wire format is Audinate's
//! and not in this crate.
//!
//! On the DT (D, controller firmware V1.4 for the 1604 and 1608 boards) the Brooklyn-II module
//! hands the body to the controller over SPI (Audinate host-interface packet type 2), and
//! `FUN_08012ae0` dispatches on it.
//!
//! Body layout, both directions:
//!
//! | Byte | Field |
//! |---|---|
//! | 0 | value form: 1 = gain word and flags ([`Preamp`]); 0 = one raw byte per channel |
//! | 1 | command |
//! | 2..4 | `00 00` |
//! | 4.. | data |
//!
//! This crate sends and reads form 1 only, as P does for every preamp request.

use crate::error::{Error, Result};
use crate::preamp::Preamp;

/// `ConMon` vendor ID of A&H's messages (P `0x1405c4010`, compared as 8 bytes in
/// `FUN_14000d210`).
pub const VENDOR_ID: [u8; 8] = *b"AllenHth";

/// Preamp channels of a DT: D keeps 16 channel records (`0x240` bytes of `0x24`) and answers
/// [`Request::GetAll`] with 16 entries.
pub const CHANNELS: u8 = 16;

const FORM_PREAMP: u8 = 1;
const FORM_NONE: u8 = 0;
const SET: u8 = 1;
const GET: u8 = 2;
const GET_ALL: u8 = 3;
const VERSION: u8 = 4;

/// A DT preamp channel, `0..16`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Channel(u8);

impl Channel {
    /// Checks the range.
    ///
    /// # Errors
    /// [`Error::BadChannel`] for 16 or more. D indexes its tables unchecked.
    pub const fn new(n: u8) -> Result<Self> {
        if n < CHANNELS {
            Ok(Self(n))
        } else {
            Err(Error::BadChannel(n))
        }
    }

    /// The number, `0..16`.
    pub const fn get(self) -> u8 {
        self.0
    }
}

/// A message to a DT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Request {
    /// Command 1, form 1: set one channel (P `FUN_1400100d0`, 16-byte body: channel, gain LE,
    /// flags, 8 zero bytes). D applies it (`FUN_08010fdc`) and echoes the body back.
    SetMicPre(Channel, Preamp),
    /// Command 3, form 1: read all 16 channels (P `FUN_14000fc70`, 4-byte body). The reply is
    /// [`Reply::All`].
    GetAll,
    /// Command 4, form 0: read the controller firmware version (P `FUN_14000fc90`, 4-byte
    /// body). The reply is [`Reply::Version`].
    GetVersion,
}

impl Request {
    /// The body.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::SetMicPre(channel, preamp) => {
                let [lo, hi, flags] = preamp.to_le_bytes();
                let mut body = vec![FORM_PREAMP, SET, 0, 0, channel.0, lo, hi, flags];
                body.resize(16, 0);
                body
            }
            Self::GetAll => vec![FORM_PREAMP, GET_ALL, 0, 0],
            Self::GetVersion => vec![FORM_NONE, VERSION, 0, 0],
        }
    }
}

/// Controller firmware version (command 4 reply, D `FUN_08012ae0` case 4; P passes the three
/// bytes to `gpFirmwareVersionCallback`, `FUN_140011270`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Version {
    /// Data byte 0 (1 in V1.4).
    pub major: u8,
    /// Data byte 1 (4 in V1.4).
    pub minor: u8,
    /// Data byte 2: the board ID the firmware reads at start-up and logs as "`BoardID`: %02X".
    pub board_id: u8,
}

/// A message from a DT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reply {
    /// Command 1 (the echo of a set) or 2: one channel (P `FUN_14000fcb0` cases 1, 2).
    MicPre(Channel, Preamp),
    /// Command 3: every channel, 3 bytes each (D sends 52 bytes; P case 3).
    All([Preamp; CHANNELS as usize]),
    /// Command 4.
    Version(Version),
}

impl Reply {
    /// Decodes a body. Extra bytes are ignored.
    ///
    /// # Errors
    /// [`Error::TooShort`], [`Error::BadChannel`], [`Error::RawForm`] for a form-0 preamp
    /// reply, [`Error::UnknownCommand`] for anything else, including the firmware update
    /// commands 5 to 8, which this crate does not decode.
    pub fn decode(body: &[u8]) -> Result<Self> {
        let [form, command, _, _] = data::<4>(body, 0)?;
        let preamp_form = || match form {
            FORM_PREAMP => Ok(()),
            other => Err(Error::RawForm(other)),
        };
        Ok(match command {
            SET | GET => {
                preamp_form()?;
                let [ch, lo, hi, flags] = data::<4>(body, 4)?;
                Self::MicPre(Channel::new(ch)?, Preamp::from_le_bytes([lo, hi, flags]))
            }
            GET_ALL => {
                preamp_form()?;
                let mut all = [Preamp::from_flags(crate::Gain(0), 0); CHANNELS as usize];
                for (i, p) in all.iter_mut().enumerate() {
                    *p = Preamp::from_le_bytes(data::<3>(body, 4 + 3 * i)?);
                }
                Self::All(all)
            }
            VERSION => {
                let [major, minor, board_id] = data::<3>(body, 4)?;
                Self::Version(Version {
                    major,
                    minor,
                    board_id,
                })
            }
            other => return Err(Error::UnknownCommand(other)),
        })
    }
}

/// `N` bytes of `body` at `at`.
fn data<const N: usize>(body: &[u8], at: usize) -> Result<[u8; N]> {
    body.get(at..at + N)
        .and_then(|d| d.try_into().ok())
        .ok_or(Error::TooShort {
            need: at + N,
            got: body.len(),
        })
}
