//! `Host`: starts one engine with its clock, the control loop and the DSP
//! lead thread, and restarts them when the clock fails or changes.
//!
//! # Threads
//!
//! - The control thread runs [`EngineControl`] and the client [`Inbox`].
//!   It answers each request, then sends the ordered `out` list, calls
//!   [`EngineControl::tick`] every [`TICK`], and checks the clock every
//!   [`CHECK_INTERVAL`].
//! - The lead thread runs [`Lead::run`] at the helpers' real-time priority
//!   and joins the device workgroup, if there is one.
//! - The clock's I/O thread (the device callback, the Tunnel network
//!   thread or the AES67 block thread) runs the engine's I/O side.
//! - The MIDI and OSC workers ([`MidiPorts`], [`OscServer`]) are clients
//!   of the hub. The control thread owns them: it starts MIDI on the
//!   inputs and outputs in the settings and reconnects them every
//!   [`RECONNECT_INTERVAL`], and starts or restarts OSC when the show's OSC
//!   settings change. Both send feedback from their own threads.
//! - A `HostRequest::Devices` lists the devices on a short-lived thread, so
//!   the control thread does not wait for the device layer. The plug-in
//!   supervisor scans on its own thread.
//!
//! # Host requests
//!
//! The control thread answers `Request::Host` itself, before the
//! redundancy role and the engine, also while the engine is down and while
//! the role follows. A settings change is checked as the command line
//! checks it ([`crate::options::change`]), saved, then applied: MIDI ports
//! open again at once; a change that the running clock uses starts a new
//! session, as [`Host::restart`] does. A new device list goes to the
//! engine, which sends new capabilities when the backends changed.
//!
//! # Sessions
//!
//! One engine run is a session. The host stops the session and starts a
//! new one with the current show when the clock fails, the device changes
//! its block size, the show selects another clock or another rate
//! ([`EngineControl::restart`]), or [`Host::restart`] asks for it. If the
//! clock cannot open, or runs at another rate than the show, the session
//! runs without a clock at the show's rate: clients can still edit the
//! show, and the host tries the clock again every [`CHECK_INTERVAL`]. An
//! empty show takes the rate of the clock. Clockless sessions use zero DSP
//! cost: only structural caps apply. Opening a clock checks the measured
//! budget. An over-budget show plays with a warning. Other failures run silence and report
//! `unadmitted`. Every new session has a new run ID; attached clients get a
//! new engine hello and capabilities and must subscribe again.
//!
//! # DSP faults
//!
//! A panic in a DSP task stops the lead. The engine stays down for
//! [`FAULT_BACKOFF`], doubled at each later fault up to
//! [`FAULT_BACKOFF_MAX`], then restarts. A fault more than
//! [`FAULT_WINDOW`] after the last one starts again at [`FAULT_BACKOFF`].
//! After [`FAULT_LIMIT`] faults within [`FAULT_WINDOW`], the engine stays
//! down until [`Host::restart`]. [`HostStatus::fault`] tells why. Clients
//! receive a protocol host report after each hello and when it changes,
//! including while the engine is down. MIDI learn uses protocol messages
//! only for clients whose current subscription enables MIDI.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::num::NonZeroU16;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_engine::control::{ClientId, Origin, Outgoing, QueuedSend};
use lambda_engine::cost::{self, BudgetPercent, CostModel, Policy, WorkerChoice};
use lambda_engine::exec::{self, PoolConfig, Priority, RealTime};
use lambda_engine::plan::{BlockFrames, PlanConfig};
use lambda_engine::runtime::Lead;
use lambda_engine::store::{ShowStore, StoreError};
use lambda_engine::{DEFAULT_HISTORY, EngineConfig, EngineControl, StartError};
use lambda_model::{
    ClockSource, Edit, MidiPattern, OscSettings, PluginPlatform, PreampId, PreampValue, SampleRate,
    Show, ShowId, Starter,
};
use lambda_protocol::{
    Aes67Report, BudgetBasis, ClientMessage, ClockReport, EngineMessage, Failure, HostChange,
    HostEffect, HostFault, HostReport, HostRequest, HostSettings, InputReport, PROTOCOL_VERSION,
    PluginRequest, PtpState, RecorderState, Refusal, RefusalReason, Request, RequestId, Response,
    RunId, ShowRecovery, StreamReport, StreamState,
};
use quanta_audio_io::{DeviceInfo, Workgroup};

use crate::audio::{self, Clock, ClockCounters, ClockError, ClockInfo, DeviceClock, Hooks};
use crate::clients::{ClientHandle, Hub, Inbound, Inbox};
use crate::midi::{LEARN_CAPACITY, MidiError, MidiEvent, MidiPorts, RECONNECT_INTERVAL};
use crate::osc::{OscError, OscServer};
use crate::paths::{self, DataDir, Paths, PathsError, Settings};
use crate::preamp::{BackendKey, Drivers, FakePreamps, Preamps};
use crate::racks::{Editors, PluginSide};
use crate::recorder::{ENGINE_IO, Recorder};
use crate::redundancy::{Health, Redundancy};
use crate::renderers::Renderers;
use crate::tunnel::clock::TunnelClock;
use crate::tunnel::{TunnelConfig, TunnelControl, TunnelIo};

/// The host's AES67 I/O, while the show clock is AES67 (Linux only).
#[cfg(target_os = "linux")]
type Aes67Slot = Option<Arc<Mutex<crate::aes67::Aes67Io>>>;
#[cfg(not(target_os = "linux"))]
type Aes67Slot = Option<std::convert::Infallible>;

/// How often the control loop calls [`EngineControl::tick`].
pub const TICK: Duration = Duration::from_millis(5);

/// How often the control loop checks the clock and the lead.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// The first delay before an engine restart after a DSP fault.
pub const FAULT_BACKOFF: Duration = Duration::from_secs(1);

/// The longest delay before an engine restart after a DSP fault.
pub const FAULT_BACKOFF_MAX: Duration = Duration::from_secs(30);

/// DSP faults within [`FAULT_WINDOW`] after which the engine stays down.
pub const FAULT_LIMIT: usize = 3;

/// The time window of [`FAULT_LIMIT`].
pub const FAULT_WINDOW: Duration = Duration::from_mins(1);

/// The block of a session without a clock and without an earlier live
/// block.
const CLOCKLESS_BLOCK: BlockFrames = match BlockFrames::new(audio::DEFAULT_FRAMES) {
    Some(block) => block,
    None => panic!("the requested block size is valid"),
};

/// The minimum interval between MIDI learn messages for the same pattern.
const MIDI_LEARN_INTERVAL: Duration = Duration::from_millis(250);

/// When the host measures the cost model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Calibration {
    /// Use the stored table for this machine, rate, block and pool size;
    /// measure and store one if there is none.
    #[default]
    IfMissing,
    /// Measure and store a new table at every clock start.
    Always,
    /// Never measure. Use a stored table, else the built-in estimate, which
    /// is 6 to 10 times too pessimistic. For tests, not for shows.
    Never,
}

/// How to start a host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostConfig {
    /// The data directory.
    pub data: DataDir,
    /// When to measure the cost model.
    pub calibration: Calibration,
    /// The plug-in helper directory (`plugins::helper_dir`, Linux and
    /// macOS). With it the host starts the plug-in supervisor and runs
    /// racks; without it a plug-in is a placeholder. Ignored on other
    /// systems.
    pub plugins: Option<std::path::PathBuf>,
    /// The native VST3 folders that the plug-in scan visits. `None`: the
    /// system's standard folders. Tests and measurement runs set it, so
    /// that a scan sees only their plug-ins.
    pub vst3_folders: Option<Vec<std::path::PathBuf>>,
    /// Measurement only: the cap on each rack's window
    /// (`plugins::SupervisorConfig::window_cap`). `None` in a product.
    pub rack_window_cap: Option<Duration>,
    /// Development and tests only: a fake preamp device as the preamp
    /// backend (`--fake-preamps N`). `None`: no preamp backend.
    pub fake_preamps: Option<FakePreamps>,
    /// Development only (`--phonon-draft`): on the Tunnel clock, the
    /// Phonon preamp backend against the draft schema
    /// ([`crate::preamp::PhononDraft`]). It runs beside the fake device
    /// and the preamp drivers.
    pub phonon_draft: bool,
    /// Tests only: the preamp driver supervisor's times (silence, Offline,
    /// the restart back-off and window, the stop wait) run this many times
    /// faster. 0 and 1: real time.
    pub driver_time_scale: u32,
}

/// Where the cost model of the running engine comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CostSource {
    /// A stored table of this machine.
    Stored,
    /// Measured at this start, then stored.
    Measured,
    /// The built-in estimate.
    Estimate,
    /// No clock: only structural limits apply until a clock opens.
    Clockless,
}

/// The state of the clock.
#[derive(Clone, Debug)]
pub enum ClockStatus {
    /// The clock runs the engine.
    Running(ClockInfo),
    /// The clock did not open. The engine runs without audio and the host
    /// tries again every [`CHECK_INTERVAL`].
    Waiting {
        /// The clock that the show selects.
        source: ClockSource,
        /// Why it did not open.
        error: Arc<ClockError>,
    },
}

/// The state of the MIDI or the OSC input.
#[derive(Debug)]
pub enum InputStatus<E> {
    /// Off: the settings name no MIDI input, or the show has OSC off.
    Off,
    /// The input runs.
    Running,
    /// The input did not start, its worker stopped, or a MIDI input is
    /// missing (the host tries again every [`RECONNECT_INTERVAL`]).
    Failed(Arc<E>),
}

impl<E> Clone for InputStatus<E> {
    fn clone(&self) -> Self {
        match self {
            Self::Off => Self::Off,
            Self::Running => Self::Running,
            Self::Failed(error) => Self::Failed(Arc::clone(error)),
        }
    }
}

/// What the host runs now.
#[derive(Clone, Debug)]
pub struct HostStatus {
    /// The clock.
    pub clock: ClockStatus,
    /// The run ID of the engine.
    pub run: RunId,
    /// Engine restarts since the host started.
    pub restarts: u64,
    /// The engine's rate, block size and I/O channels.
    pub plan: PlanConfig,
    /// The declared engine latency, in frames.
    pub latency: u32,
    /// The DSP pool size, with the lead.
    pub workers: u16,
    /// The priority of the lead thread.
    pub lead: Priority,
    /// The priority of each pool helper.
    pub helpers: Vec<Priority>,
    /// Where the cost model comes from.
    pub costs: CostSource,
    /// The clock counters, read about once a second.
    pub counters: ClockCounters,
    /// Why the engine is down: a start failure or a DSP fault.
    pub fault: Option<Arc<HostError>>,
    /// Why the stored show cannot run on this device. Audio is silent.
    pub unadmitted: Option<Vec<lambda_protocol::Reason>>,
    /// The MIDI ports: the first failure of an input or an output.
    pub midi: InputStatus<MidiError>,
    /// Each unit of the Mackie Control surface, left to right. Empty: the
    /// settings name none.
    pub surface: Vec<lambda_protocol::SurfaceState>,
    /// The OSC input.
    pub osc: InputStatus<OscError>,
    /// The AES67 state, while the show clock is AES67.
    pub aes67: Option<Aes67Report>,
    /// The redundancy role and its state. None on a standalone engine.
    pub redundancy: Option<lambda_protocol::RedundancyReport>,
    /// The plug-in racks and their counters, read at each check.
    pub racks: Vec<lambda_protocol::RackReport>,
    /// The Windows plug-in VM, read at each check. None on a host without a VM.
    pub vm: Option<lambda_protocol::VmReport>,
    /// Why plug-ins do not run, in words. None: they run, or the host runs
    /// no plug-ins.
    pub plugins: Option<String>,
    /// The preamp targets that the backends know, and their true state.
    pub preamps: Vec<lambda_protocol::PreampReport>,
    /// The installed preamp driver packages and their state.
    pub drivers: Vec<lambda_protocol::DriverReport>,
    /// The gain compensation offsets of the engine inputs, and the late
    /// compensations of the running engine.
    pub compensation: Option<lambda_protocol::CompensationReport>,
    /// What the host sent to each object renderer of the show.
    pub renderers: Vec<lambda_protocol::RendererReport>,
    /// The stored running show did not load at the start, until a client
    /// dismisses it.
    pub recovery: Option<ShowRecovery>,
    /// The last ramped recall did not apply all of its end values
    /// ([`lambda_engine::control::EngineControl::recall_fault`]).
    pub recall: Option<lambda_protocol::RecallFault>,
}

impl HostStatus {
    /// The protocol fields. Clients adjust DSP retry to the time left when sending.
    fn report(&self) -> HostReport {
        let clock = match &self.clock {
            ClockStatus::Running(_) => ClockReport::Running,
            ClockStatus::Waiting { error, .. } => ClockReport::Waiting(error.to_string()),
        };
        let fault = self.fault.as_deref().map(|error| match error {
            HostError::DspFault { retry } => HostFault::Dsp {
                retry_ms: u32::try_from(retry.as_millis()).unwrap_or(u32::MAX),
            },
            HostError::DspHalted => HostFault::DspHalted,
            error => HostFault::Start(error.to_string()),
        });
        HostReport {
            clock,
            fault,
            unadmitted: self.unadmitted.clone().unwrap_or_default(),
            midi: self.midi.report(),
            surface: self.surface.clone(),
            osc: self.osc.report(),
            aes67: self.aes67.clone(),
            racks: self.racks.clone(),
            redundancy: self.redundancy.clone(),
            vm: self.vm.clone(),
            plugins: self.plugins.clone(),
            devices: match &self.clock {
                ClockStatus::Running(info) => info.devices.clone(),
                ClockStatus::Waiting { .. } => None,
            },
            preamps: self.preamps.clone(),
            compensation: self.compensation.clone(),
            renderers: self.renderers.clone(),
            drivers: self.drivers.clone(),
            recovery: self.recovery.clone(),
            recall: self.recall.clone(),
        }
    }
}

impl<E: std::fmt::Display> InputStatus<E> {
    fn report(&self) -> InputReport {
        match self {
            Self::Off => InputReport::Off,
            Self::Running => InputReport::Running,
            Self::Failed(error) => InputReport::Failed(error.to_string()),
        }
    }
}

/// The host or its engine did not start, or the engine stopped.
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    /// The data directory or the settings failed.
    #[error(transparent)]
    Paths(#[from] PathsError),
    /// The show store failed.
    #[error("the show store failed: {0}")]
    Store(#[from] StoreError),
    /// The engine did not start.
    #[error("the engine did not start: {0}")]
    Engine(#[from] StartError),
    /// The calibration pool did not start.
    #[error("calibration did not start: {0}")]
    Calibration(exec::StartError),
    /// A host thread did not start.
    #[error("a host thread did not start: {0}")]
    Thread(#[from] std::io::Error),
    /// A DSP task panicked. The engine restarts after `retry`.
    #[error("a DSP task failed; the engine restarts in {} s", .retry.as_secs())]
    DspFault {
        /// The delay before the restart.
        retry: Duration,
    },
    /// DSP tasks panicked [`FAULT_LIMIT`] times within [`FAULT_WINDOW`].
    /// The engine stays down until [`Host::restart`].
    #[error(
        "a DSP task failed {FAULT_LIMIT} times within {} s; the engine stays down until a manual restart",
        FAULT_WINDOW.as_secs()
    )]
    DspHalted,
}

/// A running engine host.
///
/// Dropping it shuts it down as [`Host::shutdown`] does.
pub struct Host {
    hub: Hub,
    status: Arc<Mutex<HostStatus>>,
    stop: Arc<AtomicBool>,
    restart: Arc<AtomicBool>,
    heartbeat: Arc<AtomicU64>,
    control: Option<JoinHandle<()>>,
    paths: Paths,
    settings: Settings,
    tunnel: Arc<Mutex<Option<Arc<Mutex<TunnelIo>>>>>,
    #[cfg(unix)]
    plugins: Option<crate::plugins::Plugins>,
}

impl Host {
    /// Starts the host: opens the data directory and the settings, loads
    /// the running show (or makes an empty show on the default device),
    /// opens the show's clock, loads or measures the
    /// cost model, starts the engine, the lead thread and the control
    /// thread, starts the MIDI inputs and OSC, and starts the clock.
    ///
    /// A clock that does not open is not an error: the engine runs without
    /// audio and the host tries again every [`CHECK_INTERVAL`]. Nor is a
    /// running show that does not load: the host runs the newest autosave
    /// generation that loads, or a new show, and reports it
    /// ([`HostStatus::recovery`], [`ShowStore::recover_running`]).
    ///
    /// # Errors
    ///
    /// The data directory or the settings cannot be read, calibration or
    /// the engine did not start, or a thread did not start.
    #[allow(clippy::too_many_lines, reason = "one part per host thread and state")]
    pub fn start(config: HostConfig) -> Result<Self, HostError> {
        let HostConfig {
            data,
            calibration,
            plugins,
            vst3_folders,
            rack_window_cap,
            fake_preamps,
            phonon_draft,
            driver_time_scale,
        } = config;
        let paths = Paths::open(&data)?;
        let settings = Settings::load(&paths)?;
        let plugins = PluginSide::start(plugins, vst3_folders, rack_window_cap, &paths)?;
        let store = ShowStore::open(paths.shows())?;
        let (show, recovery) = store.recover_running();
        let show = show.unwrap_or_else(new_show);
        if recovery.is_some() {
            // The show that runs is the running show from now on, so the
            // next start loads it and does not recover again. A failure
            // here leaves it to the first autosave.
            let _ = store.write_autosave(&show, false, &mut std::collections::HashSet::new());
        }
        let recovery = recovery.map(|recovery| ShowRecovery {
            reason: recovery.error.to_string(),
            moved: (recovery.moved.iter())
                .map(|path| path.display().to_string())
                .collect(),
            generation: recovery.generation,
            lost_scenes: recovery.lost_scenes,
        });
        let tunnel = Arc::new(Mutex::new(None));
        let send = Arc::new(AtomicBool::new(false));
        let redundancy = Redundancy::new(
            &settings,
            &paths,
            crate::redundancy::Master {
                switches: Box::new(crate::tunnel::protect::DeviceSwitches(Arc::clone(&tunnel))),
                select: Box::new(crate::tunnel::protect::DeviceSelect(Arc::clone(&tunnel))),
            },
            Arc::clone(&send),
            Instant::now(),
        );
        let mut context = Context {
            paths: paths.clone(),
            settings: settings.clone(),
            store,
            calibration,
            pool: settings
                .workers
                .unwrap_or_else(|| pool_size(plugins.running())),
            last_live: None,
            tunnel: Arc::clone(&tunnel),
            send,
            aes67: None,
            plugins,
            devices: Vec::new(),
            recorder: Recorder::start(paths.root())?,
            measure_again: false,
        };
        #[cfg(unix)]
        let plugins = context.plugins.handle();
        let editors = context.plugins.editors();
        let clock = context.open_clock(&show);
        let session = Session::start(&mut context, show, clock, 0)?;
        let (hub, inbox) = Inbox::new();
        // The window stream's answers go out as soon as they are ready.
        #[cfg(unix)]
        if let Some(stream) = (plugins.as_ref()).and_then(crate::plugins::Plugins::stream) {
            stream.wake_with(hub.waker());
        }
        let (learn_tx, learn) = mpsc::sync_channel(LEARN_CAPACITY);
        let mut inputs = Inputs::start(hub.clone(), &settings, learn_tx);
        inputs.follow(session.control.show().osc);
        let mut status = inputs.report(&session.status);
        status.redundancy = redundancy.report();
        status.recovery.clone_from(&recovery);
        let report = status.report();
        let status = Arc::new(Mutex::new(status));
        let stop = Arc::new(AtomicBool::new(false));
        let restart = Arc::new(AtomicBool::new(false));
        let heartbeat = Arc::new(AtomicU64::new(0));
        let control = ControlLoop {
            inputs,
            context,
            clients: Clients {
                inbox,
                greeted: HashSet::new(),
                midi: HashSet::new(),
                report,
                retry: None,
                recorder: None,
                pending: Vec::new(),
                out: Vec::new(),
                editors,
                phantom: Vec::new(),
            },
            status: Arc::clone(&status),
            stop: Arc::clone(&stop),
            manual: Arc::clone(&restart),
            heartbeat: Arc::clone(&heartbeat),
            restarts: 0,
            faults: Faults::default(),
            learn,
            learned: HashMap::new(),
            redundancy,
            recovery,
            devices: DeviceList::default(),
            scans: Vec::new(),
            phonon_draft: phonon_draft.then(Weak::new),
            preamps: Preamps::new(
                (fake_preamps.into_iter())
                    .map(|fake| {
                        (
                            BackendKey::Fake,
                            Box::new(fake) as Box<dyn crate::preamp::PreampBackend>,
                        )
                    })
                    .collect(),
            ),
            drivers: Drivers::new(paths.root(), driver_time_scale),
            routed: HashMap::new(),
        };
        let control = thread::Builder::new()
            .name("lambda-control".into())
            .spawn(move || control.run(session))?;
        Ok(Self {
            hub,
            status,
            stop,
            restart,
            heartbeat,
            control: Some(control),
            paths,
            settings,
            tunnel,
            #[cfg(unix)]
            plugins,
        })
    }

    /// The plug-in supervisor, if [`HostConfig::plugins`] started one.
    #[cfg(unix)]
    pub fn plugins(&self) -> Option<&crate::plugins::Plugins> {
        self.plugins.as_ref()
    }

    /// Attaches an in-process client, for the desktop UI.
    pub fn attach(&self) -> ClientHandle {
        self.hub.attach()
    }

    /// The client hub, for the WebSocket server.
    pub fn hub(&self) -> Hub {
        self.hub.clone()
    }

    /// What the host runs now.
    pub fn status(&self) -> HostStatus {
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The number of control loop passes so far. A pass takes at most
    /// [`TICK`] while it waits, but a session start can take seconds when it
    /// measures a cost table. A count that stops for longer means the control
    /// thread is stuck. `lambda-engine serve` sends the systemd watchdog
    /// keep-alive only while it moves.
    pub fn heartbeat(&self) -> u64 {
        self.heartbeat.load(Ordering::Relaxed)
    }

    /// Starts a new engine session at the next control loop pass, and
    /// forgets earlier DSP faults. Use it when the engine stays down after
    /// repeated faults ([`HostError::DspHalted`]).
    pub fn restart(&self) {
        self.restart.store(true, Ordering::Release);
    }

    /// A route control for the host's Tunnel device, once it is adopted.
    ///
    /// # Errors
    /// Tunnel is disabled, waiting for adoption, or its client did not start.
    pub fn tunnel_control(&self) -> Result<TunnelControl, ClockError> {
        let tunnel = self.tunnel.lock().unwrap_or_else(PoisonError::into_inner);
        let tunnel = tunnel.as_ref().ok_or(ClockError::TunnelUnavailable)?;
        tunnel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .control()
            .map_err(|error| ClockError::Tunnel(crate::tunnel::TunnelError::Device(error)))
    }

    /// The data directory paths.
    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    /// The host settings at start.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Stops the control loop, flushes the show to the store, stops the
    /// engine and the clock, and joins the threads.
    pub fn shutdown(mut self) {
        self.stop_threads();
    }

    fn stop_threads(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(control) = self.control.take() {
            // A panic on the control thread has already stopped it.
            let _ = control.join();
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop_threads();
    }
}

/// The facts that stay the same across sessions.
struct Context {
    paths: Paths,
    settings: Settings,
    store: ShowStore,
    calibration: Calibration,
    pool: NonZeroU16,
    last_live: Option<PlanConfig>,
    tunnel: Arc<Mutex<Option<Arc<Mutex<TunnelIo>>>>>,
    /// True while the role lets the engine send its protected Tunnel flows.
    send: Arc<AtomicBool>,
    /// Started by the first AES67 session; stopped when a session uses
    /// another clock.
    aes67: Aes67Slot,
    /// The plug-in supervisor, if the host runs racks.
    plugins: PluginSide,
    /// The local devices at the last listing.
    devices: Vec<DeviceInfo>,
    /// The recorder and the player, across sessions.
    recorder: Recorder,
    /// True when the next session with a clock measures a new cost table
    /// ([`HostRequest::MeasureCosts`]), whatever [`Calibration`] says.
    measure_again: bool,
}

/// Lists the MIDI inputs that exist, for a settings read.
#[cfg(not(test))]
const MIDI_PORTS: fn() -> Result<Vec<String>, MidiError> = crate::midi::input_ports;

/// Unit tests list one input and never open the ALSA sequencer.
#[cfg(test)]
const MIDI_PORTS: fn() -> Result<Vec<String>, MidiError> = || Ok(vec!["Test input".into()]);

/// Lists the MIDI outputs that exist, for a settings read.
#[cfg(not(test))]
const MIDI_OUTPUTS: fn() -> Result<Vec<String>, MidiError> = crate::midi::output_ports;

/// Unit tests list one output and never open the ALSA sequencer.
#[cfg(test)]
const MIDI_OUTPUTS: fn() -> Result<Vec<String>, MidiError> = || Ok(vec!["Test output".into()]);

impl Context {
    /// The configured audio backends advertised to clients. The device
    /// that `open` runs names its channels.
    fn backends(&self, open: Option<&ClockInfo>) -> Vec<lambda_protocol::Backend> {
        let mut backends = audio::backends(&self.devices, open);
        let network = |kind, name: &str, channels| lambda_protocol::Backend {
            kind,
            inputs: channels,
            outputs: channels,
            name: name.into(),
            input_names: Vec::new(),
            output_names: Vec::new(),
        };
        if self.settings.tunnel_interfaces.is_some() {
            backends.push(network(
                lambda_protocol::BackendKind::Tunnel,
                "Tunnel",
                crate::tunnel::CHANNELS,
            ));
        }
        if cfg!(target_os = "linux") && self.settings.aes67_interface.is_some() {
            backends.push(network(
                lambda_protocol::BackendKind::Aes67,
                "AES67",
                lambda_model::AES67_CHANNELS,
            ));
        }
        backends
    }

    /// The settings as clients read them, for a show on `clock`.
    fn host_settings(&self, clock: &ClockSource) -> HostSettings {
        let settings = &self.settings;
        let text = |interface: tunnel_types::Interface| {
            format!("{}/{}", interface.address, interface.prefix)
        };
        let frames = |frames: u32| u16::try_from(frames).unwrap_or(u16::MAX);
        let blocks = match clock {
            ClockSource::Local(uid) => self
                .devices
                .iter()
                .find(|device| device.uid == *uid)
                .and_then(|device| device.buffer_sizes)
                .map(|range| (frames(range.minimum), frames(range.maximum))),
            ClockSource::Tunnel | ClockSource::Aes67 { .. } => None,
        };
        HostSettings {
            name: settings.name.clone(),
            block: settings.block.get(),
            blocks,
            midi_inputs: settings.midi_inputs.clone(),
            midi_available: MIDI_PORTS().ok(),
            tunnel_interfaces: settings
                .tunnel_interfaces
                .map(|paths| std::iter::once(paths.a).chain(paths.b).map(text).collect())
                .unwrap_or_default(),
            aes67_interface: settings.aes67_interface.map(text),
            aes67_master: settings.aes67_master,
            workers: settings.workers,
            budget: settings.budget_percent.map(BudgetPercent::get),
            midi_outputs: settings.midi_outputs.clone(),
            midi_outputs_available: MIDI_OUTPUTS().ok(),
            surface: settings.surface.clone(),
            plugins: self
                .plugins
                .settings()
                .map(crate::plugin_settings::PluginSettings::limits),
            preamp_owner: settings.preamp_owner.clone(),
            devices: settings
                .devices
                .iter()
                .map(|device| lambda_protocol::ExtraDevice {
                    uid: device.uid.clone(),
                    name: device.name.clone(),
                    inputs: device.inputs,
                    outputs: device.outputs,
                    present: self.devices.iter().any(|listed| listed.uid == device.uid),
                })
                .collect(),
            drivers: settings.drivers.clone(),
        }
    }

    /// Opens or reuses the show clock. One Tunnel device spans all sessions.
    ///
    /// # Errors
    ///
    /// The clock did not open, or it runs at another rate than a show that
    /// is not empty.
    fn open_clock(&mut self, show: &Show) -> Result<Box<dyn Clock>, ClockError> {
        let clock = self.open_source(show)?;
        let rate = clock.info().rate;
        if rate != show.rate && !takes_clock_rate(show) {
            return Err(ClockError::RateMismatch {
                clock: rate,
                show: show.rate,
            });
        }
        Ok(clock)
    }

    fn open_source(&mut self, show: &Show) -> Result<Box<dyn Clock>, ClockError> {
        if !matches!(show.clock, ClockSource::Aes67 { .. }) {
            // Stops PTP and SAP, and deletes the announcements.
            self.aes67 = None;
        }
        match &show.clock {
            ClockSource::Local(name) => Ok(Box::new(DeviceClock::open(
                name,
                show.rate,
                self.settings.block,
                &self.settings.devices,
            )?)),
            ClockSource::Tunnel => {
                let interfaces = self
                    .settings
                    .tunnel_interfaces
                    .ok_or(ClockError::TunnelUnavailable)?;
                let mut slot = self.tunnel.lock().unwrap_or_else(PoisonError::into_inner);
                if slot.is_none() {
                    let io = TunnelIo::start(
                        &TunnelConfig {
                            name: self.settings.name.clone(),
                            interfaces,
                        },
                        self.paths.tunnel(),
                        &self.settings.role,
                        Arc::clone(&self.send),
                    )?;
                    *slot = Some(Arc::new(Mutex::new(io)));
                }
                let io = slot.as_ref().ok_or(ClockError::TunnelWaiting)?;
                Ok(Box::new(TunnelClock::open(Arc::clone(io))?))
            }
            ClockSource::Aes67 { domain } => self.open_aes67(show.rate, *domain),
        }
    }

    /// Opens the AES67 clock at the show's rate. One AES67 I/O spans the
    /// AES67 sessions; it follows the show's domain.
    #[cfg(target_os = "linux")]
    fn open_aes67(
        &mut self,
        rate: SampleRate,
        domain: lambda_model::PtpDomain,
    ) -> Result<Box<dyn Clock>, ClockError> {
        use crate::aes67::{Aes67Config, Aes67Io, clock::Aes67Clock};
        let interface = self
            .settings
            .aes67_interface
            .ok_or(ClockError::Aes67Unavailable)?;
        let io = if let Some(io) = &self.aes67 {
            Arc::clone(io)
        } else {
            let config = Aes67Config {
                engine: self.settings.engine,
                interface,
                master: self.settings.aes67_master,
            };
            let io = Arc::new(Mutex::new(Aes67Io::start(config, domain)?));
            self.aes67 = Some(Arc::clone(&io));
            io
        };
        io.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set_domain(domain);
        Ok(Box::new(Aes67Clock::open(io, rate, domain)))
    }

    #[cfg(not(target_os = "linux"))]
    #[expect(clippy::unused_self, reason = "the Linux version keeps the AES67 I/O")]
    fn open_aes67(
        &mut self,
        _rate: SampleRate,
        _domain: lambda_model::PtpDomain,
    ) -> Result<Box<dyn Clock>, ClockError> {
        Err(ClockError::Aes67Unsupported)
    }

    /// The AES67 report of `show`: from the AES67 I/O, which first makes
    /// its streams match the show and gives the telemetry to `control`;
    /// else every stream waits.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(clippy::unused_self, reason = "only Linux has AES67 I/O")
    )]
    fn follow_aes67(&self, control: &mut EngineControl, rate: SampleRate) -> Aes67Report {
        #[cfg(target_os = "linux")]
        if let Some(io) = &self.aes67 {
            let (report, telemetry) = io
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .update(control.show(), rate);
            control.set_aes67_telemetry(telemetry);
            return report;
        }
        let _ = rate;
        let aes67 = &control.show().aes67;
        Aes67Report {
            ptp: PtpState::Unlocked,
            grandmaster: None,
            found: Vec::new(),
            streams: aes67
                .receives
                .iter()
                .map(|receive| receive.id)
                .chain(aes67.sends.iter().map(|send| send.id))
                .map(|stream| StreamReport {
                    stream,
                    state: StreamState::Waiting,
                })
                .collect(),
        }
    }

    /// The cost model for `plan`. With a clock (`live`), it measures and
    /// stores a table as [`Calibration`] says, or when `measure_again` is
    /// set (it clears it). Without one, it never measures.
    fn costs(
        &mut self,
        plan: PlanConfig,
        realtime: Option<RealTime>,
        live: bool,
    ) -> Result<(CostModel, CostSource), HostError> {
        let again = std::mem::take(&mut self.measure_again);
        if !live {
            return Ok((
                CostModel::free(plan.rate, plan.block),
                CostSource::Clockless,
            ));
        }
        let path = self
            .paths
            .calibration_table(plan.rate, plan.block, self.pool.get());
        let stored = load_calibration(&path, plan);
        let measure = again
            || match self.calibration {
                Calibration::IfMissing => stored.is_none(),
                Calibration::Always => true,
                Calibration::Never => false,
            };
        if measure {
            let model = calibrate(plan, self.pool, realtime)?;
            paths::write_atomic(&path, &model.encode())?;
            return Ok((model, CostSource::Measured));
        }
        Ok(match stored {
            Some(model) => (model, CostSource::Stored),
            None => (
                CostModel::estimate(plan.rate, plan.block),
                CostSource::Estimate,
            ),
        })
    }
}

/// One engine run: its control side, its lead thread and its clock.
struct Session {
    control: EngineControl,
    lead: Option<JoinHandle<()>>,
    clock: Option<Box<dyn Clock>>,
    /// The clock source of the show at start.
    source: ClockSource,
    status: HostStatus,
}

/// What a session check found.
enum Verdict {
    /// Keep the session.
    Keep,
    /// Start a new session, with this clock if it is already open.
    Restart(Option<Box<dyn Clock>>),
    /// The lead stopped: a DSP task panicked.
    Fault,
}

impl Session {
    /// Starts an engine for `show` on `clock`, or without a clock at the
    /// show's rate if it did not open. An empty show takes the clock's
    /// rate: nothing in it depends on the rate.
    #[allow(clippy::too_many_lines, reason = "one field per status value")]
    fn start(
        context: &mut Context,
        mut show: Show,
        clock: Result<Box<dyn Clock>, ClockError>,
        restarts: u64,
    ) -> Result<Self, HostError> {
        let source = show.clock.clone();
        let (plan, mut clock, clock_status) = match clock {
            Ok(clock) => {
                let info = clock.info();
                if takes_clock_rate(&show) {
                    show.rate = info.rate;
                }
                let plan = PlanConfig {
                    rate: info.rate,
                    block: info.block,
                    io: ENGINE_IO,
                };
                let status = ClockStatus::Running(info.clone());
                (plan, Some(clock), status)
            }
            Err(error) => {
                let plan = clockless_plan(&show, context.last_live);
                let status = ClockStatus::Waiting {
                    source: source.clone(),
                    error: Arc::new(error),
                };
                (plan, None, status)
            }
        };
        let realtime = clock
            .as_ref()
            .and_then(|clock| clock.info().worker_realtime());
        let workgroup = clock.as_ref().and_then(|clock| clock.workgroup());
        let (costs, cost_source) = context.costs(plan, realtime, clock.is_some())?;
        context.devices = quanta_audio_io::enumerate_devices().unwrap_or_default();
        let config = EngineConfig {
            engine: context.settings.engine,
            plan,
            // Windows plug-ins run under Wine, on Linux only. Elsewhere they
            // are placeholders.
            fx: lambda_engine::FxKinds::default()
                .with_platform(PluginPlatform::Windows, cfg!(target_os = "linux")),
            aes67: cfg!(target_os = "linux"),
            policy: Policy {
                pool: context.pool,
                workers: WorkerChoice::Fewest,
                budget: context
                    .settings
                    .budget_percent
                    .unwrap_or(BudgetPercent::DEFAULT),
            },
            realtime,
            costs,
            backends: context.backends(clock.as_ref().map(|clock| clock.info())),
            store: Some(context.store.clone()),
            history: DEFAULT_HISTORY,
            racks: context.plugins.racks(),
        };
        let hooks = Hooks {
            workgroup: workgroup.clone(),
            avoid: context.plugins.cores(),
        };
        let mut engine = lambda_engine::start(config, show, hooks)?;
        if clock.is_some() {
            engine.lead.set_virtual(context.recorder.attach(plan));
        } else {
            context.recorder.detach(plan);
        }
        engine.control.set_renderers(&crate::renderers::PROTOCOLS);
        let helpers = engine.lead.priorities().to_vec();
        let (lead, lead_priority) =
            spawn_lead(engine.lead, realtime, workgroup, context.plugins.cores())?;
        if let Some(running) = &mut clock
            && let Err(error) = running.start(engine.io)
        {
            let show = engine.control.document();
            engine.control.stop();
            let _ = lead.join();
            drop(clock);
            return Self::start(context, show, Err(error), restarts);
        }
        if clock.is_some() {
            context.last_live = Some(plan);
            let dsp = engine.control.capabilities().budget.load;
            if dsp.used_ns > dsp.budget_ns {
                eprintln!(
                    "Warning: saved show exceeds the DSP budget ({} ns per block, budget {} ns). Audio may drop out. Increase the buffer size or reduce processing.",
                    dsp.used_ns, dsp.budget_ns
                );
            }
        }
        let status = HostStatus {
            clock: clock_status,
            run: engine.control.run(),
            restarts,
            plan,
            latency: engine.control.latency(),
            workers: context.pool.get(),
            lead: lead_priority,
            helpers,
            costs: cost_source,
            counters: ClockCounters::default(),
            fault: None,
            unadmitted: engine.control.unadmitted().map(<[_]>::to_vec),
            midi: InputStatus::Off,
            surface: Vec::new(),
            osc: InputStatus::Off,
            aes67: None,
            redundancy: None,
            racks: engine.control.racks(),
            vm: None,
            plugins: context.plugins.unavailable(),
            preamps: Vec::new(),
            drivers: Vec::new(),
            compensation: None,
            renderers: Vec::new(),
            recovery: None,
            recall: None,
        };
        let mut session = Self {
            control: engine.control,
            lead: Some(lead),
            clock,
            source,
            status,
        };
        session.follow_aes67(context);
        Ok(session)
    }

    /// With the AES67 clock: makes the AES67 streams match the show and
    /// reads the AES67 state.
    fn follow_aes67(&mut self, context: &Context) {
        if let ClockSource::Aes67 { .. } = self.source {
            let rate = self.status.plan.rate;
            self.status.aes67 = Some(context.follow_aes67(&mut self.control, rate));
        }
    }

    /// Reads the counters and decides whether the session must restart.
    /// Without a clock, it tries to open the show's clock.
    fn check(&mut self, context: &mut Context) -> Verdict {
        if self.source == ClockSource::Tunnel {
            let tunnel = context
                .tunnel
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(tunnel) = tunnel.as_ref() {
                let status = tunnel
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .status();
                if let Some(media) = status.device.media {
                    self.control
                        .set_tunnel_counters(crate::tunnel::receive_counters(&media.rx));
                }
            }
        }
        self.follow_aes67(context);
        self.status.latency = self.control.latency();
        self.status.unadmitted = self.control.unadmitted().map(<[_]>::to_vec);
        self.status.recall = self.control.publish_recall_fault();
        self.status.racks = self.control.racks();
        (context.plugins).follow_racks(
            &context.paths,
            self.control.show(),
            &mut self.status.racks,
            &self.control.rack_measurements(),
            self.status.plan,
        );
        if self.lead.as_ref().is_none_or(JoinHandle::is_finished) {
            return Verdict::Fault;
        }
        if self.control.show().clock != self.source || self.control.restart().is_some() {
            return Verdict::Restart(None);
        }
        match &self.clock {
            Some(clock) => {
                self.status.counters = clock.counters();
                if self.status.counters.failure.is_some() {
                    Verdict::Restart(None)
                } else {
                    Verdict::Keep
                }
            }
            None => match context.open_clock(self.control.show()) {
                Ok(clock) => Verdict::Restart(Some(clock)),
                Err(error) => {
                    self.status.clock = ClockStatus::Waiting {
                        source: self.source.clone(),
                        error: Arc::new(error),
                    };
                    Verdict::Keep
                }
            },
        }
    }

    /// Flushes the show, stops the engine, joins the lead and stops the
    /// clock. Returns the show.
    fn stop(mut self) -> Show {
        let show = self.control.document();
        self.stop_threads();
        show
    }

    fn stop_threads(&mut self) {
        if let Some(lead) = self.lead.take() {
            self.control.stop();
            let _ = lead.join();
            self.clock.take();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop_threads();
    }
}

/// The engine of the control loop.
enum State {
    /// A session runs.
    Running(Box<Session>),
    /// No engine runs: the last start failed or the lead stopped. The loop
    /// starts a new session at the first check after `retry`, or only after
    /// [`Host::restart`] if `retry` is `None`.
    Down {
        show: Box<Show>,
        retry: Option<Instant>,
    },
}

/// The recent DSP faults, for the restart backoff.
#[derive(Debug, Default)]
struct Faults {
    /// The faults of the last [`FAULT_WINDOW`].
    recent: VecDeque<Instant>,
    /// Faults since a gap of [`FAULT_WINDOW`] without a fault.
    streak: u32,
}

impl Faults {
    /// Records a fault at `now`. Returns the delay before the next start,
    /// or `None` if the engine must stay down.
    fn record(&mut self, now: Instant) -> Option<Duration> {
        let quiet = |time: &Instant| now.saturating_duration_since(*time) >= FAULT_WINDOW;
        if self.recent.back().is_some_and(quiet) {
            self.streak = 0;
        }
        self.recent.retain(|time| !quiet(time));
        self.recent.push_back(now);
        self.streak = self.streak.saturating_add(1);
        (self.recent.len() < FAULT_LIMIT).then(|| {
            FAULT_BACKOFF
                .saturating_mul(2_u32.saturating_pow(self.streak - 1))
                .min(FAULT_BACKOFF_MAX)
        })
    }
}

/// The client side of the control loop.
struct Clients {
    inbox: Inbox,
    /// Clients with an accepted hello.
    greeted: HashSet<ClientId>,
    /// Clients whose current subscription enables MIDI learn.
    midi: HashSet<ClientId>,
    /// The last published fields, with the original DSP backoff for change detection.
    report: HostReport,
    /// The DSP retry deadline. Reports carry the time left when sent.
    retry: Option<Instant>,
    /// The last recorder state, for a client's greeting.
    recorder: Option<RecorderState>,
    /// Requests received while the engine is down, in arrival order.
    pending: Vec<Inbound>,
    out: Vec<Outgoing>,
    /// The streamed editor: picture and input requests, and who holds an
    /// editor (architecture section 8.9).
    editors: Editors,
    /// Operators' phantom power actions since the last pass: the preamp,
    /// its target when the operator made the edit, and the new value
    /// (architecture 8.10).
    phantom: Vec<(PreampId, lambda_model::PreampTarget, bool)>,
}

/// A host request that waits for the control loop: the client, the request
/// ID and the request.
type Asked = (ClientId, RequestId, HostRequest);

impl Clients {
    /// Handles one client event. A host request goes back to the control
    /// loop. The role answers `HandOver` and the requests of the other
    /// engine. A request that changes the show gets
    /// `Failure::NotInControl` while the role is not in control.
    #[allow(clippy::too_many_lines, reason = "one arm per client event")]
    fn handle(
        &mut self,
        control: &mut EngineControl,
        redundancy: &mut Redundancy,
        event: Inbound,
    ) -> Option<Asked> {
        match event {
            Inbound::Message(id, ClientMessage::Hello(hello)) => {
                // The transport authenticates a client before it forwards
                // the hello; the in-process link needs no token.
                match control.accept_hello(hello, true) {
                    Ok(reply) => {
                        self.greeted.insert(id);
                        self.greet(control, id, reply);
                    }
                    Err(refusal) => {
                        self.greeted.remove(&id);
                        self.midi.remove(&id);
                        control.disconnect(id);
                        self.inbox.send(id, EngineMessage::Refused(refusal));
                    }
                }
            }
            Inbound::Message(id, ClientMessage::Ping) => self.inbox.send(id, EngineMessage::Pong),
            Inbound::Message(id, ClientMessage::Request(request, body)) => {
                if !self.greeted.contains(&id) {
                    let refusal = Refusal {
                        version: PROTOCOL_VERSION,
                        reason: RefusalReason::Unauthorized,
                    };
                    self.inbox.send(id, EngineMessage::Refused(refusal));
                    return None;
                }
                if let Request::Host(host) = body {
                    return Some((id, request, host));
                }
                // The window stream answers these; they do not reach the
                // engine and do not change the show.
                if let Request::Plugin(
                    plugin @ (PluginRequest::Picture { .. }
                    | PluginRequest::StopPicture
                    | PluginRequest::Input(..)),
                ) = body
                {
                    if let Some(answer) = self.editors.request(id, request, plugin) {
                        self.answer((id, request), answer);
                    }
                    return None;
                }
                let answer = redundancy
                    .answer(id, &body, control, Instant::now())
                    .or_else(|| {
                        redundancy
                            .refuses(&body)
                            .then_some(lambda_protocol::Response::Failed(
                                lambda_protocol::Failure::NotInControl,
                            ))
                    });
                if let Some(answer) = answer {
                    self.inbox
                        .send(id, EngineMessage::Response(request, Box::new(answer)));
                    return None;
                }
                // A follower refuses the open above, so it takes no control.
                match &body {
                    Request::Plugin(PluginRequest::OpenEditor(fx)) => self.editors.hold(id, *fx),
                    Request::Plugin(PluginRequest::CloseEditor(fx)) => self.editors.release(*fx),
                    _ => {}
                }
                if let Request::Subscribe(subscribe) = &body {
                    if subscribe.midi {
                        self.midi.insert(id);
                    } else {
                        self.midi.remove(&id);
                    }
                }
                // A committed transaction of one phantom edit is an
                // operator's phantom action; nothing else switches phantom.
                let phantom = match &body {
                    Request::Transaction(transaction) => match transaction.edits.as_slice() {
                        [
                            Edit::SetPreamp {
                                preamp,
                                value: PreampValue::Phantom(on),
                            },
                        ] => Some((*preamp, *on)),
                        _ => None,
                    },
                    _ => None,
                };
                // A show request that reads or writes a whole show answers
                // in a later tick, from the storage thread's result.
                let response = control.handle_request(
                    Origin::Client(id),
                    request,
                    body,
                    Instant::now(),
                    &mut self.out,
                );
                // The action is bound to the target that the preamp has when
                // the operator's edit commits.
                if let Some((preamp, on)) = phantom
                    && matches!(
                        response,
                        Some(Response::Committed(_) | Response::Accepted(_))
                    )
                    && let Ok(found) = control.show().preamp(preamp)
                {
                    self.phantom.push((preamp, found.target.clone(), on));
                }
                if let Some(response) = response {
                    self.inbox
                        .send(id, EngineMessage::Response(request, Box::new(response)));
                }
                self.inbox.deliver(self.out.drain(..));
            }
            Inbound::Detached(id) => {
                self.greeted.remove(&id);
                self.midi.remove(&id);
                self.editors.detached(id);
                redundancy.detached(id);
                control.disconnect(id);
            }
        }
        None
    }

    /// Sends the response to a request.
    fn answer(&mut self, (to, request): (ClientId, RequestId), response: Response) {
        self.inbox
            .send(to, EngineMessage::Response(request, Box::new(response)));
    }

    /// Sends an engine hello, capabilities and the current host report.
    fn greet(
        &mut self,
        control: &EngineControl,
        id: ClientId,
        hello: lambda_protocol::EngineHello,
    ) {
        self.midi.remove(&id);
        self.inbox.send(id, EngineMessage::Hello(hello));
        self.inbox.send(
            id,
            EngineMessage::Capabilities(Box::new(control.capabilities())),
        );
        self.inbox.send(
            id,
            EngineMessage::Host(Box::new(self.report_at(Instant::now()))),
        );
        self.send_recorder(id);
    }

    /// Sends the last recorder state to client `id`.
    fn send_recorder(&mut self, id: ClientId) {
        if let Some(state) = &self.recorder {
            self.inbox
                .send(id, EngineMessage::Recorder(Box::new(state.clone())));
        }
    }

    /// Sends a new recorder state to every client with an accepted hello.
    fn publish_recorder(&mut self, state: RecorderState) {
        for &id in &self.greeted {
            self.inbox
                .send(id, EngineMessage::Recorder(Box::new(state.clone())));
        }
        self.recorder = Some(state);
    }

    /// Accepts hellos and reports status now; queues requests for the next
    /// session. Returns the host requests, which the loop answers now.
    fn wait_down(&mut self) -> Vec<Asked> {
        let mut asked = Vec::new();
        for event in self.inbox.wait(TICK) {
            match event {
                Inbound::Detached(id) => {
                    self.greeted.remove(&id);
                    self.midi.remove(&id);
                    self.editors.detached(id);
                    self.pending.retain(
                        |event| !matches!(event, Inbound::Message(client, _) if *client == id),
                    );
                }
                Inbound::Message(id, ClientMessage::Hello(hello)) => {
                    self.midi.remove(&id);
                    // As with a running engine, transport authentication precedes the hello.
                    if PROTOCOL_VERSION.is_compatible(hello.version) {
                        self.greeted.insert(id);
                        self.inbox.send(
                            id,
                            EngineMessage::Host(Box::new(self.report_at(Instant::now()))),
                        );
                        self.send_recorder(id);
                    } else {
                        self.greeted.remove(&id);
                        self.pending.retain(
                            |event| !matches!(event, Inbound::Message(client, _) if *client == id),
                        );
                        self.inbox.send(
                            id,
                            EngineMessage::Refused(Refusal {
                                version: PROTOCOL_VERSION,
                                reason: RefusalReason::UnsupportedVersion,
                            }),
                        );
                    }
                }
                Inbound::Message(id, ClientMessage::Request(request, Request::Host(host)))
                    if self.greeted.contains(&id) =>
                {
                    asked.push((id, request, host));
                }
                Inbound::Message(id, ClientMessage::Ping) => {
                    self.inbox.send(id, EngineMessage::Pong);
                }
                message @ Inbound::Message(id, _) => {
                    if self.greeted.contains(&id) {
                        self.pending.push(message);
                    } else {
                        self.inbox.send(
                            id,
                            EngineMessage::Refused(Refusal {
                                version: PROTOCOL_VERSION,
                                reason: RefusalReason::Unauthorized,
                            }),
                        );
                    }
                }
            }
        }
        asked
    }

    /// Builds a report relative to its send time, without publishing a countdown.
    fn report_at(&self, now: Instant) -> HostReport {
        let mut report = self.report.clone();
        if let Some(HostFault::Dsp { retry_ms }) = &mut report.fault
            && let Some(retry) = self.retry
        {
            *retry_ms =
                u32::try_from(retry.saturating_duration_since(now).as_millis()).unwrap_or(u32::MAX);
        }
        report
    }

    /// Broadcasts field changes, even when no engine session runs.
    fn publish(&mut self, report: HostReport, retry: Option<Instant>, now: Instant) {
        let changed = report != self.report || retry != self.retry;
        self.report = report;
        self.retry = retry;
        if changed {
            let report = self.report_at(now);
            for &id in &self.greeted {
                self.inbox
                    .send(id, EngineMessage::Host(Box::new(report.clone())));
            }
        }
    }
}

/// The MIDI ports, the OSC listener and the object sender. Control
/// thread.
struct Inputs {
    hub: Hub,
    /// Where each MIDI message also goes, for MIDI learn.
    learn: mpsc::SyncSender<MidiEvent>,
    midi: Option<MidiPorts>,
    midi_status: InputStatus<MidiError>,
    /// When to reconnect the MIDI inputs next.
    midi_reconnect: Instant,
    osc: Option<OscServer>,
    osc_status: InputStatus<OscError>,
    /// The show's OSC settings at the last start, if any.
    osc_settings: Option<OscSettings>,
    /// The object sender. It lives as long as the host; `None` if it did
    /// not start.
    renderers: Option<Renderers>,
    /// The sender of the MIDI and OSC messages of recalled scenes.
    scenes: crate::scene_sends::SceneSender,
}

impl Inputs {
    /// Sends the MIDI and OSC messages of the scenes that a request or a
    /// tick recalled, once, while this engine is `in_control`; gives the
    /// engine the words of each that did not go, for its recall fault. A
    /// queue that a hand-over or a takeover left (the role changed in this
    /// pass) is dropped: the fault counts its messages.
    fn send_scenes(&mut self, control: &mut EngineControl, in_control: bool) {
        for (scene, number, sends) in control.take_scene_sends() {
            let unsent = if in_control {
                let failed = (self.scenes).send_all(&sends, self.midi.as_ref());
                (failed.into_iter())
                    .map(|why| format!("scene {number}: {why}"))
                    .collect()
            } else {
                let why = "this engine gave up control";
                vec![QueuedSend::not_sent(sends.len(), number, why)]
            };
            if !unsent.is_empty() {
                control.note_unsent(scene, unsent);
            }
        }
    }

    /// Opens the MIDI ports that the settings name; each input message
    /// also goes to `learn`. OSC starts with [`Inputs::follow`].
    fn start(hub: Hub, settings: &Settings, learn: mpsc::SyncSender<MidiEvent>) -> Self {
        let mut inputs = Self {
            hub,
            learn,
            midi: None,
            midi_status: InputStatus::Off,
            midi_reconnect: Instant::now(),
            osc: None,
            osc_status: InputStatus::Off,
            osc_settings: None,
            renderers: None,
            scenes: crate::scene_sends::SceneSender::default(),
        };
        inputs.renderers = Renderers::start(&inputs.hub).ok();
        inputs.open_midi(settings);
        inputs
    }

    /// Opens the MIDI ports and the Mackie Control surface of `settings` in
    /// place of the open ones.
    fn open_midi(&mut self, settings: &Settings) {
        let (inputs, outputs) = (&settings.midi_inputs, &settings.midi_outputs);
        // An input port opens once: the old ports close first.
        if let Some(midi) = self.midi.take() {
            let _ = midi.stop();
        }
        let surface = settings.surface.as_ref();
        let none = inputs.is_empty() && outputs.is_empty() && surface.is_none();
        (self.midi, self.midi_status) = if none {
            (None, InputStatus::Off)
        } else {
            let learn = Some(self.learn.clone());
            match MidiPorts::start(inputs, outputs, surface, &self.hub, learn) {
                Ok(mut midi) => {
                    let status = reconnected(&mut midi);
                    (Some(midi), status)
                }
                Err(error) => (None, InputStatus::Failed(Arc::new(error))),
            }
        };
        self.midi_reconnect = Instant::now() + RECONNECT_INTERVAL;
    }

    /// Starts or restarts OSC when the show's settings differ from the
    /// last start, reconnects MIDI when it is due, and notes a worker that
    /// stopped.
    fn follow(&mut self, settings: OscSettings) {
        if let Some(midi) = &mut self.midi
            && Instant::now() >= self.midi_reconnect
        {
            self.midi_status = reconnected(midi);
            self.midi_reconnect = Instant::now() + RECONNECT_INTERVAL;
        }
        if self.osc_settings != Some(settings) {
            self.osc_settings = Some(settings);
            // The old listener must free its port first.
            if let Some(osc) = self.osc.take() {
                let _ = osc.stop();
            }
            (self.osc, self.osc_status) = match OscServer::start(settings, &self.hub) {
                Ok(Some(osc)) => (Some(osc), InputStatus::Running),
                Ok(None) => (None, InputStatus::Off),
                Err(error) => (None, InputStatus::Failed(Arc::new(error))),
            };
        }
        if let Some(osc) = self.osc.take_if(|osc| !osc.is_running()) {
            self.osc_status = match osc.stop() {
                Ok(()) => InputStatus::Off,
                Err(error) => InputStatus::Failed(Arc::new(error)),
            };
        }
        if let Some(midi) = self.midi.take_if(|midi| !midi.is_running()) {
            self.midi_status = match midi.stop() {
                Ok(()) => InputStatus::Off,
                Err(error) => InputStatus::Failed(Arc::new(error)),
            };
        }
    }

    /// `status` with the input states.
    fn report(&self, status: &HostStatus) -> HostStatus {
        HostStatus {
            midi: self.midi_status.clone(),
            surface: self.midi.as_ref().map_or_else(Vec::new, MidiPorts::surface),
            osc: self.osc_status.clone(),
            renderers: (self.renderers.as_ref()).map_or_else(Vec::new, Renderers::report),
            ..status.clone()
        }
    }
}

/// The control thread.
struct ControlLoop {
    inputs: Inputs,
    context: Context,
    clients: Clients,
    status: Arc<Mutex<HostStatus>>,
    stop: Arc<AtomicBool>,
    /// Set by [`Host::restart`].
    manual: Arc<AtomicBool>,
    /// Counts passes, for [`Host::heartbeat`].
    heartbeat: Arc<AtomicU64>,
    restarts: u64,
    faults: Faults,
    /// The MIDI messages that the inputs received, for MIDI learn.
    learn: mpsc::Receiver<MidiEvent>,
    /// Recently sent patterns, shared by the current listeners.
    learned: HashMap<MidiPattern, Instant>,
    redundancy: Redundancy,
    /// The running show did not load at the start: for the host report,
    /// until a client dismisses it.
    recovery: Option<ShowRecovery>,
    /// The device listing that runs, and the requests that wait for it.
    devices: DeviceList,
    /// The plug-in scans that clients wait for: the client, the request
    /// and the scan count at which it ended.
    scans: Vec<(ClientId, RequestId, u64)>,
    /// The preamp backends and the owner's push.
    preamps: Preamps,
    /// The preamp driver packages and the drivers that run.
    drivers: Drivers,
    /// The driver routes that this host linked and owned, each with its
    /// engine input: a route acts again only when it changes, so an
    /// operator may undo its link or ownership.
    routed: HashMap<lambda_model::PreampTarget, lambda_model::IoChannel>,
    /// With the development setting `phonon_draft`: the Tunnel I/O that the
    /// draft Phonon backend uses (empty before it has one).
    phonon_draft: Option<Weak<Mutex<TunnelIo>>>,
}

/// A device listing on its own thread, and the `Devices` requests that
/// wait for it.
#[derive(Default)]
struct DeviceList {
    running: Option<mpsc::Receiver<Vec<DeviceInfo>>>,
    waiting: Vec<(ClientId, RequestId)>,
}

impl ControlLoop {
    fn run(mut self, session: Session) {
        let mut state = State::Running(Box::new(session));
        let mut next_tick = Instant::now();
        let mut next_check = Instant::now() + CHECK_INTERVAL;
        while !self.stop.load(Ordering::Acquire) {
            self.heartbeat.fetch_add(1, Ordering::Relaxed);
            let role_changed;
            let mut asked = Vec::new();
            match &mut state {
                State::Running(session) => {
                    let wait = next_tick.saturating_duration_since(Instant::now());
                    let mut events = std::mem::take(&mut self.clients.pending);
                    events.extend(self.clients.inbox.wait(wait));
                    for event in events {
                        asked.extend(self.clients.handle(
                            &mut session.control,
                            &mut self.redundancy,
                            event,
                        ));
                    }
                    let health = Health {
                        running: true,
                        clock: session.clock.is_some(),
                        admitted: session.control.unadmitted().is_none(),
                    };
                    role_changed = self.redundancy.poll(
                        Some(&mut session.control),
                        health,
                        Instant::now(),
                        &mut self.clients.out,
                    );
                    self.clients.inbox.deliver(self.clients.out.drain(..));
                    if session.clock.as_ref().is_some_and(|clock| clock.failed()) {
                        next_check = Instant::now();
                    }
                    let now = Instant::now();
                    // After the role's pass: a hand-over in this pass drops
                    // what the recalls before it queued.
                    (self.inputs).send_scenes(&mut session.control, self.redundancy.in_control());
                    if now >= next_tick {
                        session.control.tick(now, &mut self.clients.out);
                        self.context.plugins.follow(
                            &mut session.control,
                            now,
                            &mut self.clients.out,
                        );
                        self.clients.inbox.deliver(self.clients.out.drain(..));
                        next_tick = now + TICK;
                    }
                }
                State::Down { .. } => {
                    asked = self.clients.wait_down();
                    let down = Health {
                        running: false,
                        clock: false,
                        admitted: false,
                    };
                    role_changed =
                        self.redundancy
                            .poll(None, down, Instant::now(), &mut self.clients.out);
                }
            }
            for (to, request, answer) in self.clients.editors.take() {
                self.clients.answer((to, request), answer);
            }
            // A change of control reaches the other engine at once.
            if role_changed {
                self.publish(&state, Instant::now());
            }
            for (from, request, host) in asked {
                self.host_request(&mut state, (from, request), host);
            }
            self.finish_host_work(&mut state);
            if let Some(recorder) = self.context.recorder.poll(Instant::now(), show_of(&state)) {
                self.clients.publish_recorder(recorder);
            }
            // The next poll publishes a change of what the pair cannot protect.
            (self.redundancy).set_limits(crate::redundancy::protection_limits(
                show_of(&state),
                self.clients.recorder.as_ref(),
            ));
            for (to, answer) in self.context.recorder.take_answers() {
                self.clients.answer(to, answer);
            }
            let changed = self.follow_preamps(&mut state, Instant::now());
            if changed {
                self.publish(&state, Instant::now());
            }
            self.send_midi(Instant::now());
            if self.manual.swap(false, Ordering::AcqRel) {
                state = self.manual_restart(state, Instant::now());
            }
            if Instant::now() >= next_check {
                state = self.check(state, Instant::now());
                next_check = Instant::now() + CHECK_INTERVAL;
            }
        }
        // The inputs stop first: their clients must not outlive the engine.
        drop(self.inputs);
        if let State::Running(session) = state {
            session.stop();
        }
    }

    /// The preamp pass at `now`: removes the draft backend off the Tunnel
    /// clock, starts and stops the preamp drivers, hands the operators'
    /// phantom actions to the preamp part, follows the devices, moves this
    /// host's owner entry with each moved preamp, and sends the offset
    /// changes to the engine. Returns true if the report changed.
    fn follow_preamps(&mut self, state: &mut State, now: Instant) -> bool {
        let in_control = self.redundancy.in_control();
        let show = show_of(state);
        if self.phonon_draft.is_some()
            && show.clock != ClockSource::Tunnel
            && self.preamps.remove_backend(&BackendKey::PhononDraft)
        {
            // The draft's targets and routes are Tunnel's: off the Tunnel
            // clock it must change no engine input. The other backends
            // stay as they are.
            self.phonon_draft = Some(Weak::new());
        }
        let drivers = self.drivers.report().to_vec();
        let approved = (self.drivers).follow(
            &mut self.context.settings.drivers,
            in_control,
            &mut self.preamps,
            now,
        );
        // A driver that the operator turned on got its package hash: save
        // it. A failed save keeps it for this run.
        if approved {
            let _ = self.context.settings.save(&self.context.paths);
        }
        // An action whose preamp is on another target now (a move after the
        // edit) is dropped: it must not switch the new target. The report
        // gives the difference there.
        for (id, target, on) in self.clients.phantom.drain(..) {
            match show.preamp(id) {
                Ok(preamp) if preamp.target == target => {
                    self.preamps.phantom_action(target, on);
                }
                _ => eprintln!(
                    "an operator's phantom power action is dropped: its preamp left {target:?}"
                ),
            }
        }
        // Move ownership with any moved preamps before pushing values, so a
        // swap never writes the new preamp's values to the previous target.
        self.follow_moves(&show.preamps);
        let owners = &self.context.settings.preamp_owner;
        let mut changed = (self.preamps).follow(&show.preamps, owners, in_control, now);
        changed |= drivers != self.drivers.report();
        if let State::Running(session) = state {
            for gain in self.preamps.take_gains(session.status.plan.rate) {
                // `Preamps` bounds every offset to the device's gain span,
                // so the engine refuses none.
                let _ = session.control.set_input_gain(gain);
            }
            let counters = session.control.runtime_counters();
            let compensation =
                (self.preamps).compensation(counters.late_gains, counters.late_frames);
            changed |= compensation != session.status.compensation;
            session.status.compensation = compensation;
            if in_control {
                self.follow_routes(session, now);
            }
        }
        changed
    }

    /// Links and owns the box inputs that a driver routes to the show's
    /// clock device ([`crate::preamp::plan_routes`]), as the host's own
    /// edits. A route that is gone is forgotten, so it acts again if it
    /// comes back.
    fn follow_routes(&mut self, session: &mut Session, now: Instant) {
        let routes = self.drivers.routes();
        (self.routed).retain(|target, _| routes.iter().any(|(routed, _)| routed == target));
        let actions = crate::preamp::plan_routes(
            session.control.show(),
            self.preamps.report(),
            &routes,
            &self.routed,
        );
        let mut owners_changed = false;
        for action in actions {
            self.routed.insert(action.target.clone(), action.input);
            if !action.edits.is_empty() {
                let base = session.control.revision();
                let request = Request::Transaction(lambda_protocol::Transaction {
                    base,
                    edits: action.edits,
                });
                let response =
                    (session.control).handle(Origin::Local, request, now, &mut self.clients.out);
                self.clients.inbox.deliver(self.clients.out.drain(..));
                if !matches!(response, Response::Committed(_) | Response::Accepted(_)) {
                    eprintln!(
                        "the route of {:?} was not linked: {response:?}",
                        action.target
                    );
                    continue;
                }
            }
            let owners = &mut self.context.settings.preamp_owner;
            if action.own && !owners.contains(&action.target) {
                owners.push(action.target);
                owners_changed = true;
            }
        }
        // A failed save keeps the owners for this run.
        if owners_changed {
            let _ = self.context.settings.save(&self.context.paths);
        }
    }

    /// Moves this host's owner entries with the moved preamps (plan
    /// decision 5): the moves of the pass apply at once, as one mapping
    /// from old targets to new ones, so a swap leaves each preamp's
    /// ownership with it. Saves the settings. No value is sent because of a
    /// move: the next pass pushes the new target's gain, pad and high-pass,
    /// and never its phantom power.
    fn follow_moves(&mut self, show: &[lambda_model::Preamp]) {
        self.preamps.follow_moves(show);
        let moves = self.preamps.take_moves();
        if moves.is_empty() {
            return;
        }
        let owners = &mut self.context.settings.preamp_owner;
        let after = crate::preamp::move_owners(owners, &moves);
        if after == *owners {
            return;
        }
        *owners = after;
        // A failed save keeps the move for this run; the next change saves
        // it again.
        let _ = self.context.settings.save(&self.context.paths);
    }

    /// Answers a host request, or starts the work that answers it later.
    fn host_request(&mut self, state: &mut State, to: (ClientId, RequestId), request: HostRequest) {
        let answer = match request {
            HostRequest::Read => Response::HostSettings {
                settings: Box::new(self.context.host_settings(&show_of(state).clock)),
                effects: Vec::new(),
            },
            HostRequest::Change(changes) => self.change_settings(state, &changes),
            HostRequest::Devices => {
                self.list_devices(to);
                return;
            }
            HostRequest::ScanPlugins => match self.context.plugins.rescan() {
                Some(scan) => {
                    self.scans.push((to.0, to.1, scan));
                    return;
                }
                None => Response::Failed(Failure::Unsupported),
            },
            HostRequest::Restart => {
                self.manual.store(true, Ordering::Release);
                Response::Done
            }
            HostRequest::MeasureCosts => {
                if let Some(reason) = self.measure_refusal(state) {
                    Response::HostRefused(reason.into())
                } else {
                    self.context.measure_again = true;
                    self.manual.store(true, Ordering::Release);
                    Response::Done
                }
            }
            HostRequest::DismissRecovery => {
                if self.recovery.take().is_some() {
                    self.publish(state, Instant::now());
                }
                Response::Done
            }
            HostRequest::Clients(request) => self.clients.inbox.clients_request(request),
            HostRequest::Vm(request) => self.context.plugins.vm_request(request),
            HostRequest::VmInstall { name, chunk } => {
                self.context.plugins.vm_install(&name, &chunk)
            }
            HostRequest::VmScreen(request) => {
                match self.clients.editors.screen(to.0, to.1, request) {
                    Some(answer) => answer,
                    // The relay of the VM screen answers it.
                    None => return,
                }
            }
            HostRequest::Recorder(request) => match self.context.recorder.request(to, request) {
                Some(answer) => answer,
                // The recorder's file worker answers it.
                None => return,
            },
            HostRequest::ClearCompensation(input) => {
                self.preamps.clear(input);
                Response::Done
            }
            // As a recall's messages: only the engine in control sends.
            HostRequest::SendNow(_) if !self.redundancy.in_control() => {
                Response::Failed(Failure::NotInControl)
            }
            HostRequest::SendNow(send) => {
                let send = lambda_engine::control::QueuedSend::new(send, show_of(state));
                match self.inputs.scenes.send(&send, self.inputs.midi.as_ref()) {
                    Ok(()) => Response::Done,
                    Err(why) => Response::HostRefused(why),
                }
            }
            HostRequest::StartDriver(name) => {
                match (self.drivers).start_again(
                    &self.context.settings.drivers,
                    &name,
                    Instant::now(),
                ) {
                    Ok(()) => Response::Done,
                    Err(reason) => Response::HostRefused(reason),
                }
            }
            HostRequest::ClearPluginCosts(class_id) => {
                match (self.context.plugins).clear_costs(&self.context.paths, class_id.as_deref()) {
                    None => Response::Failed(Failure::Unsupported),
                    Some(Err(_)) => Response::Failed(Failure::Storage),
                    Some(Ok(imported)) => {
                        // Admission counts imported costs only: a new
                        // session admits the show without them.
                        if imported {
                            self.manual.store(true, Ordering::Release);
                        }
                        Response::Done
                    }
                }
            }
        };
        self.clients.answer(to, answer);
    }

    /// Why this host does not measure its costs again, or `None`: a
    /// follower takes the costs of the engine in control, a host started
    /// with [`Calibration::Never`] never measures, and a session without a
    /// clock has nothing to measure for.
    fn measure_refusal(&self, state: &State) -> Option<&'static str> {
        if !self.redundancy.in_control() {
            return Some(
                "This engine follows the engine in control. Measure the costs on the engine \
                 in control.",
            );
        }
        if self.context.calibration == Calibration::Never {
            return Some("This engine was started not to measure its costs.");
        }
        match state {
            State::Running(session) if session.status.costs == CostSource::Clockless => {
                Some("No audio device runs. The engine measures its costs when its clock runs.")
            }
            _ => None,
        }
    }

    /// Checks, saves and applies settings changes, all or none. A change
    /// that the running clock uses starts a new session after the answer.
    fn change_settings(&mut self, state: &mut State, changes: &[HostChange]) -> Response {
        let mut settings = self.context.settings.clone();
        let mut plugins = self.context.plugins.settings().cloned();
        let mut driver_changes = Vec::new();
        let clock = show_of(state).clock.clone();
        for change in changes {
            let checked = match change {
                HostChange::DriverOn { .. } | HostChange::DriverSetting { .. } => {
                    match self.drivers.validate_change(&mut settings.drivers, change) {
                        Ok(pending) => {
                            driver_changes.extend(pending);
                            Ok(())
                        }
                        Err(reason) => Err(reason),
                    }
                }
                _ => crate::options::change(
                    &mut settings,
                    &mut plugins,
                    change,
                    &clock,
                    &self.context.devices,
                ),
            };
            if let Err(reason) = checked {
                return Response::HostRefused(reason);
            }
        }
        if settings.save(&self.context.paths).is_err() {
            return Response::Failed(Failure::Storage);
        }
        if let Some(plugins) = plugins.filter(|new| Some(new) != self.context.plugins.settings()) {
            if plugins.save(&self.context.paths).is_err() {
                return Response::Failed(Failure::Storage);
            }
            self.context.plugins.set_settings(plugins);
        }
        self.drivers.commit_changes(driver_changes);
        let effects: Vec<HostEffect> = changes.iter().map(|change| change.effect(&clock)).collect();
        let old = std::mem::replace(&mut self.context.settings, settings);
        let new = &self.context.settings;
        if old.tunnel_interfaces != new.tunnel_interfaces {
            // The next Tunnel clock starts the device on the new interfaces.
            *self
                .context
                .tunnel
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = None;
        }
        if (old.aes67_interface, old.aes67_master) != (new.aes67_interface, new.aes67_master) {
            // Stops PTP and SAP; the next AES67 clock starts them again.
            self.context.aes67 = None;
        }
        if let Some(workers) = new.workers {
            self.context.pool = workers;
        }
        if (&old.midi_inputs, &old.midi_outputs, &old.surface)
            != (&new.midi_inputs, &new.midi_outputs, &new.surface)
        {
            self.inputs.open_midi(new);
        }
        if effects.contains(&HostEffect::NewSession) {
            self.manual.store(true, Ordering::Release);
        } else if let State::Running(session) = state {
            let backends = self
                .context
                .backends(session.clock.as_ref().map(|clock| clock.info()));
            session
                .control
                .set_backends(backends, &mut self.clients.out);
            self.clients.inbox.deliver(self.clients.out.drain(..));
        }
        self.publish(state, Instant::now());
        Response::HostSettings {
            settings: Box::new(self.context.host_settings(&clock)),
            effects,
        }
    }

    /// Lists the devices on a new thread, unless a listing runs. `to`
    /// gets `Done` after it.
    fn list_devices(&mut self, to: (ClientId, RequestId)) {
        self.devices.waiting.push(to);
        if self.devices.running.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("lambda-devices".into())
            .spawn(move || {
                let _ = sender.send(quanta_audio_io::enumerate_devices().unwrap_or_default());
            });
        match spawned {
            Ok(_) => self.devices.running = Some(receiver),
            Err(_) => {
                for to in std::mem::take(&mut self.devices.waiting) {
                    self.clients
                        .answer(to, Response::Failed(Failure::Unsupported));
                }
            }
        }
    }

    /// Answers the device listings and plug-in scans that ended. A new
    /// device list goes to the engine, which sends new capabilities when
    /// the backends changed.
    fn finish_host_work(&mut self, state: &mut State) {
        if let Some(running) = &self.devices.running {
            let devices = match running.try_recv() {
                Ok(devices) => Some(devices),
                Err(mpsc::TryRecvError::Empty) => return self.finish_scans(),
                Err(mpsc::TryRecvError::Disconnected) => None,
            };
            self.devices.running = None;
            if let Some(devices) = devices {
                self.context.devices = devices;
                if let State::Running(session) = state {
                    let backends = self
                        .context
                        .backends(session.clock.as_ref().map(|clock| clock.info()));
                    session
                        .control
                        .set_backends(backends, &mut self.clients.out);
                    self.clients.inbox.deliver(self.clients.out.drain(..));
                }
            }
            for to in std::mem::take(&mut self.devices.waiting) {
                self.clients.answer(to, Response::Done);
            }
        }
        self.finish_scans();
    }

    /// Answers the plug-in scans that ended.
    fn finish_scans(&mut self) {
        if self.scans.is_empty() {
            return;
        }
        let done = self.context.plugins.scans();
        let (ended, waiting) = std::mem::take(&mut self.scans)
            .into_iter()
            .partition(|(_, _, scan)| *scan <= done);
        self.scans = waiting;
        for (to, request, _) in ended {
            self.clients.answer((to, request), Response::Done);
        }
    }

    /// Drains MIDI learn without blocking. A pattern is sent at most once per interval.
    fn send_midi(&mut self, now: Instant) {
        if self.clients.midi.is_empty() {
            for _ in self.learn.try_iter() {}
            self.learned.clear();
            return;
        }
        self.learned
            .retain(|_, sent| now.saturating_duration_since(*sent) < MIDI_LEARN_INTERVAL);
        for event in self.learn.try_iter() {
            let pattern = event.pattern();
            if let std::collections::hash_map::Entry::Vacant(entry) = self.learned.entry(pattern) {
                entry.insert(now);
                for &id in &self.clients.midi {
                    self.clients.inbox.send(id, EngineMessage::Midi(pattern));
                }
            }
        }
    }

    /// Starts the draft Phonon backend on the Tunnel I/O, once it is
    /// adopted, and again when the host makes a new Tunnel I/O. Only with
    /// the development setting and on the Tunnel clock: each control pass
    /// removes it, with every offset that it made, when the show leaves the
    /// Tunnel clock.
    fn follow_phonon_draft(&mut self, state: &State) {
        let Some(used) = &self.phonon_draft else {
            return;
        };
        if show_of(state).clock != ClockSource::Tunnel {
            return;
        }
        let slot = self
            .context
            .tunnel
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(io) = slot.as_ref() else {
            return;
        };
        if used.upgrade().is_some_and(|used| Arc::ptr_eq(&used, io)) {
            return;
        }
        let mut tunnel = io.lock().unwrap_or_else(PoisonError::into_inner);
        let Ok(control) = tunnel.control() else {
            return;
        };
        let Some(port) = tunnel.take_product_port() else {
            return;
        };
        let frames = tunnel.frame_map();
        let start = Instant::now();
        let group = match &self.context.settings.role {
            crate::redundancy::Role::Protected { group, .. } => Some(*group),
            crate::redundancy::Role::Standalone => None,
        };
        let owner = crate::preamp::phonon_draft::owner_identity(group, control.endpoints().inputs);
        let backend = crate::preamp::PhononDraft::new(
            port,
            control,
            Box::new(move |time| frames.frame(time)),
            Box::new(move || start.elapsed()),
            owner,
        );
        drop(tunnel);
        if let Ok(backend) = backend {
            self.phonon_draft = Some(Arc::downgrade(io));
            drop(slot);
            (self.preamps).add_backend(BackendKey::PhononDraft, Box::new(backend));
        }
    }

    /// Checks the session, restarts it if needed or due, and publishes the
    /// status.
    fn check(&mut self, state: State, now: Instant) -> State {
        self.follow_phonon_draft(&state);
        self.redundancy.check();
        let state = match state {
            State::Running(mut session) => match session.check(&mut self.context) {
                Verdict::Keep => State::Running(session),
                Verdict::Restart(clock) => {
                    let show = session.stop();
                    self.restart(show, clock, now)
                }
                Verdict::Fault => {
                    let show = session.stop();
                    self.fault(show, now)
                }
            },
            State::Down {
                show,
                retry: Some(retry),
            } if now >= retry => self.restart(*show, None, now),
            down @ State::Down { .. } => down,
        };
        self.publish(&state, now);
        state
    }

    /// Stops the session, if one runs, forgets the DSP faults and starts a
    /// new session.
    fn manual_restart(&mut self, state: State, now: Instant) -> State {
        self.faults = Faults::default();
        let show = match state {
            State::Running(session) => session.stop(),
            State::Down { show, .. } => *show,
        };
        let state = self.restart(show, None, now);
        self.publish(&state, now);
        state
    }

    /// Publishes status and input changes, including while the engine is down.
    fn publish(&mut self, state: &State, now: Instant) {
        let settings = match state {
            State::Running(session) => session.control.show().osc,
            State::Down { show, .. } => show.osc,
        };
        self.inputs.follow(settings);
        let mut status = self.status.lock().unwrap_or_else(PoisonError::into_inner);
        let current = match state {
            State::Running(session) => &session.status,
            State::Down { .. } => &*status,
        };
        *status = self.inputs.report(current);
        status.redundancy = self.redundancy.report();
        status.recovery.clone_from(&self.recovery);
        status.vm = self.context.plugins.vm_report();
        status.plugins = self.context.plugins.unavailable();
        status.preamps = self.preamps.report().to_vec();
        status.drivers = self.drivers.report().to_vec();
        if matches!(state, State::Down { .. }) {
            status.compensation = None;
        }
        let report = status.report();
        let retry = match (state, &report.fault) {
            (State::Down { retry, .. }, Some(HostFault::Dsp { .. })) => *retry,
            _ => None,
        };
        drop(status);
        self.clients.publish(report, retry, now);
    }

    /// Records a DSP fault and keeps the engine down for the backoff, or
    /// until a manual restart.
    fn fault(&mut self, show: Show, now: Instant) -> State {
        let retry = self.faults.record(now);
        let error = match retry {
            Some(retry) => HostError::DspFault { retry },
            None => HostError::DspHalted,
        };
        self.status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .fault = Some(Arc::new(error));
        State::Down {
            show: Box::new(show),
            retry: retry.map(|retry| now + retry),
        }
    }

    /// Starts a new session for `show` and greets every client again. If
    /// it does not start, the next check tries again.
    fn restart(&mut self, show: Show, clock: Option<Box<dyn Clock>>, now: Instant) -> State {
        self.restarts += 1;
        let clock = clock.map_or_else(|| self.context.open_clock(&show), Ok);
        match Session::start(&mut self.context, show.clone(), clock, self.restarts) {
            Ok(session) => {
                // The new engine's inputs start at unity: the gain now is
                // the reference.
                self.preamps.engine_started();
                self.inputs.follow(session.control.show().osc);
                let mut status = self.inputs.report(&session.status);
                status.redundancy = self.redundancy.report();
                status.recovery.clone_from(&self.recovery);
                status.vm = self.context.plugins.vm_report();
                status.plugins = self.context.plugins.unavailable();
                status.preamps = self.preamps.report().to_vec();
                status.drivers = self.drivers.report().to_vec();
                self.clients.report = status.report();
                self.clients.retry = None;
                *self.status.lock().unwrap_or_else(PoisonError::into_inner) = status;
                self.learned.clear();
                let greeted: Vec<ClientId> = self.clients.greeted.iter().copied().collect();
                for id in greeted {
                    self.clients
                        .greet(&session.control, id, session.control.hello());
                }
                State::Running(Box::new(session))
            }
            Err(error) => {
                let mut status = self.status.lock().unwrap_or_else(PoisonError::into_inner);
                status.restarts = self.restarts;
                status.fault = Some(Arc::new(error));
                State::Down {
                    show: Box::new(show),
                    retry: Some(now),
                }
            }
        }
    }
}

/// The running show, or the show that waits while the engine is down.
fn show_of(state: &State) -> &Show {
    match state {
        State::Running(session) => session.control.show(),
        State::Down { show, .. } => show,
    }
}

/// The engine format without a clock: the show's rate with the AES67
/// block for an AES67 show, else with the last live block size, or
/// [`CLOCKLESS_BLOCK`]; the I/O channels are always [`ENGINE_IO`].
fn clockless_plan(show: &Show, last_live: Option<PlanConfig>) -> PlanConfig {
    let block = match show.clock {
        ClockSource::Aes67 { .. } => audio::aes67_format(show.rate).0,
        _ => last_live.map_or(CLOCKLESS_BLOCK, |plan| plan.block),
    };
    PlanConfig {
        rate: show.rate,
        block,
        io: ENGINE_IO,
    }
}

/// True if `show` takes the rate of its clock: it has no channel and no bus,
/// so nothing in it depends on the rate.
fn takes_clock_rate(show: &Show) -> bool {
    show.channels.is_empty() && show.buses.is_empty()
}

/// The MIDI status after a reconnect of the inputs and the outputs: the
/// first failure.
/// Reconnects `midi` and gives the state of its MIDI map ports: off when
/// the settings name only a surface.
fn reconnected(midi: &mut MidiPorts) -> InputStatus<MidiError> {
    let (inputs, outputs) = midi.reconnect();
    match inputs.and(outputs) {
        Ok(()) if !midi.maps() => InputStatus::Off,
        Ok(()) => InputStatus::Running,
        Err(error) => InputStatus::Failed(Arc::new(error)),
    }
}

/// Runs the lead on its own thread: promoted to `realtime` (the helpers'
/// level), in the device workgroup. Returns the thread and its priority.
fn spawn_lead(
    lead: Lead,
    realtime: Option<RealTime>,
    workgroup: Option<Arc<Workgroup>>,
    avoid: Arc<[usize]>,
) -> Result<(JoinHandle<()>, Priority), HostError> {
    let (priority_tx, priority_rx) = mpsc::sync_channel(1);
    let thread = thread::Builder::new()
        .name("lambda-lead".into())
        .spawn(move || {
            audio::avoid_cores(&avoid);
            let promotion = exec::promote(realtime);
            let _membership = workgroup
                .as_ref()
                .and_then(|group| group.join_current_thread().ok());
            let _ = priority_tx.send(promotion.priority.clone());
            lead.run();
        })?;
    let priority = priority_rx.recv().unwrap_or_else(|_| Priority::Refused {
        reason: "the lead thread stopped before it ran".into(),
    });
    Ok((thread, priority))
}

/// Measures a cost table on a thread at the helpers' priority. On macOS the
/// measuring thread stays at normal priority (`cost::calibrate` says why);
/// its helpers, which work only for a moment in each call, are real-time as
/// in a session.
fn calibrate(
    plan: PlanConfig,
    pool: NonZeroU16,
    realtime: Option<RealTime>,
) -> Result<CostModel, HostError> {
    let (rate, block) = (plan.rate, plan.block);
    let measured = thread::Builder::new()
        .name("lambda-calibrate".into())
        .spawn(move || {
            let _promotion = exec::promote(realtime.filter(|_| !cfg!(target_os = "macos")));
            cost::calibrate(
                rate,
                block,
                PoolConfig {
                    workers: pool,
                    realtime,
                },
            )
        })?
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    measured.map_err(HostError::Calibration)
}

/// A stored table that is measured on this machine for `plan`, or `None`.
fn load_calibration(path: &Path, plan: PlanConfig) -> Option<CostModel> {
    let model = CostModel::decode(&fs::read(path).ok()?).ok()?;
    let machine = CostModel::free(plan.rate, plan.block);
    (model.basis() == BudgetBasis::Measured
        && model.rate() == plan.rate
        && model.block() == plan.block
        && model.machine() == machine.machine())
    .then_some(model)
}

/// The first show of a new data directory: the Front of house starter on
/// the default output device, sized from its channel counts. It runs at
/// 48 kHz when the device supports that rate or does not say, else at the
/// first Lambda rate that it supports. The show has strips, so it does not
/// take the clock's rate as an empty show does (section 8.3); JACK reports
/// its one rate here.
fn new_show() -> Show {
    let device = quanta_audio_io::enumerate_devices()
        .ok()
        .and_then(|devices| {
            let default = devices.iter().position(|device| device.is_default_output);
            devices.into_iter().nth(default.unwrap_or(0))
        });
    let count = |channels: u32| u16::try_from(channels).unwrap_or(u16::MAX);
    let (uid, inputs, outputs, rates) = device.map_or_else(
        || ("default".into(), 0, 0, Vec::new()),
        |device| {
            (
                device.uid,
                count(device.input_channels),
                count(device.output_channels),
                device.sample_rates,
            )
        },
    );
    let supports = |rate: SampleRate| {
        let hz = f64::from(rate.hz());
        rates.is_empty()
            || rates
                .iter()
                .any(|range| (range.minimum..=range.maximum).contains(&hz))
    };
    let rate = std::iter::once(SampleRate::Hz48000)
        .chain(SampleRate::ALL)
        .find(|rate| supports(*rate))
        .unwrap_or(SampleRate::Hz48000);
    let mut show = Show::new(
        ShowId::generate(),
        "New show",
        rate,
        ClockSource::Local(uid),
    );
    // The starter always applies to an empty show. If it did not, the
    // show stays empty, which is still a valid first show.
    let _ = Starter::FrontOfHouse
        .edits(inputs, outputs)
        .and_then(|edits| show.apply(&edits));
    show
}

/// The default pool size: the cores that this thread may use, less one for
/// the I/O thread and the OS. On Linux, [`PluginSide::start`] has removed
/// the plug-in cores, and SMT siblings count as one core
/// ([`physical_cores`]): two DSP workers on one core share its execution
/// units and both miss their deadline. macOS has no plug-in cores: with
/// `plugins` (the supervisor runs), one more performance core stays free
/// for the plug-in workers.
fn pool_size(plugins: bool) -> NonZeroU16 {
    let parallel = thread::available_parallelism()
        .ok()
        .map(std::num::NonZeroUsize::get);
    let cores = quanta_audio_io::performance_cores()
        .map(usize::from)
        .or_else(|| {
            // Available parallelism also has the cgroup CPU quota.
            physical_cores().map(|cores| parallel.map_or(cores, |parallel| cores.min(parallel)))
        })
        .or(parallel)
        .unwrap_or(1);
    let workers = usize::from(plugins && cfg!(target_os = "macos"));
    u16::try_from(cores.saturating_sub(1 + workers))
        .ok()
        .and_then(NonZeroU16::new)
        .unwrap_or(NonZeroU16::MIN)
}

/// The physical cores that this thread may use: its CPUs, with the SMT
/// siblings of a core (`thread_siblings_list` in sysfs) counted once.
/// `None` if the affinity or sysfs cannot be read.
#[cfg(target_os = "linux")]
fn physical_cores() -> Option<usize> {
    use rustix::thread::{CpuSet, sched_getaffinity};
    let allowed = sched_getaffinity(None).ok()?;
    let cpus: Vec<usize> = (0..CpuSet::MAX_CPU)
        .filter(|cpu| allowed.is_set(*cpu))
        .collect();
    count_cores(&cpus, |cpu| {
        let path = format!("/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings_list");
        parse_cpu_list(&std::fs::read_to_string(path).ok()?)
    })
}

#[cfg(not(target_os = "linux"))]
fn physical_cores() -> Option<usize> {
    None
}

/// The cores of `cpus`: each CPU counts unless a lower CPU of `cpus` is
/// one of its `siblings`. `None` if the siblings of a CPU are unknown.
#[cfg(any(target_os = "linux", test))]
fn count_cores(cpus: &[usize], siblings: impl Fn(usize) -> Option<Vec<usize>>) -> Option<usize> {
    let mut cores = 0;
    for &cpu in cpus {
        let first = siblings(cpu)?
            .into_iter()
            .filter(|sibling| cpus.contains(sibling))
            .min()
            .unwrap_or(cpu);
        cores += usize::from(first >= cpu);
    }
    (cores > 0).then_some(cores)
}

/// Parses a Linux CPU list such as `0-3,8,10-11`. `None` if it is not one.
#[cfg(any(target_os = "linux", test))]
fn parse_cpu_list(text: &str) -> Option<Vec<usize>> {
    let mut cpus = Vec::new();
    for range in text.trim().split(',') {
        let (first, last) = range.split_once('-').unwrap_or((range, range));
        let (first, last) = (first.parse::<usize>().ok()?, last.parse::<usize>().ok()?);
        if first > last {
            return None;
        }
        cpus.extend(first..=last);
    }
    Some(cpus)
}

#[cfg(test)]
mod pool_size_tests {
    use super::{count_cores, parse_cpu_list};

    #[test]
    fn cpu_lists_parse_and_smt_siblings_count_once() {
        assert_eq!(
            parse_cpu_list("0-2,8,10-11\n"),
            Some(vec![0, 1, 2, 8, 10, 11])
        );
        assert_eq!(parse_cpu_list("5"), Some(vec![5]));
        for bad in ["", "a", "3-1", "1,", "1--2"] {
            assert_eq!(parse_cpu_list(bad), None, "{bad:?}");
        }
        // Four cores with two threads each: CPU n and n + 4 share a core.
        let siblings = |cpu: usize| Some(vec![cpu % 4, cpu % 4 + 4]);
        assert_eq!(count_cores(&(0..8).collect::<Vec<_>>(), siblings), Some(4));
        // Without CPU 1, its sibling 5 still counts for that core; with
        // only 4 and 5, each is its own core's first.
        assert_eq!(count_cores(&[0, 2, 3, 4, 5, 6, 7], siblings), Some(4));
        assert_eq!(count_cores(&[4, 5], siblings), Some(2));
        // Unknown siblings: no count.
        assert_eq!(count_cores(&[0, 1], |_| None), None);
        assert_eq!(count_cores(&[], siblings), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tunnel::clock::Backend;
    use crate::tunnel::{AppLink, Endpoints, EngineApp};
    use tunnel_device::{Adoption, SimDeviceSpec, SimSystem};
    use tunnel_host::audio::apps::TestPattern;
    use tunnel_types::{
        ChannelRef, EndpointDecl, EndpointId, EndpointKind, PacketTime, RouteOpKind,
    };

    fn context(root: &std::path::Path) -> Context {
        let paths = Paths::open(&DataDir::At(root.to_owned())).unwrap();
        Context {
            settings: Settings::load(&paths).unwrap(),
            store: ShowStore::open(paths.shows()).unwrap(),
            paths,
            calibration: Calibration::Never,
            pool: NonZeroU16::MIN,
            last_live: None,
            tunnel: Arc::new(Mutex::new(None)),
            send: Arc::new(AtomicBool::new(false)),
            aes67: None,
            plugins: PluginSide::start(
                None,
                None,
                None,
                &Paths::open(&DataDir::At(root.to_owned())).unwrap(),
            )
            .unwrap(),
            devices: Vec::new(),
            recorder: Recorder::start(root).unwrap(),
            measure_again: false,
        }
    }

    /// Writes a running show on a device that does not exist, so that a
    /// host on `paths` runs clockless. Without it, a new data directory
    /// gets a show on the default device, which exists on macOS.
    fn write_deviceless_show(paths: &Paths) {
        let show = Show::new(
            ShowId::generate(),
            "No device",
            SampleRate::Hz48000,
            ClockSource::Local("lambda-test-no-device".into()),
        );
        ShowStore::open(paths.shows())
            .unwrap()
            .write_running(&lambda_model::cbor::encode(&show))
            .unwrap();
    }

    /// Runs `body` in a child test process with a JACK server name that does
    /// not exist, so device enumeration never reaches the user's server.
    /// `test` is the test's full path.
    fn without_jack(test: &str, body: impl FnOnce()) {
        const CHILD: &str = "LAMBDA_HOST_UNIT_CHILD";
        if std::env::var_os(CHILD).is_some() {
            body();
            return;
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--include-ignored", "--nocapture"])
            .env(CHILD, "1")
            .env(
                "JACK_DEFAULT_SERVER",
                format!("lambda-none-{}", std::process::id()),
            )
            .status()
            .unwrap();
        assert!(status.success(), "the child test process failed");
    }

    /// Shutdown flushes an edited clockless show, and a fresh Host reloads it.
    #[test]
    fn shutdown_and_restart_restore_the_running_show() {
        without_jack(
            "host::tests::shutdown_and_restart_restore_the_running_show",
            || {
                use lambda_protocol::{
                    ClientHello, PROTOCOL_VERSION, Request, RequestId, Response, StateMode,
                    Subscribe, Transaction,
                };
                let root = std::env::temp_dir()
                    .join(format!("lambda-host-persist-{}", uuid::Uuid::now_v7()));
                let paths = Paths::open(&DataDir::At(root.clone())).unwrap();
                let mut settings = Settings::load(&paths).unwrap();
                settings.workers = Some(NonZeroU16::MIN);
                settings.budget_percent = BudgetPercent::new(60);
                settings.save(&paths).unwrap();
                write_deviceless_show(&paths);
                let config = HostConfig {
                    data: DataDir::At(root.clone()),
                    calibration: Calibration::Never,
                    ..HostConfig::default()
                };
                let request = |host: &Host, request: Request| {
                    let client = host.attach();
                    client
                        .send(ClientMessage::Hello(ClientHello {
                            version: PROTOCOL_VERSION,
                            token: None,
                        }))
                        .unwrap();
                    client
                        .send(ClientMessage::Request(RequestId(1), request))
                        .unwrap();
                    let deadline = Instant::now() + Duration::from_secs(5);
                    loop {
                        let message = client
                            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                            .unwrap()
                            .unwrap();
                        if let EngineMessage::Response(RequestId(1), response) = message {
                            break *response;
                        }
                    }
                };
                let snapshot = |host: &Host| {
                    let Response::Subscribed(subscribed) = request(
                        host,
                        Request::Subscribe(Subscribe {
                            state: StateMode::Snapshot,
                            meters: Vec::new(),
                            telemetry: false,
                            midi: false,
                            ..Subscribe::default()
                        }),
                    ) else {
                        panic!("snapshot request failed");
                    };
                    (subscribed.revision, *subscribed.snapshot.unwrap())
                };
                let host = Host::start(config.clone()).unwrap();
                assert!(matches!(host.status().clock, ClockStatus::Waiting { .. }));
                let (base, original) = snapshot(&host);
                let edits = vec![lambda_model::Edit::RenameShow("Saved by shutdown".into())];
                assert!(matches!(
                    request(&host, Request::Transaction(Transaction { base, edits })),
                    Response::Accepted(_)
                ));
                let (_, expected) = snapshot(&host);
                assert_ne!(expected.name, original.name);
                host.shutdown();
                let host = Host::start(config).unwrap();
                assert_eq!(snapshot(&host).1, expected);
                host.shutdown();
                std::fs::remove_dir_all(root).unwrap();
            },
        );
    }

    struct SimBackend {
        link: AppLink,
        adoption: Adoption,
    }

    impl Backend for SimBackend {
        fn plan(&self) -> Option<PlanConfig> {
            self.link.plan_config(self.adoption)
        }
        fn attach(
            &mut self,
            io: lambda_engine::runtime::IoSide,
        ) -> Result<(), lambda_engine::runtime::IoSide> {
            self.link.attach(io)
        }
        fn cycles(&self) -> u64 {
            self.link.counters().cycles
        }
        fn priority(&self) -> Option<i32> {
            None
        }
    }

    fn wait_for_endpoints(sim: &mut SimSystem, control: &TunnelControl) {
        for _ in 0..40 {
            let mut query = control.all_endpoints();
            let mut records = None;
            assert!(sim.run_until(Duration::from_secs(15), |_| {
                records = query.try_take();
                records.is_some()
            }));
            let records = records.unwrap().unwrap();
            if records.len() == 3 && records.iter().all(|record| record.active_host.is_some()) {
                return;
            }
            sim.run_for(Duration::from_millis(500));
        }
        panic!("both devices must register their endpoints before routing");
    }

    /// The real session path must replace the run when Tunnel commits a new cycle.
    #[test]
    fn tunnel_cycle_change_restarts_a_session_and_clockless_keeps_its_format() {
        without_jack(
            "host::tests::tunnel_cycle_change_restarts_a_session_and_clockless_keeps_its_format",
            tunnel_cycle_change,
        );
    }

    fn tunnel_cycle_change() {
        let root = std::env::temp_dir().join(format!("lambda-host-cycle-{}", uuid::Uuid::now_v7()));
        let mut context = context(&root);
        let endpoints =
            Endpoints::load_or_create(&context.paths.tunnel().join("endpoints")).unwrap();
        let mut sim = SimSystem::new(73);
        let pattern = EndpointId([0x50; 16]);
        let mut source = SimDeviceSpec::host("Source", [10, 0, 0, 1]);
        source.config.endpoints = vec![EndpointDecl {
            id: pattern,
            kind: EndpointKind::Source,
            channel_count: 1,
            label: "Source".into(),
            channel_labels: None,
        }];
        source.config.capabilities.packet_times = vec![PacketTime::N24];
        source.app = Box::new(TestPattern::new(0, None));
        let source = sim.add_device(source).unwrap();
        let (app, link) = EngineApp::new(
            Box::new(crate::tunnel::protect::NoWithhold),
            Arc::new(AtomicBool::new(true)),
        );
        let mut lambda = SimDeviceSpec::host("Lambda", [10, 0, 0, 2]);
        lambda.config.endpoints = endpoints.decls();
        lambda.config.capabilities.packet_times = vec![PacketTime::N24];
        lambda.app = Box::new(app);
        let lambda = sim.add_device(lambda).unwrap();
        sim.create_system(source, tunnel_types::SampleRate::Hz96000)
            .unwrap();
        sim.adopt(source, lambda).unwrap();
        assert!(sim.run_until(Duration::from_secs(30), |sim| sim.status(lambda).registered));
        sim.run_for(Duration::from_millis(20));
        let backend = Arc::new(Mutex::new(SimBackend {
            link,
            adoption: sim.status(lambda).adoption,
        }));
        let clock = TunnelClock::open(Arc::clone(&backend)).unwrap();
        assert_eq!(clock.info().block.get(), 12);
        let show = Show::new(
            ShowId::generate(),
            "Cycle test",
            SampleRate::Hz96000,
            ClockSource::Tunnel,
        );
        let mut session = Session::start(&mut context, show, Ok(Box::new(clock)), 0).unwrap();
        let first_run = session.status.run;
        assert!(!session.clock.as_ref().is_some_and(|clock| clock.failed()));
        sim.run_for(Duration::from_millis(20));
        let control = TunnelControl::new(sim.device_client(lambda).unwrap(), endpoints);
        wait_for_endpoints(&mut sim, &control);
        let request = control.route_into(
            RouteOpKind::Add,
            ChannelRef {
                endpoint: pattern,
                channel: 0,
            },
            0,
            NonZeroU16::MIN,
        );
        sim.wait(request, Duration::from_secs(15)).unwrap();
        assert!(sim.run_until(Duration::from_secs(5), |_| {
            backend
                .lock()
                .unwrap()
                .link
                .counters()
                .block
                .is_some_and(|block| block.get() == 24)
        }));
        // The control loop sees it at its next pass, not at the next check.
        assert!(session.clock.as_ref().is_some_and(|clock| clock.failed()));
        assert!(matches!(
            session.check(&mut context),
            Verdict::Restart(None)
        ));
        let show = session.stop();
        let clock = TunnelClock::open(Arc::clone(&backend)).unwrap();
        let session = Session::start(&mut context, show, Ok(Box::new(clock)), 1).unwrap();
        assert_eq!(session.status.plan.block.get(), 24);
        assert_ne!(session.status.run, first_run);
        sim.run_for(Duration::from_millis(10));
        let plan = session.status.plan;
        let show = session.stop();
        let session =
            Session::start(&mut context, show, Err(ClockError::TunnelWaiting), 2).unwrap();
        assert_eq!(session.status.plan, plan);
        assert_eq!(session.status.costs, CostSource::Clockless);
        drop(session); // Drop must stop and join the parked lead, even without explicit stop.
        drop(context);
        fs::remove_dir_all(root).unwrap();
    }

    /// Ends the lead of a running session as a panicking DSP task does.
    fn panic_lead(state: &mut State) {
        let State::Running(session) = state else {
            panic!("no session runs");
        };
        session.control.stop();
        if let Some(lead) = session.lead.take() {
            lead.join().unwrap();
        }
        let lead = thread::spawn(|| panic!("injected DSP fault"));
        while !lead.is_finished() {
            thread::sleep(Duration::from_millis(1));
        }
        session.lead = Some(lead);
    }

    fn fault(control: &ControlLoop) -> Option<Arc<HostError>> {
        control.status.lock().unwrap().fault.clone()
    }

    /// A faulting engine restarts after 1 s, then 2 s, and stays down after
    /// the third fault within a minute until a manual restart. Faults that
    /// are further apart double the delay up to the cap.
    #[test]
    fn dsp_faults_back_off_then_stay_down_until_a_manual_restart() {
        without_jack(
            "host::tests::dsp_faults_back_off_then_stay_down_until_a_manual_restart",
            dsp_faults_back_off,
        );
    }

    fn test_loop(root: &Path) -> (ControlLoop, Session, Hub, mpsc::SyncSender<MidiEvent>) {
        test_loop_as(root, &crate::redundancy::Role::Standalone)
    }

    /// [`test_loop`] with a redundancy role. An engine that follows has no
    /// link to the other engine.
    fn test_loop_as(
        root: &Path,
        role: &crate::redundancy::Role,
    ) -> (ControlLoop, Session, Hub, mpsc::SyncSender<MidiEvent>) {
        let mut context = context(root);
        context.settings.role = role.clone();
        let paths = context.paths.clone();
        let show = Show::new(
            ShowId::generate(),
            "Faults",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let clock = context.open_clock(&show);
        let session = Session::start(&mut context, show, clock, 0).unwrap();
        let settings = context.settings.clone();
        let (hub, inbox) = Inbox::new();
        let (learn_tx, learn) = mpsc::sync_channel(LEARN_CAPACITY);
        let mut inputs = Inputs::start(hub.clone(), &context.settings, learn_tx.clone());
        inputs.follow(session.control.show().osc);
        let report = inputs.report(&session.status).report();
        let control = ControlLoop {
            status: Arc::new(Mutex::new(inputs.report(&session.status))),
            inputs,
            context,
            clients: Clients {
                inbox,
                greeted: HashSet::new(),
                midi: HashSet::new(),
                report,
                retry: None,
                recorder: None,
                pending: Vec::new(),
                out: Vec::new(),
                editors: Editors::default(),
                phantom: Vec::new(),
            },
            stop: Arc::new(AtomicBool::new(false)),
            manual: Arc::new(AtomicBool::new(false)),
            heartbeat: Arc::new(AtomicU64::new(0)),
            restarts: 0,
            faults: Faults::default(),
            learn,
            learned: HashMap::new(),
            redundancy: Redundancy::new(
                &settings,
                &paths,
                crate::redundancy::Master {
                    switches: Box::new(crate::tunnel::protect::NoSwitches),
                    select: Box::new(crate::tunnel::protect::NoSelect),
                },
                Arc::new(AtomicBool::new(false)),
                Instant::now(),
            ),
            recovery: None,
            devices: DeviceList::default(),
            scans: Vec::new(),
            preamps: Preamps::default(),
            drivers: Drivers::new(paths.root(), 1),
            routed: HashMap::new(),
            phonon_draft: None,
        };
        (control, session, hub, learn_tx)
    }

    fn client_hello() -> ClientMessage {
        ClientMessage::Hello(lambda_protocol::ClientHello {
            version: PROTOCOL_VERSION,
            token: None,
        })
    }

    fn subscribe_midi(enabled: bool) -> ClientMessage {
        ClientMessage::Request(
            lambda_protocol::RequestId(1),
            Request::Subscribe(lambda_protocol::Subscribe {
                state: lambda_protocol::StateMode::Off,
                meters: Vec::new(),
                telemetry: false,
                midi: enabled,
                ..lambda_protocol::Subscribe::default()
            }),
        )
    }

    fn handle_pending(control: &mut ControlLoop, session: &mut Session) {
        let events = control.clients.inbox.drain();
        handle_events(control, session, events);
    }

    fn handle_events(control: &mut ControlLoop, session: &mut Session, events: Vec<Inbound>) {
        for event in events {
            control
                .clients
                .handle(&mut session.control, &mut control.redundancy, event);
        }
    }

    fn assert_greeting(client: &ClientHandle) -> HostReport {
        assert!(matches!(
            client.try_recv().unwrap(),
            Some(EngineMessage::Hello(_))
        ));
        let Some(EngineMessage::Capabilities(capabilities)) = client.try_recv().unwrap() else {
            panic!("capabilities must follow the hello");
        };
        // The host sends object positions: capabilities key 62.
        assert_eq!(capabilities.renderers, crate::renderers::PROTOCOLS);
        let Some(EngineMessage::Host(report)) = client.try_recv().unwrap() else {
            panic!("the host report must follow capabilities");
        };
        *report
    }

    fn dsp_faults_back_off() {
        let root = std::env::temp_dir().join(format!("lambda-faults-{}", uuid::Uuid::now_v7()));
        let (mut control, mut session, hub, _learn_tx) = test_loop(&root);
        let client = hub.attach();
        client.send(client_hello()).unwrap();
        handle_pending(&mut control, &mut session);
        assert_eq!(assert_greeting(&client), control.clients.report);
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let before = |seconds: u64| start + Duration::from_millis(seconds * 1000 - 1);
        let mut state = State::Running(Box::new(session));
        for (fault_at, backoff) in [(0, 1), (2, 2)] {
            panic_lead(&mut state);
            state = control.check(state, at(fault_at));
            assert!(matches!(state, State::Down { .. }));
            assert!(matches!(
                fault(&control).as_deref(),
                Some(HostError::DspFault { retry }) if retry.as_secs() == backoff
            ));
            assert!(
                matches!(client.try_recv().unwrap(), Some(EngineMessage::Host(report))
                if report.fault == Some(HostFault::Dsp { retry_ms: u32::try_from(backoff * 1000).unwrap() }))
            );
            let halfway = at(fault_at) + Duration::from_millis(backoff * 500);
            control.inputs.midi_status = if backoff == 1 {
                InputStatus::Running
            } else {
                InputStatus::Off
            };
            state = control.check(state, halfway);
            assert!(
                matches!(client.try_recv().unwrap(), Some(EngineMessage::Host(report))
                if report.fault == Some(HostFault::Dsp { retry_ms: u32::try_from(backoff * 500).unwrap() }))
            );
            state = control.check(state, before(fault_at + backoff));
            assert!(matches!(state, State::Down { .. }));
            assert!(
                client.try_recv().unwrap().is_none(),
                "backoff is not a countdown"
            );
            state = control.check(state, at(fault_at + backoff));
            assert!(matches!(state, State::Running(_)));
            assert!(fault(&control).is_none());
            assert_eq!(assert_greeting(&client).fault, None);
        }
        panic_lead(&mut state);
        state = control.check(state, at(5));
        assert!(matches!(
            fault(&control).as_deref(),
            Some(HostError::DspHalted)
        ));
        assert!(
            matches!(client.try_recv().unwrap(), Some(EngineMessage::Host(report))
            if report.fault == Some(HostFault::DspHalted))
        );
        state = control.check(state, at(600));
        assert!(client.try_recv().unwrap().is_none());
        assert!(matches!(state, State::Down { retry: None, .. }));
        state = control.manual_restart(state, at(601));
        assert!(matches!(state, State::Running(_)));
        assert!(fault(&control).is_none());
        assert_eq!(control.status.lock().unwrap().restarts, 3);
        assert_eq!(assert_greeting(&client).fault, None);
        // The manual restart forgot the faults: the next one waits 1 s.
        panic_lead(&mut state);
        state = control.check(state, at(602));
        assert!(matches!(
            fault(&control).as_deref(),
            Some(HostError::DspFault { retry }) if retry.as_secs() == 1
        ));
        drop(state);
        drop(control);
        fs::remove_dir_all(root).unwrap();

        let mut faults = Faults::default();
        let delays: Vec<_> = (0..8)
            .map(|fault| faults.record(at(40 * fault)).map(|delay| delay.as_secs()))
            .collect();
        assert_eq!(
            delays,
            [1, 2, 4, 8, 16, 30, 30, 30].map(Some),
            "faults 40 s apart never reach the limit"
        );
    }

    /// Reports retain error text and admission reasons, but omit local-only counters.
    #[test]
    fn host_reports_include_start_input_and_admission_changes() {
        without_jack(
            "host::tests::host_reports_include_start_input_and_admission_changes",
            host_report_changes,
        );
    }

    #[allow(clippy::too_many_lines, reason = "one scenario of report changes")]
    fn host_report_changes() {
        let root = std::env::temp_dir().join(format!("lambda-report-{}", uuid::Uuid::now_v7()));
        let (mut control, mut session, hub, _learn) = test_loop(&root);
        let client = hub.attach();
        client.send(client_hello()).unwrap();
        handle_pending(&mut control, &mut session);
        let initial = assert_greeting(&client);
        assert!(matches!(initial.clock, ClockReport::Waiting(ref reason) if !reason.is_empty()));
        assert_eq!(initial.midi, InputReport::Off);
        assert_eq!(initial.osc, InputReport::Off);
        assert!(initial.unadmitted.is_empty());
        let error = MidiError::MissingPort("Test input".into());
        let reason = error.to_string();
        control.inputs.midi_status = InputStatus::Failed(Arc::new(error));
        control.inputs.osc_status = InputStatus::Running;
        let state = State::Running(Box::new(session));
        control.publish(&state, Instant::now());
        let mut expected = initial.clone();
        expected.midi = InputReport::Failed(reason);
        expected.osc = InputReport::Running;
        assert_eq!(
            client.try_recv().unwrap(),
            Some(EngineMessage::Host(Box::new(expected.clone())))
        );
        control.publish(&state, Instant::now());
        assert!(client.try_recv().unwrap().is_none());
        let State::Running(session) = state else {
            unreachable!()
        };
        let show = session.stop();
        let state = State::Down {
            show: Box::new(show),
            retry: None,
        };
        {
            let mut status = control.status.lock().unwrap();
            status.fault = Some(Arc::new(HostError::Thread(std::io::Error::other(
                "Test start failure",
            ))));
            status.unadmitted = Some(vec![lambda_protocol::Reason {
                limit: lambda_protocol::Limit::IoChannels,
                needed: 2,
                available: 1,
                objects: Vec::new(),
            }]);
            expected.fault = Some(HostFault::Start(status.fault.as_ref().unwrap().to_string()));
            expected.unadmitted = status.unadmitted.clone().unwrap();
        }
        control.publish(&state, Instant::now());
        assert_eq!(
            client.try_recv().unwrap(),
            Some(EngineMessage::Host(Box::new(expected.clone())))
        );
        let waiting = hub.attach();
        waiting.send(client_hello()).unwrap();
        waiting.send(subscribe_midi(true)).unwrap();
        control.clients.wait_down();
        assert_eq!(
            waiting.try_recv().unwrap(),
            Some(EngineMessage::Host(Box::new(expected.clone())))
        );
        assert!(control.clients.greeted.contains(&waiting.id()));
        // The object sender is a hub client too: count this client's work.
        let held = (control.clients.pending.iter())
            .filter(|event| matches!(event, Inbound::Message(id, _) if *id == waiting.id()))
            .count();
        assert_eq!(held, 1);
        control.status.lock().unwrap().fault = Some(Arc::new(HostError::DspHalted));
        control.publish(&state, Instant::now());
        expected.fault = Some(HostFault::DspHalted);
        for client in [&client, &waiting] {
            assert_eq!(
                client.try_recv().unwrap(),
                Some(EngineMessage::Host(Box::new(expected.clone())))
            );
        }
        // A new hello while halted reports the fault without inventing an engine run.
        let halted = hub.attach();
        halted.send(client_hello()).unwrap();
        control.clients.wait_down();
        assert_eq!(
            halted.try_recv().unwrap(),
            Some(EngineMessage::Host(Box::new(expected)))
        );
        assert!(halted.try_recv().unwrap().is_none());
        let state = control.manual_restart(state, Instant::now());
        for client in [&client, &waiting, &halted] {
            assert_eq!(assert_greeting(client).fault, None);
        }
        let State::Running(mut session) = state else {
            panic!("manual restart must recover the engine");
        };
        let pending = std::mem::take(&mut control.clients.pending);
        handle_events(&mut control, &mut session, pending);
        assert!(matches!(
            waiting.try_recv().unwrap(),
            Some(EngineMessage::Response(_, response))
                if matches!(*response, lambda_protocol::Response::Subscribed(_))
        ));
        assert!(control.clients.midi.contains(&waiting.id()));
        drop(session);
        drop(control);
        fs::remove_dir_all(root).unwrap();
    }

    /// Hellos are checked while down, and refused or detached clients retain no work.
    #[test]
    fn down_clients_check_hellos_and_drop_refused_or_detached_requests() {
        let (hub, inbox) = Inbox::new();
        let report = HostReport {
            clock: ClockReport::Waiting("Test clock".into()),
            fault: Some(HostFault::DspHalted),
            unadmitted: Vec::new(),
            midi: InputReport::Off,
            osc: InputReport::Off,
            aes67: None,
            racks: Vec::new(),
            redundancy: None,
            devices: None,
            vm: None,
            preamps: Vec::new(),
            compensation: None,
            renderers: Vec::new(),
            drivers: Vec::new(),
            recovery: None,
            recall: None,
            surface: Vec::new(),
            plugins: None,
        };
        let mut clients = Clients {
            inbox,
            greeted: HashSet::new(),
            midi: HashSet::new(),
            report: report.clone(),
            retry: None,
            recorder: None,
            pending: Vec::new(),
            out: Vec::new(),
            editors: Editors::default(),
            phantom: Vec::new(),
        };
        let client = hub.attach();
        client.send(subscribe_midi(true)).unwrap();
        clients.wait_down();
        assert!(matches!(
            client.try_recv().unwrap(),
            Some(EngineMessage::Refused(Refusal {
                reason: RefusalReason::Unauthorized,
                ..
            }))
        ));
        client.send(client_hello()).unwrap();
        client.send(subscribe_midi(true)).unwrap();
        clients.wait_down();
        assert_eq!(
            client.try_recv().unwrap(),
            Some(EngineMessage::Host(Box::new(report.clone())))
        );
        assert_eq!(clients.pending.len(), 1);
        clients.midi.insert(client.id());
        client
            .send(ClientMessage::Hello(lambda_protocol::ClientHello {
                version: lambda_protocol::ProtocolVersion {
                    major: 99,
                    ..lambda_protocol::PROTOCOL_VERSION
                },
                token: None,
            }))
            .unwrap();
        clients.wait_down();
        assert!(matches!(
            client.try_recv().unwrap(),
            Some(EngineMessage::Refused(Refusal {
                reason: RefusalReason::UnsupportedVersion,
                ..
            }))
        ));
        assert!(!clients.greeted.contains(&client.id()));
        assert!(!clients.midi.contains(&client.id()));
        assert!(clients.pending.is_empty());
        let changed = HostReport {
            midi: InputReport::Running,
            ..report
        };
        clients.publish(changed, None, Instant::now());
        assert!(client.try_recv().unwrap().is_none());
        client.send(client_hello()).unwrap();
        client.send(subscribe_midi(true)).unwrap();
        clients.wait_down();
        assert!(matches!(
            client.try_recv().unwrap(),
            Some(EngineMessage::Host(_))
        ));
        assert_eq!(clients.pending.len(), 1);
        let id = client.id();
        drop(client);
        clients.wait_down();
        assert!(!clients.greeted.contains(&id));
        assert!(clients.pending.is_empty());
    }

    /// Report resends use the same retry deadline, not a fresh backoff.
    #[test]
    fn dsp_retry_reports_use_the_time_left_when_sent() {
        let (hub, inbox) = Inbox::new();
        let client = hub.attach();
        let start = Instant::now();
        let report = HostReport {
            clock: ClockReport::Waiting("Test clock".into()),
            fault: Some(HostFault::Dsp { retry_ms: 2000 }),
            unadmitted: Vec::new(),
            midi: InputReport::Off,
            osc: InputReport::Off,
            aes67: None,
            racks: Vec::new(),
            redundancy: None,
            devices: None,
            vm: None,
            preamps: Vec::new(),
            compensation: None,
            renderers: Vec::new(),
            drivers: Vec::new(),
            recovery: None,
            recall: None,
            surface: Vec::new(),
            plugins: None,
        };
        let mut clients = Clients {
            inbox,
            greeted: HashSet::from([client.id()]),
            midi: HashSet::new(),
            report: report.clone(),
            retry: Some(start + Duration::from_secs(2)),
            recorder: None,
            pending: Vec::new(),
            out: Vec::new(),
            editors: Editors::default(),
            phantom: Vec::new(),
        };
        let halfway = start + Duration::from_secs(1);
        clients.publish(report.clone(), clients.retry, halfway);
        assert!(
            client.try_recv().unwrap().is_none(),
            "no periodic countdown"
        );
        assert_eq!(
            clients.report_at(halfway).fault,
            Some(HostFault::Dsp { retry_ms: 1000 })
        );
        let changed = HostReport {
            midi: InputReport::Running,
            ..report
        };
        clients.publish(changed.clone(), clients.retry, halfway);
        let expected = HostReport {
            fault: Some(HostFault::Dsp { retry_ms: 1000 }),
            ..changed
        };
        assert_eq!(
            client.try_recv().unwrap(),
            Some(EngineMessage::Host(Box::new(expected)))
        );
        assert_eq!(
            clients.report_at(start + Duration::from_secs(3)).fault,
            Some(HostFault::Dsp { retry_ms: 0 })
        );
    }

    fn midi_event(controller: u8, value: u8) -> MidiEvent {
        MidiEvent::ControlChange {
            channel: lambda_model::MidiChannel::new(0).unwrap(),
            controller: lambda_model::U7::new(controller).unwrap(),
            value: lambda_model::U7::new(value).unwrap(),
        }
    }

    fn set_midi(
        control: &mut ControlLoop,
        session: &mut Session,
        client: &ClientHandle,
        enabled: bool,
    ) {
        client.send(subscribe_midi(enabled)).unwrap();
        handle_pending(control, session);
        assert!(
            matches!(client.try_recv().unwrap(), Some(EngineMessage::Response(_, response))
            if matches!(*response, lambda_protocol::Response::Subscribed(_)))
        );
    }

    /// Learn is opt-in, deduplicated by pattern, and reset on a new greeting.
    #[test]
    fn midi_learn_follows_subscriptions_and_limits_repeated_patterns() {
        without_jack(
            "host::tests::midi_learn_follows_subscriptions_and_limits_repeated_patterns",
            midi_learn,
        );
    }

    fn midi_learn() {
        let root = std::env::temp_dir().join(format!("lambda-learn-{}", uuid::Uuid::now_v7()));
        let (mut control, mut session, hub, learn) = test_loop(&root);
        let learner = hub.attach();
        let observer = hub.attach();
        for client in [&learner, &observer] {
            client.send(client_hello()).unwrap();
        }
        handle_pending(&mut control, &mut session);
        for client in [&learner, &observer] {
            assert_greeting(client);
        }
        let start = Instant::now();
        learn.send(midi_event(7, 0)).unwrap();
        control.send_midi(start); // No listeners: do not save old gestures for a later learner.
        set_midi(&mut control, &mut session, &learner, true);
        set_midi(&mut control, &mut session, &observer, false);
        control.send_midi(start);
        assert!(learner.try_recv().unwrap().is_none());
        for (controller, value) in [(7, 1), (8, 2), (7, 3), (8, 4)] {
            learn.send(midi_event(controller, value)).unwrap();
        }
        control.send_midi(start);
        for controller in [7, 8] {
            assert_eq!(
                learner.try_recv().unwrap(),
                Some(EngineMessage::Midi(midi_event(controller, 0).pattern()))
            );
        }
        assert!(learner.try_recv().unwrap().is_none());
        assert!(observer.try_recv().unwrap().is_none());
        learn.send(midi_event(7, 127)).unwrap();
        control.send_midi(start + MIDI_LEARN_INTERVAL.saturating_sub(Duration::from_millis(1)));
        assert!(learner.try_recv().unwrap().is_none());
        learn.send(midi_event(7, 126)).unwrap();
        control.send_midi(start + MIDI_LEARN_INTERVAL);
        assert_eq!(
            learner.try_recv().unwrap(),
            Some(EngineMessage::Midi(midi_event(7, 0).pattern()))
        );
        set_midi(&mut control, &mut session, &learner, false);
        learn.send(midi_event(9, 0)).unwrap();
        control.send_midi(start + MIDI_LEARN_INTERVAL);
        assert!(learner.try_recv().unwrap().is_none());
        set_midi(&mut control, &mut session, &learner, true);
        control
            .clients
            .greet(&session.control, learner.id(), session.control.hello());
        assert_greeting(&learner);
        learn.send(midi_event(10, 0)).unwrap();
        control.send_midi(start + MIDI_LEARN_INTERVAL);
        assert!(learner.try_recv().unwrap().is_none());
        set_midi(&mut control, &mut session, &learner, true);
        learner
            .send(ClientMessage::Hello(lambda_protocol::ClientHello {
                version: lambda_protocol::ProtocolVersion {
                    major: 99,
                    ..lambda_protocol::PROTOCOL_VERSION
                },
                token: None,
            }))
            .unwrap();
        handle_pending(&mut control, &mut session);
        assert!(matches!(
            learner.try_recv().unwrap(),
            Some(EngineMessage::Refused(_))
        ));
        assert!(!control.clients.midi.contains(&learner.id()));
        set_midi(&mut control, &mut session, &observer, true);
        let id = observer.id();
        drop(observer);
        control.clients.wait_down();
        assert!(!control.clients.greeted.contains(&id));
        assert!(!control.clients.midi.contains(&id));
        drop(session);
        drop(control);
        fs::remove_dir_all(root).unwrap();
    }

    /// Host and MIDI messages use the real TLS WebSocket path, without MIDI devices.
    #[test]
    fn remote_client_receives_host_report_and_midi_learn() {
        without_jack(
            "host::tests::remote_client_receives_host_report_and_midi_learn",
            remote_host_and_midi,
        );
    }

    fn remote_host_and_midi() {
        use crate::server::{Server, ServerConfig};
        use lambda_client::{FileStore, RemoteError, RemoteLink};
        use std::net::{Ipv4Addr, SocketAddr};

        let root =
            std::env::temp_dir().join(format!("lambda-remote-learn-{}", uuid::Uuid::now_v7()));
        let (control, session, hub, learn) = test_loop(&root);
        let report = control.clients.report.clone();
        let stop = Arc::clone(&control.stop);
        let engine = control.context.settings.engine;
        let control = thread::spawn(move || control.run(session));
        let mut server = Server::start(
            hub,
            ServerConfig {
                bind: Ipv4Addr::LOCALHOST,
                advertise: false,
                pairing: true,
                data_dir: root.join("server"),
                port: 0,
                engine_name: "Learn test".into(),
                engine_id: engine,
                web: None,
            },
        )
        .unwrap();
        let wait = Duration::from_secs(5);
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, server.local_addr().port()));
        assert!(matches!(
            RemoteLink::connect(
                address,
                None,
                "Learner",
                &FileStore::new(root.join("client"))
            ),
            Err(RemoteError::PairingRequired)
        ));
        let code = server.recv_pairing_timeout(wait).unwrap().code;
        // MIDI learn binds: the operator gives the code full access.
        let full = lambda_protocol::Access::Full;
        server.set_pairing_access(full.clone()).unwrap();
        let link = RemoteLink::connect(
            address,
            Some(code),
            "Learner",
            &FileStore::new(root.join("client")),
        )
        .unwrap();
        link.send(client_hello()).unwrap();
        // The server says the access first.
        assert_eq!(
            link.recv_timeout(wait).unwrap(),
            Some(EngineMessage::Access(full))
        );
        assert!(matches!(
            link.recv_timeout(wait).unwrap(),
            Some(EngineMessage::Hello(_))
        ));
        assert!(matches!(
            link.recv_timeout(wait).unwrap(),
            Some(EngineMessage::Capabilities(_))
        ));
        assert_eq!(
            link.recv_timeout(wait).unwrap(),
            Some(EngineMessage::Host(Box::new(report)))
        );
        // The recorder's state comes after the report, and again when its
        // first folder listing comes.
        let next = || {
            std::iter::from_fn(|| link.recv_timeout(wait).unwrap())
                .find(|message| !matches!(message, EngineMessage::Recorder(_)))
        };
        link.send(subscribe_midi(true)).unwrap();
        assert!(matches!(next(), Some(EngineMessage::Response(_, response))
            if matches!(*response, lambda_protocol::Response::Subscribed(_))));
        let event = midi_event(7, 64);
        learn.send(event).unwrap();
        assert_eq!(next(), Some(EngineMessage::Midi(event.pattern())));
        drop(link);
        server.stop().unwrap();
        stop.store(true, Ordering::Release);
        control.join().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn clockless_admission_is_free_even_when_a_table_is_stored() {
        use lambda_engine::plan::IoChannels;
        let root = std::env::temp_dir().join(format!("lambda-clockless-{}", uuid::Uuid::now_v7()));
        let mut context = context(&root);
        let plan = PlanConfig {
            rate: SampleRate::Hz96000,
            block: BlockFrames::new(128).unwrap(),
            io: IoChannels {
                inputs: 8,
                outputs: 8,
            },
        };
        let measured = CostModel::free(plan.rate, plan.block);
        paths::write_atomic(
            &context.paths.calibration_table(plan.rate, plan.block, 1),
            &measured.encode(),
        )
        .unwrap();
        let (costs, source) = context.costs(plan, None, false).unwrap();
        assert_eq!(source, CostSource::Clockless);
        assert_eq!(costs.encode(), measured.encode());
        drop(context);
        fs::remove_dir_all(root).unwrap();
    }

    /// Finding of the first Mac run: a wrong stored table stays until it is
    /// measured again. With `measure_again` the next start with a clock
    /// measures and replaces the stored table, once; then the stored one
    /// serves again.
    #[test]
    fn measuring_again_replaces_the_stored_table_once() {
        use lambda_engine::plan::IoChannels;
        let root = std::env::temp_dir().join(format!("lambda-measure-{}", uuid::Uuid::now_v7()));
        let mut context = context(&root);
        context.calibration = Calibration::IfMissing;
        let plan = PlanConfig {
            rate: SampleRate::Hz48000,
            block: BlockFrames::new(64).unwrap(),
            io: IoChannels {
                inputs: 8,
                outputs: 8,
            },
        };
        let path = context.paths.calibration_table(plan.rate, plan.block, 1);
        // A table with no op: each op costs the unknown time, far too much.
        let wrong = CostModel::measured(plan.rate, plan.block, HashMap::new(), Vec::new());
        paths::write_atomic(&path, &wrong.encode()).unwrap();
        let (_, source) = context.costs(plan, None, true).unwrap();
        assert_eq!(source, CostSource::Stored);
        context.measure_again = true;
        let (costs, source) = context.costs(plan, None, true).unwrap();
        assert_eq!(source, CostSource::Measured);
        let stored = fs::read(&path).unwrap();
        assert_ne!(stored, wrong.encode(), "the wrong table is replaced");
        assert_eq!(stored, costs.encode());
        let (_, source) = context.costs(plan, None, true).unwrap();
        assert_eq!(source, CostSource::Stored, "it measures once");
        drop(context);
        fs::remove_dir_all(root).unwrap();
    }

    /// Answers `request` as the control loop does, from a new client.
    fn ask_host(
        control: &mut ControlLoop,
        state: &mut State,
        hub: &Hub,
        request: HostRequest,
    ) -> Response {
        let client = hub.attach();
        client.send(client_hello()).unwrap();
        client
            .send(ClientMessage::Request(RequestId(1), Request::Host(request)))
            .unwrap();
        let State::Running(session) = state else {
            panic!("the session runs");
        };
        let mut asked = Vec::new();
        for event in control.clients.inbox.drain() {
            asked.extend(control.clients.handle(
                &mut session.control,
                &mut control.redundancy,
                event,
            ));
        }
        for (from, id, host) in asked {
            control.host_request(state, (from, id), host);
        }
        std::iter::from_fn(|| client.try_recv().unwrap())
            .find_map(|message| match message {
                EngineMessage::Response(RequestId(1), response) => Some(*response),
                _ => None,
            })
            .expect("an answer")
    }

    /// `MeasureCosts` says in words why a host does not measure: a
    /// follower, a host started not to measure, a session with no clock.
    /// Else it answers `Done` and the next session measures first.
    #[test]
    fn measure_costs_refuses_in_words_or_measures_at_the_next_session() {
        without_jack(
            "host::tests::measure_costs_refuses_in_words_or_measures_at_the_next_session",
            || {
                let refused = |answer: Response, words: &str| {
                    assert!(
                        matches!(&answer, Response::HostRefused(why) if why.contains(words)),
                        "{words}: {answer:?}"
                    );
                };
                let root =
                    std::env::temp_dir().join(format!("lambda-measure-{}", uuid::Uuid::now_v7()));
                let role = crate::redundancy::Role::Protected {
                    group: NonZeroU16::new(7).unwrap(),
                    side: crate::tunnel::protect::Side::Backup,
                    peer: None,
                };
                let (mut control, session, hub, _learn) = test_loop_as(&root, &role);
                control.context.calibration = Calibration::IfMissing;
                let mut state = State::Running(Box::new(session));
                let answer = ask_host(&mut control, &mut state, &hub, HostRequest::MeasureCosts);
                refused(answer, "follows the engine in control");
                drop((control, state));
                fs::remove_dir_all(&root).unwrap();

                let (mut control, session, hub, _learn) = test_loop(&root);
                let mut state = State::Running(Box::new(session));
                let answer = ask_host(&mut control, &mut state, &hub, HostRequest::MeasureCosts);
                refused(answer, "not to measure");
                control.context.calibration = Calibration::IfMissing;
                let answer = ask_host(&mut control, &mut state, &hub, HostRequest::MeasureCosts);
                refused(answer, "No audio device runs");
                assert!(!control.manual.load(Ordering::Acquire), "nothing restarts");

                // As a session on a clock, with a stored table.
                if let State::Running(session) = &mut state {
                    session.status.costs = CostSource::Stored;
                }
                let answer = ask_host(&mut control, &mut state, &hub, HostRequest::MeasureCosts);
                assert_eq!(answer, Response::Done);
                assert!(control.manual.load(Ordering::Acquire), "a new session");
                assert!(control.context.measure_again, "which measures first");
                drop((control, state));
                fs::remove_dir_all(root).unwrap();
            },
        );
    }

    /// Sends `request` from `client` and waits for its response. Other
    /// messages go to `seen`.
    fn host_answer(
        client: &ClientHandle,
        id: u32,
        request: HostRequest,
        seen: &mut Vec<EngineMessage>,
    ) -> Response {
        client
            .send(ClientMessage::Request(
                RequestId(id),
                Request::Host(request),
            ))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match client.recv_timeout(left).unwrap().expect("a response") {
                EngineMessage::Response(RequestId(to), response) if to == id => break *response,
                other => seen.push(other),
            }
        }
    }

    /// The rack time floor is a host setting: a changed row is saved and
    /// the next session admits racks with it; a reset stores no table, so
    /// the default table is in use again. Bad values, and any plug-in
    /// setting on a host without plug-ins, are refused and save nothing.
    #[test]
    fn rack_floor_changes_are_saved_and_admission_uses_them() {
        use crate::plugin_settings::PluginSettings;
        use lambda_model::{Channel, ChannelId, FxId, FxInstance, Width};
        use lambda_protocol::{Limit, RackPlatform};

        let root = std::env::temp_dir().join(format!("lambda-rack-floor-{}", uuid::Uuid::now_v7()));
        let (mut control, session, _hub, _learn) = test_loop(&root);
        control.context.plugins = PluginSide::fake(PluginSettings {
            cores: vec![1],
            ..PluginSettings::default()
        });
        // A clockless session: 64 frames at 48 kHz, so the rack has the
        // whole 1333 µs block.
        let mut show = session.stop();
        let plugin = lambda_engine::rack::fake::fake_catalog().remove(0);
        let fx = FxInstance::plugin(FxId::generate(), Width::Mono, plugin);
        let mut channel = Channel::new(ChannelId::generate(), "Vocal", Width::Mono);
        channel.inserts[0] = Some(fx.id);
        show.fx.push(fx);
        show.channels.push(channel);
        let state = control.restart(show, None, Instant::now());
        let native = |block, floor_us| HostChange::RackFloor {
            platform: RackPlatform::Native,
            block,
            floor_us,
        };
        let mut apply = |state: State, changes: Vec<HostChange>| {
            let mut state = state;
            let answer = control.change_settings(&mut state, &changes);
            let Response::HostSettings { settings, effects } = answer else {
                panic!("{changes:?} is accepted: {answer:?}");
            };
            assert!(
                effects
                    .iter()
                    .all(|effect| *effect == HostEffect::NewSession)
            );
            let state = control.manual_restart(state, Instant::now());
            let State::Running(session) = &state else {
                panic!("the session runs");
            };
            let limits: Vec<Limit> = session
                .control
                .unadmitted()
                .unwrap_or_default()
                .iter()
                .map(|reason| reason.limit)
                .collect();
            (state, settings, limits)
        };
        let stored =
            || PluginSettings::load(&Paths::open(&DataDir::At(root.clone())).unwrap()).unwrap();

        let (next, settings, limits) = apply(state, vec![native(64, 5_000)]);
        assert_eq!(
            limits,
            [Limit::RackWindow],
            "5000 µs does not fit a 1333 µs block"
        );
        let row = settings
            .plugins
            .unwrap()
            .rows
            .into_iter()
            .find(|row| row.changed);
        assert_eq!(row.map(|row| (row.block, row.floor_us)), Some((64, 5_000)));
        assert!(stored().table.is_some());
        let (next, _, limits) = apply(next, vec![native(64, 100)]);
        assert_eq!(limits, [], "100 µs fits");
        let (next, settings, _) = apply(next, vec![HostChange::ResetRackFloors]);
        assert_eq!(stored().table, None, "the default table again");
        assert!(
            settings
                .plugins
                .unwrap()
                .rows
                .iter()
                .all(|row| !row.changed)
        );
        if let State::Running(session) = next {
            session.stop();
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// Spec (architecture 8.9, "Plug-in costs"; review of 14 November,
    /// finding 2): in a clockless session (64 frames at 48 kHz, a 1333 µs
    /// window, a 200 µs floor), an imported cost of 1000 µs refuses the
    /// show with `PluginCost` (200 + 1250 µs); `ClearPluginCosts` answers
    /// `Done` and starts a new session, which admits the show. A learned
    /// cost of the same 1000 µs never refuses: the show runs, and the rack
    /// report gives the learned cost and the 1450 µs that the rack needs,
    /// above its window, for the warning.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one scenario, step by step")]
    fn a_cleared_imported_cost_lets_the_show_run_and_a_learned_one_only_warns() {
        use crate::plugin_settings::{CostKey, ImportedCost, PluginSettings, parse_row};
        use lambda_model::{Channel, ChannelId, FxId, FxInstance, Width};
        use lambda_protocol::{Limit, PluginCostLine};

        let root =
            std::env::temp_dir().join(format!("lambda-clear-costs-{}", uuid::Uuid::now_v7()));
        let (mut control, session, hub, _learn) = test_loop(&root);
        let plugin = lambda_engine::rack::fake::fake_catalog().remove(0);
        let key = CostKey {
            class_id: plugin.class_id.clone(),
            version: plugin.version.clone(),
            platform: plugin.platform,
            vm: false,
            block: 64,
            rate: 48_000,
        };
        let settings = PluginSettings {
            cores: vec![1],
            table: Some(vec![parse_row("native:64:200").unwrap()]),
            ..PluginSettings::default()
        };
        let mut imported = settings.clone();
        imported.imported.insert(
            key.clone(),
            ImportedCost {
                name: plugin.name.clone(),
                time: Duration::from_millis(1),
                foreign: false,
            },
        );
        control.context.plugins = PluginSide::fake(imported);
        let mut show = session.stop();
        let fx = FxInstance::plugin(FxId::generate(), Width::Mono, plugin);
        let id = fx.id;
        let mut channel = Channel::new(ChannelId::generate(), "Vocal", Width::Mono);
        channel.inserts[0] = Some(fx.id);
        show.fx.push(fx);
        show.channels.push(channel);
        let limits = |state: &State| {
            let State::Running(session) = state else {
                panic!("the session runs");
            };
            (session.control.unadmitted().unwrap_or_default().iter())
                .map(|reason| reason.limit)
                .collect::<Vec<_>>()
        };
        let mut state = control.restart(show, None, Instant::now());
        assert_eq!(limits(&state), [Limit::PluginCost]);

        let client = hub.attach();
        client.send(client_hello()).unwrap();
        let clear = Request::Host(HostRequest::ClearPluginCosts(None));
        client
            .send(ClientMessage::Request(RequestId(1), clear))
            .unwrap();
        let State::Running(session) = &mut state else {
            unreachable!()
        };
        let mut asked = Vec::new();
        for event in control.clients.inbox.drain() {
            asked.extend(control.clients.handle(
                &mut session.control,
                &mut control.redundancy,
                event,
            ));
        }
        for (from, request, host) in asked {
            control.host_request(&mut state, (from, request), host);
        }
        let answer =
            std::iter::from_fn(|| client.try_recv().unwrap()).find_map(|message| match message {
                EngineMessage::Response(RequestId(1), response) => Some(*response),
                _ => None,
            });
        assert_eq!(answer, Some(Response::Done));
        assert!(
            control.manual.load(Ordering::Acquire),
            "an imported cost went: a new session"
        );
        let state = control.manual_restart(state, Instant::now());
        assert_eq!(limits(&state), [], "no imported cost: admitted");
        let stored =
            PluginSettings::load(&Paths::open(&DataDir::At(root.clone())).unwrap()).unwrap();
        assert!(stored.imported.is_empty(), "the clear is saved");

        let mut learned = settings;
        learned.learn(key, "Fake gain", Duration::from_millis(1), true);
        control.context.plugins = PluginSide::fake(learned);
        let state = control.manual_restart(state, Instant::now());
        assert_eq!(limits(&state), [], "a learned cost never refuses");
        let state = control.check(state, Instant::now());
        let State::Running(session) = &state else {
            panic!("the session runs");
        };
        let rack = &session.status.racks[0];
        assert_eq!(
            rack.costs,
            [PluginCostLine {
                fx: id,
                imported_ns: None,
                foreign: false,
                learned_ns: Some(1_000_000),
            }]
        );
        assert_eq!(rack.need_ns, 1_450_000);
        assert!(rack.need_ns > rack.window_ns, "the host warns");
        if let State::Running(session) = state {
            session.stop();
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// A rack limit out of range, and any plug-in setting on a host that
    /// runs no plug-ins, is refused with a reason and saves nothing.
    #[test]
    fn rack_limits_are_refused_out_of_range_and_without_plugins() {
        use crate::plugin_settings::PluginSettings;
        use lambda_protocol::RackPlatform;

        let root =
            std::env::temp_dir().join(format!("lambda-rack-limits-{}", uuid::Uuid::now_v7()));
        let (mut control, session, _hub, _learn) = test_loop(&root);
        control.context.plugins = PluginSide::fake(PluginSettings::default());
        let mut state = State::Running(Box::new(session));
        let native = |block, floor_us| HostChange::RackFloor {
            platform: RackPlatform::Native,
            block,
            floor_us,
        };
        let stored =
            || PluginSettings::load(&Paths::open(&DataDir::At(root.clone())).unwrap()).unwrap();
        let before = stored();
        for bad in [
            native(0, 300),
            native(257, 300),
            native(64, 0),
            native(64, 100_001),
            HostChange::PluginWorkers(0),
            HostChange::PluginWorkers(65),
        ] {
            let answer = control.change_settings(&mut state, std::slice::from_ref(&bad));
            assert!(matches!(answer, Response::HostRefused(_)), "{bad:?}");
        }
        assert_eq!(stored(), before, "a refused change saves nothing");

        control.context.plugins = PluginSide::start(
            None,
            None,
            None,
            &Paths::open(&DataDir::At(root.clone())).unwrap(),
        )
        .unwrap();
        for change in [
            native(64, 300),
            HostChange::ResetRackFloors,
            HostChange::PluginWorkers(4),
        ] {
            let answer = control.change_settings(&mut state, std::slice::from_ref(&change));
            assert_eq!(
                answer,
                Response::HostRefused("this engine runs no plug-ins".into()),
                "{change:?}"
            );
        }
        if let State::Running(session) = state {
            session.stop();
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// A settings change from a client is checked as the command line
    /// checks it, all or none, saved, and read back. A change that the
    /// running engine uses starts a new session, with a new hello.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one case per kind of change")]
    fn host_settings_changes_are_checked_saved_and_start_a_session() {
        without_jack(
            "host::tests::host_settings_changes_are_checked_saved_and_start_a_session",
            || {
                let root = std::env::temp_dir()
                    .join(format!("lambda-host-settings-{}", uuid::Uuid::now_v7()));
                write_deviceless_show(&Paths::open(&DataDir::At(root.clone())).unwrap());
                let host = Host::start(HostConfig {
                    data: DataDir::At(root.clone()),
                    calibration: Calibration::Never,
                    ..HostConfig::default()
                })
                .unwrap();
                let client = host.attach();
                client.send(client_hello()).unwrap();
                let mut seen = Vec::new();
                let Response::HostSettings { settings, effects } =
                    host_answer(&client, 1, HostRequest::Read, &mut seen)
                else {
                    panic!("a read answers the settings");
                };
                assert!(effects.is_empty());
                assert_eq!(settings.name, "Lambda");
                assert_eq!(settings.block, audio::DEFAULT_FRAMES);
                assert_eq!(settings.midi_available, Some(vec!["Test input".into()]));
                assert!(settings.midi_outputs.is_empty());
                assert_eq!(
                    settings.midi_outputs_available,
                    Some(vec!["Test output".into()])
                );
                let first = seen.iter().find_map(|message| match message {
                    EngineMessage::Hello(hello) => Some(hello.run),
                    _ => None,
                });
                let saved = || Settings::load(host.paths()).unwrap();
                let before = saved();
                for bad in [
                    vec![HostChange::Name("Rack".into()), HostChange::Block(0)],
                    vec![HostChange::TunnelInterfaces(vec!["10.0.0.300".into()])],
                    vec![HostChange::Aes67Interface(Some("10.0.0.2/33".into()))],
                    vec![HostChange::Budget(0)],
                    vec![HostChange::MidiOutputs(vec!["Lamps\n".into()])],
                    vec![HostChange::Devices(vec!["not-listed".into()])],
                    // A surface port may not be a MIDI map port too.
                    vec![
                        HostChange::MidiInputs(vec!["Test input".into()]),
                        HostChange::Surface(Some(lambda_protocol::SurfaceSettings {
                            units: vec![lambda_protocol::SurfaceUnit {
                                input: "Test input".into(),
                                output: "Test output".into(),
                                extender: false,
                            }],
                            rec: lambda_protocol::RecButton::Off,
                        })),
                    ],
                ] {
                    assert!(
                        matches!(
                            host_answer(&client, 2, HostRequest::Change(bad.clone()), &mut seen),
                            Response::HostRefused(_)
                        ),
                        "{bad:?}"
                    );
                    assert_eq!(saved(), before, "a refused change saves nothing");
                }
                let changes = vec![
                    HostChange::Name("Rack".into()),
                    HostChange::Aes67Interface(Some("10.2.0.2/16".into())),
                ];
                let Response::HostSettings { settings, effects } =
                    host_answer(&client, 3, HostRequest::Change(changes), &mut seen)
                else {
                    panic!("a change answers the settings");
                };
                assert_eq!(effects, [HostEffect::NextStart, HostEffect::Now]);
                assert_eq!(settings.name, "Rack");
                assert_eq!(settings.aes67_interface.as_deref(), Some("10.2.0.2/16"));
                assert_eq!(saved().name, "Rack");
                seen.clear();
                let workers = NonZeroU16::new(2).unwrap();
                let Response::HostSettings { effects, .. } = host_answer(
                    &client,
                    4,
                    HostRequest::Change(vec![HostChange::Workers(workers)]),
                    &mut seen,
                ) else {
                    panic!("a change answers the settings");
                };
                assert_eq!(effects, [HostEffect::NewSession]);
                assert_eq!(saved().workers, Some(workers));
                let deadline = Instant::now() + Duration::from_secs(10);
                let run = loop {
                    if let Some(run) = seen.iter().find_map(|message| match message {
                        EngineMessage::Hello(hello) => Some(hello.run),
                        _ => None,
                    }) {
                        break run;
                    }
                    let left = deadline.saturating_duration_since(Instant::now());
                    seen.push(client.recv_timeout(left).unwrap().expect("a new hello"));
                };
                assert_ne!(Some(run), first, "a new session has a new run");
                assert_eq!(host.status().workers, 2);
                host.shutdown();
                fs::remove_dir_all(root).unwrap();
            },
        );
    }

    /// An engine that follows refuses show edits but accepts a settings
    /// change: settings are a matter of one host.
    #[test]
    fn a_follower_accepts_a_settings_change() {
        without_jack("host::tests::a_follower_accepts_a_settings_change", || {
            let root =
                std::env::temp_dir().join(format!("lambda-follower-{}", uuid::Uuid::now_v7()));
            let role = crate::redundancy::Role::Protected {
                group: NonZeroU16::new(7).unwrap(),
                side: crate::tunnel::protect::Side::Backup,
                peer: None,
            };
            let (mut control, session, hub, _learn) = test_loop_as(&root, &role);
            let client = hub.attach();
            client.send(client_hello()).unwrap();
            let edit = Request::Transaction(lambda_protocol::Transaction {
                base: lambda_protocol::Revision(0),
                edits: vec![lambda_model::Edit::RenameShow("Edited".into())],
            });
            client
                .send(ClientMessage::Request(RequestId(1), edit))
                .unwrap();
            let change = HostRequest::Change(vec![HostChange::Name("Backup rack".into())]);
            client
                .send(ClientMessage::Request(RequestId(2), Request::Host(change)))
                .unwrap();
            let mut state = State::Running(Box::new(session));
            let State::Running(session) = &mut state else {
                unreachable!()
            };
            let mut asked = Vec::new();
            for event in control.clients.inbox.drain() {
                asked.extend(control.clients.handle(
                    &mut session.control,
                    &mut control.redundancy,
                    event,
                ));
            }
            for (from, request, host) in asked {
                control.host_request(&mut state, (from, request), host);
            }
            let responses: Vec<(u32, Response)> = std::iter::from_fn(|| client.try_recv().unwrap())
                .filter_map(|message| match message {
                    EngineMessage::Response(RequestId(id), response) => Some((id, *response)),
                    _ => None,
                })
                .collect();
            assert!(matches!(
                &responses[..],
                [
                    (1, Response::Failed(Failure::NotInControl)),
                    (2, Response::HostSettings { .. })
                ]
            ));
            assert_eq!(
                Settings::load(&control.context.paths).unwrap().name,
                "Backup rack"
            );
            drop(state);
            drop(control);
            fs::remove_dir_all(root).unwrap();
        });
    }

    /// Hands every waiting client event to the engine, as a control pass
    /// does.
    fn pass_events(control: &mut ControlLoop, state: &mut State) {
        let State::Running(session) = state else {
            return;
        };
        for event in control.clients.inbox.drain() {
            let asked =
                control
                    .clients
                    .handle(&mut session.control, &mut control.redundancy, event);
            assert!(asked.is_none(), "no host request here");
        }
    }

    /// Commits each of `batches` as one client transaction, all before the
    /// next preamp pass, on a host with a fake device of three preamps
    /// whose owner entries are `owners`. Then runs three passes. Returns
    /// the control loop, the state and the device.
    fn preamp_batches(
        test: &str,
        owners: &[u16],
        batches: impl FnOnce(&[PreampId]) -> Vec<Vec<Edit>>,
    ) -> (
        ControlLoop,
        State,
        crate::preamp::FakePreamps,
        std::path::PathBuf,
    ) {
        let root = std::env::temp_dir().join(format!("lambda-{test}-{}", uuid::Uuid::now_v7()));
        let (mut control, session, hub, _learn) = test_loop(&root);
        let device = crate::preamp::FakePreamps::with_ramp(3, Duration::ZERO);
        control.preamps = Preamps::new(vec![(BackendKey::Fake, Box::new(device.clone()))]);
        control.context.settings.preamp_owner = owners
            .iter()
            .map(|&i| crate::preamp::fake_target(i))
            .collect();
        let client = hub.attach();
        client.send(client_hello()).unwrap();
        let ids = [PreampId::generate(), PreampId::generate()];
        let values = lambda_model::PreampValues {
            gain_db: 39.6,
            pad: false,
            phantom: false,
            high_pass_hz: None,
        };
        let add = ids
            .iter()
            .zip(0..)
            .map(|(&id, index)| {
                Edit::AddPreamp(lambda_model::Preamp {
                    id,
                    target: crate::preamp::fake_target(index),
                    values,
                    link: Vec::new(),
                })
            })
            .collect();
        let mut state = State::Running(Box::new(session));
        let send = |state: &State, request: u32, edits: Vec<Edit>, ahead: u64| {
            let State::Running(session) = state else {
                unreachable!()
            };
            let base = lambda_protocol::Revision(session.control.revision().0 + ahead);
            let edit = Request::Transaction(lambda_protocol::Transaction { base, edits });
            client
                .send(ClientMessage::Request(RequestId(request), edit))
                .unwrap();
        };
        send(&state, 0, add, 0);
        pass_events(&mut control, &mut state);
        for _ in 0..3 {
            control.follow_preamps(&mut state, Instant::now());
        }
        let batches = batches(&ids);
        let count = batches.len();
        for ((edits, request), ahead) in batches.into_iter().zip(1..).zip(0..) {
            send(&state, request, edits, ahead);
        }
        pass_events(&mut control, &mut state);
        let committed = std::iter::from_fn(|| client.try_recv().unwrap())
            .filter(|message| {
                matches!(message, EngineMessage::Response(RequestId(1..), response)
                    if matches!(**response, Response::Committed(_) | Response::Accepted(_)))
            })
            .count();
        assert_eq!(committed, count, "the batches commit");
        for _ in 0..3 {
            control.follow_preamps(&mut state, Instant::now());
        }
        (control, state, device, root)
    }

    fn end_batches(control: ControlLoop, state: State, root: &Path) {
        if let State::Running(session) = state {
            session.stop();
        }
        drop(control);
        fs::remove_dir_all(root).unwrap();
    }

    /// Review finding 3: a phantom action is bound to the target that its
    /// preamp had when the operator made the edit. One batch commits 48 V
    /// on for the preamp on A and then moves it to B (both owned): the
    /// action does not follow it, 48 V stays off at A and at B, and the
    /// report gives the difference at B.
    #[test]
    fn a_phantom_action_does_not_follow_a_move_to_another_input() {
        without_jack(
            "host::tests::a_phantom_action_does_not_follow_a_move_to_another_input",
            || {
                let (control, state, device, root) =
                    preamp_batches("phantom-move", &[0, 2], |ids| {
                        vec![
                            vec![Edit::SetPreamp {
                                preamp: ids[0],
                                value: PreampValue::Phantom(true),
                            }],
                            vec![Edit::MovePreamp {
                                preamp: ids[0],
                                target: crate::preamp::fake_target(2),
                            }],
                        ]
                    });
                assert!(!device.values(0).unwrap().phantom, "not at A");
                assert!(!device.values(2).unwrap().phantom, "not at B");
                let at_b = (control.preamps.report().iter())
                    .find(|report| report.target == crate::preamp::fake_target(2))
                    .unwrap();
                assert_eq!(at_b.phantom_differs, Some(true));
                end_batches(control, state, &root);
            },
        );
    }

    /// Review finding 4: the moves of one transaction move the owner
    /// entries as one mapping. X on owned A and Y on unowned B swap: X's
    /// new target B is owned and Y's new target A is not.
    #[test]
    fn a_swap_of_two_preamps_keeps_each_ones_ownership() {
        without_jack(
            "host::tests::a_swap_of_two_preamps_keeps_each_ones_ownership",
            || {
                let (control, state, _device, root) = preamp_batches("swap", &[0], |ids| {
                    vec![vec![
                        Edit::MovePreamp {
                            preamp: ids[0],
                            target: crate::preamp::fake_target(1),
                        },
                        Edit::MovePreamp {
                            preamp: ids[1],
                            target: crate::preamp::fake_target(0),
                        },
                    ]]
                });
                assert_eq!(
                    control.context.settings.preamp_owner,
                    [crate::preamp::fake_target(1)]
                );
                end_batches(control, state, &root);
            },
        );
    }

    /// Review of plan F1, finding 1, through the host's client path: a
    /// preamp that the show adds with phantom on (as a show load does)
    /// switches nothing; a phantom edit inside a transaction with other
    /// edits is refused; a committed transaction of one phantom edit is
    /// the operator's action, and the device switches.
    #[test]
    #[allow(clippy::float_cmp, reason = "the fake device's gains are exact")]
    fn only_a_lone_phantom_transaction_switches_the_device() {
        without_jack(
            "host::tests::only_a_lone_phantom_transaction_switches_the_device",
            || {
                let root =
                    std::env::temp_dir().join(format!("lambda-phantom-{}", uuid::Uuid::now_v7()));
                let (mut control, session, hub, _learn) = test_loop(&root);
                let device = crate::preamp::FakePreamps::with_ramp(1, Duration::ZERO);
                control.preamps = Preamps::new(vec![(BackendKey::Fake, Box::new(device.clone()))]);
                control.context.settings.preamp_owner = vec![crate::preamp::fake_target(0)];
                let client = hub.attach();
                client.send(client_hello()).unwrap();
                let id = PreampId::generate();
                let values = lambda_model::PreampValues {
                    gain_db: 39.6,
                    pad: false,
                    phantom: true,
                    high_pass_hz: None,
                };
                let set = |value| Edit::SetPreamp { preamp: id, value };
                let transactions = [
                    vec![Edit::AddPreamp(lambda_model::Preamp {
                        id,
                        target: crate::preamp::fake_target(0),
                        values,
                        link: Vec::new(),
                    })],
                    vec![
                        set(PreampValue::Gain(45.6)),
                        set(PreampValue::Phantom(true)),
                    ],
                ];
                let mut state = State::Running(Box::new(session));
                for (index, edits) in transactions.into_iter().enumerate() {
                    let State::Running(session) = &state else {
                        unreachable!()
                    };
                    let edit = Request::Transaction(lambda_protocol::Transaction {
                        base: session.control.revision(),
                        edits,
                    });
                    let request = RequestId(u32::try_from(index).unwrap());
                    client.send(ClientMessage::Request(request, edit)).unwrap();
                    pass_events(&mut control, &mut state);
                    for _ in 0..3 {
                        control.follow_preamps(&mut state, Instant::now());
                    }
                }
                let values_now = device.values(0).unwrap();
                assert_eq!(
                    values_now.gain_db, 39.6,
                    "the refused transaction set nothing"
                );
                assert!(
                    !values_now.phantom,
                    "a show change switches no phantom power"
                );
                assert_eq!(control.preamps.report()[0].phantom_differs, Some(true));
                let refused = std::iter::from_fn(|| client.try_recv().unwrap()).any(|message| {
                    matches!(message, EngineMessage::Response(RequestId(1), response)
                    if matches!(*response, Response::Invalid {
                        error: lambda_model::ModelError::PhantomNotAlone(_),
                        ..
                    }))
                });
                assert!(refused, "phantom with a gain edit is refused");

                let alone = Request::Transaction(lambda_protocol::Transaction {
                    base: lambda_protocol::Revision(1),
                    edits: vec![set(PreampValue::Phantom(true))],
                });
                client
                    .send(ClientMessage::Request(RequestId(2), alone))
                    .unwrap();
                pass_events(&mut control, &mut state);
                for _ in 0..3 {
                    control.follow_preamps(&mut state, Instant::now());
                }
                assert!(device.values(0).unwrap().phantom, "the operator's action");
                assert_eq!(control.preamps.report()[0].phantom_differs, None);
                drop(client);
                if let State::Running(session) = state {
                    session.stop();
                }
                drop(control);
                fs::remove_dir_all(root).unwrap();
            },
        );
    }

    /// Review of plan F2, finding 8: the draft backend (here a fake in its
    /// place) gave an offset on the Tunnel clock. When the show leaves the
    /// Tunnel clock, the pass removes the backend and clears the offset; a
    /// later step changes no engine input.
    #[test]
    #[allow(clippy::float_cmp, reason = "the fake device's gains are exact")]
    fn the_draft_backend_goes_when_the_show_leaves_the_tunnel_clock() {
        without_jack(
            "host::tests::the_draft_backend_goes_when_the_show_leaves_the_tunnel_clock",
            || {
                let root =
                    std::env::temp_dir().join(format!("lambda-draft-{}", uuid::Uuid::now_v7()));
                let (mut control, session, _hub, _learn) = test_loop(&root);
                let device = crate::preamp::FakePreamps::with_ramp(1, Duration::ZERO);
                control.preamps =
                    Preamps::new(vec![(BackendKey::PhononDraft, Box::new(device.clone()))]);
                control.phonon_draft = Some(Weak::new());
                let mut state = State::Running(Box::new(session));
                control.follow_preamps(&mut state, Instant::now());
                device.step_gain(0, 12.0, 0);
                control.follow_preamps(&mut state, Instant::now());
                let offsets = control.preamps.compensation(0, 0).unwrap().offsets;
                assert_eq!(offsets[0].db, -12.0);

                let State::Running(session) = state else {
                    unreachable!()
                };
                let mut local = session.stop();
                local.clock = ClockSource::Local("interface".into());
                let mut state = State::Down {
                    show: Box::new(local),
                    retry: None,
                };
                control.follow_preamps(&mut state, Instant::now());
                assert!(!control.preamps.has_backend(&BackendKey::PhononDraft));
                assert_eq!(control.preamps.compensation(0, 0), None);
                device.step_gain(0, 12.0, 0);
                assert!(!control.follow_preamps(&mut state, Instant::now()));
                assert_eq!(control.preamps.compensation(0, 0), None);
                assert_eq!(
                    control.phonon_draft.as_ref().map(Weak::strong_count),
                    Some(0)
                );
                drop(control);
                fs::remove_dir_all(root).unwrap();
            },
        );
    }

    /// Scene 12 of the session's show, with `messages` OSC messages to a
    /// local socket that does not block, and scene 13, whose one message
    /// goes to a MIDI output that is not open, installed as a
    /// follower installs a snapshot.
    fn scene_with_sends(
        session: &mut Session,
        messages: usize,
    ) -> ([lambda_model::SceneId; 2], std::net::UdpSocket) {
        use lambda_model::{OscTarget, RecallScope, SceneId, SceneSend};

        let target = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        target.set_nonblocking(true).unwrap();
        let mut show = session.control.show().clone();
        show.osc_targets.push(OscTarget {
            name: "Video".into(),
            address: std::net::Ipv4Addr::LOCALHOST.into(),
            port: std::num::NonZeroU16::new(target.local_addr().unwrap().port()).unwrap(),
        });
        let id = SceneId::generate();
        let mut scene = (show.capture_scene(
            id,
            12,
            "Walk-in",
            lambda_model::Ramp::ZERO,
            RecallScope::everything(),
        ))
        .unwrap();
        scene.sends = vec![
            SceneSend::Osc {
                target: "Video".into(),
                address: "/cue/12/go".into(),
                args: Vec::new(),
            };
            messages
        ];
        let mut gone = scene.clone();
        gone.id = SceneId::generate();
        gone.number = 13;
        gone.sends = vec![SceneSend::Midi {
            port: "Lights".into(),
            channel: lambda_model::MidiChannel::new(0).unwrap(),
            message: lambda_model::MidiSend::ProgramChange(lambda_model::U7::new(13).unwrap()),
        }];
        let ids = [id, gone.id];
        show.scenes.extend([scene, gone]);
        let loaded = (session.control).follow(
            lambda_model::Change::Show(Box::new(show)),
            None,
            Instant::now(),
            &mut Vec::new(),
        );
        assert!(matches!(loaded, Response::Committed(_)), "{loaded:?}");
        (ids, target)
    }

    /// Recalls scene `id` from the host.
    fn recall(session: &mut Session, id: lambda_model::SceneId) {
        let recall = Request::Scene(lambda_protocol::SceneRequest::Recall(id));
        let recalled =
            (session.control).handle(Origin::Local, recall, Instant::now(), &mut Vec::new());
        assert!(matches!(recalled, Response::Committed(_)), "{recalled:?}");
    }

    /// Review finding X1: the engine that gave up control could still send
    /// a scene's messages. A queue that a hand-over left is not sent; the
    /// recall fault counts what it dropped.
    #[test]
    fn a_scene_send_queued_before_a_hand_over_is_not_sent_after_it() {
        let root = std::env::temp_dir().join(format!("lambda-sends-{}", uuid::Uuid::now_v7()));
        let (mut control, mut session, _hub, _learn) = test_loop(&root);
        let ([id, _], target) = scene_with_sends(&mut session, 2);
        recall(&mut session, id);

        control.inputs.send_scenes(&mut session.control, false);
        std::thread::sleep(Duration::from_millis(50));
        assert!(target.recv_from(&mut [0; 64]).is_err(), "nothing was sent");
        let fault = session.control.recall_fault().unwrap();
        assert_eq!(
            fault.unsent,
            ["2 messages of scene 12 were not sent: this engine gave up control"]
        );
        drop(session);
        let _ = fs::remove_dir_all(root);
    }

    /// Review findings H1 and C1: a full queue dropped the oldest
    /// recall's messages with no word, and a later scene's failed send
    /// replaced the notice. 65 recalls in one host pass, the last of a
    /// scene whose MIDI output is not open: one notice names both, and the
    /// rest go once.
    #[test]
    fn a_full_scene_send_queue_names_what_it_dropped() {
        let root = std::env::temp_dir().join(format!("lambda-sends-{}", uuid::Uuid::now_v7()));
        let (mut control, mut session, _hub, _learn) = test_loop(&root);
        let ([id, gone], target) = scene_with_sends(&mut session, 1);
        for _ in 0..64 {
            recall(&mut session, id);
        }
        recall(&mut session, gone);

        control.inputs.send_scenes(&mut session.control, true);
        control.inputs.send_scenes(&mut session.control, true);
        std::thread::sleep(Duration::from_millis(50));
        let mut sent = 0;
        while target.recv_from(&mut [0; 64]).is_ok() {
            sent += 1;
        }
        assert_eq!(sent, 63, "every queued recall once");
        let fault = session.control.recall_fault().unwrap();
        let [dropped, failed] = fault.unsent.as_slice() else {
            panic!("one notice of both: {:?}", fault.unsent);
        };
        assert_eq!(
            dropped,
            "1 message of scene 12 was not sent: too many recalls waited"
        );
        assert!(failed.starts_with("scene 13: MIDI to Lights:"), "{failed}");
        drop(session);
        let _ = fs::remove_dir_all(root);
    }
}
