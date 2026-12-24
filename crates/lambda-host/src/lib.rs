//! Hosts the Lambda engine: audio backends, Tunnel, AES67, MIDI, OSC, the WebSocket
//! server, pairing and storage paths. Remote clients use `lambda-client`, which
//! also holds the wire format that the server shares (docs/architecture.md
//! section 1). Host status and opt-in MIDI learn
//! messages use the same protocol for local and remote clients.

mod discovery;

/// Unit tests of real-time code check that it does not allocate.
#[cfg(test)]
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

#[cfg(target_os = "linux")]
pub mod aes67;

pub mod audio;
pub mod clients;
pub mod host;
pub mod midi;
pub mod osc;
pub mod paths;
pub mod plugin_settings;
#[cfg(unix)]
pub mod plugins;
pub mod preamp;
mod racks;
pub mod recorder;
pub mod redundancy;
pub mod renderers;
mod scene_sends;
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
