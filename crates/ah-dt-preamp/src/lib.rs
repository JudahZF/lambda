//! Control of Allen & Heath DT expander preamps (DT168, DT164-W): gain, -20 dB pad and +48 V.
//! Recovered by disassembling stock firmware and A&H's DT Preamp Control app. Never tested
//! on a real unit.
//!
//! Two paths reach a DT, and this crate has a codec for each:
//!
//! - [`dt`]: **direct, over the Dante network.** A&H `ConMon` vendor messages (vendor ID
//!   `"AllenHth"`) sent to the DT by its Dante device name. This is what DT Preamp Control
//!   does. Read from both ends: the app (P) and the DT controller firmware inside it (D).
//! - [`card`], [`message`], [`driver`]: **from a dLive `MixRack` or an Avantis**, through the
//!   FPGA of its Port B Plus Dante card. The mixer writes host-to-FPGA commands ([`card`])
//!   that carry messages for the card's Dante module ([`message`]); [`driver`] is the stock
//!   order of those commands as a sans-IO state machine. Read in the mixer firmware (M, A).
//!
//! [`preamp`] holds what both share: the gain word and the pad / 48 V flags.
//!
//! On the `AHNet` side each card channel is linked to an ordinary analogue input object
//! ("`StageBox` Port B `TSnake` Analogue Input, …"); `ah-ahnet-io` decodes that side.
//!
//! No path carries protocol tables in FPGA logic. The mixer's card FPGA images have no
//! initialised block RAM in the Spartan-6 builds and one block of 118 high-entropy words in
//! the ECP5 builds; the DT's own FPGA (XC6SLX4) is loaded by its controller, which does the
//! message handling in software. The crate README has the evidence table.
//!
//! Plain codecs and a state machine: bytes in, typed values out, and back. No I/O.

pub mod card;
pub mod conmon;
pub mod driver;
pub mod dt;
mod error;
pub mod message;
pub mod preamp;

pub use card::{CardCommand, CardStatus, Endpoint, ProgReg};
pub use driver::{Driver, Event};
pub use error::{Error, Result};
pub use message::{Channel, ChannelStatus, MicPre, Receiver, Reply, Request, Version};
pub use preamp::{Gain, Preamp};

/// Where the content of a crate comes from.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provenance {
    /// Recovered by disassembling stock firmware. Never tested against a real unit.
    Disasm,
}

/// Provenance of this crate.
pub const PROVENANCE: Provenance = Provenance::Disasm;
