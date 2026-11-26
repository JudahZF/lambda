//! Plug-in racks: the engine side of hosted VST3 plug-ins (owner: rack).
//!
//! A **rack** is a contiguous run of [`FxKind::Plugin`](lambda_dsp::FxKind)
//! inserts on one strip. Worker processes outside the engine run its
//! plug-ins. The engine reaches them only through a [`RackLane`] for each
//! rack, which the host makes ([`RackHost::open`]). This module has no OS
//! code.
//!
//! # Disabled plug-ins
//!
//! A disabled plug-in stays in its rack as a slot that is off, while
//! another plug-in of the rack is enabled: the rack keeps its workers, its
//! lane and its latency. A disable or an enable fades the strip down; the
//! new plan's rack then turns the slot off or on with
//! [`RackLane::switch`], publishes nothing until the workers run the new
//! slots, and holds the strip down until the new path is full.
//!
//! The hold has a limit: [`SWITCH_WAIT`] of blocks. Past it, or at once
//! when the host answers [`Switch::Unavailable`], the strip comes back up
//! and the rack plays its fallback
//! ([`RackFault::Switch`](lambda_protocol::RackFault)) until the workers
//! run the show's slots. Silence is never the end state.
//!
//! # One block
//!
//! The strip task reaches the rack in insert order. It reads the rack
//! output of the last block ([`RackLane::read`]), then publishes this
//! block's input ([`RackLane::publish`]). It touches only memory. After the
//! layer of the strip ends, the thread that completes the layer wakes the
//! rack's workers once ([`RackLane::wake`], from
//! [`Program::layer_done`](crate::exec::Program::layer_done)). So the worker
//! has from that wake to the read in the same layer of the next block.
//!
//! # Latency
//!
//! A rack declares one block plus its reserve: the sum of the latency
//! reserves of its plug-ins. The compiler compensates it like other FX
//! latency. The rack delays the wet output by the reserve minus the latency
//! that the plug-ins report, so a change inside the reserve is silent. A
//! report above the reserve sends the rack to its fallback
//! ([`RackFault::Latency`](lambda_protocol::RackFault)) until the reserve
//! covers it again.
//!
//! # Failure
//!
//! These are Superposition's live rules (`RackGate`):
//!
//! - A missed read ([`Read::Late`]) closes the rack at once: the abandoned
//!   slot cannot be reused. A worker fault ([`Read::Fault`],
//!   [`Publish::Fault`]) closes it too.
//! - A closed rack plays its **fallback**: the dry signal delayed to the
//!   declared latency, or silence if that delay is above
//!   [`DRY_DELAY_CAPACITY`]. It stays closed until the host installs a new
//!   worker and bank ([`RackLane::fresh_worker`]).
//! - After a new worker, wet audio returns after [`WET_RECOVERY_BLOCKS`]
//!   valid blocks, with a short fade in.
//! - A fault stays in its rack: other outputs do not change.
//!
//! The engine counts misses, faults, fallbacks and replacements per rack;
//! [`EngineControl::racks`](crate::EngineControl::racks) gives them to the
//! host report.
//!
//! # Runtime
//!
//! When the compiler groups a rack, it asks the host where the rack runs
//! ([`RackHost::runtime`], with the rack's [`RackKey`] and plug-ins). The
//! answer is a [`RackRuntime`]: on Linux (native and Wine segments), in the
//! Windows plug-in VM, or nowhere ([`RuntimeKind::None`], with the reason).
//! A rack with no runtime gets no lane and plays its fallback; it never
//! refuses a show. A rack carries over a recompile only when its runtime
//! kind and epoch are unchanged: a new epoch opens a new lane.
//!
//! # Admission
//!
//! [`RackRules`] holds what the host qualified. A show is refused (with a
//! reason) when it breaks the worker ABI limits ([`MAX_RACKS`],
//! [`MAX_RACK_PLUGINS`], [`MAX_RACK_FRAMES`]), when a rack's platform (or
//! the VM) is not qualified at the block size, when a rack's worker window
//! is below `(segments − 1) × hop margin + floor`, when it needs more Linux
//! worker processes than the cap, when it has more VM racks than live VM
//! ports, or when a Linux rack has no plug-in core. A rack with no runtime
//! counts only for the ABI limits.
//!
//! Plug-in CPU counts only where the operator imported a measured cost
//! ([`RackRules::costs`]): a rack needs `(segments − 1) × hop margin +
//! floor + Σ cost × 1.25` ([`COST_MARGIN_PERCENT`]), else it is refused
//! ([`lambda_protocol::Limit::PluginCost`]). A plug-in with no such cost
//! adds nothing; the rack report lists it as not measured. A cost that the
//! host learned from a running rack is advisory: the host does not pass it
//! here. A cost is looked up under the version that the host runs for the
//! show's reference ([`RackRules::versions`]), not the show's version.

pub mod fake;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use lambda_dsp::{SampleRate, Width};
use lambda_model::{FxId, FxInstance, PluginParamId, PluginPlatform, PluginRef, StripRef};
pub use lambda_protocol::{NoRuntime, RuntimeKind};
use lambda_protocol::{PluginLive, PluginParam};

use crate::plan::{BlockFrames, Planar};

/// The most racks in one show (Superposition worker ABI).
pub const MAX_RACKS: usize = 64;

/// The most plug-ins in one rack (Superposition worker ABI).
pub const MAX_RACK_PLUGINS: usize = 8;

/// The largest block for racks, in frames (Superposition worker ABI).
pub const MAX_RACK_FRAMES: u16 = 256;

/// Valid blocks after a new worker before the rack plays wet again.
pub const WET_RECOVERY_BLOCKS: u8 = 3;

/// The longest fallback dry delay, in frames. A rack whose declared latency
/// is longer plays silence as its fallback.
pub const DRY_DELAY_CAPACITY: u32 = 65_536;

/// The least hop margin between two segments of a mixed rack.
pub const MIN_HOP_MARGIN: Duration = Duration::from_micros(100);

/// The safety factor on a stored plug-in cost, in percent: admission adds
/// each cost × 1.25 to what a rack needs. The cost is a 99th percentile: a
/// single late block is a miss, so the rack needs room above it for the
/// plug-in's own spread and for other audio than in the measurement. The
/// floor already holds the wake latency and the system's jitter.
pub const COST_MARGIN_PERCENT: u32 = 125;

/// The block times of one measurement of a rack's cost: the rack gives the
/// 99th percentile of each span of this many timed blocks. 20 000 blocks
/// put 200 blocks above the percentile, so a few outliers do not set it;
/// that is 27 s at 48 kHz and 64 frames, 107 s at 256 frames.
pub const MEASURE_BLOCKS: u32 = 20_000;

/// What a [`RackLane::read`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    /// The output of the last published block is in the buffer. `latency`
    /// is the latency that the plug-ins report now, in frames.
    Ready {
        /// The reported latency, in frames.
        latency: u32,
        /// The worker's time for the block, from its claim of the request
        /// to its completion, if the worker gives one.
        time: Option<Duration>,
    },
    /// The output is not ready: a miss. The slot is abandoned.
    Late,
    /// The lane saw a protocol fault, or its worker exited.
    Fault,
}

/// What a [`RackLane::publish`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Publish {
    /// The request is in the bank.
    Sent,
    /// The request could not be published: the lane is faulted.
    Fault,
}

/// The longest time that a rack holds its strip down while it waits for a
/// switch of its slots, counted in blocks (`rate × 250 ms / block`, at
/// least one): 188 blocks at 48 kHz and 64 frames. A switch is a few
/// worker commands of at most 8 ms each; a longer wait is a worker that is
/// busy (an editor request) or a host that does not answer. Past it the
/// strip comes back up and the rack plays its fallback.
pub const SWITCH_WAIT: Duration = Duration::from_millis(250);

/// What a [`RackLane::switch`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    /// The workers run the slots as asked: every request that the engine
    /// publishes from now on is processed so.
    Done,
    /// The host has not applied the slots yet. The engine asks again at the
    /// next block and publishes nothing until then, for at most
    /// [`SWITCH_WAIT`]; then it plays its fallback and keeps asking.
    Waiting,
    /// The host cannot apply the slots now: a plug-in scan runs, or the
    /// rack's supervision stopped. The engine plays its fallback at once
    /// (the strip does not wait) and asks again at each block.
    Unavailable,
    /// The worker failed. The engine closes the rack, as after
    /// [`Read::Fault`].
    Fault,
}

/// One rack's lane: its bank pair and the wake of its workers. The host
/// makes it ([`RackHost::open`]); the engine calls it on DSP workers.
///
/// Every method is real-time: no allocation, no lock, no blocking call
/// (architecture section 4). The engine never calls two methods of one lane
/// at the same time: `read`, `publish` and `fresh_worker` run in the strip
/// task, and `wake` runs after the strip's layer ends.
///
/// # For the host
///
/// Implement it with the Superposition per-lane crate (product plan
/// section 04):
///
/// - [`RackLane::publish`] is the lane's non-blocking publish: copy `input`
///   into the request slot of the live bank, set the host read deadline
///   (the publication tick plus [`RackSpec::window`]),
///   publish the ticket, and put the bypass of each plug-in in the request
///   (`BLOCK_EVENT_SLOT_BYPASS` when it changes). Return [`Publish::Fault`]
///   when the gate refuses (for example a slot that is still pending).
/// - [`RackLane::read`] is the lane's non-blocking consume for the ticket of
///   the last publish: ready gives [`Read::Ready`] with the rack's
///   `worker_latency_samples` and the block's claim-to-completion time,
///   late gives [`Read::Late`], and a protocol
///   fault or worker exit gives [`Read::Fault`]. Do not wait. The engine
///   keeps its own gate state, fallback, dry delay and fades, so the lane's
///   own fades must be off.
/// - [`RackLane::wake`] is the lane's kernel wake of the first segment's
///   worker (a futex or eventfd write). It must not block.
/// - [`RackLane::fresh_worker`] returns true once when the supervisor has
///   installed a new worker and bank (the first worker at start, or a
///   replacement after a fault), and the lane has switched to that bank.
///   After a `Late` or `Fault`, the engine stops using the lane until this
///   returns true.
/// - [`RackLane::switch`] asks the supervisor to turn slots off or on
///   (`DeactivateSlot`, `ActivateSlot`) and says when the workers run them
///   so. The engine calls it only between a read and the next publish, so
///   no request is in flight; it publishes nothing until `Done`. A slot
///   that is off passes audio and does no processing. A slot that comes on
///   must play the show's values: write them after the activation. Every
///   request needs an answer: `Unavailable` when the host cannot apply it
///   now. `Done` must mean the newest request: the engine asks again with
///   the plan's slots after a `Waiting`, also when they are the slots that
///   the workers had before.
///
/// Dropping the lane (on the control thread) ends the rack: the host stops
/// its workers.
pub trait RackLane: Send + Sync + 'static {
    /// Reads the output of the request that the last [`RackLane::publish`]
    /// sent, into `output` (the strip width, one block).
    fn read(&mut self, output: &mut Planar) -> Read;

    /// Publishes this block's `input` (the strip width, one block). Bit `i`
    /// of `bypass` is set if plug-in `i` of the rack is bypassed.
    fn publish(&mut self, input: &Planar, bypass: u8) -> Publish;

    /// True once after the host has installed a new worker and bank.
    fn fresh_worker(&mut self) -> bool;

    /// Asks the workers to run plug-in `i` of the rack as a slot that is
    /// off where bit `i` of `off` is set, and on where it is clear. Returns
    /// [`Switch::Done`] once they run exactly that, also at once when they
    /// do already.
    fn switch(&mut self, off: u8) -> Switch;

    /// Wakes the rack's workers for the request that was just published.
    fn wake(&self);

    /// Sets the rack's least worker window ([`RackSpec::window`]) after a
    /// recompile that keeps the rack. The engine calls it at plan install,
    /// before the next `publish`.
    fn set_window(&mut self, window: Duration);
}

/// The identity of a rack for its runtime: its strip and its plug-in
/// instances in signal order.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RackKey {
    /// The strip that holds the rack.
    pub strip: StripRef,
    /// The plug-in instances, in signal order.
    pub fx: Vec<FxId>,
}

/// Where a rack runs, as the host answers [`RackHost::runtime`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RackRuntime {
    /// Linux, the VM, or none with the reason.
    pub kind: RuntimeKind,
    /// The host's generation of this runtime for the rack. The host
    /// increments it when the rack must get a new lane with the same kind:
    /// for example a VM rack that moves to another port, or a new VM
    /// generation.
    pub epoch: u64,
}

impl RackRuntime {
    /// On Linux, epoch 0: the default runtime of every rack.
    pub const LINUX: Self = Self {
        kind: RuntimeKind::Linux,
        epoch: 0,
    };
}

/// One rack that the engine needs, as [`RackHost::open`] gets it.
#[derive(Clone, Debug, PartialEq)]
pub struct RackSpec {
    /// The strip that holds the rack.
    pub strip: StripRef,
    /// The strip width: the rack's channel count.
    pub width: Width,
    /// The system rate.
    pub rate: SampleRate,
    /// The block size.
    pub block: BlockFrames,
    /// The least worker window that admission computed: one block period
    /// less the schedule bound up to the end of the rack's layer. A request
    /// that the rack publishes is read no earlier than this time after it,
    /// while the schedule holds. The lane sends it as the read deadline.
    pub window: Duration,
    /// The plug-in instances in signal order, with their plug-in data,
    /// state, values and bypass. Each has [`FxInstance::plugin`]. A
    /// disabled instance ([`FxInstance::disabled`]) is a slot that is off:
    /// load it, keep it off, and keep its values for when it comes on
    /// ([`RackLane::switch`]). At least one instance is enabled.
    pub plugins: Vec<FxInstance>,
    /// Where the rack runs: the host's answer to [`RackHost::runtime`].
    /// Never [`RuntimeKind::None`]: a rack with no runtime gets no lane.
    pub runtime: RackRuntime,
}

/// The host's side of plug-in racks, on the control thread. It may block
/// and allocate.
///
/// # For the host
///
/// The plug-in supervisor implements it: it scans plug-ins (with
/// quarantine), starts one worker process per segment (a run of plug-ins of
/// one platform in a rack), on the plug-in cores where the host pins
/// workers, and replaces a worker after a fault on the second bank of the
/// lane.
pub trait RackHost: Send + 'static {
    /// The plug-ins that the host can load.
    fn catalog(&mut self) -> Vec<PluginRef>;

    /// The parameter list of instance `fx` of `plugin`: as the running
    /// plug-in reports it, else as the catalogue has it. `None` if the host
    /// does not know the plug-in.
    fn params(&mut self, fx: FxId, plugin: &PluginRef) -> Option<Vec<PluginParam>>;

    /// Makes the lane of a new rack and starts its workers with the state
    /// and values of each plug-in. It returns at once: the lane reports
    /// the worker with [`RackLane::fresh_worker`] when it runs.
    fn open(&mut self, rack: &RackSpec) -> Box<dyn RackLane>;

    /// A committed normalized value of a plug-in parameter. Send it to the
    /// plug-in's worker if it runs.
    fn set_value(&mut self, fx: FxId, param: PluginParamId, value: f32);

    /// A committed state of a plug-in (a preset or a show load). Send it to
    /// the plug-in's worker if it runs.
    fn set_state(&mut self, fx: FxId, state: &[u8]);

    /// The current state of a running plug-in, or `None` if no worker runs
    /// it.
    fn save_state(&mut self, fx: FxId) -> Option<Vec<u8>>;

    /// Where the rack `key` of `width` with `plugins` (in signal order)
    /// runs. The compiler asks for each rack of every compiled show, also
    /// for a candidate that admission then refuses: a query is not an open.
    ///
    /// The default is Linux, epoch 0: every rack runs on Linux.
    fn runtime(&mut self, key: &RackKey, width: Width, plugins: &[PluginRef]) -> RackRuntime {
        let _ = (key, width, plugins);
        RackRuntime::LINUX
    }

    /// The runtime of every rack of a plan that the engine built, `open`
    /// calls included: the racks that run now, or after the plan's install.
    /// A candidate that admission refused never gets here, so the host keeps
    /// what it must remember of a rack (its sticky runtime) from this call
    /// and not from [`Self::runtime`].
    ///
    /// The default does nothing.
    fn planned(&mut self, racks: &[(RackKey, RackRuntime)]) {
        let _ = racks;
    }

    /// The live VM ports: the configured ports less the dead ones. A VM
    /// that is down, booting or failed does not reduce them. Admission
    /// refuses more VM racks than this ([`Limit::VmPorts`]).
    ///
    /// The default is 0: no VM.
    ///
    /// [`Limit::VmPorts`]: lambda_protocol::Limit::VmPorts
    fn live_vm_ports(&mut self) -> usize {
        0
    }
    /// Opens the window of plug-in `fx` (or brings it to the front), or
    /// closes it. It returns at once; [`RackHost::live`] gives the result.
    /// False if the plug-in has no editor or does not run.
    fn editor(&mut self, fx: FxId, open: bool) -> bool;

    /// The live state of running plug-in `fx`: its window and the display
    /// texts newer than mark `since` (0: all). Also the mark to give next
    /// time. `None` if the host has no rack for it.
    fn live(&mut self, fx: FxId, since: u64) -> Option<(PluginLive, u64)>;

    /// What the plug-ins did on their own since the last call.
    fn take_news(&mut self) -> PluginNews;
}

/// What running plug-ins did on their own ([`RackHost::take_news`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginNews {
    /// Values that a plug-in changed, in its window, and, when a started
    /// plug-in was read, the values of its writable, visible parameters
    /// that the show does not hold: the latest of each parameter. The
    /// engine commits them as parameter sets, so the show knows each value
    /// that a scene stores. The host does not send them back to the
    /// plug-in ([`RackHost::set_value`]).
    pub values: Vec<(FxId, PluginParamId, f32)>,
    /// The state of a plug-in when its window closed, for an instance
    /// whose show holds a state. The engine commits it when it changed.
    pub states: Vec<(FxId, Vec<u8>)>,
}

/// One qualified plug-in platform at one block size, with its measured
/// window floor. The host supplies the table from its qualification runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Qualification {
    /// The worker build.
    pub platform: PluginPlatform,
    /// The block size.
    pub block: BlockFrames,
    /// The least worker window that passed, for one segment.
    pub floor: Duration,
}

/// A block size at which mixed racks (more than one platform) qualified,
/// with the measured window floor. For a mixed rack it replaces the floors
/// of the platforms: admission needs `(segments − 1) × hop margin + floor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MixedQualification {
    /// The block size.
    pub block: BlockFrames,
    /// The least window that passed, less one hop margin.
    pub floor: Duration,
}

/// The measured cost of one plug-in: the worker's time for one block (the
/// 99th percentile, claim to completion) of a rack that holds only this
/// plug-in, for one build at one block size and rate. Admission counts it,
/// so the host passes only the costs that the operator imported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginCost {
    /// The VST3 class ID.
    pub class_id: String,
    /// The plug-in version.
    pub version: String,
    /// The worker build.
    pub platform: PluginPlatform,
    /// True if measured in the Windows plug-in VM, not on a Linux worker.
    pub vm: bool,
    /// The block size.
    pub block: BlockFrames,
    /// The rate.
    pub rate: SampleRate,
    /// The 99th percentile of the worker's time for one block.
    pub time: Duration,
}

/// A block size at which VM racks qualified, with the measured window
/// floor of one guest worker (the windows-vm qualification row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VmQualification {
    /// The block size.
    pub block: BlockFrames,
    /// The least worker window that passed.
    pub floor: Duration,
}

/// What the host qualified for racks: admission checks a show against it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RackRules {
    /// The qualified platforms and block sizes. A platform at a block size
    /// that is not here is refused.
    pub qualified: Vec<Qualification>,
    /// The block sizes at which mixed racks qualified. A mixed rack at
    /// another block size is refused, also when each of its platforms
    /// qualified there.
    pub mixed: Vec<MixedQualification>,
    /// The block sizes at which VM racks qualified. A VM rack at another
    /// block size is refused.
    pub vm: Vec<VmQualification>,
    /// The most Linux worker processes (segments) for the whole show.
    pub max_workers: u16,
    /// True when the host has a place for the Linux plug-in workers apart
    /// from the DSP pool: a host that pins workers sets it once its plug-in
    /// cores are set; a host whose system places them sets it always.
    /// False: Linux racks are refused
    /// ([`lambda_protocol::Limit::PluginCores`]). VM racks do not need it.
    pub worker_cores: bool,
    /// The imported plug-in costs. A plug-in with no cost here is admitted
    /// and its CPU is not counted.
    pub costs: Vec<PluginCost>,
    /// The version that the host runs for a plug-in reference. `None`, or
    /// no answer: the show's version.
    pub versions: Option<PluginVersions>,
}

/// Finds the version of a plug-in that the host will run for a show's
/// reference, by the host's catalogue rule (the same class and platform;
/// the build in the catalogue). The host's catalogue can change with a
/// scan, so admission asks at each check. Control thread; it may lock.
#[derive(Clone)]
pub struct PluginVersions(Arc<FindVersion>);

/// The host's lookup of [`PluginVersions`]: the reference and whether it
/// runs in the Windows plug-in VM.
type FindVersion = dyn Fn(&PluginRef, bool) -> Option<String> + Send + Sync;

impl PluginVersions {
    /// Versions from `find`: the version that runs for a reference (in the
    /// VM when `vm` is true, else on the host), or `None` if the host does
    /// not know the class (yet).
    pub fn new(find: impl Fn(&PluginRef, bool) -> Option<String> + Send + Sync + 'static) -> Self {
        Self(Arc::new(find))
    }

    /// The version that the host runs for `plugin` (in the VM when `vm` is
    /// true), if it knows the class.
    pub fn find(&self, plugin: &PluginRef, vm: bool) -> Option<String> {
        (self.0)(plugin, vm)
    }
}

impl fmt::Debug for PluginVersions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PluginVersions")
    }
}

impl PartialEq for PluginVersions {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for PluginVersions {}

impl RackRules {
    /// The window floor of `platform` at `block`, or `None` if it is not
    /// qualified.
    pub fn floor(&self, platform: PluginPlatform, block: BlockFrames) -> Option<Duration> {
        self.qualified
            .iter()
            .find(|q| q.platform == platform && q.block == block)
            .map(|q| q.floor)
    }

    /// The stored cost of `plugin` at `block` and `rate` (in the VM when
    /// `vm` is true), without the margin, or `None` if it is not measured:
    /// the cost of the version that the host runs for it
    /// ([`RackRules::versions`]).
    pub fn cost(
        &self,
        plugin: &PluginRef,
        vm: bool,
        block: BlockFrames,
        rate: SampleRate,
    ) -> Option<Duration> {
        let running = (self.versions.as_ref()).and_then(|versions| versions.find(plugin, vm));
        let version = running.as_deref().unwrap_or(&plugin.version);
        self.costs
            .iter()
            .find(|cost| {
                cost.class_id == plugin.class_id
                    && cost.version == version
                    && cost.platform == plugin.platform
                    && cost.vm == vm
                    && cost.block == block
                    && cost.rate == rate
            })
            .map(|cost| cost.time)
    }

    /// The window floor of a mixed rack at `block`, or `None` if mixed
    /// racks are not qualified there.
    pub fn mixed_floor(&self, block: BlockFrames) -> Option<Duration> {
        self.mixed
            .iter()
            .find(|q| q.block == block)
            .map(|q| q.floor)
    }

    /// The window floor of a VM rack at `block`, or `None` if VM racks are
    /// not qualified there.
    pub fn vm_floor(&self, block: BlockFrames) -> Option<Duration> {
        self.vm.iter().find(|q| q.block == block).map(|q| q.floor)
    }
}

/// The hop margin of one segment of a mixed rack: an eighth of a block, at
/// least [`MIN_HOP_MARGIN`].
pub fn hop_margin(period: Duration) -> Duration {
    (period / 8).max(MIN_HOP_MARGIN)
}

/// How an engine runs plug-in racks. Without it, plug-ins are
/// placeholders.
pub struct RackConfig {
    /// The host side.
    pub host: Box<dyn RackHost>,
    /// The admission rules.
    pub rules: RackRules,
    /// How the host shows plug-in editors, if it does
    /// ([`lambda_protocol::Capabilities::plugin_editors`]).
    pub editors: Option<lambda_protocol::EditorMode>,
}

impl fmt::Debug for RackConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RackConfig")
            .field("rules", &self.rules)
            .field("editors", &self.editors)
            .finish_non_exhaustive()
    }
}
