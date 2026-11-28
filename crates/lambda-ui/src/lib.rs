//! The Lambda operator UI (egui), in Superposition's style (after T3
//! Code's dark theme). `docs/ui-design.md` is its design contract.
//!
//! The UI talks to an engine only through an [`EngineLink`]: in-process in
//! the desktop app, over WebSocket for a remote PC engine or a Qubit. It
//! does not depend on `lambda-host` or `lambda-engine`.
//!
//! | Module | Contents |
//! | --- | --- |
//! | [`link`] | [`EngineLink`] and [`LinkState`] |
//! | [`connect`] | [`Connector`]: discovery, saved engines, new links |
//! | [`network`] | [`NetworkLink`]: Tunnel devices, endpoints and routes |
//! | [`session`] | [`Session`]: hello, subscriptions, requests |
//! | [`mirror`] | [`Mirror`]: the local show copy, meters, notices |
//! | [`picture`] | [`picture::EditorPicture`]: the pixels of a streamed plug-in editor |
//! | [`meters`] | Meter ballistics |
//! | [`fake`] | [`FakeLink`], a test double that answers like an engine |
//! | [`install`] | An installer on its way to the host's Windows plug-in VM |
//! | [`edits`] | Transactions and requests of the screens |
//! | [`scope`] | [`ScopeGrid`]: recall scopes as the scope editor shows them |
//! | [`scale`] | Value scales: tapers, units, readings |
//! | [`theme`] | Tokens, fonts, style and painted primitives |
//! | [`app`] | [`LambdaApp`], the top bar, [`Screen`], [`View`], [`Cx`], [`HostState`] |
//! | [`screens`] | Mixer, strip page, patch, scenes, setup, network, connect, overlays, banners, name bar |
//!
//! [`LambdaApp::frame`] draws one frame into any `egui::Ui`, so tests run
//! the UI on an `egui::Context` without a window.

pub mod app;
pub mod connect;
pub mod edits;
pub mod fake;
pub mod install;
pub mod link;
pub mod meters;
pub mod mirror;
pub mod network;
pub mod picture;
pub mod scale;
pub mod scope;
pub mod screens;
pub mod session;
pub mod theme;

pub use app::{
    Armed, Command, Cx, HostAction, HostNotice, HostState, LambdaApp, NoticeAction, NoticeLevel,
    Overlay, PairingAction, PairingRequest, Screen, View,
};
pub use connect::{ConnectError, Connector, FoundEngine, PairingCode, SavedEngine};
pub use fake::FakeLink;
pub use link::{EngineLink, FileAnswer, FileKind, FileLink, LinkClosed, LinkState, TransferAnswer};
pub use mirror::{Mirror, Notice, Pending, Rejection};
pub use network::{NetworkLink, NetworkState};
pub use scope::ScopeGrid;
pub use session::Session;
pub use theme::{Density, DisplayScale, TouchMode};
