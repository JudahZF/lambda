//! Hosts the Lambda engine: audio backends, Tunnel, MIDI, OSC, the WebSocket
//! server, pairing and storage paths. The async runtime lives here only
//! (docs/architecture.md section 1). Host status and opt-in MIDI learn
//! messages use the same protocol for local and remote clients.
//!
//! | Module | Contents |
//! | --- | --- |
//! | [`clients`] | The hub that connects clients to the control loop |
//! | [`host`] | `Host`: starts the engine, the control loop and the lead thread |
//! | [`audio`] | Local device I/O through quanta-audio-io |
//! | [`paths`] | Data, show and calibration directories |
//! | [`tunnel`] | The Tunnel device, endpoints and route requests |
//! | [`server`] | The WebSocket server, TLS and pairing |
//! | [`remote`] | The client side of a remote engine connection |
//! | [`midi`] | MIDI input and the MIDI map |
//! | [`osc`] | The OSC server |

mod discovery;

pub mod audio;
pub mod clients;
pub mod host;
pub mod midi;
pub mod osc;
pub mod paths;
pub mod remote;
pub mod server;
pub mod tunnel;

pub use host::{
    Calibration, ClockStatus, CostSource, Host, HostConfig, HostError, HostStatus, InputStatus,
};
pub use paths::{DataDir, Paths, Settings};

/// Shared parsing of persisted host options.
pub mod options;

/// Admission budget in percent.
pub use lambda_engine::cost::BudgetPercent;
