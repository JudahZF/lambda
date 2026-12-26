//! Control of Allen & Heath DT expander preamps (DT168, DT164-W): gain, -20 dB pad and +48 V,
//! direct over the Dante network, as A&H's DT Preamp Control does it. Recovered by disassembling
//! that app and the DT controller firmware inside it, and confirmed by a capture of the app and
//! a DT168. The crate README has the evidence table.
//!
//! - [`dt`]: the bodies of the messages.
//! - [`conmon`]: the `ConMon` packet that carries a body over UDP.
//! - [`preamp`]: the gain word and the pad / 48 V flags.
//!
//! Plain codecs: bytes in, typed values out, and back. No I/O.

pub mod conmon;
pub mod dt;
mod error;
pub mod preamp;

pub use error::{Error, Result};
pub use preamp::{Gain, Preamp};
