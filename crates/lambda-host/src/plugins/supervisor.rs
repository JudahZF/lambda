//! The supervisor thread: scanning, one worker process per segment, worker
//! replacement on the lane's second bank, parameter values and states.
//!
//! It runs on its own thread (`lambda-plugins`), at normal priority, and is
//! the only code that creates processes or resets banks after a rack opens.
//! The control thread sends it [`Command`]s and never waits for a worker,
//! except for a state save.
//!
//! Wine, the Windows scanner, the private Xvfb display and the pinning to
//! the plug-in cores are Linux only. On macOS the supervisor runs native
//! workers only, and the system places them. On Linux the display comes
//! from [`super::PluginHost`], which also runs the window stream on it
//! ([`super::stream`]).
//!
//! # A rack
//!
//! A rack's plug-ins split into segments: runs of one platform. Each
//! segment has one worker process and a bank pair. The host publishes to
//! the first segment only; each worker forwards the block to the next
//! segment's bank (`ControlOperation::Rechain`). Workers start last to
//! first, so a worker links onward before anything links to it.
//!
//! Racks that wait for their workers start together
//! ([`Supervisor::start_racks`]): the supervisor starts their worker
//! processes, then a thread of each rack waits for its workers and
//! configures them, so the workers of different racks load their plug-ins
//! at the same time. A rack that closes ends its workers and does not wait
//! for them ([`Supervisor::retire`]).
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
//!
//! # Slots that are off
//!
//! A disabled plug-in of a rack is a slot that is off: the worker loads it,
//! passes audio through it and does no processing. The engine asks for the
//! slots through its lane ([`LaneShared::wanted`]); every pass the
//! supervisor applies a new request with `DeactivateSlot` or `ActivateSlot`
//! and then sets [`LaneShared::running`]. While a slot is off, its values
//! and its state wait here: a value written to an inactive slot reaches the
//! plug-in in a process call with 0 frames at the activation, which a
//! plug-in can ignore. A slot that comes on gets its state (if a new one
//! came), then the values, after the activation.
//!
//! Every request gets an answer. While a scan runs, and for good after a
//! rack used up its restarts, the supervisor cannot apply one: it sets
//! [`LaneShared::unserved`] and the lane answers `Unavailable`, so the
//! engine plays its fallback at once instead of holding its strip down.
//!
//! # Live state
//!
//! For each running plug-in the supervisor reads the live parameter
//! metadata (flags and display text, `ControlOperation::ParameterMetadata`),
//! at most [`METADATA_BUDGET`] per pass: every parameter after a worker
//! starts, then each parameter whose value changed. When every parameter of
//! a started instance was read, the values that the show does not hold go
//! to the control thread as window edits ([`Shared::edits`]), so the show
//! knows every value that a scene stores. Every [`FEEDBACK_POLL`] it reads
//! the bank's parameter feedback, the values that the plug-in changed
//! itself ([`super::live`]); a window edit goes to the control thread.
//!
//! Some plug-ins show a written value (in the value and the text that they
//! report) only after they played it. So a written parameter is read once
//! more after the plug-in played two more blocks ([`live::settled`]).
//!
//! # Editors
//!
//! An editor request (`OpenNativeEditor`, `FocusNativeEditor`,
//! `CloseNativeEditor`) runs with the worker client's non-blocking pair
//! (`begin_request`, `poll_request`), so a slow plug-in window never stalls
//! this thread. While it runs, the worker's pipe is busy: values and states
//! for that worker wait and go after it. An open window is checked every
//! [`EDITOR_POLL`] (the preview poll says whether it is open), so a window
//! that the operator closes reads closed. When a window closes, the
//! supervisor saves the plug-in's state for the control thread
//! ([`Shared::states`]) if the show holds one. A window dies with its
//! worker. A request that the worker does not answer stops that worker
//! without blame in the quarantine, so the rack gets a new one. The worker
//! and slot of each running instance ([`Shared::owners`]) let the window
//! stream map a window to its instance.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use lambda_engine::rack::RackKey;
use lambda_engine::rack::RackSpec;
use lambda_model::{FxId, PluginParamId, PluginPlatform};
use lambda_protocol::{EditorState, PluginParam};
use sp_protocol::control::{
    BankIdentity, ControlOperation, ControlResponse, ControlResponseStatus, ControlTarget,
    RackIdentity, SlotIdentity,
};
use sp_protocol::payload::{
    Bypass, ChainTarget, ControlPayloadCodec, EditorPreviewDescriptor, EditorPreviewRequest,
    ParameterId, ParameterMetadata, ParameterWrite, PluginSlotConfiguration, RackTopology,
    StateRestore, StateTransferId,
};
use sp_shared_memory::RestartCursor;
#[cfg(target_os = "linux")]
use sp_shared_memory_os::MonotonicClock;
use sp_shared_memory_os::{
    RackRecoverySignal, RackRecoveryState, SharedMemoryRegion, reset_reaped_region,
};
#[cfg(target_os = "linux")]
use sp_supervisor::{DisplayEnvironment, discover_windows_vst3_bundles};
use sp_supervisor::{
    HelperKind, HelperLaunch, HelperStatus, PersistentQuarantine, PluginCatalog, PluginFailureKind,
    ProcessSupervisor, Scanner, WorkerControlLaunch, WorkerControlSession, WorkerPipes,
    discover_vst3_bundles,
};
#[cfg(target_os = "linux")]
use sp_wine::WineEnvironment;

use super::catalog::{self, Entry};
use super::lane::LaneShared;
use super::live::{self, Feedback};
use super::runtime::{Pass, Table, VmView};
use super::state;
#[cfg(unix)]
use super::stream::Owner;
#[cfg(target_os = "linux")]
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
pub(super) const QUARANTINE_THRESHOLD: u32 = 3;

/// The wait before a new start after a worker that did not start.
const START_BACKOFF: Duration = Duration::from_secs(2);

/// How long a worker whose control pipes closed may take to exit before the
/// supervisor kills it. The supervisor does not wait for it meanwhile.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// The most racks that run at one time (the control protocol's rack index).
const WIRE_RACKS: u8 = 64;

/// VST3 `kLatencyChanged`: a plug-in asks the host to re-activate it and read
/// its new latency.
const LATENCY_CHANGED: u32 = 1 << 3;

/// The most time that one pass spends on parameter metadata reads. A read
/// takes tens of microseconds, so a pass reads tens of parameters.
const METADATA_BUDGET: Duration = Duration::from_millis(1);

/// The most time that one pass spends on parameter metadata reads while an
/// editor waits to open for them: a plug-in whose reads are slow (each one
/// calls into the plug-in) does not hold its editor for many passes.
const OPEN_METADATA_BUDGET: Duration = Duration::from_millis(25);

/// How often the supervisor reads the parameter feedback of a rack.
const FEEDBACK_POLL: Duration = Duration::from_millis(50);

/// How often the supervisor asks whether an open editor window is still
/// open.
const EDITOR_POLL: Duration = Duration::from_millis(250);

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
    #[cfg(target_os = "linux")]
    OpenVm(Box<OpenVmRack>),
    /// Copy the file at this path to the VM under this name, and run it there.
    #[cfg(target_os = "linux")]
    InstallVm(String, PathBuf),
    /// Open (or bring to front) or close the editor window of a plug-in.
    Editor(FxId, bool),
    /// Scan the plug-in folders again. Running workers keep playing.
    Scan,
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
#[cfg(target_os = "linux")]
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
    /// The helper directory: `sp-plugin-worker`, `sp-plugin-scanner`, and
    /// on Linux `windows/sp-plugin-worker.exe`,
    /// `windows/sp-plugin-scanner.exe` and `wine-bridge/`.
    pub helpers: PathBuf,
    /// The native VST3 folders to scan, or `None` for the system's standard
    /// folders. Linux: `VST3_PATH`, `~/.vst3`, `/usr/lib/vst3` and
    /// `/usr/local/lib/vst3`. macOS: `/Library/Audio/Plug-Ins/VST3` and
    /// `~/Library/Audio/Plug-Ins/VST3`. A scan of `Some` folders visits only
    /// their direct `.vst3` children.
    pub folders: Option<Vec<PathBuf>>,
    /// The data directory's plug-in directory: the catalogue, the
    /// quarantine and, on Linux, the Wine prefix.
    pub dir: PathBuf,
    /// The plug-in cores. Workers are pinned to them.
    #[cfg(target_os = "linux")]
    pub cores: Vec<usize>,
    /// The Windows plug-in VM, if the host has one.
    #[cfg(target_os = "linux")]
    pub vm: Option<VmConfig>,
    /// Measurement only (`best_path --rack-window`), `None` in a product.
    /// Caps each rack's window; a worker that completes later than the
    /// capped window after the publication is a rack miss.
    pub window_cap: Option<Duration>,
}

/// What the control thread reads: the catalogue, the notes and the live
/// state of the running plug-ins.
#[derive(Debug)]
pub(super) struct Shared {
    pub(super) entries: Vec<Entry>,
    /// True once the first scan ended.
    pub(super) scanned: bool,
    /// Scans asked for, the first at start included.
    pub(super) requested: u64,
    /// Scans that ended.
    pub(super) completed: u64,
    /// Messages for the operator, oldest first.
    pub(super) notes: Vec<String>,
    /// The VM as the control thread needs it for runtimes and admission.
    pub(super) vm: VmView,
    /// True when the racks need a host-started recompile: the VM catalogue, its
    /// generation or a port changed, or a promotion waits. The host's control loop takes
    /// it.
    pub(super) recompile: bool,
    /// Who compiles the show now.
    pub(super) pass: Pass,
    /// The runtime of each rack of the last built plan: the sticky runtimes.
    pub(super) table: Table,
    /// The live state of each plug-in instance of an open rack.
    pub(super) live: HashMap<FxId, LiveView>,
    /// The mark of the newest display text.
    pub(super) mark: u64,
    /// Window edits that the control thread did not take, and the adopted
    /// values of started instances: the latest value of each parameter.
    pub(super) edits: BTreeMap<(FxId, PluginParamId), f32>,
    /// The values of the control thread's last take. The engine commits
    /// each one and sends it back as a write at once; that write is the
    /// echo, and the control thread's handle drops it.
    pub(super) taken: BTreeMap<(FxId, PluginParamId), f32>,
    /// States saved when a window closed, that the control thread did not
    /// take.
    pub(super) states: Vec<(FxId, Vec<u8>)>,
    /// The worker and slot of each running instance, for the window stream.
    #[cfg(unix)]
    pub(super) owners: Vec<Owner>,
    /// The instances whose open editor the window stream cannot picture:
    /// the supervisor shows each on the engine's screen.
    #[cfg(unix)]
    pub(super) unpictured: Vec<FxId>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            scanned: false,
            requested: 1,
            completed: 0,
            notes: Vec::new(),
            live: HashMap::new(),
            mark: 0,
            edits: BTreeMap::new(),
            taken: BTreeMap::new(),
            states: Vec::new(),
            #[cfg(unix)]
            owners: Vec::new(),
            #[cfg(unix)]
            unpictured: Vec::new(),
            vm: VmView::default(),
            recompile: false,
            pass: Pass::default(),
            table: Table::new(),
        }
    }
}

/// The live state of one plug-in instance, for the control thread.
#[derive(Debug)]
pub(super) struct LiveView {
    pub(super) editor: EditorState,
    /// The parameter list from the running plug-in, once it was read.
    pub(super) params: Option<Vec<PluginParam>>,
    /// The latest display text of each parameter: value, text and mark.
    pub(super) texts: BTreeMap<PluginParamId, (f32, String, u64)>,
    /// The parameter of the newest window edit.
    pub(super) touched: Option<PluginParamId>,
    /// The parameters that could not be read after [`READ_TRIES`].
    pub(super) unread: Vec<PluginParamId>,
}

/// The shared view, locked.
pub(super) fn lock(shared: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One plug-in of a running rack.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each bool is one fact about the instance, apart from the others"
)]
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
    /// The feedback cursor of the running instance.
    feedback: Feedback,
    /// The parameters whose metadata to read next: all of them after a
    /// start, then each one whose value changed.
    stale: BTreeSet<PluginParamId>,
    /// The written parameters whose metadata to read once more, after the
    /// plug-in played the value: each with the bank's block count at the
    /// first feedback poll after the write (`None` before that poll).
    settle: BTreeMap<PluginParamId, Option<u64>>,
    /// The metadata read from the running instance, with the value.
    read: BTreeMap<PluginParamId, (PluginParam, f32)>,
    /// The reads that the worker refused.
    failed: FailedReads,
    /// True once every parameter of the instance was read.
    complete: bool,
    /// The editor window.
    editor: Editor,
    /// What the operator asked for the window: open (or to the front), or
    /// close. It starts when the worker's pipe is free.
    want: Option<bool>,
    /// The window stream gets only one flat colour of the open window
    /// (macOS): it shows on the engine's screen, until it closes.
    on_screen: bool,
    /// When to ask next whether the open window is still open.
    editor_poll: Instant,
    /// The newest editor picture that the worker has, so a poll moves no
    /// picture.
    preview: u64,
    /// Values that wait for the worker's pipe, or for the slot to come on.
    unsent: BTreeSet<PluginParamId>,
    /// True when the state waits for the worker's pipe, or for the slot to
    /// come on.
    restore: bool,
    /// True while the plug-in is disabled: its slot is off.
    off: bool,
}

/// The editor window of one plug-in.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Editor {
    Closed,
    Opening,
    Open,
    Closing,
    /// The last open failed, for this reason.
    Failed(String),
}

impl Plugin {
    /// The window as clients read it.
    fn editor_state(&self) -> EditorState {
        if !self.entry.as_ref().is_some_and(|entry| entry.editor) {
            return EditorState::None;
        }
        match (&self.editor, self.want) {
            (Editor::Open, _) if self.on_screen => EditorState::OnScreen,
            (Editor::Open | Editor::Closing, _) => EditorState::Open,
            (Editor::Opening, _) | (_, Some(true)) => EditorState::Opening,
            (Editor::Closed, _) => EditorState::Closed,
            (Editor::Failed(reason), _) => EditorState::Failed(reason.clone()),
        }
    }

    /// A new worker runs the plug-in: its window is closed, and every
    /// parameter is read again. A slot that is on got every value (they are
    /// read once more when the plug-in played them); a slot that is off
    /// gets them when it comes on.
    fn fresh(&mut self) {
        self.feedback = Feedback::default();
        self.stale = (self.entry.iter())
            .flat_map(|entry| entry.params.iter().map(|param| param.id))
            .collect();
        self.settle.clear();
        if !self.off {
            self.settle.extend(self.values.keys().map(|id| (*id, None)));
        }
        self.read.clear();
        self.failed = FailedReads::default();
        self.complete = false;
        self.editor = Editor::Closed;
        self.want = None;
        self.preview = 0;
        self.unsent.clear();
        if self.off {
            self.unsent.extend(self.values.keys());
        }
        self.restore = false;
    }

    /// True while the window is open, or opens or closes.
    fn editor_busy(&self) -> bool {
        matches!(
            self.editor,
            Editor::Opening | Editor::Open | Editor::Closing
        ) || self.want == Some(true)
    }
}

/// Why a window that was open is closed after its worker was replaced.
const WINDOW_LOST: &str =
    "The plug-in's worker was replaced, and its window closed with it. Open it again.";

/// A new worker runs `plugins` ([`Plugin::fresh`]). A window that was open
/// closed with the old worker: the plug-in's page says so.
fn refresh(plugins: &mut [Plugin]) {
    for plugin in plugins {
        let lost = plugin.editor_busy();
        plugin.fresh();
        if lost {
            plugin.editor = Editor::Failed(WINDOW_LOST.to_owned());
        }
    }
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
    /// The editor request in flight on the worker's pipe: the rack slot of
    /// the plug-in and the operation. Other requests wait for it.
    request: Option<(usize, ControlOperation)>,
    /// True when the supervisor stopped the worker because its pipe
    /// failed: not the plug-in's fault, so not counted in the quarantine.
    blameless: bool,
}

impl Segment {
    /// A segment with no worker yet, on its first bank.
    fn new(slots: Range<usize>, platform: PluginPlatform, banks: [SharedMemoryRegion; 2]) -> Self {
        Self {
            slots,
            platform,
            banks,
            active: 0,
            session: None,
            failures_seen: [0; 2],
            request: None,
            blameless: false,
        }
    }

    fn bank_name(&self) -> String {
        self.banks[self.active].name().to_owned()
    }
}

/// Kills a worker and reaps it at once. `ProcessSupervisor::stop` alone
/// first gives the child its shutdown timeout (100 ms) to exit; a worker
/// that nobody asked to stop (one that hangs, or that failed its start)
/// only spends that time, and its rack waits that long for the new worker.
/// After `request_stop` (a kill), `stop` only reaps.
fn kill(processes: &mut ProcessSupervisor, process: u64) {
    let _ = processes.request_stop(process);
    let _ = processes.stop(process);
}

/// How many racks start at the same time: half of the CPUs, at least one
/// and at most 8. Workers that load plug-ins take CPU time from the racks
/// that already play, so a show with more racks starts in batches.
fn start_batch() -> usize {
    std::thread::available_parallelism().map_or(1, |cpus| (cpus.get() / 2).clamp(1, 8))
}

/// The slots and the platform of one segment of a rack that starts.
type Plan = (Range<usize>, PluginPlatform);

/// A worker process that started and has not answered yet.
struct Spawned {
    process: u64,
    pipes: WorkerPipes,
    launch: WorkerControlLaunch,
}

/// A segment of a rack that starts, with its worker process.
struct Starting {
    segment: Segment,
    spawned: Spawned,
}

/// What [`attach_rack`] made of a rack's worker processes.
struct Attached {
    /// The segments, last to first. After a failure, some have no session.
    segments: Vec<Segment>,
    /// Every worker process of the rack, to stop after a failure.
    processes: Vec<u64>,
    result: Result<(), String>,
}

/// Waits for each worker of a rack that starts, last to first, configures
/// it and links it to the segment after it, so a worker links onward before
/// anything links to it. It needs no supervisor state, so each rack has its
/// own thread ([`Supervisor::start_racks`]).
fn attach_rack(starting: Vec<Starting>, plugins: &[Plugin], cores: &[usize]) -> Attached {
    let processes = (starting.iter())
        .map(|starting| starting.spawned.process)
        .collect();
    let mut segments: Vec<Segment> = Vec::with_capacity(starting.len());
    let mut result = Ok(());
    for Starting {
        mut segment,
        spawned,
    } in starting
    {
        if result.is_ok() {
            let next = (segments.last())
                .map(|next| (next.bank_name(), next.slots.start - segment.slots.start));
            match attach(spawned, &plugins[segment.slots.clone()], next, cores) {
                Ok(session) => segment.session = Some(session),
                Err(error) => result = Err(error),
            }
        }
        segments.push(segment);
    }
    Attached {
        segments,
        processes,
        result,
    }
}

/// Waits for a worker that started, pins it to the plug-in cores, loads its
/// plug-ins with their states and values, and links it to `next` (the next
/// segment's bank and its first slot, counted from this segment's first).
/// After an error the caller stops the process.
fn attach(
    spawned: Spawned,
    plugins: &[Plugin],
    next: Option<(String, usize)>,
    cores: &[usize],
) -> Result<WorkerControlSession, String> {
    let Spawned {
        process,
        pipes,
        launch,
    } = spawned;
    let mut session = WorkerControlSession::attach(process, pipes, &launch)
        .map_err(|error| format!("the worker did not start: {error}"))?;
    #[cfg(target_os = "linux")]
    pin(process, cores);
    configure(&mut session, plugins)?;
    if let Some((name, first_slot)) = next {
        rechain(&mut session, &name, first_slot)?;
    }
    // Activation may start more worker threads.
    #[cfg(target_os = "linux")]
    pin(process, cores);
    #[cfg(not(target_os = "linux"))]
    let _ = cores;
    Ok(session)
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
    /// The VM side of a VM rack.
    vm: Option<VmRack>,
    /// When to read the parameter feedback next.
    feedback_poll: Instant,
    /// The [`LaneShared::wanted`] request that the plug-ins' `off` follow.
    applied: u64,
}

/// The VM side of a VM rack.
#[cfg_attr(
    not(target_os = "linux"),
    expect(dead_code, reason = "VM racks run on Linux hosts")
)]
struct VmRack {
    port: u32,
}

/// The supervisor thread's state.
pub(super) struct Supervisor {
    config: SupervisorConfig,
    shared: Arc<Mutex<Shared>>,
    processes: ProcessSupervisor,
    scanner: Option<Scanner>,
    #[cfg(target_os = "linux")]
    wine: Option<WineEnvironment>,
    /// True once Wine got its prefix ready, at the first scan.
    #[cfg(target_os = "linux")]
    prepared: bool,
    racks: Vec<Rack>,
    /// The workers of closed racks that have not exited yet, each with the
    /// time at which the supervisor kills it.
    retiring: Vec<(u64, Instant)>,
    /// How many racks start at the same time ([`start_batch`]).
    start_batch: usize,
    /// Bank generations, shared with the control thread, which makes the
    /// first segment's banks.
    generations: Arc<AtomicU64>,
    next_worker: u32,
    #[cfg(target_os = "linux")]
    vm: Option<VmHost>,
    /// True if a VM rack found no free port: it tries again when a rack frees one.
    #[cfg(target_os = "linux")]
    vm_waiting: bool,
    /// True when a worker started or stopped, so the owners change.
    #[cfg(unix)]
    owners_changed: bool,
    /// The workers keep their editor windows off the desktop and stream
    /// them (macOS).
    #[cfg(target_os = "macos")]
    hidden_editors: bool,
}

impl Supervisor {
    /// Opens the catalogue and the quarantine, and on Linux finds Wine and
    /// the Windows helpers and gives every child the private `display`. On
    /// macOS it gives every worker the `editor_socket` of the window
    /// stream, with its editor windows kept off the desktop. Starts no
    /// process.
    pub(super) fn new(
        config: SupervisorConfig,
        shared: Arc<Mutex<Shared>>,
        generations: Arc<AtomicU64>,
        #[cfg(target_os = "linux")] display: Option<DisplayEnvironment>,
        #[cfg(target_os = "macos")] editor_socket: Option<PathBuf>,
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
        #[cfg(target_os = "linux")]
        let (mut scanner, mut wine) = windows_side(&config, scanner, &mut notes);
        #[cfg(not(target_os = "linux"))]
        notes.push("Windows plug-ins do not run on this system: they are placeholders".to_owned());
        #[cfg(target_os = "linux")]
        let vm = config.vm.clone().and_then(|vm| {
            VmHost::new(vm, &config.dir)
                .map_err(|error| notes.push(format!("the Windows VM is unavailable: {error}")))
                .ok()
        });
        {
            let mut shared = lock(&shared);
            shared.notes.extend(notes);
            #[cfg(target_os = "linux")]
            if let Some(vm) = &vm {
                shared.vm.report = Some(vm.report(Instant::now()));
                shared.vm.entries = vm.entries().to_vec();
            }
        }
        #[cfg_attr(
            not(any(target_os = "linux", target_os = "macos")),
            expect(unused_mut, reason = "Linux sets the display, macOS the stream")
        )]
        let mut processes = ProcessSupervisor::new();
        // The workers stream their editors to the host; the stream is the
        // only view of them, so no editor window goes on the desktop.
        #[cfg(target_os = "macos")]
        let hidden_editors = editor_socket.is_some();
        #[cfg(target_os = "macos")]
        if let Some(socket) = editor_socket {
            processes.set_editor_stream(Some(socket));
            processes.set_editors_hidden(true);
        }
        // Plug-in windows (native and Windows) and Windows scans use the
        // private display; no child gets the user's display.
        #[cfg(target_os = "linux")]
        if let Some(environment) = display {
            processes.set_display(Some(environment.clone()));
            if let Some(scanner) = scanner.as_mut() {
                scanner.set_windows_display(Some(environment.clone()));
            }
            if let Some(wine) = wine.as_mut() {
                wine.set_display(Some(sp_wine::WineDisplay {
                    display: environment.display.into(),
                    authority: environment.authority,
                }));
            }
        }
        Self {
            config,
            shared,
            processes,
            scanner,
            #[cfg(target_os = "linux")]
            wine,
            #[cfg(target_os = "linux")]
            prepared: false,
            racks: Vec::new(),
            retiring: Vec::new(),
            start_batch: start_batch(),
            generations,
            next_worker: 1,
            #[cfg(target_os = "linux")]
            vm,
            #[cfg(target_os = "linux")]
            vm_waiting: false,
            #[cfg(unix)]
            owners_changed: false,
            #[cfg(target_os = "macos")]
            hidden_editors,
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
        // No worker outlives the supervisor: each gets its time to exit.
        while !self.retiring.is_empty() {
            let _ = self.processes.reap();
            self.retire(Instant::now());
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn note(&self, note: String) {
        lock(&self.shared).notes.push(note);
    }

    /// On Linux, prepares Wine once. Then scans the native and, on Linux,
    /// the Windows VST3 folders, with quarantine.
    fn scan(&mut self) {
        // Without the helpers no scan starts: a missing scanner is no fault
        // of a plug-in, so no bundle gets a failure record.
        let missing = super::missing_helpers(&self.config.helpers);
        let Some(scanner) = self.scanner.as_mut().filter(|_| missing.is_none()) else {
            let mut shared = lock(&self.shared);
            shared.notes.extend(missing);
            shared.scanned = true;
            shared.completed += 1;
            return;
        };
        let mut notes = Vec::new();
        #[cfg(target_os = "linux")]
        if !std::mem::replace(&mut self.prepared, true)
            && let Some(wine) = self.wine.as_mut()
            && let Err(error) = wine.prepare()
        {
            notes.push(format!("Windows plug-ins unavailable: {error}"));
            self.wine = None;
        }
        let native = native_bundles(self.config.folders.as_deref());
        #[cfg(target_os = "linux")]
        let windows = self
            .wine
            .as_ref()
            .map(|wine| discover_windows_vst3_bundles(&wine.launcher().vst3_dirs()))
            .unwrap_or_default();
        #[cfg(not(target_os = "linux"))]
        let windows: Vec<PathBuf> = Vec::new();
        // A bundle whose scanner did not start (a missing helper then) is
        // scanned again, with no failure record.
        let relaunch: Vec<(PathBuf, sp_supervisor::BundleFingerprint)> = (scanner.catalog())
            .entries()
            .filter(|scan| launch_failed(scan))
            .map(|scan| (scan.bundle.clone(), scan.fingerprint.clone()))
            .collect();
        for (_, fingerprint) in &relaunch {
            let _ = scanner.clear_quarantine(fingerprint);
        }
        for bundle in &native {
            let again = std::fs::canonicalize(bundle)
                .is_ok_and(|path| relaunch.iter().any(|(failed, _)| *failed == path));
            let result = if again {
                scanner.rescan(bundle)
            } else {
                scanner.scan(bundle)
            };
            match result {
                Ok(scan) if launch_failed(&scan) => {
                    let _ = scanner.clear_quarantine(&scan.fingerprint);
                }
                Ok(_) => {}
                Err(error) => notes.push(format!("scan of {} failed: {error}", bundle.display())),
            }
        }
        #[cfg(target_os = "linux")]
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
        shared.completed += 1;
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Open(open) => self.open(*open),
            Command::Close(id) => {
                if let Some(index) = self.racks.iter().position(|rack| rack.id == id) {
                    let rack = self.racks.swap_remove(index);
                    let mut shared = lock(&self.shared);
                    for plugin in &rack.plugins {
                        if !(self.racks.iter())
                            .any(|other| other.plugins.iter().any(|p| p.fx == plugin.fx))
                        {
                            shared.live.remove(&plugin.fx);
                        }
                    }
                    drop(shared);
                    self.stop_rack(rack);
                    #[cfg(unix)]
                    {
                        self.owners_changed = true;
                    }
                }
            }
            Command::Value(fx, param, value) => self.set_value(fx, param, value),
            Command::State(fx, blob) => self.set_state(fx, blob),
            Command::Save(fx, reply) => {
                let _ = reply.send(self.save_state(fx));
            }
            #[cfg(target_os = "linux")]
            Command::OpenVm(open) => self.open_vm(*open),
            #[cfg(target_os = "linux")]
            Command::InstallVm(name, path) => {
                let started = (self.vm.as_mut())
                    .map_or(Err("the host has no VM".to_owned()), |vm| {
                        vm.install(&name, path.clone())
                    });
                if let Err(error) = started {
                    let _ = std::fs::remove_file(path);
                    self.note(format!("VM install {name}: {error}"));
                }
                self.publish_vm(Instant::now());
            }
            Command::Editor(fx, open) => {
                let shared = Arc::clone(&self.shared);
                if let Some((rack, _, _)) = self.find(fx)
                    && let Some(plugin) = rack.plugins.iter_mut().find(|plugin| plugin.fx == fx)
                {
                    plugin.want = Some(open);
                    publish(&shared, &rack.plugins);
                }
            }
            Command::Scan => {
                // A switch cannot wait for the scan: the engine plays its
                // fallback until the next pass applies it.
                for rack in &self.racks {
                    rack.shared.unserved.store(true, Ordering::Release);
                }
                self.scan();
                for rack in self.racks.iter().filter(|rack| !rack.given_up) {
                    rack.shared.unserved.store(false, Ordering::Release);
                }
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
        show_live(&self.shared, &plugins);
        self.racks.push(Rack {
            id,
            wire,
            rate: spec.rate.hz(),
            plugins,
            recovery,
            first_banks: Some(banks),
            segments: Vec::new(),
            retry: None,
            restarts: VecDeque::new(),
            given_up: false,
            vm: None,
            feedback_poll: Instant::now(),
            applied: shared.wanted.load(Ordering::Acquire),
            shared,
        });
    }

    /// One pass over the racks: start new racks, notice exited workers,
    /// and drive each replacement.
    fn service(&mut self) {
        let _ = self.processes.reap();
        let now = Instant::now();
        self.retire(now);
        // An editor that the stream cannot picture shows on the engine's
        // screen, as without a stream.
        #[cfg(unix)]
        let unpictured = std::mem::take(&mut lock(&self.shared).unpictured);
        #[cfg(unix)]
        for fx in unpictured {
            let shared = Arc::clone(&self.shared);
            if let Some((rack, _, _)) = self.find(fx)
                && let Some(plugin) = rack.plugins.iter_mut().find(|plugin| plugin.fx == fx)
                && plugin.editor == Editor::Open
            {
                plugin.on_screen = true;
                plugin.want = Some(true);
                publish(&shared, &rack.plugins);
            }
        }
        #[cfg(target_os = "linux")]
        self.service_vm(now);
        let mut racks = std::mem::take(&mut self.racks);
        self.start_racks(&mut racks, now);
        for rack in &mut racks {
            self.service_rack(rack, now);
        }
        let waiting = (racks.iter().flat_map(|rack| &rack.plugins))
            .any(|plugin| plugin.want == Some(true) && !plugin.complete);
        let budget = if waiting {
            OPEN_METADATA_BUDGET
        } else {
            METADATA_BUDGET
        };
        let deadline = Instant::now() + budget;
        for rack in &mut racks {
            read_metadata(&self.shared, rack, deadline);
        }
        self.racks = racks;
        #[cfg(unix)]
        if std::mem::take(&mut self.owners_changed) {
            lock(&self.shared).owners = owners(&self.racks);
        }
    }

    fn service_rack(&mut self, rack: &mut Rack, now: Instant) {
        if rack.given_up {
            return;
        }
        // A VM rack waits for a program that an install runs in the VM (decision 14.3),
        // and for a VM that is not ready: it tries no replacement then.
        #[cfg(target_os = "linux")]
        if rack.vm.is_some()
            && !(self.vm.as_ref()).is_some_and(|vm| vm.running == 0 && vm.ready(now))
        {
            return;
        }
        // A rack without workers waits for `start_racks`.
        if rack.segments.is_empty() {
            return;
        }
        if rack.vm.is_none()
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
        self.follow_switch(rack);
        self.follow_latency(rack);
        self.follow_editors(rack, now);
        follow_feedback(&self.shared, rack, now);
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

    /// Turns slots off or on as the engine's lane asks ([`LaneShared::wanted`];
    /// "Slots that are off" above), then tells the lane
    /// ([`LaneShared::running`]). A worker whose pipe is busy with an editor
    /// request waits for the next pass. A worker that refuses a switch
    /// stops: its replacement starts with the asked slots.
    fn follow_switch(&mut self, rack: &mut Rack) {
        let wanted = rack.shared.wanted.load(Ordering::Acquire);
        if wanted == rack.applied {
            return;
        }
        let off = |index: usize| wanted & (1 << index) != 0;
        let busy = (rack.segments.iter()).any(|segment| {
            segment.request.is_some()
                && segment
                    .slots
                    .clone()
                    .any(|index| off(index) != rack.plugins[index].off)
        });
        if busy {
            return;
        }
        let mut notes = Vec::new();
        let is_vm = rack.vm.is_some();
        let mut stop_vm = false;
        for (position, segment) in rack.segments.iter_mut().enumerate() {
            for index in segment.slots.clone() {
                let plugin = &mut rack.plugins[index];
                if off(index) == plugin.off {
                    continue;
                }
                plugin.off = off(index);
                let Some(session) = segment.session.as_mut() else {
                    continue;
                };
                let local = index - segment.slots.start;
                let switched = if plugin.off {
                    switch_off(session, local, plugin)
                } else {
                    switch_on(session, local, plugin)
                };
                if let Err(error) = switched {
                    notes.push(format!(
                        "{}: slot not switched ({error}); a new worker starts",
                        plugin.reference.name
                    ));
                    if is_vm {
                        stop_vm = true;
                    } else {
                        kill(&mut self.processes, session.process_id());
                    }
                    segment.session = None;
                    if position == 0 {
                        rack.shared.exited.store(true, Ordering::Release);
                    }
                }
            }
        }
        #[cfg(target_os = "linux")]
        if stop_vm && let Err(error) = self.stop_vm_worker(rack) {
            notes.push(format!("rack {}: {error}", rack.id));
        }
        #[cfg(not(target_os = "linux"))]
        let _ = stop_vm;
        rack.applied = wanted;
        rack.shared.running.store(wanted, Ordering::Release);
        publish(&self.shared, &rack.plugins);
        for note in notes {
            self.note(note);
        }
    }

    /// Re-activates each plug-in that asked for it with `kLatencyChanged`,
    /// so that its worker reads and reports the new latency (VST3 reads the
    /// latency at activation). The engine then compares it with the reserve.
    fn follow_latency(&mut self, rack: &mut Rack) {
        let mut notes = Vec::new();
        for segment in &mut rack.segments {
            let Some(session) = segment
                .session
                .as_mut()
                .filter(|_| segment.request.is_none())
            else {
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
                if plugin.off {
                    // The activation when it comes on reads the latency.
                    continue;
                }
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

    /// Drives the editor windows of a rack: ends the request in flight on
    /// each worker's pipe, then starts the next wanted one, or asks whether
    /// an open window is still open. One request per worker at a time.
    fn follow_editors(&mut self, rack: &mut Rack, now: Instant) {
        #[cfg(target_os = "macos")]
        let hidden = self.hidden_editors;
        #[cfg(not(target_os = "macos"))]
        let hidden = false;
        let mut notes = Vec::new();
        let mut states = Vec::new();
        let mut changed = false;
        for (position, segment) in rack.segments.iter_mut().enumerate() {
            let Some(session) = segment.session.as_mut() else {
                continue;
            };
            let plugins = &mut rack.plugins[segment.slots.clone()];
            if let Some((index, operation)) = segment.request {
                let Some(result) = session.client_mut().poll_request() else {
                    continue;
                };
                segment.request = None;
                changed = true;
                let local = index - segment.slots.start;
                let plugin = &mut plugins[local];
                let was_open = matches!(plugin.editor, Editor::Open | Editor::Closing);
                match (result, operation) {
                    (Ok(_), ControlOperation::CloseNativeEditor) => plugin.editor = Editor::Closed,
                    (Ok(response), _) if response.status() == ControlResponseStatus::Ok => {
                        plugin.editor = Editor::Open;
                        plugin.editor_poll = now + EDITOR_POLL;
                    }
                    // The window was not open any more: open it again.
                    (Ok(_), ControlOperation::FocusNativeEditor) => {
                        plugin.editor = Editor::Closed;
                        plugin.want.get_or_insert(true);
                    }
                    (Ok(response), _) => {
                        plugin.editor = Editor::Failed(format!(
                            "The plug-in did not open its window: {}.",
                            refusal(&response)
                        ));
                    }
                    (Err(error), _) => {
                        // The pipe is closed now: a new worker takes over.
                        plugin.editor = Editor::Failed(format!(
                            "The plug-in did not answer the window request ({error}). \
                             Its rack gets a new worker."
                        ));
                        notes.push(format!(
                            "{}: its worker did not answer a window request ({error}); a new worker starts",
                            plugin.reference.name
                        ));
                        segment.blameless = true;
                        if rack.vm.is_none() {
                            kill(&mut self.processes, session.process_id());
                        }
                        // A later worker's link failure replaces it.
                        if position == 0 {
                            rack.shared.exited.store(true, Ordering::Release);
                        }
                        continue;
                    }
                }
                if was_open && plugin.editor == Editor::Closed {
                    states.extend(closed_state(session, local, plugin));
                }
                if let Err(error) = flush(session, plugins) {
                    notes.push(format!("plug-in value not sent: {error}"));
                }
            }
            let (request, moved) = next_editor_request(
                session,
                plugins,
                (segment.slots.start, hidden),
                now,
                &mut states,
            );
            segment.request = request;
            changed |= moved;
        }
        if changed {
            publish(&self.shared, &rack.plugins);
        }
        if !states.is_empty() {
            lock(&self.shared).states.extend(states);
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
            // No pass serves its switches any more: the lane answers them.
            rack.shared.unserved.store(true, Ordering::Release);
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

    /// Starts the racks that wait for their workers, at most
    /// [`Self::start_batch`] in one pass; the others start in the next passes.
    /// First it starts the worker processes of the batch. Then it
    /// configures each rack's workers on a thread of that rack, so the
    /// workers of different racks load their plug-ins at the same time: a
    /// batch starts in about the time of its slowest rack, not in the sum.
    /// A VM rack starts through the agent, alone.
    fn start_racks(&mut self, racks: &mut [Rack], now: Instant) {
        let batch = self.start_batch;
        let mut starting: Vec<(usize, Vec<Starting>)> = Vec::new();
        for (index, rack) in racks.iter_mut().enumerate() {
            if rack.given_up
                || !rack.segments.is_empty()
                || rack.retry.is_some_and(|retry| now < retry)
            {
                continue;
            }
            if starting.len() == batch {
                break;
            }
            #[cfg(target_os = "linux")]
            if rack.vm.is_some() {
                // A VM rack waits for a program that an install runs in the VM
                // (decision 14.3), and for a VM that is not ready.
                if (self.vm.as_ref()).is_some_and(|vm| vm.running == 0 && vm.ready(now))
                    && let Err(error) = self.start_vm_rack(rack)
                {
                    self.note(format!("rack {}: {error}", rack.id));
                    rack.retry = Some(now + START_BACKOFF);
                }
                continue;
            }
            match self.spawn_rack(rack) {
                Ok(segments) => starting.push((index, segments)),
                Err(error) => {
                    self.note(format!("rack {}: {error}", rack.id));
                    rack.retry = Some(now + START_BACKOFF);
                }
            }
        }
        #[cfg(target_os = "linux")]
        let cores: &[usize] = &self.config.cores;
        #[cfg(not(target_os = "linux"))]
        let cores: &[usize] = &[];
        let shared: &[Rack] = racks;
        let attached: Vec<(usize, Attached)> = match <[_; 1]>::try_from(starting) {
            // One rack needs no thread.
            Ok([(index, segments)]) => {
                vec![(index, attach_rack(segments, &shared[index].plugins, cores))]
            }
            Err(starting) => std::thread::scope(|scope| {
                let threads: Vec<_> = (starting.into_iter())
                    .map(|(index, segments)| {
                        let plugins = &shared[index].plugins;
                        let processes: Vec<u64> = (segments.iter())
                            .map(|starting| starting.spawned.process)
                            .collect();
                        let thread = scope.spawn(move || attach_rack(segments, plugins, cores));
                        (index, processes, thread)
                    })
                    .collect();
                (threads.into_iter())
                    .map(|(index, processes, thread)| {
                        // A thread that panicked took the rack's banks with it.
                        let attached = thread.join().unwrap_or_else(|_| Attached {
                            segments: Vec::new(),
                            processes,
                            result: Err("the start of its workers failed".to_owned()),
                        });
                        (index, attached)
                    })
                    .collect()
            }),
        };
        for (index, attached) in attached {
            let rack = &mut racks[index];
            match attached.result {
                Ok(()) => self.install(rack, attached.segments),
                Err(error) => {
                    for process in attached.processes {
                        kill(&mut self.processes, process);
                    }
                    // The next try uses the first segment's banks again.
                    rack.first_banks = (attached.segments.into_iter())
                        .find(|segment| segment.slots.start == 0)
                        .map(|segment| segment.banks);
                    self.note(format!("rack {}: {error}", rack.id));
                    rack.retry = Some(now + START_BACKOFF);
                    if rack.first_banks.is_none() {
                        // The lane's banks went with a thread that panicked:
                        // no worker can serve this lane. The rack stays in
                        // its fallback until it is opened again.
                        rack.given_up = true;
                        rack.shared.unserved.store(true, Ordering::Release);
                    }
                }
            }
        }
    }

    /// Finds the rack's plug-ins in the catalogue, splits the rack into
    /// segments (runs of one platform) and takes its first banks. The
    /// workers start with the slots that the engine wants now.
    fn plan_rack(
        &mut self,
        rack: &mut Rack,
    ) -> Result<(Vec<Plan>, [SharedMemoryRegion; 2]), String> {
        #[cfg(target_os = "linux")]
        let entries = match (&self.vm, &rack.vm) {
            (Some(vm), Some(_)) => vm.entries().to_vec(),
            _ => lock(&self.shared).entries.clone(),
        };
        #[cfg(not(target_os = "linux"))]
        let entries = lock(&self.shared).entries.clone();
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
        let mut plans: Vec<Plan> = Vec::new();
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
        rack.applied = rack.shared.wanted.load(Ordering::Acquire);
        for (index, plugin) in rack.plugins.iter_mut().enumerate() {
            plugin.off = rack.applied & (1 << index) != 0;
        }
        Ok((plans, first_banks))
    }

    /// Makes the banks of every segment of a new rack and starts its worker
    /// processes, last to first. No worker has answered yet
    /// ([`attach_rack`]).
    fn spawn_rack(&mut self, rack: &mut Rack) -> Result<Vec<Starting>, String> {
        let (plans, first_banks) = self.plan_rack(rack)?;
        let mut starting: Vec<Starting> = Vec::with_capacity(plans.len());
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
            let spawned = banks
                .ok_or_else(|| "cannot create a rack bank".to_owned())
                .and_then(|banks| {
                    let segment = Segment::new(slots, platform, banks);
                    match self.spawn(rack, &segment, 0) {
                        Ok(spawned) => Ok(Starting { segment, spawned }),
                        Err(error) => {
                            if position == 0 {
                                first_banks = Some(segment.banks);
                            }
                            Err(error)
                        }
                    }
                });
            match spawned {
                Ok(spawned) => starting.push(spawned),
                Err(error) => {
                    for Starting { spawned, .. } in starting {
                        kill(&mut self.processes, spawned.process);
                    }
                    rack.first_banks = first_banks;
                    return Err(error);
                }
            }
        }
        Ok(starting)
    }

    /// Starts the one worker of a VM rack through the agent.
    #[cfg(target_os = "linux")]
    fn start_vm_rack(&mut self, rack: &mut Rack) -> Result<(), String> {
        let (mut plans, banks) = self.plan_rack(rack)?;
        let (Some((slots, platform)), true) = (plans.pop(), plans.is_empty()) else {
            rack.first_banks = Some(banks);
            return Err("a VM rack has one segment".to_owned());
        };
        let mut segment = Segment::new(slots, platform, banks);
        match self.launch(rack, &segment, 0, None) {
            Ok(session) => segment.session = Some(session),
            Err(error) => {
                rack.first_banks = Some(segment.banks);
                return Err(error);
            }
        }
        self.install(rack, vec![segment]);
        Ok(())
    }

    /// Gives a new rack its running segments, last to first as they
    /// started, and tells the lane that it has a worker.
    fn install(&mut self, rack: &mut Rack, mut segments: Vec<Segment>) {
        segments.reverse();
        rack.segments = segments;
        rack.shared.exited.store(false, Ordering::Release);
        rack.shared.running.store(rack.applied, Ordering::Release);
        rack.shared.installed.fetch_add(1, Ordering::AcqRel);
        refresh(&mut rack.plugins);
        publish(&self.shared, &rack.plugins);
        #[cfg(unix)]
        {
            self.owners_changed = true;
        }
    }

    /// Stops the workers of `segments`: it closes their control pipes, and
    /// a worker ends itself when its pipes close. It does not wait for
    /// them, also not for one that hangs: [`Self::retire`] sees them exit,
    /// or kills them after [`STOP_GRACE`].
    fn stop_segments(&mut self, segments: Vec<Segment>) {
        for segment in segments {
            if let Some(session) = segment.session {
                (self.retiring).push((session.process_id(), Instant::now() + STOP_GRACE));
            }
        }
    }

    /// Forgets the stopping workers that exited (`reap` saw them) and kills
    /// those that are still there at their limit.
    fn retire(&mut self, now: Instant) {
        let processes = &mut self.processes;
        self.retiring.retain(|&(process, limit)| {
            if processes.is_reaped(process) {
                return false;
            }
            if now < limit {
                return true;
            }
            kill(processes, process);
            false
        });
    }

    fn stop_rack(&mut self, rack: Rack) {
        #[cfg(target_os = "linux")]
        if let Some(vm) = rack.vm {
            // A VM worker's process ID is the guest's: only the agent may end it.
            self.close_vm(rack.id, &vm);
            return;
        }
        self.stop_segments(rack.segments);
    }

    /// Replaces the first segment's worker on the other bank and hands that
    /// bank to the lane.
    fn replace_first(&mut self, rack: &mut Rack) -> Result<(), String> {
        let exited = rack.shared.exited.load(Ordering::Acquire);
        if let Some(session) = rack.segments[0].session.take() {
            if rack.vm.is_some() {
                drop(session);
                #[cfg(target_os = "linux")]
                self.stop_vm_worker(rack)?;
            } else {
                kill(&mut self.processes, session.process_id());
            }
        }
        rack.segments[0].request = None;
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
        first.request = None;
        first.blameless = false;
        let slots = first.slots.clone();
        rack.shared.exited.store(false, Ordering::Release);
        rack.shared.running.store(rack.applied, Ordering::Release);
        rack.shared.installed.fetch_add(1, Ordering::AcqRel);
        rack.recovery.publish_replacement(replacement, generation);
        refresh(&mut rack.plugins[slots]);
        publish(&self.shared, &rack.plugins);
        #[cfg(unix)]
        {
            self.owners_changed = true;
        }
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
            kill(&mut self.processes, session.process_id());
        }
        rack.segments[index].request = None;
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
        segment.request = None;
        segment.blameless = false;
        let slots = segment.slots.clone();
        refresh(&mut rack.plugins[slots]);
        publish(&self.shared, &rack.plugins);
        #[cfg(unix)]
        {
            self.owners_changed = true;
        }
        let segment = &mut rack.segments[index];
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
    /// segment: a crash if the process exited, else a hang. A failure while
    /// the plug-in's window is open is not counted: the window's work shares
    /// the worker with the audio, and an editor fault is not the plug-in's
    /// (architecture section 8.9). The window closes with the worker, so
    /// the next failure counts.
    fn record_failure(&mut self, rack: &Rack, segment: usize, exited: bool) {
        if rack.segments[segment].blameless {
            return;
        }
        let slots = rack.segments[segment].slots.clone();
        let (Some(scanner), 1) = (self.scanner.as_mut(), slots.len()) else {
            return;
        };
        let plugin = &rack.plugins[slots.start];
        let Some(entry) = &plugin.entry else {
            return;
        };
        if plugin.editor_busy() {
            let name = entry.plugin.name.clone();
            self.note(format!(
                "{name}'s worker was replaced while its window was open: not counted against it"
            ));
            return;
        }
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
        #[cfg(target_os = "linux")]
        if let Some(VmRack { port, .. }) = rack.vm {
            self.permitted(plugins)?;
            let (arguments, target) = self.worker(rack, segment, bank, plugins)?;
            let vm = self.vm.as_mut().ok_or("the host has no VM")?;
            let mut session = vm.launch(port, &arguments, target)?;
            configure(&mut session, plugins)?;
            return Ok(session);
        }
        let spawned = self.spawn(rack, segment, bank)?;
        let process = spawned.process;
        #[cfg(target_os = "linux")]
        let cores: &[usize] = &self.config.cores;
        #[cfg(not(target_os = "linux"))]
        let cores: &[usize] = &[];
        let next = next.map(|(name, start)| (name, start - segment.slots.start));
        attach(spawned, plugins, next, cores).inspect_err(|_| {
            kill(&mut self.processes, process);
        })
    }

    /// Refuses a segment with a quarantined plug-in.
    fn permitted(&self, plugins: &[Plugin]) -> Result<(), String> {
        let Some(quarantine) = self.scanner.as_ref().and_then(Scanner::quarantine) else {
            return Ok(());
        };
        for entry in plugins.iter().filter_map(|plugin| plugin.entry.as_ref()) {
            quarantine
                .ensure_launch_permitted(&entry.fingerprint)
                .map_err(|error| format!("{} is quarantined: {error}", entry.plugin.name))?;
        }
        Ok(())
    }

    /// The arguments and the control target of a new worker of `segment` on
    /// bank `bank`. The worker loads the segment's first plug-in at its
    /// start.
    fn worker(
        &mut self,
        rack: &Rack,
        segment: &Segment,
        bank: usize,
        plugins: &[Plugin],
    ) -> Result<(Vec<String>, ControlTarget), String> {
        let first = (plugins.first().and_then(|plugin| plugin.entry.as_ref()))
            .ok_or("a segment without plug-ins")?;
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
        Ok((arguments, target))
    }

    /// Starts the worker process of `segment` on bank `bank`, on this
    /// system or under Wine. It does not wait for the worker ([`attach`]).
    fn spawn(&mut self, rack: &Rack, segment: &Segment, bank: usize) -> Result<Spawned, String> {
        let plugins = &rack.plugins[segment.slots.clone()];
        self.permitted(plugins)?;
        let (arguments, target) = self.worker(rack, segment, bank, plugins)?;
        let launch = match segment.platform {
            PluginPlatform::Native => HelperLaunch::native(
                HelperKind::PluginWorker,
                self.config
                    .helpers
                    .join(HelperKind::PluginWorker.executable_name()),
                arguments,
            ),
            #[cfg(target_os = "linux")]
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
            // The engine keeps them as placeholders (`FxKinds::with_platform`).
            #[cfg(not(target_os = "linux"))]
            PluginPlatform::Windows => return Err("Windows plug-ins run on Linux only".to_owned()),
        };
        let launch = WorkerControlLaunch {
            launch,
            target,
            timeout: CONTROL_TIMEOUT,
        };
        let (process, pipes) = (self.processes)
            .launch_with_pipes(&launch.launch)
            .map_err(|error| format!("the worker did not start: {error}"))?;
        Ok(Spawned {
            process,
            pipes,
            launch,
        })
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

    /// Writes a committed value. A busy pipe keeps it for later.
    fn set_value(&mut self, fx: FxId, param: PluginParamId, value: f32) {
        let shared = Arc::clone(&self.shared);
        let Some((rack, segment, local)) = self.find(fx) else {
            return;
        };
        let index = rack
            .plugins
            .iter()
            .position(|plugin| plugin.fx == fx)
            .unwrap_or(0);
        let plugin = &mut rack.plugins[index];
        // This value is newer than news of the parameter that came after
        // the control thread sent it (the handle removed the news before
        // that). The engine would commit that news after this value, and
        // the show and the plug-in would differ.
        lock(&shared).edits.remove(&(fx, param));
        plugin.values.insert(param, value);
        plugin.stale.insert(param);
        let Some(segment) = rack.segments.get_mut(segment) else {
            return;
        };
        if segment.request.is_some() || plugin.off {
            plugin.unsent.insert(param);
            return;
        }
        plugin.settle.insert(param, None);
        let note = (segment.session.as_mut())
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
        let plugin = &rack.plugins[index];
        let busy = plugin.off
            || (rack.segments.get(segment)).is_some_and(|segment| segment.request.is_some());
        let plugin = &mut rack.plugins[index];
        let result = match (
            state::decode(&blob),
            rack.segments
                .get_mut(segment)
                .and_then(|s| s.session.as_mut()),
        ) {
            (Some(_), Some(_)) if busy => {
                plugin.restore = true;
                Ok(())
            }
            (Some(restore), Some(session)) => {
                plugin.stale.extend(plugin.read.keys());
                restore_state(session, local, &restore)
            }
            (None, _) if !blob.is_empty() => {
                Err("the state blob is not a Lambda plug-in state".to_owned())
            }
            _ => Ok(()),
        };
        plugin.state = blob;
        if let Err(error) = result {
            self.note(format!("plug-in state not restored: {error}"));
        }
    }

    fn save_state(&mut self, fx: FxId) -> Option<Vec<u8>> {
        let (rack, segment, local) = self.find(fx)?;
        let segment = rack.segments.get_mut(segment)?;
        let session = segment
            .session
            .as_mut()
            .filter(|_| segment.request.is_none())?;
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
#[cfg(target_os = "linux")]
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

/// Linux: Wine for the Windows plug-ins, if the Windows helpers are there,
/// and the scanner with the Windows scanner added.
#[cfg(target_os = "linux")]
fn windows_side(
    config: &SupervisorConfig,
    scanner: Option<Scanner>,
    notes: &mut Vec<String>,
) -> (Option<Scanner>, Option<WineEnvironment>) {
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
    (scanner, wine)
}

/// The `.vst3` bundles in `folders` (direct children, canonical, sorted), or
/// in the system's standard folders when there are none.
fn native_bundles(folders: Option<&[PathBuf]>) -> Vec<PathBuf> {
    let Some(folders) = folders else {
        return discover_vst3_bundles(None);
    };
    let mut bundles: Vec<PathBuf> = (folders.iter())
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("vst3"))
        })
        .filter_map(|path| std::fs::canonicalize(path).ok())
        .collect();
    bundles.sort();
    bundles.dedup();
    bundles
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
            "the worker refused {operation:?}: {}",
            refusal(&response)
        ))
    }
}

/// The VM racks (plan sections 07 and 08).
#[cfg(target_os = "linux")]
impl Supervisor {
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
        self.publish_vm(Instant::now());
        let (lane, port, banks) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                self.note(format!("VM rack on {:?}: {error}", spec.strip));
                let _ = reply.send(Err(error));
                return;
            }
        };
        if reply.send(Ok(lane)).is_err() {
            // The control thread stopped waiting and closes the rack next. Its port is
            // free then, so the rack tries again.
            self.vm_waiting = true;
        }
        let key = RackKey {
            strip: spec.strip,
            fx: spec.plugins.iter().map(|fx| fx.id).collect(),
        };
        let vm = VmRack { port };
        let plugins = rack_plugins(&spec);
        show_live(&self.shared, &plugins);
        lock(&self.shared).vm.lanes.insert(
            id,
            super::runtime::VmLane {
                key,
                width: spec.width,
                epoch: spec.runtime.epoch,
                dead: false,
            },
        );
        let wire = (0..WIRE_RACKS)
            .find(|wire| self.racks.iter().all(|rack| rack.wire != *wire))
            .unwrap_or(0);
        self.racks.push(Rack {
            id,
            wire,
            rate: spec.rate.hz(),
            plugins,
            recovery,
            first_banks: Some(banks),
            segments: Vec::new(),
            retry: None,
            restarts: VecDeque::new(),
            given_up: false,
            vm: Some(vm),
            feedback_poll: Instant::now(),
            applied: shared.wanted.load(Ordering::Acquire),
            shared,
        });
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
        let Some(port) = vm.claim_port(id) else {
            // The lane that this rack replaces can still hold the port.
            self.vm_waiting = true;
            return Err("no free VM port".to_owned());
        };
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

    /// Frees the port of a VM rack that the engine closed, and ends its worker.
    fn close_vm(&mut self, id: RackId, rack: &VmRack) {
        if let Some(vm) = self.vm.as_mut() {
            vm.release(rack.port);
        }
        {
            let mut shared = lock(&self.shared);
            shared.vm.lanes.remove(&id);
            // A rack that found no free port can open its lane now.
            if std::mem::take(&mut self.vm_waiting) {
                shared.vm.serial += 1;
                shared.recompile = true;
            }
        }
        self.publish_vm(Instant::now());
    }

    /// Reads the agent, and gives the control thread the VM's state. A VM start or stop
    /// is a new generation: the host recompiles, and each VM rack gets a new lane.
    fn service_vm(&mut self, now: Instant) {
        let Some(serviced) = self.vm.as_mut().map(|vm| vm.service(now)) else {
            return;
        };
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
        for failure in &serviced.failed {
            notes.push(format!("VM install failed: {failure}"));
        }
        let mut racks = std::mem::take(&mut self.racks);
        for rack in &mut racks {
            let Some(VmRack { port, .. }) = rack.vm else {
                continue;
            };
            // A lane of the VM that stopped is gone for good: the recompile opens a new one.
            if serviced.lost {
                rack.given_up = true;
                rack.shared.unserved.store(true, Ordering::Release);
            }
            if serviced.lost || serviced.started || serviced.exited.contains(&port) {
                rack.shared.exited.store(true, Ordering::Release);
            }
            // An installer can replace the files of a plug-in: its worker ends now. That
            // is not the plug-in's fault. The rack starts again when the installer ends.
            if serviced.started
                && let Some(first) = rack.segments.first_mut()
                && first.session.take().is_some()
            {
                first.blameless = true;
                if let Err(error) = self.stop_vm_worker(rack) {
                    notes.push(format!("rack {}: {error}", rack.id));
                }
            }
        }
        self.racks = racks;
        let mut catalogue = serviced.catalogue;
        let Some(vm) = self.vm.as_mut() else {
            return;
        };
        if !serviced.installed.is_empty() {
            match vm.rescan() {
                Ok(changed) => catalogue |= changed,
                Err(error) => notes.push(format!("VM rescan failed: {error}")),
            }
        }
        let changed = serviced.connected || serviced.lost || catalogue;
        {
            let mut shared = lock(&self.shared);
            shared.notes.extend(notes);
            if serviced.connected || serviced.lost {
                shared.vm.generation += 1;
            }
            if serviced.lost {
                shared.vm.lanes.clear();
            }
            shared.recompile |= changed;
            if changed {
                shared.vm.entries = vm.entries().to_vec();
            }
        }
        // The state changes with time too: a late heartbeat, a VM that stays off.
        self.publish_vm(now);
    }

    /// Gives the control thread the VM's state, ports and update. A change of the dead
    /// ports asks for a recompile, in which the VM racks without a lane try again.
    fn publish_vm(&self, now: Instant) {
        let Some(vm) = &self.vm else {
            return;
        };
        let report = vm.report(now);
        let mut shared = lock(&self.shared);
        let ports_changed = (shared.vm.report.as_ref())
            .is_some_and(|published| published.dead_ports != report.dead_ports);
        shared.vm.report = Some(report);
        if ports_changed {
            shared.vm.serial += 1;
            shared.recompile = true;
        }
    }

    /// Ends the worker of a VM rack before its replacement. A worker that does not exit
    /// makes the port dead: the rack stays in its fallback until the recompile moves it
    /// to a free port or gives it runtime none.
    fn stop_vm_worker(&mut self, rack: &mut Rack) -> Result<(), String> {
        let Some(VmRack { port }) = rack.vm else {
            return Ok(());
        };
        if self.vm.as_mut().is_some_and(|vm| vm.stop_worker(port)) {
            return Ok(());
        }
        rack.given_up = true;
        rack.shared.unserved.store(true, Ordering::Release);
        if let Some(lane) = lock(&self.shared).vm.lanes.get_mut(&rack.id) {
            lane.dead = true;
        }
        self.publish_vm(Instant::now());
        Err(format!("VM port {port} is dead: its worker did not exit"))
    }
}

/// Gives the control thread a live view of each plug-in of a new rack.
fn show_live(shared: &Mutex<Shared>, plugins: &[Plugin]) {
    let mut shared = lock(shared);
    for plugin in plugins {
        shared.live.entry(plugin.fx).or_insert_with(|| LiveView {
            editor: EditorState::None,
            params: None,
            texts: BTreeMap::new(),
            touched: None,
            unread: Vec::new(),
        });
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
                state: data.state.to_vec(),
                values: data.values.0.clone(),
                entry: None,
                restart: RestartCursor::default(),
                feedback: Feedback::default(),
                stale: BTreeSet::new(),
                settle: BTreeMap::new(),
                read: BTreeMap::new(),
                failed: FailedReads::default(),
                complete: false,
                editor: Editor::Closed,
                want: None,
                on_screen: false,
                editor_poll: Instant::now(),
                preview: 0,
                unsent: BTreeSet::new(),
                restore: false,
                off: fx.disabled,
            })
        })
        .collect()
}

/// Loads the segment's plug-ins, then restores each state and value. The
/// bypass comes with the first block (the lane sends every bypass to a new
/// worker), so every plug-in starts active here. Then each plug-in that is
/// off goes inactive; its values wait until it comes on.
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
        if plugin.off {
            continue;
        }
        // The slot is active: the values wait in the plug-in's queue for
        // the first real block. Activation would send them in a process
        // call with 0 frames, which a plug-in can ignore.
        for (param, value) in plugin.values.iter().filter(|(param, _)| !read_only(param)) {
            write_value(session, index, *param, *value)?;
        }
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
    for (index, plugin) in plugins.iter().enumerate() {
        if plugin.off {
            request(
                session,
                ControlOperation::DeactivateSlot,
                Some(slot(index)?),
                &[],
            )?;
        }
    }
    Ok(())
}

/// Turns the slot of `plugin` off, and asks its window to close.
fn switch_off(
    session: &mut WorkerControlSession,
    index: usize,
    plugin: &mut Plugin,
) -> Result<(), String> {
    request(
        session,
        ControlOperation::DeactivateSlot,
        Some(slot(index)?),
        &[],
    )?;
    if matches!(plugin.editor, Editor::Open | Editor::Opening) {
        plugin.want = Some(false);
    }
    Ok(())
}

/// Turns the slot of `plugin` on, then restores the state that came while
/// it was off and writes the values that changed (every value after a
/// state), so the plug-in plays the show's values from its first block.
fn switch_on(
    session: &mut WorkerControlSession,
    index: usize,
    plugin: &mut Plugin,
) -> Result<(), String> {
    request(
        session,
        ControlOperation::ActivateSlot,
        Some(slot(index)?),
        &[],
    )?;
    let mut values = std::mem::take(&mut plugin.unsent);
    if std::mem::take(&mut plugin.restore)
        && let Some(restore) = state::decode(&plugin.state)
    {
        restore_state(session, index, &restore)?;
        plugin.stale.extend(plugin.read.keys());
        values.extend(plugin.values.keys());
    }
    let read_only = |param: &PluginParamId| {
        (plugin.entry.as_ref()).is_some_and(|entry| {
            entry
                .params
                .iter()
                .any(|known| known.id == *param && known.read_only)
        })
    };
    for param in values.iter().filter(|param| !read_only(param)) {
        if let Some(value) = plugin.values.get(param) {
            write_value(session, index, *param, *value)?;
        }
    }
    plugin.settle.extend(values.iter().map(|id| (*id, None)));
    plugin.stale.extend(values);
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

/// Starts the next editor request that a plug-in of one worker wants, or
/// asks whether an open window is still open; a window that closed saves
/// its state into `states`. Returns the request that started (its rack slot,
/// from `start`) and whether a window changed. With `hidden` editors (macOS,
/// streamed), a focus would put the window on the engine's screen: an open
/// editor gets one only when the stream cannot picture it.
fn next_editor_request(
    session: &mut WorkerControlSession,
    plugins: &mut [Plugin],
    (start, hidden): (usize, bool),
    now: Instant,
    states: &mut Vec<(FxId, Vec<u8>)>,
) -> (Option<(usize, ControlOperation)>, bool) {
    let mut changed = false;
    for (local, plugin) in plugins.iter_mut().enumerate() {
        let operation = match plugin.want.take() {
            Some(true) if plugin.editor == Editor::Open && hidden && !plugin.on_screen => continue,
            Some(true) if plugin.editor == Editor::Open => ControlOperation::FocusNativeEditor,
            Some(true) if !plugin.complete => {
                // Window edits need the parameters first.
                plugin.want = Some(true);
                continue;
            }
            Some(true) => ControlOperation::OpenNativeEditor,
            Some(false) if plugin.editor == Editor::Open => ControlOperation::CloseNativeEditor,
            Some(false) => {
                changed = true;
                if !matches!(plugin.editor, Editor::Failed(_)) {
                    plugin.editor = Editor::Closed;
                }
                continue;
            }
            None => {
                if plugin.editor == Editor::Open && now >= plugin.editor_poll {
                    plugin.editor_poll = now + EDITOR_POLL;
                    if editor_open(session, local, &mut plugin.preview) == Some(false) {
                        changed = true;
                        plugin.editor = Editor::Closed;
                        states.extend(closed_state(session, local, plugin));
                    }
                }
                continue;
            }
        };
        changed = true;
        let started = slot(local).and_then(|slot| {
            (session
                .client_mut()
                .begin_request(operation, Some(slot), &[]))
            .map_err(|error| error.to_string())
        });
        match started {
            Ok(()) => {
                if operation == ControlOperation::OpenNativeEditor {
                    plugin.editor = Editor::Opening;
                    plugin.on_screen = false;
                } else if operation == ControlOperation::CloseNativeEditor {
                    plugin.editor = Editor::Closing;
                }
                return (Some((start + local, operation)), true);
            }
            Err(error) => {
                plugin.editor =
                    Editor::Failed(format!("The window request did not start: {error}."));
            }
        }
    }
    (None, changed)
}

/// The worker and slot of each instance of `racks` that runs on this host,
/// for the window stream.
#[cfg(unix)]
fn owners(racks: &[Rack]) -> Vec<Owner> {
    let mut owners = Vec::new();
    // A VM worker's process ID is the guest's, and its windows are on the VM screen.
    for rack in racks.iter().filter(|rack| rack.vm.is_none()) {
        for segment in &rack.segments {
            let Some(pid) = (segment.session.as_ref())
                .and_then(|session| u32::try_from(session.process_id()).ok())
            else {
                continue;
            };
            for (local, plugin) in rack.plugins[segment.slots.clone()].iter().enumerate() {
                owners.push(Owner {
                    pid,
                    rack: u32::from(rack.wire),
                    slot: u32::try_from(local).unwrap_or(u32::MAX),
                    fx: plugin.fx,
                });
            }
        }
    }
    owners
}

/// Publishes the window of each plug-in to the control thread.
fn publish(shared: &Mutex<Shared>, plugins: &[Plugin]) {
    let mut shared = lock(shared);
    for plugin in plugins {
        if let Some(view) = shared.live.get_mut(&plugin.fx) {
            view.editor = plugin.editor_state();
        }
    }
}

/// Reads the parameter feedback of a rack every [`FEEDBACK_POLL`]: a value
/// that a plug-in changed needs a new display text, and a window edit goes
/// to the control thread. A written parameter is read again when the
/// plug-in played it ([`live::settled`]).
fn follow_feedback(shared: &Mutex<Shared>, rack: &mut Rack, now: Instant) {
    if now < rack.feedback_poll {
        return;
    }
    rack.feedback_poll = now + FEEDBACK_POLL;
    let mut edits = Vec::new();
    for segment in rack
        .segments
        .iter()
        .filter(|segment| segment.session.is_some())
    {
        let bank = segment.banks[segment.active].bank();
        for index in segment.slots.clone() {
            let local = index - segment.slots.start;
            let plugin = &mut rack.plugins[index];
            if !plugin.settle.is_empty() {
                let blocks = bank.header.next_request_sequence.load(Ordering::Acquire);
                (plugin.stale).extend(live::settled(&mut plugin.settle, blocks));
            }
            let Some(snapshot) = bank.feedback.snapshot_changed(
                local,
                plugin.feedback.epoch,
                plugin.feedback.revision,
            ) else {
                continue;
            };
            let changed =
                plugin
                    .feedback
                    .accept(snapshot.epoch, snapshot.revision, &snapshot.values);
            plugin.stale.extend(changed.iter().map(|(id, _)| *id));
            // Until every parameter was read, Lambda does not know the
            // values that a change would differ from.
            if !plugin.complete {
                continue;
            }
            let Plugin {
                fx, values, read, ..
            } = plugin;
            let visible =
                |id| (read.get(&id)).is_some_and(|(param, _)| !param.read_only && !param.hidden);
            let known = |id| read.get(&id).map(|(_, value)| *value);
            for (param, value) in Feedback::window_edits(&changed, visible, values, known) {
                edits.push(((*fx, param), value));
            }
        }
    }
    if !edits.is_empty() {
        let mut shared = lock(shared);
        for ((fx, param), _) in &edits {
            if let Some(view) = shared.live.get_mut(fx) {
                view.touched = Some(*param);
            }
        }
        shared.edits.extend(edits);
    }
}

/// How many times the supervisor asks a worker for the metadata of one
/// parameter before it gives up and lists the parameter as unread.
const READ_TRIES: u8 = 3;

/// The metadata reads of one plug-in that its worker refused.
#[derive(Debug, Default)]
struct FailedReads {
    /// The refusals of each parameter that waits for another try.
    tries: BTreeMap<PluginParamId, u8>,
    /// The parameters that failed [`READ_TRIES`] reads: their values stay
    /// unknown until a new worker reads them.
    unread: BTreeSet<PluginParamId>,
}

/// What follows a refused read.
#[derive(Debug, PartialEq, Eq)]
enum Failed {
    /// Ask again at the next pass.
    Retry,
    /// The parameter is unread now.
    GaveUp,
}

impl FailedReads {
    /// Counts a refused read of `id`.
    fn refused(&mut self, id: PluginParamId) -> Failed {
        let tries = self.tries.entry(id).or_default();
        *tries += 1;
        if *tries < READ_TRIES {
            return Failed::Retry;
        }
        self.tries.remove(&id);
        self.unread.insert(id);
        Failed::GaveUp
    }

    /// Forgets the refusals of `id` after a read. True if it was unread.
    fn read(&mut self, id: PluginParamId) -> bool {
        self.tries.remove(&id);
        self.unread.remove(&id)
    }

    /// The unread parameters, in ID order.
    fn unread(&self) -> Vec<PluginParamId> {
        self.unread.iter().copied().collect()
    }
}

/// Reads the stale parameter metadata of a rack until `deadline`: the
/// flags, the value and the display text. When every parameter of a new
/// instance was read, its live parameter list replaces the catalogue's.
fn read_metadata(shared: &Mutex<Shared>, rack: &mut Rack, deadline: Instant) {
    let mut texts = Vec::new();
    let mut lists = Vec::new();
    let mut adopted = Vec::new();
    let mut unread: Vec<(FxId, Vec<PluginParamId>)> = Vec::new();
    for segment in &mut rack.segments {
        let Some(session) = segment
            .session
            .as_mut()
            .filter(|_| segment.request.is_none())
        else {
            continue;
        };
        for (local, plugin) in rack.plugins[segment.slots.clone()].iter_mut().enumerate() {
            // A refused read waits for the next pass, so one pass does not
            // ask the same parameter again at once.
            let mut retry = Vec::new();
            while Instant::now() < deadline
                && let Some(id) = plugin.stale.pop_first()
            {
                // A parameter that the worker refuses keeps its last text.
                let Some((param, value, text)) = metadata(session, local, id) else {
                    match plugin.failed.refused(id) {
                        Failed::Retry => retry.push(id),
                        Failed::GaveUp => unread.push((plugin.fx, plugin.failed.unread())),
                    }
                    continue;
                };
                plugin.read.insert(id, (param, value));
                if plugin.failed.read(id) {
                    unread.push((plugin.fx, plugin.failed.unread()));
                }
                texts.push((plugin.fx, id, value, text));
            }
            plugin.stale.extend(retry);
            // Adoption ends once every parameter was read or failed its
            // retries; the ones that failed are named in the live view.
            if !plugin.complete
                && plugin.stale.is_empty()
                && let Some(entry) = &plugin.entry
            {
                plugin.complete = true;
                // Also an empty list: a new worker read what an old one could not.
                unread.push((plugin.fx, plugin.failed.unread()));
                let values = Feedback::adopt(&plugin.read, &mut plugin.values);
                adopted.extend(
                    values
                        .into_iter()
                        .map(|(id, value)| ((plugin.fx, id), value)),
                );
                let list = (entry.params.iter())
                    .map(|known| plugin.read.get(&known.id).map_or(known, |(param, _)| param))
                    .cloned()
                    .collect();
                lists.push((plugin.fx, list));
            }
        }
    }
    if texts.is_empty() && lists.is_empty() && adopted.is_empty() && unread.is_empty() {
        return;
    }
    let mut shared = lock(shared);
    shared.edits.extend(adopted);
    for (fx, list) in unread {
        if let Some(view) = shared.live.get_mut(&fx) {
            view.unread = list;
        }
    }
    for (fx, id, value, text) in texts {
        shared.mark += 1;
        let mark = shared.mark;
        if let Some(view) = shared.live.get_mut(&fx) {
            view.texts.insert(id, (value, text, mark));
        }
    }
    for (fx, list) in lists {
        if let Some(view) = shared.live.get_mut(&fx) {
            view.params = Some(list);
        }
    }
}

/// The live metadata of one parameter, or `None` if the worker did not
/// give it.
fn metadata(
    session: &mut WorkerControlSession,
    index: usize,
    id: PluginParamId,
) -> Option<(PluginParam, f32, String)> {
    let payload = ParameterId {
        value: u64::from(id.0),
    }
    .encode()
    .ok()?;
    let response = session
        .client_mut()
        .request(
            ControlOperation::ParameterMetadata,
            Some(slot(index).ok()?),
            &payload,
        )
        .ok()?;
    if response.status() != ControlResponseStatus::Ok {
        return None;
    }
    live::param(&ParameterMetadata::decode(response.payload()).ok()?)
}

/// Whether the editor window of slot `index` is open, from the worker's
/// preview poll; `None` if the worker did not answer. `known` is the newest
/// picture already seen, so the poll moves no picture; a new one is
/// released at once.
fn editor_open(session: &mut WorkerControlSession, index: usize, known: &mut u64) -> Option<bool> {
    let slot = slot(index).ok()?;
    let payload = EditorPreviewRequest {
        known_sequence: *known,
    }
    .encode()
    .ok()?;
    let response = (session.client_mut())
        .request(ControlOperation::CaptureEditorPreview, Some(slot), &payload)
        .ok()?;
    if response.status() != ControlResponseStatus::Ok {
        return None;
    }
    let descriptor = EditorPreviewDescriptor::decode(response.payload()).ok()?;
    *known = descriptor.sequence;
    if let Some(id) = descriptor.transfer_id {
        let release = StateTransferId { id }.encode().ok()?;
        request(
            session,
            ControlOperation::ReleaseStateTransfer,
            Some(slot),
            &release,
        )
        .ok()?;
    }
    Some(descriptor.editor_open)
}

/// The plug-in's state after its window closed, for the control thread, if
/// the show holds a state for it. The supervisor keeps it for a new worker.
fn closed_state(
    session: &mut WorkerControlSession,
    index: usize,
    plugin: &mut Plugin,
) -> Option<(FxId, Vec<u8>)> {
    if plugin.state.is_empty() {
        return None;
    }
    let state = session.client_mut().capture_state(slot(index).ok()?).ok()?;
    plugin.state = state::encode(&state);
    Some((plugin.fx, plugin.state.clone()))
}

/// Sends the states and values that waited for the worker's pipe.
fn flush(session: &mut WorkerControlSession, plugins: &mut [Plugin]) -> Result<(), String> {
    for (index, plugin) in plugins.iter_mut().enumerate() {
        if plugin.off {
            continue;
        }
        if std::mem::take(&mut plugin.restore)
            && let Some(restore) = state::decode(&plugin.state)
        {
            plugin.stale.extend(plugin.read.keys());
            restore_state(session, index, &restore)?;
        }
        for param in std::mem::take(&mut plugin.unsent) {
            if let Some(value) = plugin.values.get(&param) {
                write_value(session, index, param, *value)?;
                plugin.settle.insert(param, None);
            }
        }
    }
    Ok(())
}

/// Why the worker refused a request, as it says.
fn refusal(response: &ControlResponse) -> String {
    response.error_record().map_or_else(
        || format!("{:?}", response.status()),
        |error| error.message().to_owned(),
    )
}

/// True if the scan of `scan` could not start the scanner: Superposition
/// catalogues that as a crash, with this detail, and records a scanner
/// crash in the quarantine. It is no fault of the plug-in.
fn launch_failed(scan: &sp_supervisor::CachedScan) -> bool {
    (scan.metadata.detail.as_deref())
        .is_some_and(|detail| detail.starts_with("could not launch scanner helper"))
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

#[cfg(test)]
mod tests {
    use lambda_engine::plan::BlockFrames;
    use lambda_engine::rack::{RackRuntime, RuntimeKind};
    use lambda_model::{ChannelId, FxInstance, PluginRef, SampleRate, StripRef, Width};

    use super::*;

    /// News of a parameter can come after the control thread sent a
    /// committed value of it and before this thread writes that value. The
    /// engine would commit the news after the value, and the plug-in would
    /// play a value that the show does not hold. The write removes it.
    #[test]
    fn a_committed_value_removes_the_news_that_it_replaces() {
        let dir = std::env::temp_dir().join(format!("lambda-news-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let mut supervisor = Supervisor::new(
            SupervisorConfig {
                helpers: dir.clone(),
                folders: Some(Vec::new()),
                dir: dir.clone(),
                #[cfg(target_os = "linux")]
                cores: Vec::new(),
                #[cfg(target_os = "linux")]
                vm: None,
                window_cap: None,
            },
            Arc::clone(&shared),
            Arc::new(AtomicU64::new(1)),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            None,
        );
        let fx = FxId::generate();
        let plugin = PluginRef {
            class_id: "0123456789ABCDEF0123456789ABCDEF".into(),
            name: "Gain".into(),
            ..PluginRef::default()
        };
        supervisor.open(OpenRack {
            id: 1,
            spec: RackSpec {
                strip: StripRef::Channel(ChannelId::generate()),
                width: Width::Mono,
                rate: SampleRate::try_from(48_000).unwrap(),
                block: BlockFrames::new(64).unwrap(),
                window: Duration::from_millis(1),
                plugins: vec![FxInstance::plugin(fx, Width::Mono, plugin)],
                runtime: RackRuntime {
                    kind: RuntimeKind::Linux,
                    epoch: 0,
                },
            },
            banks: [
                SharedMemoryRegion::create(1).unwrap(),
                SharedMemoryRegion::create(2).unwrap(),
            ],
            recovery: Arc::new(RackRecoverySignal::new()),
            shared: Arc::new(LaneShared::new(0)),
        });
        let (gain, other) = (PluginParamId(7), PluginParamId(8));
        lock(&shared)
            .edits
            .extend([((fx, gain), 0.5), ((fx, other), 0.5)]);

        supervisor.set_value(fx, gain, 0.25);

        let news: Vec<_> = lock(&shared).edits.keys().copied().collect();
        assert_eq!(news, [(fx, other)], "the news of another parameter stays");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Finding K3: a refused read is tried again until [`READ_TRIES`]
    /// refusals, then the parameter is unread, so adoption does not end
    /// with a value missing and nobody told; a later read clears it.
    #[test]
    fn a_refused_read_retries_then_lists_the_parameter_as_unread() {
        let id = PluginParamId(4);
        let mut failed = FailedReads::default();
        for _ in 1..READ_TRIES {
            assert_eq!(failed.refused(id), Failed::Retry);
            assert!(failed.unread().is_empty());
        }
        assert_eq!(failed.refused(id), Failed::GaveUp);
        assert_eq!(failed.unread(), [id]);
        assert!(failed.read(id), "a later read clears it");
        assert!(failed.unread().is_empty());
    }

    /// Spec (the first Mac report): a window that was open when its worker
    /// was replaced closed with the worker. The page says why and offers to
    /// open it again, instead of waiting for a picture that cannot come; a
    /// closed window stays closed. While it was open, the replacement is not
    /// counted against the plug-in ([`Supervisor::record_failure`]).
    #[test]
    fn a_replaced_worker_says_that_the_open_window_closed() {
        let plugin = |editor, want| Plugin {
            fx: FxId::generate(),
            reference: lambda_model::PluginRef::default(),
            state: Vec::new(),
            values: BTreeMap::new(),
            entry: None,
            restart: RestartCursor::default(),
            feedback: Feedback::default(),
            stale: BTreeSet::new(),
            settle: BTreeMap::new(),
            read: BTreeMap::new(),
            failed: FailedReads::default(),
            complete: true,
            editor,
            want,
            on_screen: false,
            editor_poll: Instant::now(),
            preview: 0,
            unsent: BTreeSet::new(),
            restore: false,
            off: false,
        };
        let mut plugins = vec![
            plugin(Editor::Open, None),
            plugin(Editor::Closed, Some(true)),
            plugin(Editor::Closed, None),
        ];
        assert!(plugins[0].editor_busy() && plugins[1].editor_busy());
        assert!(!plugins[2].editor_busy());
        refresh(&mut plugins);
        let lost = Editor::Failed(WINDOW_LOST.to_owned());
        assert_eq!(plugins[0].editor, lost);
        assert_eq!(plugins[1].editor, lost);
        assert_eq!(plugins[2].editor, Editor::Closed);
        assert!(
            plugins
                .iter()
                .all(|plugin| !plugin.editor_busy() && !plugin.complete)
        );
    }
}
