//! The hello exchange: protocol version, engine identity and client token.

use std::fmt;

use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};
use uuid::Uuid;

/// A protocol version. Peers with the same major version can talk.
/// A minor version adds only optional map keys and new top-level message
/// variants. A receiver drops a top-level message that decodes as
/// `CborError::UnknownValue`. A new value of any nested enum, including
/// `fx-kind`, needs a new major version. CDDL `version`: `[major, minor]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
pub struct ProtocolVersion {
    /// Major version.
    #[n(0)]
    pub major: u16,
    /// Minor version.
    #[n(1)]
    pub minor: u16,
}

/// The protocol version of this build.
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion { major: 1, minor: 0 };

impl ProtocolVersion {
    /// True if a peer at version `other` can talk to this one: the major
    /// versions are equal.
    pub const fn is_compatible(self, other: Self) -> bool {
        self.major == other.major
    }
}

/// The stable ID of an engine, a `UUIDv7` made at first start. CDDL
/// `engine-id`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EngineId(pub Uuid);

impl fmt::Debug for EngineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EngineId({})", self.0)
    }
}

impl<C> Encode<C> for EngineId {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.bytes(self.0.as_bytes())?.ok()
    }
}

impl<'b, C> Decode<'b, C> for EngineId {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        Uuid::from_slice(d.bytes()?)
            .map(Self)
            .map_err(|_| decode::Error::message("engine ID is not 16 bytes").at(position))
    }
}

/// The ID of one engine run. The engine makes a new `UUIDv7` at each start,
/// even when it restores the same show. CDDL `run-id`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RunId(pub Uuid);

impl RunId {
    /// Makes a new run ID from the clock and random bits.
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }
}

impl fmt::Debug for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RunId({})", self.0)
    }
}

impl<C> Encode<C> for RunId {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.bytes(self.0.as_bytes())?.ok()
    }
}

impl<'b, C> Decode<'b, C> for RunId {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        Uuid::from_slice(d.bytes()?)
            .map(Self)
            .map_err(|_| decode::Error::message("run ID is not 16 bytes").at(position))
    }
}

/// The token that a client gets at pairing. CDDL `client-token`:
/// `bstr .size 32`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClientToken(pub [u8; 32]);

/// Hides the token value.
impl fmt::Debug for ClientToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClientToken(..)")
    }
}

impl<C> Encode<C> for ClientToken {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.bytes(&self.0)?.ok()
    }
}

impl<'b, C> Decode<'b, C> for ClientToken {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        d.bytes()?
            .try_into()
            .map(Self)
            .map_err(|_| decode::Error::message("client token is not 32 bytes").at(position))
    }
}

/// The first message of a client. CDDL `client-hello`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ClientHello {
    /// Key 0: the client's protocol version.
    #[n(0)]
    pub version: ProtocolVersion,
    /// Key 1: the pairing token. Absent on the in-process link.
    #[n(1)]
    pub token: Option<ClientToken>,
}

/// The engine's reply to an accepted hello. Capabilities follow. CDDL
/// `engine-hello`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct EngineHello {
    /// Key 0: the engine's protocol version.
    #[n(0)]
    pub version: ProtocolVersion,
    /// Key 1: the stable engine ID.
    #[n(1)]
    pub engine: EngineId,
    /// Key 2: the run ID, new at each engine start.
    #[n(2)]
    pub run: RunId,
}

/// Why an engine refuses a client. CDDL `refusal-reason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum RefusalReason {
    /// The client's major version differs from the engine's.
    #[n(0)]
    UnsupportedVersion,
    /// The token is missing or unknown.
    #[n(1)]
    Unauthorized,
}

/// The engine's reply to a refused hello. The engine then closes the link.
/// CDDL `refusal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Refusal {
    /// Key 0: the engine's protocol version.
    #[n(0)]
    pub version: ProtocolVersion,
    /// Key 1: the reason.
    #[n(1)]
    pub reason: RefusalReason,
}
