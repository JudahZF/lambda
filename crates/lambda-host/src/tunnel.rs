//! Tunnel I/O: the engine as a Tunnel device.
//!
//! [`TunnelIo`] runs one `tunnel_device::Device` for the life of the host.
//! The device hosts two endpoints, fixed for its life:
//!
//! | Position | Endpoint | Kind | Channels |
//! | --- | --- | --- | --- |
//! | 0 | "Lambda inputs" | sink (network to engine) | [`CHANNELS`] |
//! | 1 | "Lambda outputs" | source (engine to network) | [`CHANNELS`] |
//!
//! Their IDs are made once and kept in the Tunnel directory
//! ([`Endpoints`]). The device's [`EngineApp`] runs on the Tunnel network
//! thread. That thread is the clock: one Tunnel cycle (B = 12 or 24
//! frames) is one engine block. The app converts samples between 24-bit
//! `i32` and `f32` in preallocated buffers and drives the engine's
//! [`IoSide`].
//!
//! The device lives longer than one engine. The host starts an engine with
//! [`TunnelIo::plan_config`] and gives its I/O side to [`TunnelIo::attach`].
//! When the cycle size or the system rate changes, `plan_config` changes,
//! and the host starts a new engine and attaches it. Until then the app
//! plays silence and counts the cycles that it skips.
//!
//! [`TunnelControl`] sends route requests and queries to the Tunnel master
//! as this device, for the UI.
//!
//! [`protect`] has the hooks for protected flows: the app marks the cycles
//! that the engine did not render, the control thread reads the
//! `ProtectSwitch` commands that the device accepted, and it sends
//! `ProtectSelect` to the master.

mod app;
pub(crate) mod clock;
mod control;
mod endpoints;
pub mod protect;

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use lambda_engine::plan::PlanConfig;
use lambda_engine::runtime::IoSide;
use tunnel_device::{Device, DeviceConfig, DeviceError, DeviceStatus};
pub use tunnel_host::net::Interfaces;

pub use app::{AppLink, AudioCounters, EngineApp, FrameMap};
pub use control::{Query, TunnelControl};
pub use endpoints::Endpoints;

/// The channel count of each Lambda endpoint, and of the engine's inputs
/// and outputs on Tunnel.
pub const CHANNELS: u16 = 128;

/// The position of "Lambda inputs" in the device's endpoint declarations.
pub const INPUTS: usize = 0;

/// The position of "Lambda outputs" in the device's endpoint declarations.
pub const OUTPUTS: usize = 1;

/// The name of the endpoint ID file in the Tunnel directory.
const ENDPOINTS_FILE: &str = "endpoints";

/// How to start the Tunnel device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TunnelConfig {
    /// The device name: the engine name.
    pub name: String,
    /// The network interfaces of paths A and B.
    pub interfaces: Interfaces,
}

/// The Tunnel device did not start.
#[derive(Debug, thiserror::Error)]
pub enum TunnelError {
    /// The endpoint ID file cannot be read or written.
    #[error("cannot read or write the Tunnel endpoint IDs: {0}")]
    Endpoints(#[from] io::Error),
    /// The device did not start.
    #[error(transparent)]
    Device(#[from] DeviceError),
}

/// The state of the Tunnel device and its audio app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TunnelStatus {
    /// Adoption, clock state, registration and media statistics.
    pub device: DeviceStatus,
    /// The cycles of the audio app.
    pub audio: AudioCounters,
}

/// The engine's Tunnel device. Control thread.
pub struct TunnelIo {
    /// Shared with each [`TunnelControl`], which holds a weak reference.
    device: Arc<Mutex<Device>>,
    link: AppLink,
    endpoints: Endpoints,
    switches: protect::TunnelSwitches,
    /// The control client for the master hooks, made at the first need: a
    /// client needs the system credentials, which the device has only after
    /// adoption.
    client: Option<Arc<tunnel_device::Client>>,
}

impl std::fmt::Debug for TunnelIo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TunnelIo")
            .field("endpoints", &self.endpoints)
            .finish_non_exhaustive()
    }
}

impl TunnelIo {
    /// Starts the Tunnel clock: loads or makes the endpoint IDs in `dir`,
    /// then starts the device with its state in `dir` (the data directory's
    /// `tunnel/`). No engine is attached yet: the device plays silence.
    /// A main or backup `role` makes a protected sender: the device
    /// declares protected send, is not master-capable, and its app
    /// withholds each cycle that the engine did not render. The role sets
    /// `send` while the engine may send its protected flows.
    ///
    /// # Errors
    ///
    /// The endpoint file cannot be used, or the device did not start (for
    /// example, a port cannot be bound).
    pub fn start(
        config: &TunnelConfig,
        dir: &Path,
        role: &crate::redundancy::Role,
        send: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<Self, TunnelError> {
        std::fs::create_dir_all(dir)?;
        let endpoints = Endpoints::load_or_create(&dir.join(ENDPOINTS_FILE))?;
        let mut device_config = DeviceConfig::host(&config.name, config.interfaces);
        device_config.info.model = "Lambda".into();
        device_config.info.firmware = env!("CARGO_PKG_VERSION").into();
        device_config.endpoints = endpoints.decls();
        if matches!(role, crate::redundancy::Role::Protected { .. }) {
            device_config = device_config.protected_sender();
        }
        let (app, link) = EngineApp::new(protect::withhold(role), send);
        let mut device = Device::start(device_config, dir, Box::new(app))?;
        // A new device gives its switches once; an empty channel stands in.
        let switches = device
            .take_protect_switches()
            .unwrap_or_else(|| std::sync::mpsc::channel().1);
        Ok(Self {
            device: Arc::new(Mutex::new(device)),
            link,
            endpoints,
            switches: protect::TunnelSwitches::new(switches, None),
            client: None,
        })
    }

    /// The next `ProtectSwitch` that the device accepted or that the
    /// repair found, or `None`.
    pub fn next_switch(&mut self) -> Option<protect::ProtectSwitch> {
        use protect::SwitchEvents;
        self.switches.next_switch()
    }

    /// Once a second: asks the master for the side of each protected group
    /// ([`protect::TunnelSwitches`]). Does not wait.
    pub fn check_switches(&mut self) {
        use protect::SwitchEvents;
        if self.switches.needs_client()
            && let Some(client) = self.client()
        {
            self.switches.set_client(client);
        }
        self.switches.check();
    }

    /// Asks the Tunnel master to switch `group` to `side` (ROUTE-92). It
    /// does not wait for the reply.
    ///
    /// # Errors
    ///
    /// The device is not adopted, or its client did not start.
    pub fn select(
        &mut self,
        group: std::num::NonZeroU16,
        side: protect::Side,
    ) -> Result<(), protect::SelectError> {
        use protect::ProtectSelect;
        let client = self.client().ok_or(protect::SelectError)?;
        protect::ClientSelect(client).select(group, side)
    }

    /// The control client that acts as this device, started at the first
    /// call after adoption.
    fn client(&mut self) -> Option<Arc<tunnel_device::Client>> {
        if self.client.is_none() {
            self.client = lock(&self.device).client().ok().map(Arc::new);
        }
        self.client.clone()
    }

    /// The configuration for the next engine: the system rate, the cycle
    /// size as the block and [`CHANNELS`] inputs and outputs. `None` until
    /// the device is adopted and its cycles run. When it differs from the
    /// running engine's, start a new engine with it and attach that.
    pub fn plan_config(&self) -> Option<PlanConfig> {
        self.link.plan_config(lock(&self.device).status().adoption)
    }

    /// Gives an engine's I/O side to the network thread. It replaces the
    /// attached one at the next cycle. Drops the I/O sides that the network
    /// thread gave back.
    ///
    /// # Errors
    ///
    /// The network thread has not taken the earlier I/O sides (it runs no
    /// cycles, for example before adoption): `io` comes back.
    pub fn attach(&mut self, io: IoSide) -> Result<(), IoSide> {
        self.link.attach(io)
    }

    /// The device and audio state now.
    pub fn status(&self) -> TunnelStatus {
        TunnelStatus {
            device: lock(&self.device).status(),
            audio: self.link.counters(),
        }
    }

    /// The IDs of "Lambda inputs" and "Lambda outputs".
    pub fn endpoints(&self) -> Endpoints {
        self.endpoints
    }

    /// The map from presentation time to the attached engine's input
    /// frames.
    pub fn frame_map(&self) -> FrameMap {
        self.link.frame_map()
    }

    /// The device's port to the product channel. `Some` once.
    pub fn take_product_port(&mut self) -> Option<tunnel_host::product::port::ProductPort> {
        lock(&self.device).take_product_port()
    }

    /// A control for the UI. It acts as this device (Tunnel CTL-12) and reads
    /// its status while the device runs.
    ///
    /// # Errors
    ///
    /// [`DeviceError::NotAdopted`], or the client did not start.
    pub fn control(&self) -> Result<TunnelControl, DeviceError> {
        let client = lock(&self.device).client()?;
        Ok(TunnelControl::new(client, self.endpoints)
            .with_status(Arc::downgrade(&self.device), self.link.shared()))
    }
}

/// Sums cumulative counters of the Lambda input flows.
pub fn receive_counters(flows: &[tunnel_types::RxStats]) -> lambda_protocol::TunnelCounters {
    flows.iter().fold(
        lambda_protocol::TunnelCounters { late: 0, lost: 0 },
        |mut total, flow| {
            total.late = total.late.saturating_add(flow.late);
            total.lost = total.lost.saturating_add(flow.lost);
            total
        },
    )
}

/// Locks the device. A panic while it was locked left no broken state:
/// the device has its own threads.
fn lock(device: &Mutex<Device>) -> std::sync::MutexGuard<'_, Device> {
    device.lock().unwrap_or_else(PoisonError::into_inner)
}
