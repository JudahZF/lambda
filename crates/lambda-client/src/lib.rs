//! The remote link to a Lambda engine, with no audio: the TLS WebSocket +
//! CBOR transport, pairing, DNS-SD discovery and credential storage. The
//! desktop app and the tablet apps use it; the server is in `lambda-host`.
//! `docs/remote-control.md` is the contract.
//!
//! | Item | Contents |
//! | --- | --- |
//! | [`RemoteLink`] | One pinned TLS WebSocket link: pairing, then typed messages |
//! | [`Connection`] | A link on a background thread that opens again after link loss |
//! | [`CredentialStore`] | Token and pin storage; [`FileStore`] keeps them in files |
//! | [`discover`], [`Browser`] | DNS-SD browsing for `_lambda._tcp.local.` |
//! | [`wire`] | The wire format that the server shares |

mod connection;
mod discovery;
mod link;
mod pairing;
mod store;
pub mod wire;

pub use connection::{Connection, ConnectionState, RECONNECT_FIRST, RECONNECT_MAX};
pub use discovery::{Browser, DiscoveredEngine, discover};
pub use link::{PING_INTERVAL, RemoteError, RemoteLink, SILENCE_LIMIT};
pub use pairing::{InvalidPairingCode, PairingCode};
pub use store::{CredentialStore, Credentials, FileStore};
