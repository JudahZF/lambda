//! The supervisor thread: scanning, one worker process per segment, worker
//! replacement on the lane's second bank, parameter values and states.
//!
//! It runs on its own thread (`lambda-plugins`), at normal priority, and is
//! the only code that creates processes or resets banks after a rack opens.
//! The control thread sends it [`Command`]s and never waits for a worker,
//! except for a state save.
//!
//! # A rack
//!
//! A rack's plug-ins split into segments: runs of one platform. Each
//! segment has one worker process and a bank pair. The host publishes to
//! the first segment only; each worker forwards the block to the next
//! segment's bank (`ControlOperation::Rechain`). Workers start last to
//! first, so a worker links onward before anything links to it.
//!
//! # Replacement
//!
//! A miss or a fault closes the lane's gate, and the lane asks for a quiet
//! bank (`RackRecoverySignal`). When the lane is quiet, the supervisor
//! stops the first segment's worker, resets the other bank, starts a new
//! worker there with the plug-ins' last states and values, and hands the
//! bank to the lane. When the lane has switched, it resets the old bank.
//! A later segment whose link failed (`chain_link_failures`) is replaced
//! the same way, and its upstream worker is pointed at the new bank.
//!
//! A rack gets at most [`RESTART_LIMIT`] replacements in
//! [`RESTART_WINDOW`]; after that it stays in its fallback until it is
//! opened again. A worker failure of a one-plug-in segment counts against
//! that plug-in in the persistent quarantine.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use lambda_engine::rack::{RackKey, RackRuntime, RackSpec};
use lambda_model::{FxId, PluginParamId, PluginPlatform};
use lambda_protocol::VmReport;
use sp_protocol::control::{
    BankIdentity, ControlOperation, ControlResponseStatus, ControlTarget, RackIdentity,
    SlotIdentity,
};
use sp_protocol::payload::{
    Bypass, ChainTarget, ControlPayloadCodec, ParameterId, ParameterWrite, PluginSlotConfiguration,
    RackTopology, StateRestore,
};
use sp_shared_memory::RestartCursor;
use sp_shared_memory_os::{
    MonotonicClock, RackRecoverySignal, RackRecoveryState, SharedMemoryRegion, reset_reaped_region,
};
use sp_supervisor::{
    HelperKind, HelperLaunch, HelperStatus, PersistentQuarantine, PluginCatalog, PluginFailureKind,
    PrivateDisplay, ProcessSupervisor, Scanner, WorkerControlLaunch, WorkerControlSession,
    discover_vst3_bundles, discover_windows_vst3_bundles,
};
use sp_wine::WineEnvironment;

use super::catalog::{self, Entry};
use super::lane::LaneShared;
use super::state;
use super::vm::{VmConfig, VmHost};

/// One rack, for the supervisor's commands.
pub(super) type RackId = u64;

/// The timeout of one worker control request.
pub(super) const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);

/// How often the supervisor checks its racks when no command comes.
const POLL: Duration = Duration::from_millis(2);

/// The most replacements of one rack in [`RESTART_WINDOW`].
pub const RESTART_LIMIT: usize = 5;

/// The window of [`RESTART_LIMIT`].
pub const RESTART_WINDOW: Duration = Duration::from_mins(1);

/// Worker failures after which a plug-in is quarantined.
const QUARANTINE_THRESHOLD: u32 = 3;

/// The wait before a new start after a worker that did not start.
const START_BACKOFF: Duration = Duration::from_secs(2);

/// The most racks that run at one time (the control protocol's rack index).
const WIRE_RACKS: u8 = 64;

/// VST3 `kLatencyChanged`: a plug-in asks the host to re-activate it and read
/// its new latency.
const LATENCY_CHANGED: u32 = 1 << 3;

/// A request to the supervisor thread.
pub(super) enum Command {
    /// A new rack: its spec and the first segment's banks.
    Open(Box<OpenRack>),
    /// The engine dropped the rack's lane: stop its workers.
    Close(RackId),
    /// A committed normalized value of a plug-in parameter.
    Value(FxId, PluginParamId, f32),
    /// A committed state of a plug-in.
    State(FxId, Vec<u8>),
    /// The current state of a plug-in, or `None`.
    Save(FxId, SyncSender<Option<Vec<u8>>>),
    /// A new VM rack: claim a VM port, write its banks, answer with the lane.
    OpenVm(Box<OpenVmRack>),
    /// Upload an installer to the VM and run it; answer when it runs.
    InstallVm(String, Vec<u8>, SyncSender<Result<(), String>>),
    /// The host stops: stop every worker and end the thread.
    Stop,
}

/// A rack that the control thread opened.
pub(super) struct OpenRack {
    pub(super) id: RackId,
    pub(super) spec: RackSpec,
    /// The first segment's bank pair, owned here; the lane maps them too.
    pub(super) banks: [SharedMemoryRegion; 2],
    pub(super) recovery: Arc<RackRecoverySignal>,
    pub(super) shared: Arc<LaneShared>,
}

/// A VM rack that the control thread opens. The supervisor answers with the lane over
/// the rack's VM port, or why there is none.
pub(super) struct OpenVmRack {
    pub(super) id: RackId,
    pub(super) spec: RackSpec,
    pub(super) recovery: Arc<RackRecoverySignal>,
    pub(super) shared: Arc<LaneShared>,
    pub(super) reply: SyncSender<Result<sp_rack_lane::RackLane, String>>,
}

/// Where the helpers are, and what the supervisor runs with.
#[derive(Clone, Debug)]
pub struct SupervisorConfig {
    /// The helper directory: `sp-plugin-worker`, `sp-plugin-scanner`,
    /// `windows/sp-plugin-worker.exe`, `windows/sp-plugin-scanner.exe` and
    /// `wine-bridge/`.
    pub helpers: PathBuf,
    /// The data directory's plug-in directory: the catalogue, the
    /// quarantine and the Wine prefix.
    pub dir: PathBuf,
    /// The plug-in cores. Workers are pinned to them.
    pub cores: Vec<usize>,
    /// The Windows plug-in VM, if the host has one.
    pub vm: Option<VmConfig>,
}

/// What the control thread reads: the catalogue and the notes.
#[derive(Debug)]
pub(super) struct Shared {
    pub(super) entries: Vec<Entry>,
    /// True once the first scan ended.
    pub(super) scanned: bool,
    /// Messages for the operator, oldest first.
    pub(super) notes: Vec<String>,
    /// The VM as the control thread needs it for runtimes and admission.
    pub(super) vm: VmView,
    /// True when the racks need a host-started recompile: the VM catalogue, its
    /// generation or a port changed. The host's control loop takes it.
    pub(super) recompile: bool,
    /// False while the host retries a refused recompile with its required changes only.
    pub(super) promotions: bool,
    /// The runtime of each rack, sticky by rack key (plan section 08).
    pub(super) runtimes: HashMap<RackKey, RackRuntime>,
    /// The key of each open rack, to find a dead port's rack.
    pub(super) rack_keys: HashMap<RackId, RackKey>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            scanned: false,
            notes: Vec::new(),
            vm: VmView::default(),
            recompile: false,
            promotions: true,
            runtimes: HashMap::new(),
            rack_keys: HashMap::new(),
        }
    }
}

/// What the control thread knows of the VM (plan section 08).
#[derive(Debug, Default)]
pub(super) struct VmView {
    /// The VM's state, ports and update, as the host report gives them. `None`: the host has
    /// no VM.
    pub(super) report: Option<VmReport>,
    /// The plug-ins installed in the VM.
    pub(super) entries: Vec<Entry>,
    /// Counts VM starts: the epoch of VM racks.
    pub(super) generation: u64,
    /// Racks whose port died: their runtime becomes none.
    pub(super) dead_racks: Vec<RackId>,
}

/// The shared view, locked.
pub(super) fn lock(shared: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One plug-in of a running rack.
struct Plugin {
    fx: FxId,
    reference: lambda_model::PluginRef,
    /// The state to restore in a new worker.
    state: Vec<u8>,
    /// The values to write in a new worker, after the state.
    values: BTreeMap<PluginParamId, f32>,
    /// The catalogue entry, once found.
    entry: Option<Entry>,
    /// The restart requests of its worker slot already handled.
    restart: RestartCursor,
}

/// One segment: a run of one platform, its worker and bank pair.
struct Segment {
    slots: Range<usize>,
    platform: PluginPlatform,
    banks: [SharedMemoryRegion; 2],
    active: usize,
    session: Option<WorkerControlSession>,
    /// `chain_link_failures` of each bank already acted on.
    failures_seen: [u32; 2],
}

impl Segment {
    fn bank_name(&self) -> String {
        self.banks[self.active].name().to_owned()
    }
}

/// A running rack.
struct Rack {
    id: RackId,
    wire: u8,
    rate: u32,
    plugins: Vec<Plugin>,
    recovery: Arc<RackRecoverySignal>,
    shared: Arc<LaneShared>,
    /// The first segment's banks until the rack starts.
    first_banks: Option<[SharedMemoryRegion; 2]>,
    segments: Vec<Segment>,
    /// When to try to start again, after a failed start.
    retry: Option<Instant>,
    /// Recent replacements, for [`RESTART_LIMIT`].
    restarts: VecDeque<Instant>,
    /// True when the rack stays in its fallback.
    given_up: bool,
    /// The VM port of a VM rack.
    vm_port: Option<u32>,
}

/// The supervisor thread's state.
pub(super) struct Supervisor {
    config: SupervisorConfig,
    shared: Arc<Mutex<Shared>>,
    processes: ProcessSupervisor,
    scanner: Option<Scanner>,
    wine: Option<WineEnvironment>,
    display: Option<PrivateDisplay>,
    racks: Vec<Rack>,
    /// Bank generations, shared with the control thread, which makes the
    /// first segment's banks.
    generations: Arc<AtomicU64>,
    next_worker: u32,
    vm: Option<VmHost>,
    /// Installers that run in the VM. VM racks play their fallback meanwhile (decision 14.3).
    vm_installs: usize,
}

impl Supervisor {
    /// Opens the catalogue and the quarantine, finds Wine and the Windows
    /// helpers. Starts no process.
    pub(super) fn new(
        config: SupervisorConfig,
        shared: Arc<Mutex<Shared>>,
        generations: Arc<AtomicU64>,
    ) -> Self {
        let mut notes = Vec::new();
        let scanner_path = config
            .helpers
            .join(HelperKind::PluginScanner.executable_name());
        let scanner = (|| {
            let catalog = PluginCatalog::open(config.dir.join("catalog.json"))?;
            let quarantine = PersistentQuarantine::open(
                config.dir.join("quarantine.json"),
                QUARANTINE_THRESHOLD,
            )?;
            Ok::<_, std::io::Error>(
                Scanner::with_default_timeout(&scanner_path, catalog).with_quarantine(quarantine),
            )
        })()
        .map_err(|error| notes.push(format!("plug-ins unavailable: {error}")))
        .ok();
        let windows = config.helpers.join("windows");
        let wine = if windows.join("sp-plugin-worker.exe").is_file() {
            WineEnvironment::new(&config.dir, config.helpers.join("wine-bridge"))
                .map_err(|error| notes.push(format!("Windows plug-ins unavailable: {error}")))
                .ok()
        } else {
            notes.push(format!(
                "Windows plug-ins unavailable: no Windows worker in {}",
                windows.display()
            ));
            None
        };
        let scanner = match (scanner, &wine) {
            (Some(scanner), Some(wine)) => Some(scanner.with_windows_scanner(
                windows.join("sp-plugin-scanner.exe"),
                wine.launcher().clone(),
            )),
            (scanner, _) => scanner,
        };
        let vm = config.vm.clone().and_then(|vm| {
            VmHost::new(vm, &config.dir)
                .map_err(|error| notes.push(format!("the Windows VM is unavailable: {error}")))
                .ok()
        });
        {
            let mut shared = lock(&shared);
            shared.notes.extend(notes);
            if let Some(vm) = &vm {
                shared.vm.report = Some(vm.report(Instant::now(), false));
                shared.vm.entries = vm.entries().to_vec();
            }
        }
        Self {
            config,
            shared,
            processes: ProcessSupervisor::new(),
            scanner,
            wine,
            display: None,
            racks: Vec::new(),
            generations,
            next_worker: 1,
            vm,
            vm_installs: 0,
        }
    }

    /// Runs until every sender is gone: scans, then serves commands and
    /// checks the racks every [`POLL`]. Stops every worker at the end.
    pub(super) fn run(mut self, commands: &Receiver<Command>) {
        self.scan();
        'serve: loop {
            match commands.recv_timeout(POLL) {
                Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(command) => {
                    self.handle(command);
                    while let Ok(command) = commands.try_recv() {
                        if matches!(command, Command::Stop) {
                            break 'serve;
                        }
                        self.handle(command);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.service();
        }
        for rack in std::mem::take(&mut self.racks) {
            self.stop_rack(rack);
        }
    }

    fn note(&self, note: String) {
        lock(&self.shared).notes.push(note);
    }

    /// Prepares Wine (with the private display for Windows scans), then
    /// scans the native and Windows VST3 folders, with quarantine.
    fn scan(&mut self) {
        let Some(scanner) = self.scanner.as_mut() else {
            lock(&self.shared).scanned = true;
            return;
        };
        let mut notes = Vec::new();
        if let Some(wine) = self.wine.as_mut() {
            match PrivateDisplay::start() {
                Ok(display) => {
                    let environment = display.environment();
                    scanner.set_windows_display(Some(environment.clone()));
                    wine.set_display(Some(sp_wine::WineDisplay {
                        display: environment.display.into(),
                        authority: environment.authority,
                    }));
                    self.display = Some(display);
                }
                Err(error) => notes.push(format!(
                    "no private display (Xvfb) for Windows scans: {error}"
                )),
            }
            if let Err(error) = wine.prepare() {
                notes.push(format!("Windows plug-ins unavailable: {error}"));
                self.wine = None;
            }
        }
        let native = discover_vst3_bundles(None);
        let windows = self
            .wine
            .as_ref()
            .map(|wine| discover_windows_vst3_bundles(&wine.launcher().vst3_dirs()))
            .unwrap_or_default();
        for bundle in &native {
            if let Err(error) = scanner.scan(bundle) {
                notes.push(format!("scan of {} failed: {error}", bundle.display()));
            }
        }
        if self.wine.is_some() {
            for bundle in &windows {
                if let Err(error) = scanner.scan_windows(bundle) {
                    notes.push(format!("scan of {} failed: {error}", bundle.display()));
                }
            }
        }
        for scan in scanner
            .catalog()
            .entries()
            .filter(|scan| !scan.is_supported())
        {
            notes.push(format!(
                "{} cannot load: {:?}{}",
                scan.bundle.display(),
                scan.metadata.outcome,
                scan.metadata
                    .detail
                    .as_deref()
                    .map(|detail| format!(" ({detail})"))
                    .unwrap_or_default()
            ));
        }
        let entries = catalog::entries(scanner.catalog().entries(), false);
        let mut shared = lock(&self.shared);
        shared.notes.extend(notes);
        shared.notes.push(format!(
            "plug-ins: {} classes from {} native and {} Windows bundles",
            entries.len(),
            native.len(),
            windows.len()
        ));
        shared.entries = entries;
        shared.scanned = true;
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Open(open) => self.open(*open),
            Command::Close(id) => {
                if let Some(index) = self.racks.iter().position(|rack| rack.id == id) {
                    let rack = self.racks.swap_remove(index);
                    self.stop_rack(rack);
                }
            }
            Command::Value(fx, param, value) => self.set_value(fx, param, value),
            Command::State(fx, blob) => self.set_state(fx, blob),
            Command::Save(fx, reply) => {
                let _ = reply.send(self.save_state(fx));
            }
            Command::OpenVm(open) => self.open_vm(*open),
            Command::InstallVm(name, bytes, reply) => {
                let _ = reply.send(self.install_vm(&name, &bytes));
            }
            Command::Stop => {}
        }
    }

    fn open(&mut self, open: OpenRack) {
        let OpenRack {
            id,
            spec,
            banks,
            recovery,
            shared,
        } = open;
        let Some(wire) =
            (0..WIRE_RACKS).find(|wire| self.racks.iter().all(|rack| rack.wire != *wire))
        else {
            self.note(format!(
                "rack on {:?}: more than {WIRE_RACKS} racks",
                spec.strip
            ));
            return;
        };
        let plugins = rack_plugins(&spec);
        self.racks.push(Rack {
            id,
            wire,
            rate: spec.rate.hz(),
            plugins,
            recovery,
            shared,
            first_banks: Some(banks),
            segments: Vec::new(),
            retry: None,
            restarts: VecDeque::new(),
            given_up: false,
            vm_port: None,
        });
    }

    /// Opens a VM rack: a free port, the agent's confirmation that no worker maps it, and
    /// fresh banks in its region. The worker starts with the next service pass.
    fn open_vm(&mut self, open: OpenVmRack) {
        let OpenVmRack {
            id,
            spec,
            recovery,
            shared,
            reply,
        } = open;
        let opened = self.open_vm_lane(id, &recovery);
        let lane = match opened {
            Ok((lane, port, banks)) => {
                let wire = (0..WIRE_RACKS)
                    .find(|wire| self.racks.iter().all(|rack| rack.wire != *wire))
                    .unwrap_or(0);
                self.racks.push(Rack {
                    id,
                    wire,
                    rate: spec.rate.hz(),
                    plugins: rack_plugins(&spec),
                    recovery,
                    shared,
                    first_banks: Some(banks),
                    segments: Vec::new(),
                    retry: None,
                    restarts: VecDeque::new(),
                    given_up: false,
                    vm_port: Some(port),
                });
                Ok(lane)
            }
            Err(error) => {
                self.note(format!("VM rack on {:?}: {error}", spec.strip));
                Err(error)
            }
        };
        self.publish_vm();
        let _ = reply.send(lane);
    }

    #[allow(
        clippy::type_complexity,
        reason = "a lane, its port and the supervisor's handles to its banks"
    )]
    fn open_vm_lane(
        &mut self,
        id: RackId,
        recovery: &Arc<RackRecoverySignal>,
    ) -> Result<(sp_rack_lane::RackLane, u32, [SharedMemoryRegion; 2]), String> {
        let first = self.generation();
        // The lane's inactive bank takes the next generation.
        let _ = self.generation();
        let vm = self.vm.as_mut().ok_or("the host has no VM")?;
        if !vm.ready(Instant::now()) {
            return Err("the VM is not running".to_owned());
        }
        let port = vm.claim_port(id).ok_or("no free VM port")?;
        let clock = MonotonicClock::new().map_err(|error| error.to_string())?;
        let opened = vm
            .open_lane(port, clock, first, Arc::clone(recovery))
            .and_then(|lane| Ok((lane, vm.bank_handles(port)?)));
        match opened {
            Ok((lane, banks)) => Ok((lane, port, banks)),
            Err(error) => {
                vm.release(port);
                Err(error)
            }
        }
    }

    /// Runs an installer in the VM. VM racks stop until it exits.
    fn install_vm(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        self.vm
            .as_mut()
            .ok_or("the host has no VM")?
            .install(name, bytes)?;
        self.vm_installs += 1;
        for rack in self.racks.iter().filter(|rack| rack.vm_port.is_some()) {
            rack.shared.exited.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// Reads the agent, and gives the control thread the VM's state. A new VM generation
    /// ends every VM rack's worker: the host recompiles, and each VM rack gets a new lane.
    fn service_vm(&mut self, now: Instant) {
        let Some(vm) = self.vm.as_mut() else {
            return;
        };
        let serviced = vm.service(now);
        let mut notes = Vec::new();
        if serviced.connected || serviced.lost {
            notes.push(if serviced.connected {
                "the Windows VM is running".to_owned()
            } else {
                "the Windows VM stopped".to_owned()
            });
        }
        for (name, code) in &serviced.installed {
            notes.push(format!("VM install {name} ended with {code:?}"));
        }
        for rack in self.racks.iter_mut().filter(|rack| rack.vm_port.is_some()) {
            let exited = rack
                .vm_port
                .is_some_and(|port| serviced.exited.contains(&port));
            if exited || serviced.lost {
                rack.shared.exited.store(true, Ordering::Release);
            }
        }
        let mut catalogue = serviced.catalogue;
        if !serviced.installed.is_empty() {
            self.vm_installs = self.vm_installs.saturating_sub(serviced.installed.len());
            match vm.rescan() {
                Ok(changed) => catalogue |= changed,
                Err(error) => notes.push(format!("VM rescan failed: {error}")),
            }
        }
        if serviced.lost {
            self.vm_installs = 0;
        }
        let changed = serviced.connected || serviced.lost || catalogue;
        let report = vm.report(now, self.vm_installs > 0);
        let mut shared = lock(&self.shared);
        shared.notes.extend(notes);
        if serviced.connected || serviced.lost {
            shared.vm.generation += 1;
        }
        shared.recompile |= changed;
        if changed {
            shared.vm.entries = vm.entries().to_vec();
        }
        // The state changes with time too: a late heartbeat, a VM that stays off.
        shared.vm.report = Some(report);
    }

    /// Copies the VM's catalogue, ports, state and update to the control thread.
    fn publish_vm(&self) {
        let Some(vm) = &self.vm else {
            return;
        };
        let mut shared = lock(&self.shared);
        shared.vm.entries = vm.entries().to_vec();
        shared.vm.report = Some(vm.report(Instant::now(), self.vm_installs > 0));
    }

    /// One pass over the racks: start new racks, notice exited workers,
    /// and drive each replacement.
    fn service(&mut self) {
        let _ = self.processes.reap();
        let now = Instant::now();
        self.service_vm(now);
        let mut racks = std::mem::take(&mut self.racks);
        for rack in &mut racks {
            self.service_rack(rack, now);
        }
        self.racks = racks;
    }

    fn service_rack(&mut self, rack: &mut Rack, now: Instant) {
        // VM racks wait for an installer in the VM (decision 14.3).
        if rack.given_up || (rack.vm_port.is_some() && self.vm_installs > 0) {
            return;
        }
        if rack.segments.is_empty() {
            if rack.retry.is_none_or(|retry| now >= retry)
                && let Err(error) = self.start_rack(rack)
            {
                self.note(format!("rack {}: {error}", rack.id));
                rack.retry = Some(now + START_BACKOFF);
            }
            return;
        }
        if rack.vm_port.is_none()
            && let Some(pid) = rack.segments[0]
                .session
                .as_ref()
                .map(WorkerControlSession::process_id)
            && self.processes.status(pid) == HelperStatus::Failed
        {
            rack.shared.exited.store(true, Ordering::Release);
        }
        match rack.recovery.state() {
            RackRecoveryState::Quiescent => {
                if !self.allow_restart(rack, now) {
                    return;
                }
                if let Err(error) = self.replace_first(rack) {
                    self.note(format!("rack {}: replacement failed: {error}", rack.id));
                    rack.retry = Some(now + START_BACKOFF);
                }
            }
            RackRecoveryState::ReplacementActive {
                retiring_bank_index,
            } => {
                let generation = self.generation();
                let first = &mut rack.segments[0];
                match reset_reaped_region(&mut first.banks[retiring_bank_index], generation) {
                    Ok(()) => {
                        first.failures_seen[retiring_bank_index] = 0;
                        rack.recovery
                            .publish_retired_reset(retiring_bank_index, generation);
                    }
                    Err(error) => {
                        self.note(format!("rack {}: bank reset failed: {error}", rack.id));
                    }
                }
            }
            _ => {}
        }
        self.follow_latency(rack);
        for upstream in 0..rack.segments.len().saturating_sub(1) {
            let segment = &mut rack.segments[upstream];
            let failures = segment.banks[segment.active]
                .bank()
                .header
                .chain_link_failures
                .load(Ordering::Acquire);
            if failures != segment.failures_seen[segment.active] {
                segment.failures_seen[segment.active] = failures;
                if self.allow_restart(rack, now)
                    && let Err(error) = self.replace_later(rack, upstream + 1)
                {
                    self.note(format!(
                        "rack {}: segment {} replacement failed: {error}",
                        rack.id,
                        upstream + 2
                    ));
                }
            }
        }
    }

    /// Re-activates each plug-in that asked for it with `kLatencyChanged`,
    /// so that its worker reads and reports the new latency (VST3 reads the
    /// latency at activation). The engine then compares it with the reserve.
    fn follow_latency(&mut self, rack: &mut Rack) {
        let mut notes = Vec::new();
        for segment in &mut rack.segments {
            let Some(session) = segment.session.as_mut() else {
                continue;
            };
            let bank = segment.banks[segment.active].bank();
            for index in segment.slots.clone() {
                let local = index - segment.slots.start;
                let plugin = &mut rack.plugins[index];
                let Some(snapshot) = bank.feedback.restart_snapshot(local, &plugin.restart) else {
                    continue;
                };
                if snapshot.flags & LATENCY_CHANGED == 0 {
                    continue;
                }
                plugin.restart.ack(&snapshot, LATENCY_CHANGED);
                let reactivated = slot(local).and_then(|slot| {
                    request(session, ControlOperation::DeactivateSlot, Some(slot), &[])?;
                    request(session, ControlOperation::ActivateSlot, Some(slot), &[])
                });
                if let Err(error) = reactivated {
                    notes.push(format!(
                        "{}: latency change not applied: {error}",
                        plugin.reference.name
                    ));
                }
            }
        }
        for note in notes {
            self.note(note);
        }
    }

    /// Counts a replacement against [`RESTART_LIMIT`]; false if the rack
    /// must stay in its fallback.
    fn allow_restart(&self, rack: &mut Rack, now: Instant) -> bool {
        if rack.retry.is_some_and(|retry| now < retry) {
            return false;
        }
        rack.retry = None;
        while rack
            .restarts
            .front()
            .is_some_and(|time| now.duration_since(*time) > RESTART_WINDOW)
        {
            rack.restarts.pop_front();
        }
        if rack.restarts.len() >= RESTART_LIMIT {
            rack.given_up = true;
            self.note(format!(
                "rack {}: {RESTART_LIMIT} replacements in {} s; it stays in its fallback until it is loaded again",
                rack.id,
                RESTART_WINDOW.as_secs()
            ));
            return false;
        }
        rack.restarts.push_back(now);
        true
    }

    fn generation(&self) -> u64 {
        self.generations.fetch_add(1, Ordering::Relaxed)
    }

    /// Starts every segment of a new rack, last to first, and links them.
    fn start_rack(&mut self, rack: &mut Rack) -> Result<(), String> {
        let entries = match (&self.vm, rack.vm_port) {
            (Some(vm), Some(_)) => vm.entries().to_vec(),
            _ => lock(&self.shared).entries.clone(),
        };
        for plugin in &mut rack.plugins {
            plugin.entry = catalog::find(&entries, &plugin.reference).cloned();
        }
        if let Some(missing) = rack.plugins.iter().find(|plugin| plugin.entry.is_none()) {
            let scanned = lock(&self.shared).scanned;
            return Err(if scanned {
                format!(
                    "{} ({:?}) is not installed",
                    missing.reference.name, missing.reference.platform
                )
            } else {
                "waiting for the plug-in scan".to_owned()
            });
        }
        let mut plans: Vec<(Range<usize>, PluginPlatform)> = Vec::new();
        for (index, plugin) in rack.plugins.iter().enumerate() {
            match plans.last_mut() {
                Some((slots, platform)) if *platform == plugin.reference.platform => {
                    slots.end = index + 1;
                }
                _ => plans.push((index..index + 1, plugin.reference.platform)),
            }
        }
        let Some(first_banks) = rack.first_banks.take() else {
            return Err("the rack has no banks".to_owned());
        };
        let mut segments: Vec<Segment> = Vec::with_capacity(plans.len());
        let mut first_banks = Some(first_banks);
        for (position, (slots, platform)) in plans.into_iter().enumerate().rev() {
            let banks = if position == 0 {
                first_banks.take()
            } else {
                let generation = self.generation();
                let second = self.generation();
                SharedMemoryRegion::create(generation)
                    .and_then(|a| Ok([a, SharedMemoryRegion::create(second)?]))
                    .ok()
            };
            let Some(banks) = banks else {
                self.stop_segments(segments);
                rack.first_banks = first_banks;
                return Err("cannot create a rack bank".to_owned());
            };
            let mut segment = Segment {
                slots,
                platform,
                banks,
                active: 0,
                session: None,
                failures_seen: [0; 2],
            };
            let next = segments
                .last()
                .map(|next: &Segment| (next.bank_name(), next.slots.start));
            match self.launch(rack, &segment, 0, next) {
                Ok(session) => segment.session = Some(session),
                Err(error) => {
                    self.stop_segments(segments);
                    if position == 0 {
                        rack.first_banks = Some(segment.banks);
                    } else {
                        rack.first_banks = first_banks;
                    }
                    return Err(error);
                }
            }
            segments.push(segment);
        }
        segments.reverse();
        rack.segments = segments;
        rack.shared.exited.store(false, Ordering::Release);
        rack.shared.installed.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    fn stop_segments(&mut self, segments: Vec<Segment>) {
        for segment in segments {
            if let Some(session) = segment.session {
                let _ = session.shutdown(&mut self.processes);
            }
        }
    }

    fn stop_rack(&mut self, rack: Rack) {
        match (rack.vm_port, self.vm.as_mut()) {
            // A VM worker's process ID is the guest's: only the agent may end it.
            (Some(port), Some(vm)) => {
                vm.release(port);
                self.publish_vm();
            }
            _ => self.stop_segments(rack.segments),
        }
    }

    /// Ends the worker of a VM rack before its replacement. A worker that does not exit
    /// makes the port dead: the rack stays in its fallback, and its runtime becomes none.
    fn stop_vm_worker(&mut self, rack: &mut Rack, port: u32) -> Result<(), String> {
        let stopped = self.vm.as_mut().is_some_and(|vm| vm.stop_worker(port));
        if stopped {
            return Ok(());
        }
        rack.given_up = true;
        {
            let mut shared = lock(&self.shared);
            shared.vm.dead_racks.push(rack.id);
            shared.recompile = true;
        }
        self.publish_vm();
        Err(format!("VM port {port} is dead: its worker did not exit"))
    }

    /// Replaces the first segment's worker on the other bank and hands that
    /// bank to the lane.
    fn replace_first(&mut self, rack: &mut Rack) -> Result<(), String> {
        let exited = rack.shared.exited.load(Ordering::Acquire);
        if let Some(session) = rack.segments[0].session.take() {
            match rack.vm_port {
                Some(port) => {
                    drop(session);
                    self.stop_vm_worker(rack, port)?;
                }
                None => {
                    let _ = self.processes.stop(session.process_id());
                }
            }
        }
        self.record_failure(rack, 0, exited);
        let replacement = rack.segments[0].active ^ 1;
        let generation = self.generation();
        reset_reaped_region(&mut rack.segments[0].banks[replacement], generation)
            .map_err(|error| format!("bank reset failed: {error}"))?;
        rack.segments[0].failures_seen[replacement] = 0;
        let next = rack
            .segments
            .get(1)
            .map(|next| (next.bank_name(), next.slots.start));
        let session = self.launch(rack, &rack.segments[0], replacement, next)?;
        let first = &mut rack.segments[0];
        first.session = Some(session);
        first.active = replacement;
        rack.shared.exited.store(false, Ordering::Release);
        rack.shared.installed.fetch_add(1, Ordering::AcqRel);
        rack.recovery.publish_replacement(replacement, generation);
        Ok(())
    }

    /// Replaces a later segment whose link failed, and points the segment
    /// before it at the new bank.
    fn replace_later(&mut self, rack: &mut Rack, index: usize) -> Result<(), String> {
        let pid = rack.segments[index]
            .session
            .as_ref()
            .map(WorkerControlSession::process_id);
        let exited = pid.is_some_and(|pid| self.processes.status(pid) == HelperStatus::Failed);
        if let Some(session) = rack.segments[index].session.take() {
            let _ = self.processes.stop(session.process_id());
        }
        self.record_failure(rack, index, exited);
        let retired = rack.segments[index].active;
        let replacement = retired ^ 1;
        let generation = self.generation();
        reset_reaped_region(&mut rack.segments[index].banks[replacement], generation)
            .map_err(|error| format!("bank reset failed: {error}"))?;
        let next = rack
            .segments
            .get(index + 1)
            .map(|next| (next.bank_name(), next.slots.start));
        let session = self.launch(rack, &rack.segments[index], replacement, next)?;
        let segment = &mut rack.segments[index];
        segment.session = Some(session);
        segment.active = replacement;
        segment.failures_seen = [0; 2];
        let (name, start) = (segment.bank_name(), segment.slots.start);
        let upstream = &mut rack.segments[index - 1];
        let first_slot = start - upstream.slots.start;
        if let Some(session) = upstream.session.as_mut() {
            rechain(session, &name, first_slot)?;
        }
        upstream.failures_seen[upstream.active] = upstream.banks[upstream.active]
            .bank()
            .header
            .chain_link_failures
            .load(Ordering::Acquire);
        // Nothing maps the retired bank now: its worker was reaped and the
        // upstream link moved.
        let generation = self.generation();
        reset_reaped_region(&mut rack.segments[index].banks[retired], generation)
            .map_err(|error| format!("bank reset failed: {error}"))
    }

    /// Counts a worker failure against the plug-in of a one-plug-in
    /// segment: a crash if the process exited, else a hang.
    fn record_failure(&mut self, rack: &Rack, segment: usize, exited: bool) {
        let slots = rack.segments[segment].slots.clone();
        let (Some(scanner), 1) = (self.scanner.as_mut(), slots.len()) else {
            return;
        };
        let Some(entry) = &rack.plugins[slots.start].entry else {
            return;
        };
        let kind = if exited {
            PluginFailureKind::WorkerCrash
        } else {
            PluginFailureKind::WorkerHang
        };
        if let Some(quarantine) = scanner.quarantine_mut()
            && !quarantine.table().is_quarantined(&entry.fingerprint)
            && let Ok(true) = quarantine.record_failure(entry.fingerprint.clone(), kind)
        {
            let name = entry.plugin.name.clone();
            self.note(format!(
                "{name} is quarantined after {QUARANTINE_THRESHOLD} worker failures"
            ));
        }
    }

    /// Launches and configures the worker of `segment` on bank `bank`, and
    /// links it to `next` (the next segment's bank and first slot).
    fn launch(
        &mut self,
        rack: &Rack,
        segment: &Segment,
        bank: usize,
        next: Option<(String, usize)>,
    ) -> Result<WorkerControlSession, String> {
        let plugins = &rack.plugins[segment.slots.clone()];
        let entries: Vec<&Entry> = plugins
            .iter()
            .filter_map(|plugin| plugin.entry.as_ref())
            .collect();
        let [first, ..] = entries.as_slice() else {
            return Err("a segment without plug-ins".to_owned());
        };
        if let Some(quarantine) = self.scanner.as_ref().and_then(Scanner::quarantine) {
            for entry in &entries {
                quarantine
                    .ensure_launch_permitted(&entry.fingerprint)
                    .map_err(|error| format!("{} is quarantined: {error}", entry.plugin.name))?;
            }
        }
        let generation = segment.banks[bank].generation();
        let wire = |error: sp_protocol::control::ControlProtocolError| error.to_string();
        let target = ControlTarget::new(
            RackIdentity::new(rack.wire, generation).map_err(wire)?,
            BankIdentity::new(u8::try_from(bank).unwrap_or(0), generation).map_err(wire)?,
        );
        let worker_id = self.next_worker;
        self.next_worker = self.next_worker.wrapping_add(1).max(1);
        let arguments = worker_arguments(
            segment.banks[bank].name(),
            worker_id,
            target,
            rack.rate,
            &first.bundle_argument(),
            &first.plugin.class_id,
        );
        if let Some(port) = rack.vm_port {
            let vm = self.vm.as_mut().ok_or("the host has no VM")?;
            let mut session = vm.launch(port, &arguments, target)?;
            configure(&mut session, plugins)?;
            return Ok(session);
        }
        let launch = match segment.platform {
            PluginPlatform::Native => HelperLaunch::native(
                HelperKind::PluginWorker,
                self.config
                    .helpers
                    .join(HelperKind::PluginWorker.executable_name()),
                arguments,
            ),
            PluginPlatform::Windows => {
                let environment = self
                    .wine
                    .as_mut()
                    .ok_or("Windows plug-ins need Wine and the Windows helpers")?;
                environment.prepare().map_err(|error| error.to_string())?;
                HelperLaunch {
                    kind: HelperKind::PluginWorker,
                    executable: self.config.helpers.join("windows/sp-plugin-worker.exe"),
                    arguments,
                    wine: Some(environment.launcher().clone()),
                }
            }
        };
        let mut session = WorkerControlSession::launch(
            &mut self.processes,
            &WorkerControlLaunch {
                launch,
                target,
                timeout: CONTROL_TIMEOUT,
            },
        )
        .map_err(|error| format!("the worker did not start: {error}"))?;
        pin(session.process_id(), &self.config.cores);
        let configured = configure(&mut session, plugins).and_then(|()| match next {
            Some((name, start)) => rechain(&mut session, &name, start - segment.slots.start),
            None => Ok(()),
        });
        match configured {
            Ok(()) => {
                // Activation may start more worker threads.
                pin(session.process_id(), &self.config.cores);
                Ok(session)
            }
            Err(error) => {
                let _ = self.processes.stop(session.process_id());
                Err(error)
            }
        }
    }

    /// The rack, segment and local slot of `fx`.
    fn find(&mut self, fx: FxId) -> Option<(&mut Rack, usize, usize)> {
        let rack = self
            .racks
            .iter_mut()
            .rev()
            .find(|rack| rack.plugins.iter().any(|plugin| plugin.fx == fx))?;
        let index = rack.plugins.iter().position(|plugin| plugin.fx == fx)?;
        let segment = rack
            .segments
            .iter()
            .position(|segment| segment.slots.contains(&index));
        let (segment, local) = match segment {
            Some(segment) => (segment, index - rack.segments[segment].slots.start),
            None => (usize::MAX, index),
        };
        Some((rack, segment, local))
    }

    fn set_value(&mut self, fx: FxId, param: PluginParamId, value: f32) {
        let Some((rack, segment, local)) = self.find(fx) else {
            return;
        };
        let index = rack
            .plugins
            .iter()
            .position(|plugin| plugin.fx == fx)
            .unwrap_or(0);
        rack.plugins[index].values.insert(param, value);
        let note = rack
            .segments
            .get_mut(segment)
            .and_then(|segment| segment.session.as_mut())
            .and_then(|session| write_value(session, local, param, value).err());
        if let Some(error) = note {
            self.note(format!("plug-in value not sent: {error}"));
        }
    }

    fn set_state(&mut self, fx: FxId, blob: Vec<u8>) {
        let Some((rack, segment, local)) = self.find(fx) else {
            return;
        };
        let index = rack
            .plugins
            .iter()
            .position(|plugin| plugin.fx == fx)
            .unwrap_or(0);
        let result = match (
            state::decode(&blob),
            rack.segments
                .get_mut(segment)
                .and_then(|s| s.session.as_mut()),
        ) {
            (Some(restore), Some(session)) => restore_state(session, local, &restore),
            (None, _) if !blob.is_empty() => {
                Err("the state blob is not a Lambda plug-in state".to_owned())
            }
            _ => Ok(()),
        };
        rack.plugins[index].state = blob;
        if let Err(error) = result {
            self.note(format!("plug-in state not restored: {error}"));
        }
    }

    fn save_state(&mut self, fx: FxId) -> Option<Vec<u8>> {
        let (rack, segment, local) = self.find(fx)?;
        let session = rack.segments.get_mut(segment)?.session.as_mut()?;
        let state = session.client_mut().capture_state(slot(local).ok()?).ok()?;
        let blob = state::encode(&state);
        let index = rack.plugins.iter().position(|plugin| plugin.fx == fx)?;
        rack.plugins[index].state.clone_from(&blob);
        Some(blob)
    }
}

/// Pins every thread of a worker process to the plug-in cores. Affinity is
/// per thread, and the worker starts its audio thread before the control
/// handshake ends, so pinning the process ID alone leaves that thread on
/// every core, where the DSP helpers preempt it. Threads that a pinned
/// thread starts later inherit the set. A failure leaves a thread on any
/// core; admission already refused racks without cores.
fn pin(process: u64, cores: &[usize]) {
    let Some(set) = super::cpu_set(cores) else {
        return;
    };
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{process}/task")) else {
        return;
    };
    for task in tasks.flatten() {
        if let Some(tid) = task
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
            .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::thread::sched_setaffinity(Some(tid), &set);
        }
    }
}

pub(super) fn worker_arguments(
    bank: &str,
    worker: u32,
    target: ControlTarget,
    rate: u32,
    bundle: &str,
    class_id: &str,
) -> Vec<String> {
    [
        ("--bank", bank.to_owned()),
        ("--worker-id", worker.to_string()),
        ("--rack-index", target.rack().index().to_string()),
        ("--rack-generation", target.rack().generation().to_string()),
        ("--bank-index", target.bank().index().to_string()),
        ("--bank-generation", target.bank().generation().to_string()),
        ("--sample-rate", rate.to_string()),
        ("--bundle", bundle.to_owned()),
        ("--class-id", class_id.to_owned()),
    ]
    .into_iter()
    .fold(
        vec!["--worker".to_owned()],
        |mut arguments, (flag, value)| {
            arguments.push(flag.to_owned());
            arguments.push(value);
            arguments
        },
    )
}

/// The worker's slot identity of local slot `index` (from 1).
pub(super) fn slot(index: usize) -> Result<SlotIdentity, String> {
    SlotIdentity::new(u64::try_from(index).unwrap_or(u64::MAX).saturating_add(1))
        .map_err(|error| error.to_string())
}

pub(super) fn request(
    session: &mut WorkerControlSession,
    operation: ControlOperation,
    slot: Option<SlotIdentity>,
    payload: &[u8],
) -> Result<(), String> {
    let response = session
        .client_mut()
        .request(operation, slot, payload)
        .map_err(|error| error.to_string())?;
    if response.status() == ControlResponseStatus::Ok {
        Ok(())
    } else {
        Err(format!(
            "the worker refused {operation:?}: {:?}",
            response.status()
        ))
    }
}

/// The plug-ins of a rack's spec, with their states and values.
fn rack_plugins(spec: &RackSpec) -> Vec<Plugin> {
    spec.plugins
        .iter()
        .filter_map(|fx| {
            let data = fx.plugin.as_deref()?;
            Some(Plugin {
                fx: fx.id,
                reference: data.plugin.clone(),
                state: data.state.clone(),
                values: data.values.0.clone(),
                entry: None,
                restart: RestartCursor::default(),
            })
        })
        .collect()
}

/// Loads the segment's plug-ins, then restores each state and value. The
/// bypass comes with the first block (the lane sends every bypass to a new
/// worker), so every plug-in starts active here.
fn configure(session: &mut WorkerControlSession, plugins: &[Plugin]) -> Result<(), String> {
    let encode = |error: sp_protocol::control::ControlProtocolError| error.to_string();
    let topology = RackTopology {
        slots: plugins
            .iter()
            .enumerate()
            .filter_map(|(index, plugin)| {
                let entry = plugin.entry.as_ref()?;
                Some(PluginSlotConfiguration {
                    slot: u8::try_from(index).ok()?,
                    input_channels: entry.inputs,
                    output_channels: entry.outputs,
                    event_input_active: entry.events,
                    sidechain_active: false,
                    bundle_path: entry.bundle_argument(),
                    class_id: Some(entry.plugin.class_id.clone()),
                })
            })
            .collect(),
    };
    request(
        session,
        ControlOperation::RebuildRack,
        None,
        &topology.encode().map_err(encode)?,
    )?;
    for (index, plugin) in plugins.iter().enumerate() {
        if let Some(restore) = state::decode(&plugin.state) {
            restore_state(session, index, &restore)?;
        }
        let read_only = |param: &PluginParamId| {
            plugin.entry.as_ref().is_some_and(|entry| {
                entry
                    .params
                    .iter()
                    .any(|known| known.id == *param && known.read_only)
            })
        };
        let values: Vec<_> = plugin
            .values
            .iter()
            .filter(|(param, _)| !read_only(param))
            .collect();
        if values.is_empty() {
            continue;
        }
        // Activation flushes the values before the bank gets live audio.
        request(
            session,
            ControlOperation::DeactivateSlot,
            Some(slot(index)?),
            &[],
        )?;
        for (param, value) in values {
            write_value(session, index, *param, *value)?;
        }
        request(
            session,
            ControlOperation::ActivateSlot,
            Some(slot(index)?),
            &[],
        )?;
    }
    let off = Bypass { enabled: false }.encode().map_err(encode)?;
    for index in 0..plugins.len() {
        request(
            session,
            ControlOperation::SetSlotBypass,
            Some(slot(index)?),
            &off,
        )?;
    }
    Ok(())
}

fn write_value(
    session: &mut WorkerControlSession,
    index: usize,
    param: PluginParamId,
    value: f32,
) -> Result<(), String> {
    let payload = ParameterWrite {
        id: ParameterId {
            value: u64::from(param.0),
        },
        normalized: f64::from(value),
    }
    .encode()
    .map_err(|error| error.to_string())?;
    request(
        session,
        ControlOperation::WriteParameter,
        Some(slot(index)?),
        &payload,
    )
}

fn restore_state(
    session: &mut WorkerControlSession,
    index: usize,
    state: &StateRestore,
) -> Result<(), String> {
    let slot = slot(index)?;
    request(session, ControlOperation::DeactivateSlot, Some(slot), &[])?;
    session
        .client_mut()
        .restore_state(slot, state)
        .map_err(|error| format!("could not restore a plug-in state: {error}"))?;
    request(session, ControlOperation::ActivateSlot, Some(slot), &[])
}

/// Points a worker at the next segment's bank, then waits for its health
/// reply, which comes after it published the latency of the new chain.
fn rechain(
    session: &mut WorkerControlSession,
    bank: &str,
    first_slot: usize,
) -> Result<(), String> {
    let payload = ChainTarget {
        bank: Some(bank.to_owned()),
        first_slot: u8::try_from(first_slot).map_err(|_| "a rack has at most 8 plug-ins")?,
        skipped_latency: 0,
    }
    .encode()
    .map_err(|error| error.to_string())?;
    request(session, ControlOperation::Rechain, None, &payload)?;
    request(session, ControlOperation::QueryHealth, None, &[])
}

/// The plug-in helper directory: `LAMBDA_PLUGIN_HELPERS`, else
/// `../libexec/lambda` beside the running binary (the Nix package), else
/// the binary's own directory.
pub fn helper_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("LAMBDA_PLUGIN_HELPERS") {
        return PathBuf::from(dir);
    }
    let exe = std::env::current_exe().ok();
    let dir = exe.as_deref().and_then(Path::parent).map(Path::to_path_buf);
    match dir {
        Some(dir) if dir.join("../libexec/lambda").is_dir() => dir.join("../libexec/lambda"),
        Some(dir) => dir,
        None => PathBuf::from("."),
    }
}
