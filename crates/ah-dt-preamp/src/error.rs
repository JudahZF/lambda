/// Errors from the decoders and constructors in this crate.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The input is shorter than the layout needs.
    #[error("too short: need {need} bytes, got {got}")]
    TooShort {
        /// Bytes the layout needs.
        need: usize,
        /// Bytes given.
        got: usize,
    },
    /// A channel number is 128 or more. The stock handlers index a 128-entry table with
    /// it unchecked.
    #[error("channel {0} is not below 128")]
    BadChannel(u8),
    /// A card message has command 0 (Set Mic Pre), which only the host sends. The stock
    /// host logs "Set Micpre Rx'd!" and drops it.
    #[error("command 0 (Set Mic Pre) is host-to-card only")]
    HostCommand,
    /// A message has a command this crate does not decode. For the mixer card the stock
    /// host logs "Unknown DanteSPIMessage.mCommand = %d"; for a DT this includes the
    /// firmware update commands 5 to 8.
    #[error("unknown command {0}")]
    UnknownCommand(u8),
    /// A DT preamp reply in a form other than 1 (form 0 carries one raw byte per channel,
    /// which this crate does not request).
    #[error("DT reply form {0} is not the gain-and-flags form")]
    RawForm(u8),
    /// A UDP packet is not an A&H `ConMon` packet (magic, vendor ID or length).
    #[error("not an A&H ConMon packet")]
    NotAllenHeath,
}

/// Result alias for this crate.
pub type Result<T> = core::result::Result<T, Error>;
