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
mod lane;
mod live;
#[cfg(target_os = "linux")]
mod picture;
mod state;
#[cfg(target_os = "linux")]
mod stream;
mod supervisor;
mod vm;

#[cfg(target_os = "linux")]
pub use vm::VmConfig;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use lambda_engine::plan::Planar;
use lambda_engine::rack::{
    NoRuntime, PluginNews, Publish, RackHost, RackKey, RackLane, RackRuntime, RackSpec, Read,
    RuntimeKind,
};
use lambda_model::{FxId, PluginParamId, PluginPlatform, PluginRef};
use lambda_protocol::{
    EditorState, Failure, ParamText, PluginLive, PluginParam, VmReport, VmRequest,
};
use sp_shared_memory_os::{MonotonicClock, RackRecoverySignal, SharedMemoryRegion};

pub use crate::plugin_settings::PluginSettings;
#[cfg(target_os = "linux")]
pub use stream::{Answer, StreamHandle};
pub use supervisor::{RESTART_LIMIT, RESTART_WINDOW, SupervisorConfig, helper_dir};

use lane::{Lane, LaneShared};
use supervisor::{Command, OpenRack, OpenVmRack, Shared, Supervisor, VmView, lock};

/// How long `save_state` waits for the worker.
const SAVE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a VM rack's open may take: the agent ends an old worker (500 ms) and the
/// supervisor writes the port's banks.
const VM_OPEN_TIMEOUT: Duration = Duration::from_secs(10);

/// The plug-in side of a host: the supervisor thread, and on Linux the
/// private display and the window stream. Dropping it stops every worker.
pub struct PluginHost {
    handle: Plugins,
    thread: Option<JoinHandle<()>>,
    /// The streamer and its relay, which [`PluginHost::drop`] stops first.
    #[cfg(target_os = "linux")]
    stream: Option<stream::EditorStream>,
    /// The display of the plug-in windows, which outlives the workers.
    #[cfg(target_os = "linux")]
    _display: Option<sp_supervisor::PrivateDisplay>,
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
        let vm_run = config.vm.as_ref().map(|vm| Arc::from(vm.run.as_path()));
        let (commands, receiver) = mpsc::channel();
        let window_cap = config.window_cap;
        #[cfg(target_os = "linux")]
        let (display, stream) = editor_display(&config.helpers, &shared);
        let supervisor = Supervisor::new(
            config,
            Arc::clone(&shared),
            Arc::clone(&generations),
            #[cfg(target_os = "linux")]
            display
                .as_ref()
                .map(sp_supervisor::PrivateDisplay::environment),
        );
        let thread = thread::Builder::new()
            .name("lambda-plugins".into())
            .spawn(move || supervisor.run(&receiver))?;
        Ok(Self {
            handle: Plugins {
                commands,
                shared,
                vm_run,
                generations,
                next_rack: Arc::new(AtomicU64::new(1)),
                window_cap,
                #[cfg(target_os = "linux")]
                stream: stream.as_ref().map(stream::EditorStream::handle),
            },
            thread: Some(thread),
            #[cfg(target_os = "linux")]
            stream,
            #[cfg(target_os = "linux")]
            _display: display,
        })
    }

    /// The engine's rack host. Clones share this supervisor.
    pub fn handle(&self) -> Plugins {
        self.handle.clone()
    }
}

impl Drop for PluginHost {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        drop(self.stream.take());
        let _ = self.handle.commands.send(Command::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The engine's [`RackHost`]: a handle to the supervisor thread.
#[derive(Clone)]
pub struct Plugins {
    commands: Sender<Command>,
    shared: Arc<Mutex<Shared>>,
    /// The VM's runtime directory, for operator restarts and resets. `None`: no VM.
    vm_run: Option<Arc<Path>>,
    generations: Arc<AtomicU64>,
    next_rack: Arc<AtomicU64>,
    /// [`SupervisorConfig::window_cap`].
    window_cap: Option<Duration>,
    /// The window stream's relay, when editors stream (Linux).
    #[cfg(target_os = "linux")]
    stream: Option<StreamHandle>,
}

impl std::fmt::Debug for Plugins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plugins").finish_non_exhaustive()
    }
}

impl Plugins {
    /// The supervisor's messages since `from` (an index into all of them).
    pub fn notes(&self, from: usize) -> Vec<String> {
        lock(&self.shared)
            .notes
            .iter()
            .skip(from)
            .cloned()
            .collect()
    }

    /// True once the first scan ended.
    pub fn scanned(&self) -> bool {
        lock(&self.shared).scanned
    }

    /// True once each time the racks need a host-started recompile
    /// (`EngineControl::recompile_racks`): the VM catalogue, the VM generation or a
    /// port changed. The host's control loop asks every tick.
    pub fn take_recompile(&self) -> bool {
        std::mem::take(&mut lock(&self.shared).recompile)
    }

    /// Uploads `bytes` as the file `name` to the Windows VM and runs it in the guest user's
    /// session: an installer, whose windows show on the VM screen. VM racks play their
    /// fallback until it exits; then the supervisor scans the VM again.
    ///
    /// # Errors
    ///
    /// The host has no running VM, or the upload failed.
    pub fn install_in_vm(&self, name: &str, bytes: Vec<u8>) -> Result<(), String> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.commands
            .send(Command::InstallVm(name.to_owned(), bytes, reply))
            .map_err(|_| "the plug-in supervisor stopped".to_owned())?;
        answer
            .recv_timeout(Duration::from_mins(10))
            .map_err(|_| "the plug-in supervisor did not answer".to_owned())?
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
    pub fn vm_request(&self, request: VmRequest) -> Result<(), Failure> {
        let run = self.vm_run.as_deref().ok_or(Failure::NoVm)?;
        vm::send_request(run, request).map_err(|error| {
            lock(&self.shared)
                .notes
                .push(format!("VM {request:?} failed: {error}"));
            Failure::VmControl
        })
    }

    /// Allows or stops promotions of racks from runtime none. The host stops them to retry
    /// a refused host-started recompile with its required changes only (plan section 08).
    pub fn set_promotions(&self, allowed: bool) {
        lock(&self.shared).promotions = allowed;
    }

    /// Opens the lane of a VM rack through the supervisor. Without a VM port the rack
    /// gets a lane that never has a worker: it plays its fallback.
    fn open_vm_lane(&self, spec: &RackSpec) -> Result<Lane, String> {
        let id = self.next_rack.fetch_add(1, Ordering::Relaxed);
        let recovery = Arc::new(RackRecoverySignal::new());
        let shared = Arc::new(LaneShared::default());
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
        let lane = answer
            .recv_timeout(VM_OPEN_TIMEOUT)
            .map_err(|_| "the plug-in supervisor did not answer".to_owned())??;
        lock(&self.shared).rack_keys.insert(
            id,
            RackKey {
                strip: spec.strip,
                fx: spec.plugins.iter().map(|fx| fx.id).collect(),
            },
        );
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

    /// The window stream's relay, when the host streams editors (Linux).
    #[cfg(target_os = "linux")]
    pub fn stream(&self) -> Option<&StreamHandle> {
        self.stream.as_ref()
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
        let shared = Arc::new(LaneShared::default());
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

    fn runtime(&mut self, key: &RackKey, plugins: &[PluginRef]) -> RackRuntime {
        let mut shared = lock(&self.shared);
        let dead = shared
            .vm
            .dead_racks
            .iter()
            .any(|rack| shared.rack_keys.get(rack) == Some(key));
        let stored = shared.runtimes.get(key).copied();
        let runtime = choose_runtime(&shared.vm, stored, dead, shared.promotions, plugins);
        shared.runtimes.insert(key.clone(), runtime);
        runtime
    }

    fn live_vm_ports(&mut self) -> usize {
        lock(&self.shared).vm.report.as_ref().map_or(0, |report| {
            usize::from(report.ports).saturating_sub(report.dead_ports.len())
        })
    }

    fn open(&mut self, rack: &RackSpec) -> Box<dyn RackLane> {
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

    fn set_value(&mut self, fx: FxId, param: PluginParamId, value: f32) {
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
        };
        Some((live, shared.mark))
    }

    fn take_news(&mut self) -> PluginNews {
        let mut shared = lock(&self.shared);
        PluginNews {
            values: (std::mem::take(&mut shared.edits).into_iter())
                .map(|((fx, param), value)| (fx, param, value))
                .collect(),
            states: std::mem::take(&mut shared.states),
        }
    }
}

/// The runtime of a rack (plan section 08). `stored` is its sticky runtime; `dead` is true
/// if its VM port died; `promotions` is false while the host retries a refused recompile.
///
/// A new rack runs in the VM if every plug-in is a Windows plug-in in the VM catalogue
/// (decision 14.4), else on Linux, as before the VM. A rack keeps its runtime, with these
/// required changes for a VM rack: a new VM generation is a new epoch, a dead port or an
/// update gives runtime none. A rack with runtime none goes to the VM again (a promotion)
/// when the reason has gone.
#[allow(
    clippy::match_same_arms,
    reason = "one arm for each rule of plan section 08"
)]
fn choose_runtime(
    vm: &VmView,
    stored: Option<RackRuntime>,
    dead: bool,
    promotions: bool,
    plugins: &[PluginRef],
) -> RackRuntime {
    let Some(report) = &vm.report else {
        return RackRuntime::LINUX;
    };
    let in_vm = !plugins.is_empty()
        && plugins.iter().all(|plugin| {
            plugin.platform == PluginPlatform::Windows
                && catalog::find(&vm.entries, plugin).is_some()
        });
    let none = |reason| RackRuntime {
        kind: RuntimeKind::None(reason),
        epoch: vm.generation,
    };
    let in_this_vm = if report.update_needed {
        none(NoRuntime::VmUpdate)
    } else {
        RackRuntime {
            kind: RuntimeKind::Vm,
            epoch: vm.generation,
        }
    };
    match stored.map(|runtime| runtime.kind) {
        Some(RuntimeKind::Linux) => RackRuntime::LINUX,
        Some(RuntimeKind::Vm) if dead => none(NoRuntime::DeadPort),
        Some(RuntimeKind::Vm) => in_this_vm,
        // A dead port stays dead until the next VM generation.
        Some(RuntimeKind::None(NoRuntime::DeadPort))
            if stored.is_some_and(|runtime| runtime.epoch == vm.generation) =>
        {
            none(NoRuntime::DeadPort)
        }
        Some(RuntimeKind::None(_)) if in_vm && !promotions => none(NoRuntime::NotAdmitted),
        Some(RuntimeKind::None(_)) if in_vm => in_this_vm,
        Some(RuntimeKind::None(_)) => none(NoRuntime::NotInstalled),
        None if in_vm => in_this_vm,
        None => RackRuntime::LINUX,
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
mod runtime_tests {
    //! The runtime of a rack (plan section 08): where a new rack runs, and how a stored
    //! runtime changes.

    use lambda_engine::rack::{NoRuntime, RackRuntime, RuntimeKind};
    use lambda_model::{PluginPlatform, PluginRef};
    use lambda_protocol::{VmReport, VmState};
    use sp_supervisor::BundleFingerprint;

    use super::catalog::Entry;
    use super::choose_runtime;
    use super::supervisor::VmView;

    fn plugin(class_id: &str, platform: PluginPlatform) -> PluginRef {
        PluginRef {
            class_id: class_id.into(),
            name: class_id.into(),
            vendor: "Test".into(),
            version: "1".into(),
            platform,
        }
    }

    fn vm_with(plugins: &[PluginRef]) -> VmView {
        VmView {
            report: Some(VmReport {
                state: VmState::Ready,
                ports: 2,
                dead_ports: Vec::new(),
                update_needed: false,
                installing: false,
            }),
            entries: plugins
                .iter()
                .map(|plugin| Entry {
                    plugin: plugin.clone(),
                    bundle: format!("C:\\VST3\\{}.vst3", plugin.name).into(),
                    fingerprint: BundleFingerprint {
                        algorithm: "test".into(),
                        digest: "0".into(),
                    },
                    inputs: 2,
                    outputs: 2,
                    events: false,
                    vm: true,
                    editor: false,
                    params: Vec::new(),
                })
                .collect(),
            generation: 3,
            dead_racks: Vec::new(),
        }
    }

    fn vm(epoch: u64) -> RackRuntime {
        RackRuntime {
            kind: RuntimeKind::Vm,
            epoch,
        }
    }

    fn none(reason: NoRuntime, epoch: u64) -> RackRuntime {
        RackRuntime {
            kind: RuntimeKind::None(reason),
            epoch,
        }
    }

    #[test]
    fn a_new_rack_runs_in_the_vm_only_if_every_plugin_is_in_the_vm_catalogue() {
        let ilok = plugin("A1", PluginPlatform::Windows);
        let other = plugin("B2", PluginPlatform::Windows);
        let native = plugin("C3", PluginPlatform::Native);
        let view = vm_with(std::slice::from_ref(&ilok));

        let choose = |plugins: &[PluginRef]| choose_runtime(&view, None, false, true, plugins);
        assert_eq!(choose(std::slice::from_ref(&ilok)), vm(3));
        assert_eq!(choose(&[ilok.clone(), other]), RackRuntime::LINUX);
        assert_eq!(choose(&[ilok.clone(), native]), RackRuntime::LINUX);
        let no_vm = VmView::default();
        assert_eq!(
            choose_runtime(&no_vm, None, false, true, &[ilok]),
            RackRuntime::LINUX
        );
    }

    #[test]
    fn a_stored_runtime_stays_with_only_the_required_changes_and_promotions() {
        let ilok = plugin("A1", PluginPlatform::Windows);
        let rack = std::slice::from_ref(&ilok);
        let mut view = vm_with(rack);

        // Sticky: a Linux rack stays on Linux when its plug-ins appear in the VM.
        assert_eq!(
            choose_runtime(&view, Some(RackRuntime::LINUX), false, true, rack),
            RackRuntime::LINUX
        );
        // A new VM generation is a new epoch: a new lane for the same rack.
        assert_eq!(choose_runtime(&view, Some(vm(2)), false, true, rack), vm(3));
        // A dead port gives runtime none until the next VM generation.
        let dead = choose_runtime(&view, Some(vm(3)), true, true, rack);
        assert_eq!(dead, none(NoRuntime::DeadPort, 3));
        assert_eq!(choose_runtime(&view, Some(dead), false, true, rack), dead);
        view.generation = 4;
        assert_eq!(choose_runtime(&view, Some(dead), false, true, rack), vm(4));
        // A D: image of another release needs a VM restart.
        let report = view.report.as_mut().unwrap();
        report.update_needed = true;
        assert_eq!(
            choose_runtime(&view, Some(vm(4)), false, true, rack),
            none(NoRuntime::VmUpdate, 4)
        );
        view.report.as_mut().unwrap().update_needed = false;
        // A promotion from none waits while the host retries without promotions.
        let missing = none(NoRuntime::NotInstalled, 4);
        assert_eq!(
            choose_runtime(&view, Some(missing), false, false, rack),
            none(NoRuntime::NotAdmitted, 4)
        );
        assert_eq!(
            choose_runtime(&view, Some(missing), false, true, rack),
            vm(4)
        );
        // Uninstalled from the VM: none.
        let empty = vm_with(&[]);
        assert_eq!(
            choose_runtime(&empty, Some(missing), false, true, rack),
            none(NoRuntime::NotInstalled, 3)
        );
    }
}
