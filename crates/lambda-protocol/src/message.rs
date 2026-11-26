//! The top-level messages of each direction.

use lambda_model::MidiPattern;
use minicbor::{Decode, Encode};

use crate::capabilities::Capabilities;
use crate::hello::{ClientHello, EngineHello, Refusal};
use crate::host::HostReport;
use crate::recorder::RecorderState;
use crate::request::{Request, RequestId};
use crate::response::Response;
use crate::stream::{Delta, MeterFrame, Telemetry};

/// The most bytes of one encoded message in either direction: 1 MiB. The
/// WebSocket transport refuses a larger frame, and the engine refuses a
/// change after which its snapshot or its delta would be larger
/// ([`crate::Limit::Message`]).
pub const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// A message from a client to an engine. CDDL `client-message`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum ClientMessage {
    /// The first message.
    #[n(0)]
    Hello(#[n(0)] ClientHello),
    /// A request. The engine answers each with one response.
    #[n(1)]
    Request(#[n(0)] RequestId, #[n(1)] Request),
    /// Asks for a [`EngineMessage::Pong`]. A client that cannot send
    /// WebSocket pings (a browser) checks its link so. The transport
    /// answers it, also while the engine is down.
    #[n(2)]
    Ping,
}

/// A message from an engine to a client. CDDL `engine-message`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum EngineMessage {
    /// The hello is accepted.
    #[n(0)]
    Hello(#[n(0)] EngineHello),
    /// The hello is refused.
    #[n(1)]
    Refused(#[n(0)] Refusal),
    /// The engine's capabilities.
    #[n(2)]
    Capabilities(#[n(0)] Box<Capabilities>),
    /// The response to the request with this ID.
    #[n(3)]
    Response(#[n(0)] RequestId, #[n(1)] Box<Response>),
    /// A committed change.
    #[n(4)]
    Delta(#[n(0)] Delta),
    /// A meter frame.
    #[n(5)]
    Meters(#[n(0)] MeterFrame),
    /// A telemetry report.
    #[n(6)]
    Telemetry(#[n(0)] Telemetry),
    /// The state of the engine's host. Sent to every client with an
    /// accepted hello.
    #[n(7)]
    Host(#[n(0)] Box<HostReport>),
    /// A MIDI message that the engine's inputs received, for MIDI learn.
    /// Sent only to clients that subscribe to it.
    #[n(8)]
    Midi(#[n(0)] MidiPattern),
    /// The answer to [`ClientMessage::Ping`].
    #[n(9)]
    Pong,
    /// What this client may change. The server sends it first, before
    /// the hello, to each paired client. The in-process link gets none:
    /// it has full access.
    #[n(10)]
    Access(#[n(0)] crate::Access),
    /// The state of the host's recorder and player. Sent to every client
    /// with an accepted hello, by a host that has them.
    #[n(11)]
    Recorder(#[n(0)] Box<RecorderState>),
}
