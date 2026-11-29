//! The stock scheduling of card commands, without I/O.
//!
//! [`Driver`] follows the send service (vtable slot `+0x10`: M `002e1d38`, A `004a73a0`) and
//! the reply service (slot `+0x14`: M `002e9160`, A `004baab0`) of `cPortBPlusDante`. The
//! caller owns the device file and the clock:
//!
//! ```
//! use ah_dt_preamp::{Channel, Driver, Gain, MicPre, Preamp};
//!
//! # fn main() -> ah_dt_preamp::Result<()> {
//! let mut card = Driver::new();
//! card.set_mic_pre(MicPre {
//!     channel: Channel::new(0)?,
//!     preamp: Preamp { gain: Gain::from_db(30), pad: false, phantom: true },
//! });
//! card.tick(); // once per period of your choice; the stock period was not traced
//! while let Some(cmd) = card.poll() {
//!     let bytes = cmd.encode(0); // write these to the card
//!     if let Some(n) = cmd.reply_len() {
//!         let reply = vec![0; n]; // read n bytes from the card
//!         if let Some(event) = card.on_reply(&reply)? {
//!             println!("{event:?}");
//!         }
//!     }
//!     # let _ = bytes;
//! }
//! # Ok(())
//! # }
//! ```

use crate::card::{CardCommand, CardStatus, ProgReg};
use crate::error::{Error, Result};
use crate::message::{CHANNELS, MicPre, Receiver, Reply, Request};

/// Mic pre writes per tick: the stock driver clears its tick flag after the 8th.
pub const MIC_PRES_PER_TICK: u8 = 8;

/// Something the card reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Event {
    /// A complete card message.
    Reply(Reply),
    /// [`CardStatus::network_bridge`] changed (it starts off).
    NetworkBridge(bool),
}

/// Which reply the driver waits for (the stock state field, M `+0x14`, A `+0x20`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// 0, and 5 after a mic pre write (the code treats them the same).
    Idle,
    /// 2: a [`CardCommand::ReadWord`] is out.
    WordRequested,
    /// 3: a word was read; the next data step checks the status.
    WordRead,
    /// 4: a status read after a word.
    StatusAfterWord,
    /// 6: a status poll at the end of a tick.
    StatusPolled,
}

/// Sans-IO model of one Port B Plus Dante card driver.
#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool mirrors one flag of the stock driver object"
)]
pub struct Driver {
    /// Changed channels not yet sent (the record dirty bytes).
    pending: [Option<MicPre>; CHANNELS as usize],
    /// Net object `+0xf0`: some record was changed.
    table_dirty: bool,
    /// M `+0x30`: write [`ProgReg::Close`] next. Set by the constructor.
    reset: bool,
    /// M `+0x33`: [`ProgReg::Open`] was written since the last close.
    open: bool,
    /// M `+0x32`.
    data_available: bool,
    /// M `+0x0c`.
    tick: bool,
    /// M `+0x35`.
    sent: u8,
    /// M `+0x34`: the last value written, echoed by [`CardCommand::ReadStatus`].
    prog_reg: ProgReg,
    /// M `+0x31`.
    network_bridge: bool,
    state: State,
    receiver: Receiver,
}

impl Default for Driver {
    fn default() -> Self {
        Self::new()
    }
}

impl Driver {
    /// A driver as the constructor leaves it: the first command is
    /// `SetProgReg(Close)`.
    pub fn new() -> Self {
        Self {
            pending: [None; CHANNELS as usize],
            table_dirty: false,
            reset: true,
            open: false,
            data_available: false,
            tick: false,
            sent: 0,
            prog_reg: ProgReg::Close,
            network_bridge: false,
            state: State::Idle,
            receiver: Receiver::new(),
        }
    }

    /// Queues a channel's settings, replacing any queued for the same channel (as an `AHNet`
    /// set of `0x1001 + ch`, `0x1081 + ch` or `0x1101 + ch` marks the record dirty).
    pub fn set_mic_pre(&mut self, mic_pre: MicPre) {
        self.pending[usize::from(mic_pre.channel.get())] = Some(mic_pre);
        self.table_dirty = true;
    }

    /// Allows the next round of mic pre writes (up to [`MIC_PRES_PER_TICK`]) and one status
    /// poll.
    pub fn tick(&mut self) {
        self.tick = true;
    }

    /// The next command to write, or `None` when there is nothing to do until the next
    /// [`tick`](Self::tick). Reading card data takes priority over mic pre writes.
    pub fn poll(&mut self) -> Option<CardCommand> {
        if self.reset {
            self.reset = false;
            self.open = false;
            return Some(self.write_prog_reg(ProgReg::Close));
        }
        if self.data_available {
            if !self.open {
                self.open = true;
                return Some(self.write_prog_reg(ProgReg::Open));
            }
            if self.state == State::WordRead {
                self.state = State::StatusAfterWord;
                return Some(CardCommand::ReadStatus(self.prog_reg));
            }
            self.state = State::WordRequested;
            return Some(CardCommand::ReadWord);
        }
        if !self.tick {
            return None;
        }
        if self.table_dirty {
            if !self.open {
                self.open = true;
                return Some(self.write_prog_reg(ProgReg::Open));
            }
            if let Some(mic_pre) = self.pending.iter_mut().find_map(Option::take) {
                self.state = State::Idle;
                self.sent += 1;
                if self.sent == MIC_PRES_PER_TICK {
                    self.tick = false;
                    self.sent = 0;
                }
                return Some(CardCommand::Send(Request::SetMicPre(mic_pre)));
            }
            self.table_dirty = false;
            self.reset = true;
        }
        self.tick = false;
        self.state = State::StatusPolled;
        Some(CardCommand::ReadStatus(self.prog_reg))
    }

    /// Takes the reply to the last command from [`poll`](Self::poll) that has a
    /// [`reply_len`](CardCommand::reply_len). Replies when none is awaited are ignored.
    ///
    /// # Errors
    /// [`Error::TooShort`] for a short reply (the state stays, so the next
    /// [`poll`](Self::poll) asks again). Errors from [`Reply::decode`] for a complete card
    /// message the stock host would log and drop; the driver goes on.
    pub fn on_reply(&mut self, reply: &[u8]) -> Result<Option<Event>> {
        match self.state {
            State::Idle | State::WordRead => Ok(None),
            State::WordRequested => {
                let word = reply
                    .get(..4)
                    .and_then(|w| <[u8; 4]>::try_from(w).ok())
                    .ok_or(Error::TooShort {
                        need: 4,
                        got: reply.len(),
                    })?;
                self.state = State::WordRead;
                match self.receiver.push(word) {
                    Some(body) => Ok(Some(Event::Reply(Reply::decode(&body)?))),
                    None => Ok(None),
                }
            }
            State::StatusAfterWord => {
                let status = CardStatus::decode(reply)?;
                self.data_available = status.data_available;
                if !status.data_available {
                    self.state = State::Idle;
                    self.reset = true;
                }
                Ok(None)
            }
            State::StatusPolled => {
                let status = CardStatus::decode(reply)?;
                self.state = State::Idle;
                self.data_available = status.data_available;
                if status.network_bridge == self.network_bridge {
                    return Ok(None);
                }
                self.network_bridge = status.network_bridge;
                Ok(Some(Event::NetworkBridge(status.network_bridge)))
            }
        }
    }

    fn write_prog_reg(&mut self, v: ProgReg) -> CardCommand {
        self.prog_reg = v;
        CardCommand::SetProgReg(v)
    }
}
