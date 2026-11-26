//! Hosts the Lambda engine: audio backends, Tunnel, AES67, MIDI, OSC, the WebSocket
//! server, pairing and storage paths. Remote clients use `lambda-client`, which
//! also holds the wire format that the server shares (docs/architecture.md
//! section 1). Host status and opt-in MIDI learn
//! messages use the same protocol for local and remote clients.
//!
//! | Module | Contents |
//! | --- | --- |
//! | [`clients`] | The hub that connects clients to the control loop |
//! | [`host`] | `Host`: starts the engine, the control loop and the lead thread |
//! | [`audio`] | Local device I/O through quanta-audio-io |
//! | [`paths`] | Data, show and calibration directories |
//! | [`tunnel`] | The Tunnel device, endpoints and route requests |
//! | `aes67` | AES67 I/O: PTP, SAP and the block thread (Linux) |
//! | [`server`] | The WebSocket server, TLS, pairing and the DNS-SD advertisement |
//! | [`midi`] | MIDI input and the MIDI map |
//! | [`osc`] | The OSC server |
//! | [`redundancy`] | The two engines of a protected group of Tunnel flows: in control or following |
//! | `plugins` | The plug-in supervisor: VST3 racks in Superposition's workers (Linux and macOS) |
//! | [`plugin_settings`] | Plug-in cores (Linux), the worker cap and the qualification table |
//! | [`renderers`] | Object positions to outside renderers (ADM-OSC) |
//! | [`recorder`] | The recorder and the player: virtual devices in the patch, WAV files in the data directory |
//! | [`preamp`] | Remote preamps: the backend trait, the fake device, the draft Phonon backend, the owner's push and gain compensation |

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
