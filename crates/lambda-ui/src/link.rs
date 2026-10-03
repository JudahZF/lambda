//! The engine link: how the UI reaches an engine.
//!
//! The desktop app adapts a `lambda-host` client handle (in-process) or a
//! remote WebSocket connection to [`EngineLink`]. Both carry the same typed
//! messages. `lambda-ui` does not depend on the host or the engine.

use lambda_model::MidiPattern;
use lambda_protocol::{ClientMessage, EngineMessage};

use crate::connect::ConnectError;

/// The state of a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    /// The link is opening. Messages cannot go yet.
    Connecting,
    /// The link is open. The engine reads what the client sends.
    Connected,
    /// The link is closed. A remote link may open again later.
    Disconnected,
}

/// The link is not open, so the message did not go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkClosed;

impl std::fmt::Display for LinkClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the engine link is closed")
    }
}

impl std::error::Error for LinkClosed {}

/// A connection to one engine. The UI thread calls it once per frame; no
/// call may block.
///
/// When the state changes to [`LinkState::Connected`], the UI sends a
/// hello and subscribes again. So a link that reconnects needs no other
/// signal.
pub trait EngineLink {
    /// Sends a message to the engine.
    ///
    /// # Errors
    ///
    /// [`LinkClosed`] when the link is not connected.
    fn send(&mut self, message: ClientMessage) -> Result<(), LinkClosed>;

    /// Takes the next message from the engine, if one is waiting.
    fn poll(&mut self) -> Option<EngineMessage>;

    /// The current state.
    fn state(&self) -> LinkState;

    /// Why the link closed or did not open, if it failed. A link that
    /// cannot fail keeps the default.
    fn failure(&self) -> Option<ConnectError> {
        None
    }

    /// True if the link reports the MIDI messages that the engine
    /// receives, so MIDI learn works.
    fn reports_midi(&self) -> bool {
        false
    }

    /// Takes the next MIDI message that the engine received, if one is
    /// waiting. The session calls it every frame until it gives `None`
    /// and keeps only the first message, so a link can give the first of
    /// a batch and drop the rest.
    fn poll_midi(&mut self) -> Option<MidiPattern> {
        None
    }
}
