//! Engine connection: what the desktop app gives the Connect screen.
//!
//! `lambda-ui` cannot open sockets, so the app implements [`Connector`]:
//! discovery, saved engines and new links. A new link opens in the
//! background; it reports [`ConnectError`] through
//! [`EngineLink::failure`](crate::EngineLink::failure).

use std::fmt;
use std::str::FromStr;

use crate::link::EngineLink;

/// An engine that discovery found. Discovery is a hint, not a trusted
/// identity: pairing and the certificate pin make the trust.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundEngine {
    /// The engine name.
    pub name: String,
    /// The address to connect to: `host:port`.
    pub address: String,
}

/// An engine that this client paired with before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedEngine {
    /// The engine name, or the address if the name is not known.
    pub name: String,
    /// The address to connect to: `host:port`.
    pub address: String,
}

/// The six-digit code that an engine shows for pairing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PairingCode([u8; 6]);

/// Hides the code value.
impl fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingCode(..)")
    }
}

/// The six digits.
impl fmt::Display for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|digit| write!(f, "{}", char::from(*digit)))
    }
}

/// The text is not six decimal digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotAPairingCode;

impl FromStr for PairingCode {
    type Err = NotAPairingCode;

    /// Reads six decimal digits. Spaces are ignored, so "123 456" reads.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let digits: Vec<u8> = text.bytes().filter(|byte| *byte != b' ').collect();
        let digits: [u8; 6] = digits.try_into().map_err(|_| NotAPairingCode)?;
        if digits.iter().all(u8::is_ascii_digit) {
            Ok(Self(digits))
        } else {
            Err(NotAPairingCode)
        }
    }
}

/// Why a connection failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectError {
    /// The address is not a host name or IP address with an optional port.
    InvalidAddress,
    /// This client is not paired with the engine yet.
    PairingRequired,
    /// The engine rejected the pairing code.
    WrongCode,
    /// Too many wrong codes: pairing is locked until the engine operator
    /// resets it.
    PairingLocked,
    /// The pairing code expired.
    PairingExpired,
    /// The engine's certificate differs from the one saved at pairing.
    CertificateChanged,
    /// No engine answered at the address.
    Unreachable,
    /// The engine did not answer in time.
    TimedOut,
    /// The secure connection failed.
    Tls,
    /// The engine sent something that this client does not read.
    Protocol,
    /// The client and the engine are of different builds: one refused
    /// the other's hello.
    Version,
    /// The saved pairing data cannot be read or written.
    Storage,
    /// The connection closed.
    Closed,
}

impl ConnectError {
    /// The error in plain words, with what to do next.
    pub const fn text(self) -> &'static str {
        match self {
            Self::InvalidAddress => {
                "The address is not valid. Use a host name or IP address, with a port if it is not 5190."
            }
            Self::PairingRequired => {
                "This client is not paired. The engine now shows a six-digit code. Enter it and connect again."
            }
            Self::WrongCode => "The pairing code is wrong. Read the code on the engine again.",
            Self::PairingLocked => {
                "Pairing is locked after too many wrong codes. The engine operator must reset pairing or restart the engine. Then connect again to get a new code."
            }
            Self::PairingExpired => "The pairing code expired. Read the new code on the engine.",
            Self::CertificateChanged => {
                "The engine's identity changed since pairing. If you trust it, forget it and pair again."
            }
            Self::Unreachable => {
                "No engine answered at this address. Check the address and the network."
            }
            Self::TimedOut => "The engine did not answer in time. Check the network and try again.",
            Self::Tls => "The secure connection failed.",
            Self::Protocol => {
                "The engine sent a message that this version cannot read. Update Lambda."
            }
            Self::Version => {
                "This client and the engine are different versions. Update both to the same version."
            }
            Self::Storage => "The saved pairing data cannot be read or written on this computer.",
            Self::Closed => "The connection closed.",
        }
    }
}

/// How an app finds and opens engines. No method may block.
pub trait Connector {
    /// The engines that discovery found so far.
    fn found(&mut self) -> Vec<FoundEngine>;

    /// The engines that this client paired with.
    fn saved(&self) -> Vec<SavedEngine>;

    /// Starts a connection to `address`, with a pairing code when the
    /// client is not paired yet. The link is [`Connecting`] while it
    /// opens; a failure shows through
    /// [`EngineLink::failure`](crate::EngineLink::failure).
    ///
    /// [`Connecting`]: crate::LinkState::Connecting
    fn connect(&mut self, address: &str, code: Option<PairingCode>) -> Box<dyn EngineLink>;

    /// A link to the engine in this process.
    fn local(&mut self) -> Box<dyn EngineLink>;

    /// True if the app has an engine in its own process, as the desktop
    /// has. The web client has none, so the screen hides "Use this
    /// machine".
    fn has_local(&self) -> bool {
        true
    }

    /// Forgets the pairing with the engine at `address`.
    fn forget(&mut self, address: &str);
}
