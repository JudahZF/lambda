//! Plug-in hosting (Linux and macOS): VST3 plug-ins in Superposition's
//! worker processes, native, and on Linux also Windows under Wine (product
//! plan section 04; architecture sections 5.1 and 8.9).
//!
//! [`PluginHost`] owns the supervisor thread ([`supervisor`]) and gives
//! each engine session a [`Plugins`] handle, the engine's
//! [`RackHost`]. Each rack gets a [`lane::Lane`] over Superposition's lane
//! crate.
//!
//! - **Scanning**: at start, the supervisor scans the native VST3 folders
//!   ([`SupervisorConfig::folders`]; by default the system's standard
//!   folders) and, on Linux, the Wine prefix's VST3 folder, each bundle in
//!   an isolated scanner process, with the persistent quarantine. Windows
//!   scans get a private Xvfb display. Install plug-ins from the console or
//!   over SSH, then ask for a new scan ([`Plugins::rescan`]). The scan runs
//!   on the supervisor thread: running workers keep playing, and a rack
//!   that needs a new worker, a value or a state waits until the scan ends.
//! - **Workers**: one process per segment. On Linux they are pinned to the
//!   plug-in cores; on macOS the system places them, and each worker gives
//!   its audio thread a real-time time constraint.
//! - **Replacement**: on the lane's second bank, after a miss or a fault.
//! - **Values and states**: `set_value`, `set_state` and `save_state` reach
//!   the worker through its control pipes, on the supervisor thread.
//! - **Live state**: the live parameter list and display texts, window
//!   edits, the last touched parameter and the editor windows ([`live`],
//!   and "Live state" and "Editors" in [`supervisor`]).
//! - **Editors**: on macOS a window on the engine's screen. On Linux the
//!   workers draw on a private Xvfb display that [`PluginHost`] starts, and
//!   the window stream ([`stream`]) sends the pictures to the clients and
//!   takes their input. Without the streamer, Linux shows no editors.

mod catalog;
pub mod check;
mod lane;
mod live;
#[cfg(unix)]
mod picture;
mod runtime;
mod state;
#[cfg(unix)]
mod stream;
mod supervisor;
#[cfg(target_os = "linux")]
mod vm;

#[cfg(target_os = "linux")]
pub use vm::{ScreenHandle, VmConfig};

#[cfg(target_os = "linux")]
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use lambda_engine::plan::Planar;
use lambda_engine::rack::{
    NoRuntime, PluginNews, PluginVersions, Publish, RackHost, RackKey, RackLane, RackRuntime,
    RackSpec, Read, RuntimeKind, Switch,
};
use lambda_model::{FxId, PluginParamId, PluginRef, StripRef, Width};
use lambda_protocol::{EditorState, ParamText, PluginLive, PluginParam, VmReport};
#[cfg(target_os = "linux")]
use lambda_protocol::{Failure, VmRequest};
use sp_shared_memory_os::{MonotonicClock, RackRecoverySignal, SharedMemoryRegion};

pub use crate::plugin_settings::PluginSettings;
#[cfg(unix)]
pub use stream::{Answer, StreamHandle};
pub use supervisor::{RESTART_LIMIT, RESTART_WINDOW, SupervisorConfig, helper_dir};

use lane::{Lane, LaneShared};
use runtime::Pass;
#[cfg(target_os = "linux")]
use supervisor::OpenVmRack;
use supervisor::{Command, OpenRack, Shared, Supervisor, lock};

/// How long `save_state` waits for the worker.
const SAVE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a VM rack's open may take: the agent ends an old worker (500 ms) and the
/// supervisor writes the port's banks.
#[cfg(target_os = "linux")]
const VM_OPEN_TIMEOUT: Duration = Duration::from_secs(10);

/// The plug-in side of a host: the supervisor thread, and on Linux the
/// private display and the window stream. Dropping it stops every worker.
pub struct PluginHost {
    handle: Plugins,
    thread: Option<JoinHandle<()>>,
    /// The window stream's relay and its source, which
    /// [`PluginHost::drop`] stops first.
    #[cfg(unix)]
    stream: Option<stream::EditorStream>,
    /// The display of the plug-in windows, which outlives the workers.
    #[cfg(target_os = "linux")]
    _display: Option<sp_supervisor::PrivateDisplay>,
    /// The relay of the VM screen, on a host with a VM.
    #[cfg(target_os = "linux")]
    _vm_screen: Option<vm::VmScreen>,
}

impl PluginHost {
    /// Starts the supervisor thread. It scans first; racks that open
    /// meanwhile start when their plug-ins are found. On Linux it first
    /// starts the private display and, when the helper directory has it,
    /// the window streamer on it; a note says when either does not start.
    ///
    /// # Errors
    ///
    /// The thread did not start.
    pub fn start(config: SupervisorConfig) -> std::io::Result<Self> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let generations = Arc::new(AtomicU64::new(1));
        #[cfg(target_os = "linux")]
        let vm = config.vm.as_ref().map(|vm| {
            Arc::new(VmSide {
                run: vm.run.clone(),
                uploads: config.dir.join("vm-install"),
                spool: Mutex::new(None),
            })
        });
        #[cfg(target_os = "linux")]
        let vm_screen = match &vm {
            Some(vm) => Some(vm::VmScreen::start(vm.run.join("vnc.sock"))?),
            None => None,
        };
        let (commands, receiver) = mpsc::channel();
        let window_cap = config.window_cap;
        let helpers = config.helpers.clone();
        #[cfg(target_os = "linux")]
        let (display, stream) = editor_display(&config.helpers, &shared);
        #[cfg(target_os = "macos")]
        let (socket, stream) = editor_stream(&config.dir, &shared);
        let supervisor = Supervisor::new(
            config,
            Arc::clone(&shared),
            Arc::clone(&generations),
            #[cfg(target_os = "linux")]
            display
                .as_ref()
                .map(sp_supervisor::PrivateDisplay::environment),
            #[cfg(target_os = "macos")]
            socket,
        );
        let thread = thread::Builder::new()
            .name("lambda-plugins".into())
            .spawn(move || supervisor.run(&receiver))?;
        Ok(Self {
            handle: Plugins {
                commands,
                shared,
                #[cfg(target_os = "linux")]
                vm,
                #[cfg(target_os = "linux")]
                vm_screen: vm_screen.as_ref().map(vm::VmScreen::handle),
                generations,
                next_rack: Arc::new(AtomicU64::new(1)),
                lanes: Arc::default(),
                window_cap,
                helpers,
                #[cfg(unix)]
                stream: stream.as_ref().map(stream::EditorStream::handle),
            },
            thread: Some(thread),
            #[cfg(unix)]
            stream,
            #[cfg(target_os = "linux")]
            _display: display,
            #[cfg(target_os = "linux")]
            _vm_screen: vm_screen,
        })
    }

    /// The engine's rack host. Clones share this supervisor.
    pub fn handle(&self) -> Plugins {
        self.handle.clone()
    }
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        #[cfg(unix)]
        drop(self.stream.take());
        let _ = self.handle.commands.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The worker's times for a rack's blocks, from its claim of the request
/// to its completion ([`Plugins::take_block_times`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockTimes {
    /// The blocks that completed.
    pub blocks: u64,
    /// The largest time.
    pub max: Duration,
    /// The 99th percentile, to 2 µs.
    pub p99: Duration,
    /// The rack's window: how long after the publication the engine reads.
    pub window: Duration,
}

/// An open lane and its strip.
type OpenLane = (StripRef, Weak<LaneShared>);

/// What the control thread needs for the requests to the VM.
#[cfg(target_os = "linux")]
struct VmSide {
    /// The VM's runtime directory, for operator restarts and resets.
    run: PathBuf,
    /// Where the host keeps an installer while its chunks come.
    uploads: PathBuf,
    /// The installer whose chunks come now.
    spool: Mutex<Option<vm::Spool>>,
}
/// The engine's [`RackHost`]: a handle to the supervisor thread.
#[derive(Clone)]
pub struct Plugins {
    commands: Sender<Command>,
    shared: Arc<Mutex<Shared>>,
    /// What the VM's requests need. `None`: the host has no VM.
    #[cfg(target_os = "linux")]
    vm: Option<Arc<VmSide>>,
    /// The relay of the VM screen, on a host with a VM.
    #[cfg(target_os = "linux")]
    vm_screen: Option<ScreenHandle>,
    generations: Arc<AtomicU64>,
    next_rack: Arc<AtomicU64>,
    /// The open lanes, for [`Plugins::take_block_times`].
    lanes: Arc<Mutex<Vec<OpenLane>>>,
    /// The helper directory, for [`Plugins::unavailable`].
    helpers: std::path::PathBuf,
    /// [`SupervisorConfig::window_cap`].
    window_cap: Option<Duration>,
    /// The window stream's relay, when editors stream.
    #[cfg(unix)]
    stream: Option<StreamHandle>,
}

impl std::fmt::Debug for Plugins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plugins").finish_non_exhaustive()
    }
}

impl Plugins {
    /// Why plug-ins do not run on this host, in words, or `None`: the
    /// scanner or the worker is not in the helper directory
    /// ([`missing_helpers`]). The host report carries it.
    pub fn unavailable(&self) -> Option<String> {
        missing_helpers(&self.helpers)
    }

    /// The supervisor's messages since `from` (an index into all of them).
    pub fn notes(&self, from: usize) -> Vec<String> {
        lock(&self.shared)
            .notes
            .iter()
            .skip(from)
            .cloned()
            .collect()
    }

    /// The version that the supervisor runs for a plug-in reference, by
    /// its catalogue rule (the same class and platform, in the VM when
    /// `vm` is true, else on the host): for admission and for learned
    /// costs. No answer before the first scan ends.
    pub fn versions(&self) -> PluginVersions {
        let shared = Arc::clone(&self.shared);
        PluginVersions::new(move |plugin, vm| {
            let shared = lock(&shared);
            let entries = if vm {
                &shared.vm.entries
            } else {
                &shared.entries
            };
            catalog::find(entries, plugin).map(|entry| entry.plugin.version.clone())
        })
    }

    /// True once the first scan ended.
    pub fn scanned(&self) -> bool {
        lock(&self.shared).scanned
    }

    /// Runs the host-started recompile that the supervisor asked for, if any: the VM
    /// catalogue, the VM generation or a port changed, or a promotion waits (plan section
    /// 08). The host's control loop calls it every tick. `recompile` compiles the running
    /// show again and returns false if admission refused it.
    ///
    /// The first try promotes racks from runtime none. A refused try runs again with the
    /// required changes only, which never add load: those racks stay without a runtime.
    pub fn follow(&self, mut recompile: impl FnMut() -> bool) {
        if !std::mem::take(&mut lock(&self.shared).recompile) {
            return;
        }
        for pass in [Pass::Promote, Pass::Hold] {
            lock(&self.shared).pass = pass;
            if recompile() {
                break;
            }
        }
        lock(&self.shared).pass = Pass::Operator;
    }

    /// Takes the next chunk of an installer for the VM (`HostRequest::VmInstall`). After
    /// the last chunk, the supervisor copies the file to the guest and runs it in the
    /// guest user's session: its windows show on the VM screen. VM racks play their
    /// fallback while it runs; then the supervisor scans the VM again.
    ///
    /// # Errors
    ///
    /// [`Failure::NoVm`] on a host without a VM; [`Failure::VmControl`] if a new file
    /// starts while the VM is not ready or another install goes on; else as
    /// [`vm::Spool::push`].
    #[cfg(target_os = "linux")]
    pub fn vm_install(&self, name: &str, chunk: &lambda_protocol::Chunk) -> Result<(), Failure> {
        let vm = self.vm.as_deref().ok_or(Failure::NoVm)?;
        let free = |report: &VmReport| {
            report.state == lambda_protocol::VmState::Ready && !report.installing
        };
        if chunk.offset == 0 && !lock(&self.shared).vm.report.as_ref().is_some_and(free) {
            return Err(Failure::VmControl);
        }
        let mut spool = vm
            .spool
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(path) = vm::Spool::push(&mut spool, &vm.uploads, name, chunk)? {
            (self.commands)
                .send(Command::InstallVm(name.to_owned(), path))
                .map_err(|_| Failure::VmControl)?;
        }
        Ok(())
    }

    /// The Windows plug-in VM for the host report. `None` on a host without a VM.
    pub fn vm_report(&self) -> Option<VmReport> {
        lock(&self.shared).vm.report.clone()
    }

    /// Sends an operator's VM restart or reset (plan section 07). It does not wait for the
    /// VM; [`Self::vm_report`] shows the result. Not real-time: it may wait for QEMU for a
    /// few seconds.
    ///
    /// # Errors
    ///
    /// [`Failure::NoVm`] on a host without a VM; [`Failure::VmControl`] if the host could
    /// not reach QEMU or write the request file.
    #[cfg(target_os = "linux")]
    pub fn vm_request(&self, request: VmRequest) -> Result<(), Failure> {
        let vm = self.vm.as_deref().ok_or(Failure::NoVm)?;
        vm::send_request(&vm.run, request).map_err(|error| {
            lock(&self.shared)
                .notes
                .push(format!("VM {request:?} failed: {error}"));
            Failure::VmControl
        })
    }

    /// Opens the lane of a VM rack through the supervisor. It waits for the supervisor,
    /// up to [`VM_OPEN_TIMEOUT`].
    ///
    /// # Errors
    ///
    /// The rack has no VM port now, or the supervisor did not answer in time. The rack
    /// plays its fallback, and the supervisor asks for a recompile when it can try again.
    #[cfg(target_os = "linux")]
    fn open_vm_lane(&self, spec: &RackSpec) -> Result<Lane, String> {
        let id = self.next_rack.fetch_add(1, Ordering::Relaxed);
        let recovery = Arc::new(RackRecoverySignal::new());
        let off = (0..u8::BITS)
            .zip(&spec.plugins)
            .filter(|(_, fx)| fx.disabled)
            .fold(0_u8, |off, (bit, _)| off | 1 << bit);
        let shared = Arc::new(LaneShared::new(off));
        let clock = MonotonicClock::new().map_err(|error| error.to_string())?;
        let (reply, answer) = mpsc::sync_channel(1);
        self.commands
            .send(Command::OpenVm(Box::new(OpenVmRack {
                id,
                spec: spec.clone(),
                recovery,
                shared: Arc::clone(&shared),
                reply,
            })))
            .map_err(|_| "the plug-in supervisor stopped".to_owned())?;
        let lane = answer.recv_timeout(VM_OPEN_TIMEOUT).map_err(|_| {
            // The supervisor may still open the rack: close it, so it frees the port.
            let _ = self.commands.send(Command::Close(id));
            "the plug-in supervisor did not answer".to_owned()
        })??;
        let mut lanes = self.lanes.lock().unwrap_or_else(PoisonError::into_inner);
        lanes.retain(|(_, lane)| lane.strong_count() > 0);
        lanes.push((spec.strip, Arc::downgrade(&shared)));
        drop(lanes);
        Ok(Lane::new(
            lane,
            shared,
            clock,
            spec.width.channels(),
            spec.block.frames(),
            spec.plugins.len(),
            spec.window,
            self.window_cap,
            (id, self.commands.clone()),
        ))
    }

    /// Asks the supervisor to scan the plug-in folders again. Returns the
    /// count that [`Plugins::scans`] reaches when that scan ended.
    pub fn rescan(&self) -> u64 {
        let mut shared = lock(&self.shared);
        shared.requested += 1;
        // A stopped supervisor never ends the scan; its count stays.
        let _ = self.commands.send(Command::Scan);
        shared.requested
    }

    /// The scans that ended, the first at start included.
    pub fn scans(&self) -> u64 {
        lock(&self.shared).completed
    }

    /// The worker's times for the blocks of the rack on `strip` since the
    /// last take, and clears them. `None` when no lane of `strip` is open.
    pub fn take_block_times(&self, strip: StripRef) -> Option<BlockTimes> {
        let lanes = self.lanes.lock().unwrap_or_else(PoisonError::into_inner);
        let lane = (lanes.iter().rev())
            .filter(|(on, _)| *on == strip)
            .find_map(|(_, lane)| lane.upgrade())?;
        Some(lane.times.take())
    }

    /// The window stream's relay, when the host streams editors.
    #[cfg(unix)]
    pub fn stream(&self) -> Option<&StreamHandle> {
        self.stream.as_ref()
    }

    /// The relay of the VM screen, on a host with a VM.
    #[cfg(target_os = "linux")]
    pub fn vm_screen(&self) -> Option<&ScreenHandle> {
        self.vm_screen.as_ref()
    }

    /// Makes the first segment's bank pair and the lane that maps it.
    fn open_lane(&self, spec: &RackSpec) -> std::io::Result<Lane> {
        let id = self.next_rack.fetch_add(1, Ordering::Relaxed);
        let generation = self.generations.fetch_add(2, Ordering::Relaxed);
        let banks = [
            SharedMemoryRegion::create(generation)?,
            SharedMemoryRegion::create(generation + 1)?,
        ];
        let recovery = Arc::new(RackRecoverySignal::new());
        let clock = MonotonicClock::new()?;
        let lane = sp_rack_lane::RackLane::from_live_regions(
            clock,
            [
                SharedMemoryRegion::open(banks[0].name())?,
                SharedMemoryRegion::open(banks[1].name())?,
            ],
            0,
            Arc::clone(&recovery),
        )?;
        let off = (0..u8::BITS)
            .zip(&spec.plugins)
            .filter(|(_, fx)| fx.disabled)
            .fold(0_u8, |off, (bit, _)| off | 1 << bit);
        let shared = Arc::new(LaneShared::new(off));
        let mut lanes = self.lanes.lock().unwrap_or_else(PoisonError::into_inner);
        lanes.retain(|(_, lane)| lane.strong_count() > 0);
        lanes.push((spec.strip, Arc::downgrade(&shared)));
        drop(lanes);
        let lane = Lane::new(
            lane,
            Arc::clone(&shared),
            clock,
            spec.width.channels(),
            spec.block.frames(),
            spec.plugins.len(),
            spec.window,
            self.window_cap,
            (id, self.commands.clone()),
        );
        let open = OpenRack {
            id,
            spec: spec.clone(),
            banks,
            recovery,
            shared,
        };
        self.commands
            .send(Command::Open(Box::new(open)))
            .map_err(|_| std::io::Error::other("the plug-in supervisor stopped"))?;
        Ok(lane)
    }
}

impl RackHost for Plugins {
    /// The local catalogue and the VM's, without repeats: a Windows plug-in installed both
    /// under Wine and in the VM is one plug-in (where it runs is the rack's runtime).
    fn catalog(&mut self) -> Vec<PluginRef> {
        let shared = lock(&self.shared);
        let mut plugins: Vec<PluginRef> = Vec::new();
        for entry in shared.entries.iter().chain(&shared.vm.entries) {
            if !plugins.contains(&entry.plugin) {
                plugins.push(entry.plugin.clone());
            }
        }
        plugins
    }

    fn params(&mut self, fx: FxId, plugin: &PluginRef) -> Option<Vec<PluginParam>> {
        let shared = lock(&self.shared);
        (shared.live.get(&fx).and_then(|view| view.params.clone())).or_else(|| {
            catalog::find(&shared.entries, plugin)
                .or_else(|| catalog::find(&shared.vm.entries, plugin))
                .map(|entry| entry.params.clone())
        })
    }

    fn runtime(&mut self, key: &RackKey, width: Width, plugins: &[PluginRef]) -> RackRuntime {
        let shared = lock(&self.shared);
        (shared.vm).choose(&shared.table, shared.pass, key, width, plugins)
    }

    fn planned(&mut self, racks: &[(RackKey, RackRuntime)]) {
        let mut shared = lock(&self.shared);
        shared.table = racks.iter().cloned().collect();
        // A promotion that admission refused can fit after an operator's edit.
        let waits = |(_, runtime): &(RackKey, RackRuntime)| {
            runtime.kind == RuntimeKind::None(NoRuntime::NotAdmitted)
        };
        if shared.pass == Pass::Operator && racks.iter().any(waits) {
            shared.recompile = true;
        }
    }

    fn live_vm_ports(&mut self) -> usize {
        lock(&self.shared).vm.report.as_ref().map_or(0, |report| {
            usize::from(report.ports).saturating_sub(report.dead_ports.len())
        })
    }

    fn open(&mut self, rack: &RackSpec) -> Box<dyn RackLane> {
        #[cfg(target_os = "linux")]
        if rack.runtime.kind == RuntimeKind::Vm {
            return match self.open_vm_lane(rack) {
                Ok(lane) => Box::new(lane),
                Err(error) => {
                    lock(&self.shared)
                        .notes
                        .push(format!("VM rack on {:?}: {error}", rack.strip));
                    Box::new(NoLane)
                }
            };
        }
        match self.open_lane(rack) {
            Ok(lane) => Box::new(lane),
            Err(error) => {
                lock(&self.shared)
                    .notes
                    .push(format!("rack on {:?} did not open: {error}", rack.strip));
                Box::new(NoLane)
            }
        }
    }

    /// Sends a committed value to the plug-in, unless it is the echo of
    /// the last take: the engine commits each value of a take and sends it
    /// back before it does anything else, and the plug-in has that value
    /// already. Any other value is newer than the news of its parameter
    /// that waits for the next take, so that news goes.
    fn set_value(&mut self, fx: FxId, param: PluginParamId, value: f32) {
        {
            let mut shared = lock(&self.shared);
            let taken = shared.taken.remove(&(fx, param));
            if taken.is_some_and(|taken| taken.to_bits() == value.to_bits()) {
                return;
            }
            shared.edits.remove(&(fx, param));
        }
        let _ = self.commands.send(Command::Value(fx, param, value));
    }

    fn set_state(&mut self, fx: FxId, state: &[u8]) {
        let _ = self.commands.send(Command::State(fx, state.to_vec()));
    }

    fn save_state(&mut self, fx: FxId) -> Option<Vec<u8>> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.commands.send(Command::Save(fx, reply)).ok()?;
        answer.recv_timeout(SAVE_TIMEOUT).ok().flatten()
    }

    fn editor(&mut self, fx: FxId, open: bool) -> bool {
        let has_editor =
            (lock(&self.shared).live.get(&fx)).is_some_and(|view| view.editor != EditorState::None);
        has_editor && self.commands.send(Command::Editor(fx, open)).is_ok()
    }

    fn live(&mut self, fx: FxId, since: u64) -> Option<(PluginLive, u64)> {
        let shared = lock(&self.shared);
        let view = shared.live.get(&fx)?;
        let texts = (view.texts.iter())
            .filter(|(_, (_, _, mark))| *mark > since)
            .map(|(id, (value, text, _))| ParamText {
                id: *id,
                value: *value,
                text: text.clone(),
            })
            .collect();
        let live = PluginLive {
            editor: view.editor.clone(),
            texts,
            params: view.params.is_some(),
            touched: view.touched,
            refused: None,
            unread: view.unread.clone(),
        };
        Some((live, shared.mark))
    }

    /// The news, and the start of its echoes: `set_value` drops the write
    /// that repeats a value of this take. A new take forgets the last one,
    /// so a value that the engine did not send back (the show held it
    /// already, or refused it) is not an echo later.
    fn take_news(&mut self) -> PluginNews {
        let mut shared = lock(&self.shared);
        let values = std::mem::take(&mut shared.edits);
        shared.taken.clone_from(&values);
        PluginNews {
            values: (values.into_iter())
                .map(|((fx, param), value)| (fx, param, value))
                .collect(),
            states: std::mem::take(&mut shared.states),
        }
    }
}

/// The lane of a rack whose banks could not be made: it never gets a
/// worker, so the rack plays its fallback.
struct NoLane;

impl RackLane for NoLane {
    fn read(&mut self, _output: &mut Planar) -> Read {
        Read::Fault
    }

    fn publish(&mut self, _input: &Planar, _bypass: u8) -> Publish {
        Publish::Fault
    }

    fn fresh_worker(&mut self) -> bool {
        false
    }

    fn switch(&mut self, _off: u8) -> Switch {
        Switch::Fault
    }

    fn wake(&self) {}

    fn set_window(&mut self, _window: Duration) {}
}

/// Starts the private display of the plug-in windows and, when `helpers`
/// has the streamer, the window stream on it. Each failure is a note.
#[cfg(target_os = "linux")]
fn editor_display(
    helpers: &std::path::Path,
    shared: &Arc<Mutex<Shared>>,
) -> (
    Option<sp_supervisor::PrivateDisplay>,
    Option<stream::EditorStream>,
) {
    let display = match sp_supervisor::PrivateDisplay::start() {
        Ok(display) => display,
        Err(error) => {
            lock(shared).notes.push(format!(
                "no private display (Xvfb) for plug-in windows and Windows scans: {error}; \
                 plug-in editors do not show"
            ));
            return (None, None);
        }
    };
    let stream = match stream::streamer(helpers) {
        None => {
            lock(shared).notes.push(format!(
                "no {} in {}: plug-in editors do not show",
                stream::STREAMER,
                helpers.display()
            ));
            None
        }
        Some(streamer) => stream::EditorStream::start(&streamer, &display, Arc::clone(shared))
            .map_err(|error| {
                lock(shared)
                    .notes
                    .push(format!("{error}: plug-in editors do not show"));
            })
            .ok(),
    };
    (Some(display), stream)
}

/// macOS: the window stream's socket in the plug-in directory `dir` (in
/// /tmp when that path is too long for a socket), and the relay that
/// listens on it. The workers connect to it and stream
/// their editor windows, which stay off the desktop. A failure is a note,
/// and then editors open as windows on the engine's screen.
#[cfg(target_os = "macos")]
fn editor_stream(
    dir: &std::path::Path,
    shared: &Arc<Mutex<Shared>>,
) -> (Option<std::path::PathBuf>, Option<stream::EditorStream>) {
    let mut socket = dir.join("editors.sock");
    // A socket path has at most 104 bytes on macOS: a long data directory
    // gets the socket in /tmp.
    if socket.as_os_str().len() >= 100 {
        socket = format!("/tmp/lambda-editors-{}.sock", std::process::id()).into();
    }
    match stream::EditorStream::listen(&socket, Arc::clone(shared)) {
        Ok(stream) => (Some(socket), Some(stream)),
        Err(error) => {
            lock(shared).notes.push(format!(
                "{error}: plug-in editors open on the engine's screen"
            ));
            (None, None)
        }
    }
}

/// The CPU set of `cores`, or `None` if it has none that this system can
/// name.
#[cfg(target_os = "linux")]
fn cpu_set(cores: &[usize]) -> Option<rustix::thread::CpuSet> {
    let mut set = rustix::thread::CpuSet::new();
    let mut any = false;
    for &core in cores
        .iter()
        .filter(|&&core| core < rustix::thread::CpuSet::MAX_CPU)
    {
        set.set(core);
        any = true;
    }
    any.then_some(set)
}

/// Why plug-ins do not run with the helpers in `dir`, in words with the
/// remedy, or `None` when the scanner and the worker are there. A scan
/// and the plug-in check test this before they start the scanner.
pub fn missing_helpers(dir: &std::path::Path) -> Option<String> {
    if ["sp-plugin-scanner", "sp-plugin-worker"]
        .iter()
        .all(|name| dir.join(name).is_file())
    {
        return None;
    }
    Some(format!(
        "Plug-ins do not run: the helper programs sp-plugin-scanner and sp-plugin-worker are \
         not in {}. Build them (README, Headless engine) and set LAMBDA_PLUGIN_HELPERS, or put \
         them beside the engine.",
        dir.display()
    ))
}

/// Keeps the calling thread off the plug-in cores: a DSP thread runs on
/// every core that it may use except those. Does nothing if that leaves no
/// core.
#[cfg(target_os = "linux")]
pub fn avoid_cores(cores: &[usize]) {
    if cores.is_empty() {
        return;
    }
    let Ok(current) = rustix::thread::sched_getaffinity(None) else {
        return;
    };
    let allowed: Vec<usize> = (0..rustix::thread::CpuSet::MAX_CPU)
        .filter(|core| current.is_set(*core) && !cores.contains(core))
        .collect();
    if let Some(set) = cpu_set(&allowed) {
        let _ = rustix::thread::sched_setaffinity(None, &set);
    }
}

#[cfg(test)]
mod tests {
    use lambda_model::{ChannelId, StripRef};

    use super::*;

    /// A handle with no supervisor thread, and the commands that it sends.
    fn handle() -> (Plugins, mpsc::Receiver<Command>) {
        let (commands, supervisor) = mpsc::channel();
        let plugins = Plugins {
            commands,
            shared: Arc::default(),
            #[cfg(target_os = "linux")]
            vm: None,
            #[cfg(target_os = "linux")]
            vm_screen: None,
            generations: Arc::default(),
            next_rack: Arc::default(),
            lanes: Arc::default(),
            window_cap: None,
            helpers: std::path::PathBuf::new(),
            #[cfg(unix)]
            stream: None,
        };
        (plugins, supervisor)
    }

    /// The values that the handle sent to the supervisor.
    fn sent(supervisor: &mpsc::Receiver<Command>) -> Vec<(PluginParamId, f32)> {
        (supervisor.try_iter())
            .filter_map(|command| match command {
                Command::Value(_, param, value) => Some((param, value)),
                _ => None,
            })
            .collect()
    }

    /// Spec (architecture 8.9, "Window edits"): the engine commits a window
    /// edit and sends it back; that echo does not go to the plug-in, which
    /// has the value. Only the echo: the same value later is the operator's
    /// and goes out.
    ///
    /// Defect: the echo of an older edit went to the plug-in while a newer
    /// edit of the same parameter waited, and removed it: the window jumped
    /// back.
    #[test]
    fn the_echo_of_a_taken_edit_is_dropped_once_and_newer_news_stays() {
        let (mut plugins, supervisor) = handle();
        let (fx, gain) = (FxId::generate(), PluginParamId(7));
        lock(&plugins.shared).edits.insert((fx, gain), 0.5);
        assert_eq!(plugins.take_news().values, [(fx, gain, 0.5)]);
        // The window moves on before the engine sends the first edit back.
        lock(&plugins.shared).edits.insert((fx, gain), 0.75);

        plugins.set_value(fx, gain, 0.5);
        assert_eq!(sent(&supervisor), [], "the echo");
        assert_eq!(plugins.take_news().values, [(fx, gain, 0.75)]);
        plugins.set_value(fx, gain, 0.75);
        assert_eq!(sent(&supervisor), [], "the echo of the newer edit");

        plugins.set_value(fx, gain, 0.75);
        assert_eq!(sent(&supervisor), [(gain, 0.75)], "the operator's value");
    }

    /// Defect: the parameters of a new instance were all read before the
    /// operator's first value. The adopted value waited as news, the
    /// operator's value went to the plug-in, and then the engine committed
    /// the news and the old value came back. A committed value removes the
    /// news of its parameter that waits for the next take.
    #[test]
    fn a_committed_value_removes_the_news_that_waits() {
        let (mut plugins, supervisor) = handle();
        let (fx, gain, other) = (FxId::generate(), PluginParamId(7), PluginParamId(8));
        (lock(&plugins.shared).edits).extend([((fx, gain), 0.5), ((fx, other), 0.5)]);

        plugins.set_value(fx, gain, 0.25);

        assert_eq!(sent(&supervisor), [(gain, 0.25)]);
        assert_eq!(plugins.take_news().values, [(fx, other, 0.5)]);
    }

    /// Defect: the filter kept a value until its echo came. The engine
    /// sends no echo for news that the show holds already (or refuses), so
    /// that value stayed and later dropped a real write of the operator.
    /// A value of a take is an echo only until the next take, and a
    /// different write to its parameter ends it.
    #[test]
    fn news_with_no_echo_does_not_drop_a_later_value() {
        let (mut plugins, supervisor) = handle();
        let (fx, gain, other) = (FxId::generate(), PluginParamId(7), PluginParamId(8));
        (lock(&plugins.shared).edits).extend([((fx, gain), 0.5), ((fx, other), 0.5)]);
        // The show holds both values: the engine sends nothing back.
        assert_eq!(plugins.take_news().values.len(), 2);

        // The operator moves the parameter away and back.
        plugins.set_value(fx, gain, 0.25);
        plugins.set_value(fx, gain, 0.5);
        assert_eq!(sent(&supervisor), [(gain, 0.25), (gain, 0.5)]);

        // The next take ends the echo time of the other value.
        assert!(plugins.take_news().values.is_empty());
        plugins.set_value(fx, other, 0.5);
        assert_eq!(sent(&supervisor), [(other, 0.5)]);
    }

    /// Defect: the retry of a refused host-started recompile got the answers of the
    /// first try, so it was refused again. The first try promotes, the retry holds, and
    /// an operator's edit that leaves a rack "not admitted" asks for one more recompile.
    #[test]
    fn a_refused_recompile_runs_again_as_a_hold_and_a_waiting_promotion_asks_again() {
        let (mut plugins, _supervisor) = handle();
        let waiting = [(
            RackKey {
                strip: StripRef::Channel(ChannelId::generate()),
                fx: vec![FxId::generate()],
            },
            RackRuntime {
                kind: RuntimeKind::None(NoRuntime::NotAdmitted),
                epoch: 0,
            },
        )];
        let shared = Arc::clone(&plugins.shared);
        let mut passes = Vec::new();
        let mut recompile = |plugins: &mut Plugins, admitted: bool| {
            let mut handle = plugins.clone();
            plugins.follow(|| {
                passes.push(lock(&shared).pass);
                if admitted || passes.last() == Some(&Pass::Hold) {
                    handle.planned(&waiting);
                    return true;
                }
                false
            });
            std::mem::take(&mut passes)
        };

        assert_eq!(recompile(&mut plugins, true), [], "nothing asked for one");
        lock(&plugins.shared).recompile = true;
        assert_eq!(recompile(&mut plugins, false), [Pass::Promote, Pass::Hold]);
        assert_eq!(lock(&plugins.shared).pass, Pass::Operator);
        assert_eq!(
            recompile(&mut plugins, true),
            [],
            "the hold asks for no retry"
        );

        // An operator's edit builds a plan with the rack still "not admitted".
        plugins.planned(&waiting);
        assert_eq!(recompile(&mut plugins, true), [Pass::Promote]);
    }

    /// Found on a Mac started without Superposition's helpers: every
    /// bundle got a scanner crash record. Without the scanner and the
    /// worker no scan starts, no bundle gets a failure record, and the
    /// note names the cause and the remedy.
    #[test]
    fn without_the_helpers_no_scan_runs_and_no_plugin_is_blamed() {
        let root = std::env::temp_dir().join(format!("lambda-helpers-{}", uuid::Uuid::now_v7()));
        let folder = root.join("vst3");
        std::fs::create_dir_all(folder.join("Gain.vst3/Contents")).unwrap();
        let helpers = root.join("helpers");
        std::fs::create_dir_all(&helpers).unwrap();
        let dir = root.join("plugins");
        std::fs::create_dir_all(&dir).unwrap();
        let host = PluginHost::start(SupervisorConfig {
            helpers: helpers.clone(),
            folders: Some(vec![folder]),
            dir: dir.clone(),
            #[cfg(target_os = "linux")]
            cores: Vec::new(),
            #[cfg(target_os = "linux")]
            vm: None,
            window_cap: None,
        })
        .unwrap();
        let handle = host.handle();
        let started = std::time::Instant::now();
        while !handle.scanned() {
            assert!(started.elapsed() < Duration::from_secs(30), "the scan ends");
            thread::sleep(Duration::from_millis(10));
        }
        let why = handle.unavailable().expect("plug-ins do not run");
        assert!(why.starts_with("Plug-ins do not run: the helper programs"));
        assert!(why.contains(&helpers.display().to_string()), "{why}");
        assert!(handle.notes(0).contains(&why), "the host notes say it");
        let quarantine = std::fs::read_to_string(dir.join("quarantine.json")).unwrap_or_default();
        assert!(
            !quarantine.contains("Gain.vst3"),
            "no failure record: {quarantine}"
        );
        let catalog = std::fs::read_to_string(dir.join("catalog.json")).unwrap_or_default();
        assert!(!catalog.contains("Gain.vst3"), "no scan: {catalog}");
        drop(host);
        std::fs::remove_dir_all(root).unwrap();
    }
}
