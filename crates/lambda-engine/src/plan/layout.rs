//! The plan layout: the structure of a plan, without DSP state.

use std::collections::HashMap;
use std::ops::Range;
use std::time::Duration;

use lambda_dsp::fx::batch::{FEWEST_LANES, LANES, batches};
use lambda_dsp::preamp_model::PreampModel;
use lambda_dsp::{BusFormat, FxKind, FxLatency, ParamId, SampleRate, Width};
use lambda_model::{
    AlignmentGroupId, AutomixGroupParam, AutomixMemberParam, BusId, BusParam, Channel,
    ChannelParam, CueId, CueParam, CueSource, DirectTap, FxId, FxInstance, GeneratorParam,
    OutputSource, ParamRef, ParamValue, PluginFx, PluginPlatform, PluginRef, PreFaderPoint,
    SendParam, Show, Signal, SourceSide, StripRef, TalkbackParam, Tap,
};

use crate::cost::{CostModel, Op, OpCount, TaskCost, WideOp};
use crate::rack::{RackHost, RackKey, RackRuntime, RuntimeKind};

use super::automix::{AutomixPlan, automix_plans};
use super::signals::{Reads, SignalsPlan};
use super::{BATCH_CHANNELS, OUTPUT_BATCH, ParamSlot, PlanConfig};

/// The generator and talkback values, in slot order: the kind before on,
/// so a new plan's generator plays its kind from the start.
const SIGNAL_PARAMS: [ParamRef; 6] = [
    ParamRef::Generator(GeneratorParam::Kind),
    ParamRef::Generator(GeneratorParam::Frequency),
    ParamRef::Generator(GeneratorParam::Level),
    ParamRef::Generator(GeneratorParam::On),
    ParamRef::Talkback(TalkbackParam::Level),
    ParamRef::Talkback(TalkbackParam::On),
];

/// The workers that [`spread`] fills a level for.
const SPREAD_WORKERS: u64 = 3;

/// The structure of a plan for one show: which task runs what, in which
/// layer, and what each task costs.
///
/// Made on the control thread. It allocates its tables but no DSP state,
/// so the control thread can lay out a transaction, ask admission, and
/// drop the layout if the transaction does not fit.
#[derive(Debug)]
pub struct Layout {
    config: PlanConfig,
    costs: Vec<Vec<TaskCost>>,
    latency: u32,
    /// The channel count. Strips `0..channels` are channels.
    pub(super) channels: usize,
    /// Every strip: the channels, then the buses, in show order. The
    /// position is the strip index (also for meters).
    pub(super) strips: Vec<StripPlan>,
    /// Every placed FX instance, by strip, then in insert order.
    pub(super) fx: Vec<FxPlan>,
    /// Every plug-in rack, by strip, then in insert order.
    pub(crate) racks: Vec<RackPlan>,
    /// The live VM ports that the host gave with the runtimes
    /// ([`Layout::ask_runtimes`]); 0 before.
    pub(crate) vm_ports: usize,
    /// Every bus source, by bus, then in source order.
    pub(super) sources: Vec<SourcePlan>,
    /// The source indices of [`Layout::sources`] by sending strip
    /// ([`StripPlan::outgoing`]), each strip's in source order.
    pub(super) outgoing: Vec<usize>,
    /// Every side-chain key that runs, by keyed strip, then in insert
    /// order.
    pub(super) keys: Vec<KeyPlan>,
    /// The output patch.
    pub(super) outputs: Vec<OutputPlan>,
    /// The alignment groups: the default group, then the show's groups in
    /// order.
    pub(super) groups: Vec<GroupPlan>,
    /// Cue A and Cue B, by [`CueId::index`]: a cue bus is in the plan only
    /// while an output plays it, so an unused cue bus costs nothing.
    pub(super) cues: [Option<CuePlan>; 2],
    /// What the signals task runs.
    pub(super) signals: SignalsPlan,
    /// The automix groups that run, with at least one member.
    pub(super) automix: Vec<AutomixPlan>,
    /// The job of each task, by layer then task index.
    pub(super) layers: Vec<Vec<Job>>,
    /// The parameter slot index.
    pub(super) slots: HashMap<ParamRef, ParamSlot>,
    /// The target of each slot, in slot order.
    pub(super) targets: Vec<Target>,
    /// The value of each slot that the plan installs, in slot order: the
    /// show value, or a value that acts now in its place
    /// ([`Layout::set_value`], [`Layout::set_talker`]).
    pub(super) values: Vec<ParamValue>,
    /// The show value of each slot, in slot order: the value that a new
    /// object of the plan is built with.
    pub(super) shown: Vec<ParamValue>,
}

/// One channel or bus of a layout.
#[derive(Debug)]
pub(super) struct StripPlan {
    pub(super) strip: StripRef,
    /// The width of the strip's FX instances (stereo on a surround bus).
    pub(super) width: Width,
    /// The format: a channel is mono or stereo. Its channel count is the
    /// width of the strip's taps.
    pub(super) format: BusFormat,
    /// The FX instances of the strip in [`Layout::fx`], in insert order.
    pub(super) inserts: Range<usize>,
    /// The racks of the strip in [`Layout::racks`], in insert order.
    pub(super) racks: Range<usize>,
    /// The sources of a bus in [`Layout::sources`]. Empty for a channel.
    pub(super) sources: Range<usize>,
    /// The sources that this strip sends, in [`Layout::outgoing`].
    pub(super) outgoing: Range<usize>,
    /// The first input channel of source A and source B of a channel. `None`
    /// if the side is not patched or does not fit in the I/O.
    pub(super) inputs: [Option<usize>; 2],
    /// The latency from the I/O input to the taps of the strip, in frames:
    /// the real delay of the audio there, `heard_input` plus the latency
    /// of the inserts.
    pub(super) latency: u32,
    /// The latency that alignment counts at the taps of the strip:
    /// `input_latency` plus the latency of the inserts less that of
    /// uncompensated FX (architecture section 5, "Compensation off"). Bus
    /// arrivals, outputs and the cue bus align to it; side-chain keys and
    /// fills use `latency`.
    pub(super) aligned: u32,
    /// The latency that alignment counts at the pre-insert tap, in frames:
    /// for a channel, that of its preamp model (0 while off); for a bus,
    /// the arrival latency of its sources.
    pub(super) input_latency: u32,
    /// The real latency at the pre-insert tap, in frames: for a channel,
    /// its input latency; for a bus, the real latency of its latest source after its
    /// compensation delay. It is over `input_latency` when an
    /// uncompensated FX lies upstream.
    pub(super) heard_input: u32,
    /// The compensation delay of the strip's path into the cue buses
    /// (solo, or idle source), in frames. Zero when no output plays a cue
    /// bus. Both cue buses have one alignment.
    pub(super) cue_delay: u32,

    /// Keep the pre-insert signal only when a direct output or a bus with
    /// the pre-insert point needs it.
    pub(super) pre_insert: bool,
    /// True if the strip has a send: it keeps the mute gain of each frame.
    pub(super) sends: bool,
    /// The signals that the strip sums, if it is a bus.
    pub(super) signals: Reads,
    /// The automix group (in [`Layout::automix`]) and member index of a
    /// member channel.
    pub(super) automix: Option<(usize, usize)>,
}

/// One FX instance of a layout.
#[derive(Debug)]
pub(super) struct FxPlan {
    pub(super) id: FxId,
    pub(super) kind: FxKind,
    pub(super) active: bool,
    pub(super) width: Width,
    /// The format of the strip that holds the instance: on a surround bus
    /// it runs one kernel per channel group.
    pub(super) format: BusFormat,
    /// The side-chain key in [`Layout::keys`], if one runs.
    pub(super) key: Option<usize>,
}

impl FxPlan {
    /// True if the instance runs a kernel that can read a side-chain key
    /// and play it to key listen.
    pub(super) fn keyable(&self) -> bool {
        self.active && self.kind.has_kernel() && self.kind.takes_key()
    }
}

/// One side-chain key of a layout (architecture section 5, "Side-chain
/// keys").
#[derive(Debug)]
pub(super) struct KeyPlan {
    /// The keyed instance in [`Layout::fx`].
    pub(super) fx: usize,
    /// The strip index of the keyed strip.
    pub(super) strip: usize,
    /// The strip index of the key strip.
    pub(super) from: usize,
    /// The tap of the key strip.
    pub(super) tap: DirectTap,
    /// The key width: the width of the key strip, stereo for a surround
    /// bus (its fold).
    pub(super) width: Width,
    /// The key compensation delay, in frames: the latency of the audio at
    /// the instance less the latency of the key tap, or 0.
    pub(super) delay: u32,
    /// How late the key is, in frames, when its tap has more latency than
    /// the audio at the instance, or 0.
    pub(super) lag: u32,
}

/// One plug-in rack: a contiguous run of plug-in inserts that run, on one
/// strip, with at least one enabled. A disabled plug-in of the run is a
/// slot that is off (architecture section 5.1).
#[derive(Debug)]
pub(crate) struct RackPlan {
    /// The strip index.
    pub(crate) strip: usize,
    /// The enabled plug-ins in [`Layout::fx`], in insert order.
    pub(crate) fx: Range<usize>,
    /// The plug-in instance IDs, in insert order, the disabled ones
    /// included: the rack's slots and its identity.
    pub(crate) ids: Vec<FxId>,
    /// True for each slot whose plug-in is disabled, in insert order.
    pub(crate) off: Vec<bool>,
    /// The platform of each plug-in, in insert order.
    pub(crate) platforms: Vec<PluginPlatform>,
    /// The sum of the plug-ins' latency reserves, in frames, the disabled
    /// ones included (faults and console features plan, decision 2).
    pub(crate) reserve: u32,
    /// The layer of the strip's task.
    pub(crate) layer: usize,
    /// The least worker window: one block period less the schedule bound
    /// up to the end of `layer`. Admission sets it; until then it is one
    /// block period.
    pub(crate) window: Duration,
    /// The plug-ins with no measured cost, in insert order. Admission sets
    /// it.
    pub(crate) unmeasured: Vec<FxId>,
    /// Where the rack runs, from the host ([`Layout::ask_runtimes`]).
    /// Linux, epoch 0, until the host answers.
    pub(crate) runtime: RackRuntime,
}

impl RackPlan {
    /// The slots that are off, one bit per slot (the first
    /// [`MAX_RACK_PLUGINS`](crate::rack::MAX_RACK_PLUGINS)).
    pub(crate) fn off_mask(&self) -> u8 {
        (0..u8::BITS)
            .zip(&self.off)
            .filter(|(_, off)| **off)
            .fold(0, |mask, (bit, _)| mask | 1 << bit)
    }

    /// The worker processes of the rack: on Linux one per run of plug-ins
    /// of one platform (the disabled ones included: a worker keeps them
    /// loaded), in the VM one, with no runtime none.
    pub(crate) fn segments(&self) -> usize {
        match self.runtime.kind {
            RuntimeKind::Linux => {
                1 + self
                    .platforms
                    .windows(2)
                    .filter(|pair| pair[0] != pair[1])
                    .count()
            }
            RuntimeKind::Vm => 1,
            RuntimeKind::None(_) => 0,
        }
    }
}

/// One source of a bus: a strip that has a send to the bus.
#[derive(Debug)]
pub(super) struct SourcePlan {
    /// The strip index of the sending strip.
    pub(super) from: usize,
    /// The receiving bus.
    pub(super) bus: BusId,
    /// The strip index of the receiving bus.
    pub(super) to: usize,
    /// The compensation delay, in frames, so that all sources of the bus
    /// arrive aligned.
    pub(super) delay: u32,
    /// The compensation delay of a pre-fader tap, in frames. It is longer
    /// than `delay` when the bus takes pre-fader sources before the
    /// inserts: that tap has no insert latency.
    pub(super) pre_delay: u32,
    /// True if a pre-fader tap is the pre-insert tap.
    pub(super) pre_insert: bool,
    /// True if the source reads the pre-insert tap now: its send uses the
    /// pre-fader tap and `pre_insert` is true.
    pub(super) before_inserts: bool,
}

impl SourcePlan {
    /// The frames that the source's delay must hold.
    pub(super) fn capacity(&self) -> u32 {
        self.delay.max(self.pre_delay)
    }
}

/// One output alignment group (architecture section 5, "Alignment
/// groups").
#[derive(Debug)]
pub(super) struct GroupPlan {
    /// The group, or `None` for the default group.
    pub(super) id: Option<AlignmentGroupId>,
    /// The fixed latency in frames (one block and the path), if set.
    pub(super) fixed: Option<u32>,
    /// The compensated path latency that the group's outputs play at, in
    /// frames: the longest path of the group, or the fixed latency less one
    /// block if that is longer.
    pub(super) latency: u32,
    /// True if the longest path is over the fixed latency.
    pub(super) over: bool,
}

/// One output patch entry, clipped to the I/O outputs.
#[derive(Debug)]
pub(super) struct OutputPlan {
    /// The signal of this output.
    pub(super) source: OutputSignal,
    /// The stable source identity for state carry-over.
    pub(super) origin: OutputSource,
    /// The output compensation delay. A cue output uses zero: the cue bus
    /// compensates each of its sources.
    pub(super) delay: u32,
    /// The alignment group in [`Layout::groups`].
    pub(super) group: usize,
    /// The first output channel.
    pub(super) first: usize,
    /// The output channels that the entry writes.
    pub(super) channels: usize,
}

/// A cue bus of a layout: its idle source and its external input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CuePlan {
    /// The strip index of the idle source, if it is a bus.
    pub(super) idle: Option<usize>,
    /// The first I/O input of the external input, if it is set and both
    /// inputs are in the I/O.
    pub(super) external: Option<usize>,
}

/// The compiled source of an output patch entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OutputSignal {
    Bus(usize),
    Cue(CueId),
    Direct {
        channel: usize,
        tap: DirectTap,
    },
    /// A tie line from this I/O input.
    Tie(usize),
}

impl OutputSignal {
    /// The latency that alignment counts at the tapped signal: a
    /// pre-insert tap has no insert latency. A tie line has none.
    fn latency(self, strips: &[StripPlan]) -> u32 {
        match self {
            Self::Cue(_) | Self::Tie(_) => 0,
            Self::Direct {
                channel,
                tap: DirectTap::PreInsert,
            } => strips[channel].input_latency,
            Self::Bus(strip) | Self::Direct { channel: strip, .. } => strips[strip].aligned,
        }
    }
}

/// What one task does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Job {
    /// The channels with these strip indices.
    Channels(Range<usize>),
    /// The channels with these strip indices, which have the same width and
    /// the same kinds of inserts, side by side ([`Layout::batched`]).
    Batch(Vec<usize>),
    /// The bus with this strip index.
    Bus(usize),
    /// The generator and talkback: one task of the first layer.
    Signals,
    /// A cue bus.
    Cue(CueId),
    /// The output patch entries with these indices that are not cue entries.
    Outputs(Range<usize>),
    /// The members of the automix group with this index in
    /// [`Layout::automix`]. One task: the group's pass needs every
    /// member's detector of the block, and each member's gain comes before
    /// the rest of its strip, so a split would add two barriers per
    /// automix level and change the costs that admission prices.
    Automix(usize),
}

/// What a parameter slot controls. Indices are strip, FX or source indices
/// of the layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Source(usize),
    Trim(usize),
    /// Strip index and side (0 left or mono, 1 right).
    Invert(usize, usize),
    /// The channel alignment or the bus delay.
    Delay(usize),
    StereoMode(usize),
    StereoWidth(usize),
    Mute(usize),
    Fader(usize),
    Pan(usize),
    FollowPan(usize),
    SendLevel(usize),
    SendPan(usize),
    SendTap(usize),
    SendOn(usize),
    /// A position value of a channel (a [`ChannelParam`] of the position):
    /// the sends of the channel to surround buses with follow pan read it.
    Position(usize, ChannelParam),
    /// A position value of a send's own position.
    SendPosition(usize, ChannelParam),
    /// The LFE level of a send.
    SendLfe(usize),
    Fx(usize, ParamId),
    Bypass(usize),
    /// The solo of the strip at this index on a cue bus.
    Solo(CueId, usize),
    CueLevel(CueId),
    /// A monitor value of a cue bus.
    Cue(CueId, CueParam),
    Generator(GeneratorParam),
    Talkback(TalkbackParam),
    /// A value of the automix group with this index.
    AutomixGroup(usize, AutomixGroupParam),
    /// A value of the automix member at this strip index.
    AutomixMember(usize, AutomixMemberParam),
    /// A value of the preamp model of the channel at this strip index.
    Preamp(usize, ParamId),
}

impl Layout {
    /// Lays out `show` for `config`.
    ///
    /// The show has passed [`Show::validate`] (so the bus graph has no
    /// cycle). Layout does not check engine limits: [`crate::cost::admit`]
    /// does. Channels whose patched input lies outside `config.io` read
    /// silence; outputs outside it are not written.
    ///
    /// Latency compensation covers the fixed FX latency of each path
    /// (`FxKind::latency`, also when an insert is bypassed), and one block
    /// plus the reserve of each plug-in rack, so every output plays at the
    /// latency of its alignment group ([`GroupPlan`]). It does not
    /// cover the alignment delay of a channel or the delay of a bus: they
    /// are the operator's offset; nor the latency of an uncompensated FX.
    /// A bus source is aligned at the tap that its send uses now.
    /// Kinds outside `supported` are pass-through placeholders with no
    /// latency or DSP cost. A disabled FX instance is not in the layout:
    /// its position is empty; a disabled plug-in stays in its rack as a
    /// slot that is off ([`RackPlan::off`]).
    #[allow(clippy::too_many_lines, reason = "one call per layout step, in order")]
    pub fn new(show: &Show, config: PlanConfig, supported: crate::FxKinds) -> Self {
        let channels = show.channels.len();
        let views: Vec<_> = show.strips().collect();
        let index: HashMap<StripRef, usize> = views
            .iter()
            .enumerate()
            .map(|(i, view)| (view.strip_ref(), i))
            .collect();

        let (mut strips, mut fx, mut racks) = strip_plans(show, config, supported);
        let automix = if supported.runs_automix() {
            automix_plans(show, &index, &mut strips)
        } else {
            Vec::new()
        };

        // The sources of each bus, in strip order, and true for a source
        // that the bus takes before the sending strip's inserts now.
        let mut feeds = vec![Vec::new(); views.len()];
        let mut taps = vec![Vec::new(); views.len()];
        for (from, view) in views.iter().enumerate() {
            for send in view.sends() {
                if let Some(&to) = index.get(&StripRef::Bus(send.bus)) {
                    let before_inserts = show.buses[to - channels].pre_point
                        == PreFaderPoint::BeforeInserts
                        && send.tap == Tap::PreFader;
                    feeds[to].push(from);
                    taps[to].push((from, before_inserts));
                }
            }
        }
        let mut depth = vec![0; views.len()];
        let mut arrival = vec![0; views.len()];
        for bus in channels..views.len() {
            visit(bus, &taps, channels, &mut strips, &mut depth, &mut arrival);
        }
        let keys = key_plans(show, config, &index, &mut strips, &mut fx, &racks);
        let mut level = levels(channels, &feeds, &keys, &automix);

        let (sources, source_index) = source_plans(show, channels, &taps, &arrival, &mut strips);
        let outgoing = outgoing(&sources, &mut strips);

        let mut outputs = patch(show, config, &index, &mut strips);
        let cues = CueId::ALL.map(|cue| {
            let bus = show.cue_bus(cue);
            let inputs = usize::from(config.io.inputs);
            (outputs
                .iter()
                .any(|output| output.source == OutputSignal::Cue(cue)))
            .then(|| CuePlan {
                idle: match bus.idle {
                    CueSource::Bus(id) => index.get(&StripRef::Bus(id)).copied(),
                    CueSource::Silent => None,
                },
                external: (bus.external.map(|input| usize::from(input.0)))
                    .filter(|first| first + 2 <= inputs),
            })
        });
        let mut groups = group_plans(show, config);
        let latency = compensate_outputs(&mut outputs, &mut strips, &mut groups, config);
        let signals = signal_plans(show, config, &index, &mut strips);

        let fx_index = fx.iter().enumerate().map(|(i, f)| (f.id, i)).collect();
        let (slots, targets, values) = slot_table(
            show,
            &index,
            &fx_index,
            &source_index,
            (&strips, &automix, cues),
        );

        let plans = Plans {
            strips: &strips,
            fx: &fx,
            racks: &racks,
            sources: &sources,
            keys: &keys,
            outputs: &outputs,
            signals: &signals,
            automix: &automix,
            rate: config.rate,
            block: u32::from(config.block.get()),
        };
        let model = CostModel::estimate(config.rate, config.block);
        let weight = |job: &Job| model.task_ns(&job_cost(job, &plans, cues));
        // A plain mono channel: its strip and its input copy.
        let plain =
            (model.op_ns(Op::Strip(Width::Mono))).saturating_add(model.op_ns(Op::IoChannel));
        let budget = plain.saturating_mul(u64::try_from(BATCH_CHANNELS).unwrap_or(u64::MAX));
        spread(channels, &feeds, &keys, &strips, &mut level, |bus| {
            weight(&Job::Bus(bus))
        });
        let layers = layers(
            channels,
            &level,
            signals.runs(),
            cues,
            &outputs,
            &automix,
            weight,
            budget,
        );
        let mut costs: Vec<Vec<TaskCost>> = (layers.iter())
            .map(|layer| (layer.iter().map(|job| job_cost(job, &plans, cues))).collect())
            .collect();
        costs.push(vec![assembly_cost(&outputs)]);
        set_rack_layers(&layers, &automix, &mut racks);

        Self {
            config,
            costs,
            latency,
            channels,
            strips,
            fx,
            racks,
            vm_ports: 0,
            sources,
            outgoing,
            keys,
            outputs,
            groups,
            cues,
            signals,

            automix,
            layers,
            slots,
            targets,
            shown: values.clone(),
            values,
        }
    }

    /// The layout for `workers`, the admitted count. For one worker, the
    /// channels of a layer that run the same inserts move into tasks of
    /// [`Job::Batch`], up to [`LANES`] signals each: their EQs, gates and
    /// compressors then run side by side in SIMD lanes, with the same bits.
    /// A channel with a plug-in rack or in an automix group stays as it is.
    ///
    /// The work of a layer stays the same for admission, but its largest
    /// task grows. The schedule bound of one worker does not depend on that
    /// task; the bound of more workers does. So more workers keep the
    /// layout that admission saw.
    pub(super) fn batched(mut self, workers: usize) -> Self {
        if workers > 1 {
            return self;
        }
        let mut layers = std::mem::take(&mut self.layers);
        for jobs in &mut layers {
            let mut groups: Vec<Vec<usize>> = Vec::new();
            for job in &*jobs {
                let Job::Channels(range) = job else { continue };
                for channel in range.clone().filter(|&channel| self.has_batch(channel)) {
                    let lanes = self.strips[channel].width.channels();
                    let open = groups.iter_mut().find(|group| {
                        (group.len() + 1) * lanes <= LANES && self.run_alike(group[0], channel)
                    });
                    match open {
                        Some(group) => group.push(channel),
                        None => groups.push(vec![channel]),
                    }
                }
            }
            groups.retain(|group| {
                group.len() * self.strips[group[0]].width.channels() >= FEWEST_LANES
            });
            if groups.is_empty() {
                continue;
            }
            let batched = |channel: &usize| groups.iter().any(|group| group.contains(channel));
            let mut rest = Vec::new();
            for job in jobs.drain(..) {
                match job {
                    Job::Channels(range) => rest.extend(
                        range
                            .filter(|channel| !batched(channel))
                            .map(|channel| Job::Channels(channel..channel + 1)),
                    ),
                    job => rest.push(job),
                }
            }
            rest.extend(groups.into_iter().map(Job::Batch));
            *jobs = rest;
        }
        let plans = Plans {
            strips: &self.strips,
            fx: &self.fx,
            racks: &self.racks,
            sources: &self.sources,
            keys: &self.keys,
            outputs: &self.outputs,
            signals: &self.signals,
            automix: &self.automix,
            rate: self.config.rate,
            block: u32::from(self.config.block.get()),
        };
        for (costs, jobs) in self.costs.iter_mut().zip(&layers) {
            *costs = (jobs.iter())
                .map(|job| job_cost(job, &plans, self.cues))
                .collect();
        }
        self.layers = layers;
        self
    }

    /// True if the channel at `strip` has an insert that can run in a batch,
    /// and no rack.
    fn has_batch(&self, strip: usize) -> bool {
        let plan = &self.strips[strip];
        plan.racks.is_empty()
            && (self.fx[plan.inserts.clone()].iter()).any(|fx| fx.active && batches(fx.kind))
    }

    /// True if the strips at `a` and `b` have the same width and the same
    /// kinds of inserts, in the same order.
    fn run_alike(&self, a: usize, b: usize) -> bool {
        let kinds = |strip: usize| {
            let inserts = self.strips[strip].inserts.clone();
            self.fx[inserts].iter().map(|fx| (fx.kind, fx.active))
        };
        self.strips[a].width == self.strips[b].width && kinds(a).eq(kinds(b))
    }

    /// Asks `host` where each rack runs ([`RackHost::runtime`]) and how
    /// many VM ports are live ([`RackHost::live_vm_ports`]), for
    /// admission. `show` is the show of [`Layout::new`]. Call it before
    /// admission.
    pub(crate) fn ask_runtimes(&mut self, show: &Show, host: &mut dyn RackHost) {
        for rack in &mut self.racks {
            let key = RackKey {
                strip: self.strips[rack.strip].strip,
                fx: rack.ids.clone(),
            };
            let plugins: Vec<PluginRef> = (rack.ids.iter())
                .filter_map(|id| show.fx(*id).ok()?.plugin.as_deref())
                .map(|data| data.plugin.clone())
                .collect();
            rack.runtime = host.runtime(&key, self.strips[rack.strip].width, &plugins);
        }
        self.vm_ports = host.live_vm_ports();
    }

    /// Sets the value that the plan installs for the slot of `target`,
    /// if the layout has one: a value that acts now in place of the show's
    /// (a ramp, a glide or a mute hold).
    pub(crate) fn set_value(&mut self, target: &ParamRef, value: ParamValue) {
        let slot = self.slots.get(target).map(|slot| slot.0 as usize);
        if let Some(installed) = slot.and_then(|slot| self.values.get_mut(slot)) {
            *installed = value;
        }
    }

    /// The facts that the layout was made for.
    pub fn config(&self) -> &PlanConfig {
        &self.config
    }

    /// The cost items of each task, by layer then task index: the layers
    /// and tasks of the plan, then one last layer with one task, the output
    /// assembly that the lead runs after the pool
    /// ([`Plan::output`](super::Plan::output)). Admission prices them; it
    /// also adds a barrier for the assembly, which is conservative.
    pub fn costs(&self) -> &[Vec<TaskCost>] {
        &self.costs
    }

    /// The side-chain keys that arrive late, with their lag in frames, in
    /// key order (architecture section 5, "Side-chain keys").
    pub fn key_lags(&self) -> impl Iterator<Item = (FxId, u32)> + '_ {
        (self.keys.iter())
            .filter(|key| key.lag > 0)
            .map(|key| (self.fx[key.fx].id, key.lag))
    }

    /// The largest compensated path latency of the alignment groups, in
    /// frames ([`Plan::group_latencies`](super::Plan::group_latencies)).
    /// The declared engine latency is one block plus this.
    pub fn latency(&self) -> u32 {
        self.latency
    }

    /// Folds dim on talkback into the dim of `talker`, the cue bus of the
    /// client that holds talkback on, in place of Cue A. `show` is the show
    /// of [`Layout::new`]. The engine calls it before [`Plan::build`].
    ///
    /// [`Plan::build`]: super::Plan::build
    pub fn set_talker(&mut self, show: &Show, talker: CueId) {
        for (target, value) in self.targets.iter().zip(&mut self.values) {
            if let Target::Cue(cue, CueParam::Dim) = *target {
                *value = ParamValue::Switch(show.acting_dim(cue, talker));
            }
        }
    }
}

/// The strips, their insert ranges (including placeholders) and their
/// racks. A disabled instance is left out, as an empty position, except a
/// disabled plug-in that runs: it stays in its run as a slot that is off. A
/// rack is each contiguous run of plug-ins that run, with at least one
/// enabled; empty positions (also those of disabled instances) do not split
/// a run, a placeholder does. It has one block of latency plus the reserve
/// of every plug-in of the run, the disabled ones included, so a disable or
/// an enable in a running rack moves no latency (the faults and console
/// features plan, decision 2).
///
/// The aligned latency of a strip leaves out the latency of each
/// uncompensated instance; in a rack, the reserve of each uncompensated
/// plug-in, and the rack's block only when every plug-in of the rack is
/// uncompensated. A disabled plug-in of a rack counts here as an enabled
/// one.
fn strip_plans(
    show: &Show,
    config: PlanConfig,
    supported: crate::FxKinds,
) -> (Vec<StripPlan>, Vec<FxPlan>, Vec<RackPlan>) {
    let mut fx = Vec::new();
    let mut racks: Vec<RackPlan> = Vec::new();
    let mut strips: Vec<StripPlan> = Vec::with_capacity(show.channels.len() + show.buses.len());
    for view in show.strips() {
        let start = fx.len();
        let first_rack = racks.len();
        let strip = strips.len();
        // A channel's preamp model is before its pre-insert tap: its
        // latency is the channel's input latency.
        let input = match view.strip_ref() {
            StripRef::Channel(id) if show.channel(id).is_ok_and(Channel::preamp_model_on) => {
                PreampModel::LATENCY
            }
            _ => 0,
        };
        let mut latency = input;
        let mut excluded = 0_u32;
        let mut run = Run::default();
        for instance in (view.inserts().iter().flatten()).filter_map(|id| show.fx(*id).ok()) {
            // A plug-in on a surround bus is a placeholder: the worker ABI
            // has two channels (decision 8).
            let active = match instance.plugin.as_deref() {
                Some(data) => {
                    supported.runs_plugins(data.plugin.platform) && !view.format().is_surround()
                }
                None => supported.contains(instance.kind),
            };
            let plugin = instance.plugin.as_deref().filter(|_| active);
            if instance.disabled {
                if let Some(plugin) = plugin {
                    run.push(instance, plugin, None);
                }
                continue;
            }
            let index = fx.len();
            fx.push(FxPlan {
                id: instance.id,
                kind: instance.kind,
                active,
                width: instance.width,
                format: view.format(),
                key: None,
            });
            if let Some(plugin) = plugin {
                run.push(instance, plugin, Some(index));
                continue;
            }
            let (rack, left_out) = run.close(strip, config, &mut racks);
            latency += rack;
            excluded += left_out;
            if active {
                latency += instance.kind.latency(config.rate);
                if instance.uncompensated {
                    excluded += instance.kind.latency(config.rate);
                }
            }
        }
        let (rack, left_out) = run.close(strip, config, &mut racks);
        latency += rack;
        excluded += left_out;
        strips.push(StripPlan {
            strip: view.strip_ref(),
            width: view.width(),
            format: view.format(),
            inserts: start..fx.len(),
            racks: first_rack..racks.len(),
            sources: 0..0,
            outgoing: 0..0,
            inputs: [None; 2],
            latency,
            aligned: latency - excluded,
            input_latency: input,
            heard_input: input,
            cue_delay: 0,
            pre_insert: false,
            sends: !view.sends().is_empty(),
            signals: Reads::default(),
            automix: None,
        });
    }

    (strips, fx, racks)
}

/// The open run of plug-ins of a strip while [`strip_plans`] reads its
/// inserts.
#[derive(Debug, Default)]
struct Run {
    /// The enabled plug-ins in [`Layout::fx`], if any.
    fx: Option<Range<usize>>,
    ids: Vec<FxId>,
    off: Vec<bool>,
    platforms: Vec<PluginPlatform>,
    reserve: u32,
    /// The reserve of the uncompensated plug-ins.
    excluded: u32,
    /// True while every plug-in of the run is uncompensated.
    uncompensated: bool,
}

impl Run {
    /// Adds a plug-in: enabled at `index` of [`Layout::fx`], or disabled
    /// with `None`.
    fn push(&mut self, instance: &FxInstance, plugin: &PluginFx, index: Option<usize>) {
        if self.ids.is_empty() {
            self.uncompensated = true;
        }
        if let Some(index) = index {
            let first = self.fx.as_ref().map_or(index, |fx| fx.start);
            self.fx = Some(first..index + 1);
        }
        self.ids.push(instance.id);
        self.off.push(index.is_none());
        self.platforms.push(plugin.plugin.platform);
        self.reserve = self.reserve.saturating_add(plugin.reserve);
        if instance.uncompensated {
            self.excluded = self.excluded.saturating_add(plugin.reserve);
        }
        self.uncompensated &= instance.uncompensated;
    }

    /// Ends the run. With an enabled plug-in it is a rack of `strip`:
    /// returns its latency (one block plus the reserve) and the part of it
    /// that alignment leaves out. A run with none is no rack.
    fn close(&mut self, strip: usize, config: PlanConfig, racks: &mut Vec<RackPlan>) -> (u32, u32) {
        let run = std::mem::take(self);
        let Some(fx) = run.fx else {
            return (0, 0);
        };
        let latency = u32::from(config.block.get()).saturating_add(run.reserve);
        let excluded = if run.uncompensated {
            latency
        } else {
            run.excluded
        };
        racks.push(RackPlan {
            strip,
            fx,
            ids: run.ids,
            off: run.off,
            platforms: run.platforms,
            reserve: run.reserve,
            layer: 0,
            window: config.period(),
            unmeasured: Vec::new(),
            runtime: RackRuntime::LINUX,
        });
        (latency, excluded)
    }
}

/// The index of a source side in [`StripPlan::inputs`].
pub(super) const fn side_index(side: SourceSide) -> usize {
    match side {
        SourceSide::A => 0,
        SourceSide::B => 1,
    }
}

/// Sets the depth and arrival latency of `bus`, after every bus that feeds
/// it, and adds the arrival latency to the bus's own latency. Depth 1 is a
/// bus fed by channels only, or by nothing. `feeds` holds the sources of
/// each bus, with true for a source that the bus takes before the sending
/// strip's inserts: its latency is that of the strip's pre-insert tap.
///
/// The aligned arrival is the latest aligned latency of the sources. Each
/// source is delayed to it, so it really arrives as late as it is over
/// its aligned latency (uncompensated FX upstream): the real arrival
/// ([`StripPlan::heard_input`]) is the latest of those, and the bus's real
/// latency grows by it. So the real latency carries through a chain of
/// buses of any depth apart from the aligned one.
fn visit(
    bus: usize,
    feeds: &[Vec<(usize, bool)>],
    channels: usize,
    strips: &mut [StripPlan],
    depth: &mut [usize],
    arrival: &mut [u32],
) {
    if depth[bus] != 0 {
        return;
    }
    // Provisional: stops the search if an invalid show has a cycle.
    depth[bus] = 1;
    let mut level = 1;
    let mut latest = 0;
    let mut late = 0;
    for &(from, before_inserts) in &feeds[bus] {
        if from >= channels {
            visit(from, feeds, channels, strips, depth, arrival);
            level = level.max(depth[from] + 1);
        }
        let strip = &strips[from];
        let (aligned, heard) = if before_inserts {
            (strip.input_latency, strip.heard_input)
        } else {
            (strip.aligned, strip.latency)
        };
        latest = latest.max(aligned);
        late = late.max(heard.saturating_sub(aligned));
    }
    depth[bus] = level;
    arrival[bus] = latest;
    strips[bus].latency += latest + late;
    strips[bus].aligned += latest;
    strips[bus].input_latency = latest;
    strips[bus].heard_input = latest + late;
}

/// The sources of every bus, by bus then in source order, and their index
/// by (sending strip, bus). `taps` holds the sources of each bus with true
/// for a source that reads the pre-insert tap now; `arrival` the arrival
/// latency of each bus.
///
/// The arrival latency of a bus is that of its latest source at the tap
/// that the source uses now. A pre-insert tap has the strip's input
/// latency. Each source keeps the delay of both of its taps; a tap that is
/// later than the arrival gets no delay. A tap change that moves the send
/// in time makes a new plan
/// ([`Plan::tap_moves_alignment`](super::Plan::tap_moves_alignment)).
fn source_plans(
    show: &Show,
    channels: usize,
    taps: &[Vec<(usize, bool)>],
    arrival: &[u32],
    strips: &mut [StripPlan],
) -> (Vec<SourcePlan>, HashMap<(StripRef, BusId), usize>) {
    let mut sources = Vec::new();
    let mut source_index = HashMap::new();
    for (bus, plan) in show.buses.iter().zip(channels..) {
        let start = sources.len();
        let pre_insert = bus.pre_point == PreFaderPoint::BeforeInserts;
        for &(from, before_inserts) in &taps[plan] {
            source_index.insert((strips[from].strip, bus.id), sources.len());
            let pre_latency = if pre_insert {
                strips[from].pre_insert = true;
                strips[from].input_latency
            } else {
                strips[from].aligned
            };
            sources.push(SourcePlan {
                from,
                bus: bus.id,
                to: plan,
                delay: arrival[plan].saturating_sub(strips[from].aligned),
                pre_delay: arrival[plan].saturating_sub(pre_latency),
                pre_insert,
                before_inserts,
            });
        }
        strips[plan].sources = start..sources.len();
    }
    (sources, source_index)
}

/// The source indices by sending strip, each strip's in source order, and
/// the range of each strip in it ([`StripPlan::outgoing`]): so a change of
/// a channel's pan reaches its own sends without a search of every source.
fn outgoing(sources: &[SourcePlan], strips: &mut [StripPlan]) -> Vec<usize> {
    let mut outgoing: Vec<usize> = (0..sources.len()).collect();
    outgoing.sort_by_key(|&source| sources[source].from);
    let mut start = 0;
    for (index, strip) in strips.iter_mut().enumerate() {
        let sends = (outgoing[start..].iter())
            .take_while(|&&source| sources[source].from == index)
            .count();
        strip.outgoing = start..start + sends;
        start += sends;
    }
    outgoing
}

/// Sets the layer of each rack: the layer of its strip's task.
fn set_rack_layers(layers: &[Vec<Job>], automix: &[AutomixPlan], racks: &mut [RackPlan]) {
    for (layer, jobs) in layers.iter().enumerate() {
        for job in jobs {
            let runs = |strip: usize| match job {
                Job::Channels(range) => range.contains(&strip),
                Job::Batch(channels) => channels.contains(&strip),
                Job::Bus(bus) => *bus == strip,
                Job::Automix(group) => automix[*group].members.contains(&strip),
                Job::Signals | Job::Cue(_) | Job::Outputs(_) => false,
            };
            for rack in racks.iter_mut().filter(|rack| runs(rack.strip)) {
                rack.layer = layer;
            }
        }
    }
}

/// The side-chain keys that run, by keyed strip then insert order. A key
/// runs on an active kernel of a kind that takes a key, from a strip of the
/// plan. Each gets the delay that aligns its tap with the audio at the
/// instance, or the lag of a tap that is later than the audio. Both sides
/// count their real latency, uncompensated FX included. A key from
/// the pre-insert tap makes the key strip keep that tap.
fn key_plans(
    show: &Show,
    config: PlanConfig,
    index: &HashMap<StripRef, usize>,
    strips: &mut [StripPlan],
    fx: &mut [FxPlan],
    racks: &[RackPlan],
) -> Vec<KeyPlan> {
    let mut keys = Vec::new();
    for strip in 0..strips.len() {
        let inserts = strips[strip].inserts.clone();
        for position in inserts.clone() {
            let plan = &fx[position];
            let Some(source) = (plan.keyable())
                .then(|| show.fx(plan.id).ok()?.key)
                .flatten()
            else {
                continue;
            };
            let Some(&from) = index.get(&source.strip) else {
                continue;
            };
            // The real latency of the audio at the instance: the strip
            // input, the kernels and the racks before it.
            let kernels: u32 = (fx[inserts.start..position].iter())
                .filter(|before| before.active && before.kind.has_kernel())
                .map(|before| before.kind.latency(config.rate))
                .sum();
            let rack_latency: u32 = (racks[strips[strip].racks.clone()].iter())
                .filter(|rack| rack.fx.end <= position)
                .map(|rack| u32::from(config.block.get()).saturating_add(rack.reserve))
                .sum();
            let audio = strips[strip].heard_input + kernels + rack_latency;
            let tap = match source.tap {
                DirectTap::PreInsert => {
                    strips[from].pre_insert = true;
                    strips[from].heard_input
                }
                DirectTap::PreFader | DirectTap::PostFader => strips[from].latency,
            };
            fx[position].key = Some(keys.len());
            keys.push(KeyPlan {
                fx: position,
                strip,
                from,
                tap: source.tap,
                width: strips[from].width,
                delay: audio.saturating_sub(tap),
                lag: tap.saturating_sub(audio),
            });
        }
    }
    keys
}

/// The level of each strip: its layer before empty levels are dropped. A
/// channel is at level 0, a bus at level 1 or more and after each strip
/// that sends to it, and a strip with a keyed instance after each key
/// strip other than itself. The members of an automix group run in one
/// task, so each comes after every strip that any member comes after: they
/// share a level. The show has no cycle through sends, keys and automix
/// groups.
fn levels(
    channels: usize,
    feeds: &[Vec<usize>],
    keys: &[KeyPlan],
    automix: &[AutomixPlan],
) -> Vec<usize> {
    let mut before = feeds.to_vec();
    for key in keys.iter().filter(|key| key.strip != key.from) {
        before[key.strip].push(key.from);
    }
    for group in automix {
        let shared: Vec<usize> = (group.members.iter())
            .flat_map(|&member| before[member].clone())
            .filter(|strip| !group.members.contains(strip))
            .collect();
        for &member in &group.members {
            before[member].clone_from(&shared);
        }
    }
    let mut level = vec![None; feeds.len()];
    for strip in 0..feeds.len() {
        strip_level(strip, channels, &before, &mut level);
    }
    level.into_iter().map(|level| level.unwrap_or(0)).collect()
}

/// Moves buses that can wait into a later level that one heavy bus fills
/// almost alone (the main bus, after its FX returns), so that the other
/// workers have work beside it. `level` holds the first level of each strip;
/// a bus stays before every strip that reads it. A bus with a rack stays
/// too: a later level leaves its plug-ins less time.
///
/// A level takes buses that weigh at most as much as its heaviest one, and
/// at most [`SPREAD_WORKERS`] times that in total. So its longest task, the
/// total work and with them the schedule bound of admission do not grow.
fn spread(
    channels: usize,
    feeds: &[Vec<usize>],
    keys: &[KeyPlan],
    strips: &[StripPlan],
    level: &mut [usize],
    weight: impl Fn(usize) -> u64,
) {
    let deepest = level.iter().copied().max().unwrap_or(0);
    let mut loads = vec![(0_u64, 0_u64); deepest + 1];
    let mut last = vec![deepest; level.len()];
    // The level of a channel does not move: its key strips stay before it.
    for key in keys.iter().filter(|key| key.strip < channels) {
        last[key.from] = last[key.from].min(level[key.strip].saturating_sub(1));
    }
    let mut buses: Vec<(usize, u64)> = (channels..level.len())
        .map(|bus| (bus, weight(bus)))
        .collect();
    for &(bus, cost) in &buses {
        let (total, largest) = &mut loads[level[bus]];
        *total = total.saturating_add(cost);
        *largest = cost.max(*largest);
    }
    // The readers of a bus first: their level is final when it comes.
    buses.sort_by_key(|&(bus, _)| std::cmp::Reverse(level[bus]));
    for (bus, cost) in buses {
        let from = level[bus];
        let room = |to: &usize| {
            let (total, largest) = loads[*to];
            let room = (largest.saturating_mul(SPREAD_WORKERS)).saturating_sub(total);
            (cost <= largest && cost <= room).then_some(room)
        };
        let to = (from + 1..=last[bus])
            .filter(|to| room(to).is_some())
            .max_by_key(|to| room(to));
        if let Some(to) = to
            && strips[bus].racks.is_empty()
        {
            level[bus] = to;
            loads[from].0 = loads[from].0.saturating_sub(cost);
            loads[to].0 = loads[to].0.saturating_add(cost);
        }
        let sources = feeds[bus].iter().copied();
        let keyed = (keys.iter()).filter(|key| key.strip == bus && key.from != bus);
        for before in sources.chain(keyed.map(|key| key.from)) {
            last[before] = last[before].min(level[bus].saturating_sub(1));
        }
    }
}

/// Sets the level of `strip` after the strips before it. A provisional
/// level stops the search if an invalid show has a cycle.
fn strip_level(strip: usize, channels: usize, before: &[Vec<usize>], level: &mut [Option<usize>]) {
    if level[strip].is_some() {
        return;
    }
    let base = usize::from(strip >= channels);
    level[strip] = Some(base);
    let mut highest = base;
    for &from in &before[strip] {
        strip_level(from, channels, before, level);
        highest = highest.max(level[from].unwrap_or(0) + 1);
    }
    level[strip] = Some(highest);
}

/// Sets the patched inputs of each channel and returns the output patch.
/// Patch entries that do not fit in `config.io` are left out.
fn patch(
    show: &Show,
    config: PlanConfig,
    index: &HashMap<StripRef, usize>,
    strips: &mut [StripPlan],
) -> Vec<OutputPlan> {
    let io_inputs = usize::from(config.io.inputs);
    for patch in &show.patch.inputs {
        let Some(&i) = index.get(&StripRef::Channel(patch.channel)) else {
            continue;
        };
        let first = usize::from(patch.input.0);
        if first + strips[i].format.channels() <= io_inputs {
            strips[i].inputs[side_index(patch.side)] = Some(first);
        }
    }
    let io_outputs = usize::from(config.io.outputs);
    let group = |id: Option<AlignmentGroupId>| {
        id.and_then(|id| show.patch.groups.iter().position(|group| group.id == id))
            .map_or(0, |index| index + 1)
    };
    (show.patch.outputs.iter())
        .filter_map(|patch| {
            let (source, format) = match patch.source {
                OutputSource::Bus(id) => {
                    let i = *index.get(&StripRef::Bus(id))?;
                    (OutputSignal::Bus(i), strips[i].format)
                }
                OutputSource::Cue(cue) => (OutputSignal::Cue(cue), BusFormat::Stereo),
                OutputSource::Direct { channel, tap } => {
                    let i = *index.get(&StripRef::Channel(channel))?;
                    (OutputSignal::Direct { channel: i, tap }, strips[i].format)
                }
                OutputSource::Tie(input) => {
                    let input = usize::from(input.0);
                    if input >= io_inputs {
                        return None;
                    }
                    (OutputSignal::Tie(input), BusFormat::Mono)
                }
            };
            let first = usize::from(patch.output.0);
            let channels = format.channels().min(io_outputs.saturating_sub(first));
            if channels > 0
                && let OutputSignal::Direct {
                    channel,
                    tap: DirectTap::PreInsert,
                } = source
            {
                strips[channel].pre_insert = true;
            }
            (channels > 0).then_some(OutputPlan {
                source,
                origin: patch.source,
                delay: 0,
                group: group(patch.group),
                first,
                channels,
            })
        })
        .collect()
}

/// The alignment groups of `show`: the default group, then the show's
/// groups in order, with their fixed latency in frames (rounded up).
fn group_plans(show: &Show, config: PlanConfig) -> Vec<GroupPlan> {
    let frames = |us: u32| {
        let frames = (u64::from(us) * u64::from(config.rate.hz())).div_ceil(1_000_000);
        u32::try_from(frames).unwrap_or(u32::MAX)
    };
    let group = |id, fixed: Option<u32>| GroupPlan {
        id,
        fixed: fixed.map(frames),
        latency: 0,
        over: false,
    };
    std::iter::once(group(None, show.patch.default_fixed_us))
        .chain((show.patch.groups.iter()).map(|g| group(Some(g.id), g.fixed_us)))
        .collect()
}

/// Delays every output path to the latency of its alignment group and
/// returns the largest group latency. A group plays at its longest path,
/// or at its fixed latency less one block if that is longer. Bus and
/// direct outputs delay their tapped signal; a tie line has no delay and
/// does not count in its group. If an output plays a cue
/// bus, the paths of its group include every strip, and the cue bus delays
/// each of its sources ([`StripPlan::cue_delay`]), so the cue output needs
/// no delay. The cue buses have one alignment: every group with an output
/// of Cue A or Cue B plays at the largest latency of those groups.
fn compensate_outputs(
    outputs: &mut [OutputPlan],
    strips: &mut [StripPlan],
    groups: &mut [GroupPlan],
    config: PlanConfig,
) -> u32 {
    let block = u32::from(config.block.get());
    let mut cue = vec![false; groups.len()];
    let mut longest = vec![0; groups.len()];
    // A tie line is outside compensation: it neither sets nor follows the
    // latency of its group.
    for output in outputs
        .iter()
        .filter(|output| !matches!(output.source, OutputSignal::Tie(_)))
    {
        longest[output.group] = longest[output.group].max(output.source.latency(strips));
        cue[output.group] |= matches!(output.source, OutputSignal::Cue(_));
    }
    let strip_latency = strips.iter().map(|strip| strip.aligned).max().unwrap_or(0);
    for (index, group) in groups.iter_mut().enumerate() {
        if cue[index] {
            longest[index] = longest[index].max(strip_latency);
        }
        let fixed = group.fixed.map_or(0, |fixed| fixed.saturating_sub(block));
        group.latency = longest[index].max(fixed);
    }
    let cue_latency = (groups.iter().zip(&cue))
        .filter(|(_, cue)| **cue)
        .map(|(group, _)| group.latency)
        .max();
    for (index, group) in groups.iter_mut().enumerate() {
        if cue[index] {
            group.latency = cue_latency.unwrap_or(group.latency);
        }
        group.over = group
            .fixed
            .is_some_and(|fixed| block.saturating_add(group.latency) > fixed);
    }
    for output in outputs {
        if !matches!(output.source, OutputSignal::Cue(_) | OutputSignal::Tie(_)) {
            output.delay = groups[output.group].latency - output.source.latency(strips);
        }
    }
    if let Some(cue_latency) = cue_latency {
        for strip in strips {
            strip.cue_delay = cue_latency - strip.aligned;
        }
    }
    groups.iter().map(|group| group.latency).max().unwrap_or(0)
}

/// The signals task, and which buses read the generator and talkback:
/// each destination of the show that the plan has. Talkback runs only with
/// a destination and an input in the I/O.
fn signal_plans(
    show: &Show,
    config: PlanConfig,
    index: &HashMap<StripRef, usize>,
    strips: &mut [StripPlan],
) -> SignalsPlan {
    let input = (show.talkback.input)
        .map(|channel| usize::from(channel.0))
        .filter(|&channel| channel < usize::from(config.io.inputs));
    let mut plan = SignalsPlan::default();
    for (signal, runs) in [
        (Signal::Generator, true),
        (Signal::Talkback, input.is_some()),
    ] {
        let buses = show.signal_buses(signal).iter();
        for &strip in buses.filter_map(|bus| index.get(&StripRef::Bus(*bus))) {
            match signal {
                Signal::Generator => {
                    strips[strip].signals.generator = true;
                    plan.generator = true;
                }
                Signal::Talkback if runs => {
                    strips[strip].signals.talkback = true;
                    plan.talkback = input;
                }
                Signal::Talkback => {}
            }
        }
    }
    plan
}

/// The jobs of each layer: one layer per strip level, with the channels of
/// that level (each run of them in show order, in batches), the automix
/// groups of that level (one task each, with all their members) and its
/// buses, and the signals task (with `signals`) in the first layer; then
/// each cue bus in `cues` beside the output batches. Without
/// keys, signals and automix groups that is the channels, then one layer
/// per bus depth. `level` is by strip index.
///
/// `weight` estimates the time of a job ([`CostModel::estimate`]). A batch
/// takes channels of its run while it weighs at most `budget` (the weight
/// of [`BATCH_CHANNELS`] plain mono channels), and at least one: so plain
/// channels batch by
/// [`BATCH_CHANNELS`], and a channel with costly inserts gets a task of its
/// own. The jobs of each layer run heaviest first (a stable order), so
/// that the longest tasks start first. The task order of a layer does not
/// change the audio: its tasks are independent, and each bus sums its
/// sources in its own fixed order.
#[allow(clippy::too_many_arguments, reason = "the facts that the layers read")]
fn layers(
    channels: usize,
    level: &[usize],
    signals: bool,
    cues: [Option<CuePlan>; 2],
    outputs: &[OutputPlan],
    automix: &[AutomixPlan],
    weight: impl Fn(&Job) -> u64,
    budget: u64,
) -> Vec<Vec<Job>> {
    let mut layers = Vec::new();
    let deepest = level.iter().copied().max().unwrap_or(0);
    let member = |channel: usize| (automix.iter()).any(|group| group.members.contains(&channel));
    let batched = |channel: usize, at: usize| level[channel] == at && !member(channel);
    for at in 0..=deepest {
        let mut jobs = Vec::new();
        if at == 0 && signals {
            jobs.push(Job::Signals);
        }
        let mut start = 0;
        while start < channels {
            if !batched(start, at) {
                start += 1;
                continue;
            }
            let run = (start..channels)
                .find(|&channel| !batched(channel, at))
                .unwrap_or(channels);
            let mut batch = start;
            let mut load = 0_u64;
            for channel in start..run {
                let cost = weight(&Job::Channels(channel..channel + 1));
                if channel > batch && load.saturating_add(cost) > budget {
                    jobs.push(Job::Channels(batch..channel));
                    batch = channel;
                    load = 0;
                }
                load = load.saturating_add(cost);
            }
            jobs.push(Job::Channels(batch..run));
            start = run;
        }
        jobs.extend(
            (automix.iter().enumerate())
                .filter(|(_, group)| group.members.first().is_some_and(|&m| level[m] == at))
                .map(|(group, _)| Job::Automix(group)),
        );
        jobs.extend(
            (channels..level.len())
                .filter(|&bus| level[bus] == at)
                .map(Job::Bus),
        );
        if !jobs.is_empty() {
            layers.push(jobs);
        }
    }
    let delayed_outputs: Vec<usize> = (outputs.iter().enumerate())
        .filter_map(|(index, output)| {
            (!matches!(output.source, OutputSignal::Cue(_))).then_some(index)
        })
        .collect();
    let built = CueId::ALL
        .into_iter()
        .filter(|cue| cues[cue.index()].is_some());
    let last: Vec<Job> = (built.map(Job::Cue))
        .chain(
            delayed_outputs
                .chunks(OUTPUT_BATCH)
                .filter_map(|batch| Some(Job::Outputs(*batch.first()?..*batch.last()? + 1))),
        )
        .collect();
    if !last.is_empty() {
        layers.push(last);
    }
    for layer in &mut layers {
        layer.sort_by_cached_key(|job| std::cmp::Reverse(weight(job)));
    }
    layers
}

/// The slot index, the slot targets and the show values: every parameter
/// of every strip, then the cue buses in `cues`, the generator and
/// talkback. A fader or mute holds the acting value of its strip, with its
/// groups and solo in place folded in; a solo holds the acting solo (input
/// priority folded in); a cue dim holds the acting dim, with dim on
/// talkback folded in for Cue A ([`Layout::set_talker`] moves it). A cue
/// bus that the plan does not build has no slot.
#[allow(clippy::too_many_lines, reason = "one short arm per parameter kind")]
fn slot_table(
    show: &Show,
    strips: &HashMap<StripRef, usize>,
    fx: &HashMap<FxId, usize>,
    sources: &HashMap<(StripRef, BusId), usize>,
    (plans, automix, cues): (&[StripPlan], &[AutomixPlan], [Option<CuePlan>; 2]),
) -> (HashMap<ParamRef, ParamSlot>, Vec<Target>, Vec<ParamValue>) {
    let strip = |strip: StripRef| strips.get(&strip).copied();
    let built = |param: &ParamRef| param.cue().filter(|cue| cues[cue.index()].is_some());
    let member =
        |channel| strip(StripRef::Channel(channel)).filter(|&i| plans[i].automix.is_some());
    let resolve = |param: &ParamRef| -> Option<Target> {
        Some(match *param {
            ParamRef::Channel(id, param) => {
                let i = strip(StripRef::Channel(id))?;
                match param {
                    ChannelParam::Source => Target::Source(i),
                    ChannelParam::Trim => Target::Trim(i),
                    ChannelParam::InvertLeft => Target::Invert(i, 0),
                    ChannelParam::InvertRight => Target::Invert(i, 1),
                    ChannelParam::Align => Target::Delay(i),
                    ChannelParam::Mute => Target::Mute(i),
                    ChannelParam::Fader => Target::Fader(i),
                    ChannelParam::Pan => Target::Pan(i),
                    ChannelParam::StereoMode => Target::StereoMode(i),
                    ChannelParam::StereoWidth => Target::StereoWidth(i),
                    ChannelParam::Azimuth
                    | ChannelParam::Elevation
                    | ChannelParam::Divergence
                    | ChannelParam::CentreShare
                    | ChannelParam::Spread
                    | ChannelParam::Distance => Target::Position(i, param),
                }
            }
            ParamRef::Bus(id, param) => {
                let i = strip(StripRef::Bus(id))?;
                match param {
                    BusParam::Mute => Target::Mute(i),
                    BusParam::Fader => Target::Fader(i),
                    BusParam::Pan => Target::Pan(i),
                    BusParam::FollowPan => Target::FollowPan(i),
                    BusParam::Trim => Target::Trim(i),
                    BusParam::InvertLeft => Target::Invert(i, 0),
                    BusParam::InvertRight => Target::Invert(i, 1),
                    BusParam::Delay => Target::Delay(i),
                }
            }
            ParamRef::Send { from, to, param } => {
                let s = *sources.get(&(from, to))?;
                match param {
                    SendParam::Level => Target::SendLevel(s),
                    SendParam::Pan => Target::SendPan(s),
                    SendParam::Tap => Target::SendTap(s),
                    SendParam::On => Target::SendOn(s),
                    SendParam::Lfe => Target::SendLfe(s),
                    SendParam::Azimuth
                    | SendParam::Elevation
                    | SendParam::Divergence
                    | SendParam::CentreShare
                    | SendParam::Spread => {
                        Target::SendPosition(s, lambda_model::send_position(param)?)
                    }
                }
            }
            ParamRef::Fx(id, param) => Target::Fx(*fx.get(&id)?, param),
            ParamRef::FxBypass(id) => Target::Bypass(*fx.get(&id)?),
            // The host sends plug-in values to the worker; no plan slot.
            // A plan has no group, solo in place or input priority: the
            // control thread folds group values into the members' fader
            // and mute targets, solo in place into the mutes and input
            // priority into the solos.
            ParamRef::Plugin(..)
            | ParamRef::DcaFader(_)
            | ParamRef::DcaMute(_)
            | ParamRef::MuteGroup(_)
            | ParamRef::Cue(CueParam::SoloInPlace | CueParam::InputPriority)
            | ParamRef::CueB(CueParam::SoloInPlace | CueParam::InputPriority) => return None,
            ParamRef::Solo(solo) | ParamRef::SoloB(solo) => {
                Target::Solo(built(param)?, strip(solo)?)
            }
            ParamRef::CueLevel | ParamRef::CueLevelB => Target::CueLevel(built(param)?),
            ParamRef::Cue(cue) | ParamRef::CueB(cue) => Target::Cue(built(param)?, cue),
            ParamRef::Generator(param) => Target::Generator(param),
            ParamRef::Talkback(param) => Target::Talkback(param),
            ParamRef::AutomixGroup(id, param) => {
                Target::AutomixGroup(automix.iter().position(|group| group.id == id)?, param)
            }
            ParamRef::AutomixMember(channel, param) => {
                Target::AutomixMember(member(channel)?, param)
            }
            ParamRef::Preamp(channel, param) => {
                Target::Preamp(strip(StripRef::Channel(channel))?, param)
            }
        })
    };
    let mut slots = Vec::new();
    let mut targets = Vec::new();
    let mut values = Vec::new();
    let lookup = show.lookup();
    let others = (CueId::ALL.into_iter())
        .flat_map(|cue| {
            std::iter::once(ParamRef::cue_level(cue))
                .chain(CueParam::ALL.map(|param| ParamRef::cue_param(cue, param)))
        })
        .chain(SIGNAL_PARAMS)
        .chain(show.automix_params());
    let params = (show.strips())
        .flat_map(|view| lookup.strip_values(view.strip_ref()))
        .chain(others.map(|param| (param, lookup.param(&param))));
    for (param, found) in params {
        let (Ok((value, _)), Some(target), Ok(slot)) =
            (found, resolve(&param), u32::try_from(targets.len()))
        else {
            continue;
        };
        let value = match (target, lookup.owner(&param)) {
            (Target::Fader(_), Some(strip)) => show
                .acting_fader_db(strip)
                .map_or(value, ParamValue::Number),
            (Target::Mute(_), Some(strip)) => ParamValue::Switch(show.acting_mute(strip)),
            (Target::Solo(cue, _), Some(strip)) => ParamValue::Solo(show.acting_solo(cue, strip)),
            (Target::Cue(cue, CueParam::Dim), _) => {
                ParamValue::Switch(show.acting_dim(cue, CueId::A))
            }
            _ => value,
        };
        slots.push((param, ParamSlot(slot)));
        targets.push(target);
        values.push(value);
    }
    // The map is sized once: growing it slot by slot costs more than the
    // walk. A later slot of the same parameter replaces an earlier one.
    (slots.into_iter().collect(), targets, values)
}

/// The plans that a task's cost reads.
struct Plans<'a> {
    strips: &'a [StripPlan],
    fx: &'a [FxPlan],
    racks: &'a [RackPlan],
    sources: &'a [SourcePlan],
    keys: &'a [KeyPlan],
    outputs: &'a [OutputPlan],
    signals: &'a SignalsPlan,
    automix: &'a [AutomixPlan],
    rate: SampleRate,
    /// The block size in frames.
    block: u32,
}

/// The cost items of one task. A rack's insert costs two sources (its dry
/// and wet delays); plug-in CPU is not costed (it runs in workers). A
/// keyed instance costs one source at the key width: the key copy and its
/// compensation delay. The generator and talkback cost their own ops in
/// the signals task, and a mono source in each bus that sums them. An
/// automix group's task costs each member as a channel, with one automix
/// op, and a source op (with its stages) for a member with a pad.
///
/// A surround bus is priced per channel ([`Op::Wide`]): its strip and input
/// stages, each source into it (source channels × bus channels, which
/// covers each delay channel and each gain of the panner), each fold
/// (one source per channel of the bus), and each FX instance as one kernel
/// per channel group with a fold for a keyed kind.
///
/// Each compensation delay also costs its stages past the first
/// ([`stage_cost`]): bus sources, outputs, keys, rack delays and the cue
/// delays.
#[allow(clippy::too_many_lines, reason = "one arm per job kind")]
fn job_cost(job: &Job, plans: &Plans<'_>, cues: [Option<CuePlan>; 2]) -> TaskCost {
    let Plans {
        strips,
        fx,
        racks,
        sources,
        keys,
        outputs,
        signals,
        automix,
        rate,
        block,
    } = *plans;
    let mut ops = Vec::new();
    let strip_ops = |ops: &mut Vec<OpCount>, strip: &StripPlan| {
        add(ops, strip_op(WideOp::Strip, strip.format), 1);
        for insert in &fx[strip.inserts.clone()] {
            if insert.active && insert.kind.has_kernel() {
                insert_cost(ops, strip.format, insert);
            }
            if let Some(key) = insert.key {
                add(ops, Op::Source(keys[key].width), 1);
                stage_cost(ops, rate, keys[key].width.channels(), keys[key].delay);
                let from = &strips[keys[key].from];
                if from.format.is_surround() {
                    add(ops, wide_op(WideOp::Source, from.format.channels()), 1);
                }
            }
        }
        add(
            ops,
            Op::Source(strip.width),
            2 * racks[strip.racks.clone()].len(),
        );
        // The wet delay holds the reserve, the dry delay the block too.
        for rack in &racks[strip.racks.clone()] {
            stage_cost(ops, rate, strip.width.channels(), rack.reserve);
            let dry = block.saturating_add(rack.reserve);
            stage_cost(ops, rate, strip.width.channels(), dry);
        }
        if strip.pre_insert {
            add(ops, Op::IoChannel, strip.format.channels());
        }
    };
    let channel_ops = |ops: &mut Vec<OpCount>, strip: &StripPlan| {
        strip_ops(ops, strip);
        add(ops, Op::IoChannel, strip.width.channels());
        if strip.width == Width::Stereo {
            add(ops, Op::StereoImage, 1);
        }
        // Only a channel's preamp model gives it input latency.
        if strip.heard_input > 0 {
            add(ops, Op::PreampModel(strip.width), 1);
        }
    };
    match job {
        Job::Channels(range) => {
            for strip in &strips[range.clone()] {
                channel_ops(&mut ops, strip);
            }
        }
        // A channel whose parameters all move costs the same as alone.
        Job::Batch(channels) => {
            for &channel in channels {
                channel_ops(&mut ops, &strips[channel]);
            }
        }
        Job::Automix(group) => {
            let group = &automix[*group];
            for (&member, &pad) in group.members.iter().zip(&group.pads) {
                let strip = &strips[member];
                channel_ops(&mut ops, strip);
                add(&mut ops, Op::Automix(strip.width), 1);
                if pad > 0 {
                    add(&mut ops, Op::Source(strip.width), 1);
                    stage_cost(&mut ops, rate, strip.width.channels(), pad);
                }
            }
        }
        Job::Bus(bus) => {
            let to = strips[*bus].format;
            strip_ops(&mut ops, &strips[*bus]);
            add(&mut ops, strip_op(WideOp::BusInput, to), 1);
            for source in &sources[strips[*bus].sources.clone()] {
                let from = &strips[source.from];
                source_cost(&mut ops, from, to);
                // The delay has a line per channel of the tapped signal: a
                // mono strip's panned tap has two.
                let channels = from.format.channels().max(2);
                stage_cost(&mut ops, rate, channels, source.capacity());
            }
            let Reads {
                generator,
                talkback,
            } = strips[*bus].signals;
            let signal_sums = usize::from(generator) + usize::from(talkback);
            if to.is_surround() {
                add(
                    &mut ops,
                    wide_op(WideOp::Source, to.channels()),
                    signal_sums,
                );
            } else {
                add(&mut ops, Op::Source(Width::Mono), signal_sums);
            }
        }
        Job::Signals => {
            add(&mut ops, Op::Generator, usize::from(signals.generator));
            add(
                &mut ops,
                Op::Talkback,
                usize::from(signals.talkback.is_some()),
            );
        }
        Job::Cue(cue) => {
            if let Some(plan) = cues[cue.index()] {
                cue_cost(&mut ops, strips, plan, rate);
            }
        }
        Job::Outputs(range) => {
            // A source op covers the copy and the compensation delay.
            for output in &outputs[range.clone()] {
                if !matches!(output.source, OutputSignal::Cue(_)) {
                    let op = match output.channels {
                        1 => Op::Source(Width::Mono),
                        2 => Op::Source(Width::Stereo),
                        channels => wide_op(WideOp::Source, channels),
                    };
                    add(&mut ops, op, 1);
                    stage_cost(&mut ops, rate, output.channels, output.delay);
                }
            }
        }
    }
    TaskCost { ops }
}

/// Adds the stages of a compensation delay of `frames` on `channels`
/// channels past the first: the source op that covers the delay measures
/// one 10 ms stage. Each further stage costs one bus input op per channel:
/// that op measures one delay line per channel (a 680 ms ring) with trim
/// and polarity, so it bounds one stage, and the calibration table needs
/// no new entry.
fn stage_cost(ops: &mut Vec<OpCount>, rate: SampleRate, channels: usize, frames: u32) {
    let extra = super::state::Compensation::stages(rate, frames) - 1;
    let op = match channels {
        1 => Op::BusInput(Width::Mono),
        2 => Op::BusInput(Width::Stereo),
        channels => wide_op(WideOp::BusInput, channels),
    };
    add(ops, op, extra);
}

/// The cost items of the output assembly: one copy per patched output
/// channel. Clearing the block is cheap and not counted.
fn assembly_cost(outputs: &[OutputPlan]) -> TaskCost {
    let mut ops = Vec::new();
    add(
        &mut ops,
        Op::IoChannel,
        outputs.iter().map(|output| output.channels).sum(),
    );
    TaskCost { ops }
}

/// The cost items of a cue task: any strip may be soloed without a
/// compile, so every strip counts, with the fold of a surround bus.
fn cue_cost(ops: &mut Vec<OpCount>, strips: &[StripPlan], cue: CuePlan, rate: SampleRate) {
    // Any strip may be soloed without a compile. A channel may solo
    // its stereo AFL tap; a bus solos at its width.
    for strip in strips {
        let width = match strip.strip {
            StripRef::Channel(_) => Width::Stereo,
            StripRef::Bus(_) => strip.width,
        };
        add(ops, Op::Source(width), 1);
        stage_cost(ops, rate, 2, strip.cue_delay);
        // A surround bus plays its fold.
        if strip.format.is_surround() {
            add(ops, wide_op(WideOp::Source, strip.format.channels()), 1);
        }
    }
    if let Some(idle) = cue.idle {
        add(ops, Op::Source(Width::Stereo), 1);
        stage_cost(ops, rate, 2, strips[idle].cue_delay);
        if strips[idle].format.is_surround() {
            add(
                ops,
                wide_op(WideOp::Source, strips[idle].format.channels()),
                1,
            );
        }
    }
    // The monitor stages: mono is a stereo image; a stereo strip
    // op bounds the PFL trim and dim gain stages and the level. A
    // source op bounds a PFL source with its trim: the cue path has
    // no send gain, pan or on/off ramp.
    add(ops, Op::StereoImage, 1);
    add(ops, Op::Strip(Width::Stereo), 1);
    // The output delay runs on every block, as a bus delay does: a bus
    // input op bounds it.
    add(ops, Op::BusInput(Width::Stereo), 1);
    // The external input: two input copies, then a source op bounds its
    // level, its on gate and the sum.
    if cue.external.is_some() {
        add(ops, Op::IoChannel, 2);
        add(ops, Op::Source(Width::Stereo), 1);
    }
}

/// The cost items of one source into a bus of format `to`: channel for
/// channel into its own format, each source channel into each bus channel
/// into another surround format, the fold and a stereo source into a
/// stereo or mono bus, else the measured source op of a mono or of a
/// stereo bus.
fn source_cost(ops: &mut Vec<OpCount>, from: &StripPlan, to: BusFormat) {
    let format = from.format;
    if to.is_surround() && format == to {
        add(ops, wide_op(WideOp::Source, to.channels()), 1);
    } else if to.is_surround() {
        add(
            ops,
            wide_op(WideOp::Source, format.channels() * to.channels()),
            1,
        );
    } else if format.is_surround() {
        add(ops, wide_op(WideOp::Source, format.channels()), 1);
        add(ops, Op::Source(Width::Stereo), 1);
    } else if to == BusFormat::Mono {
        add(ops, Op::MonoSource(from.width), 1);
    } else {
        add(ops, Op::Source(from.width), 1);
    }
}

/// The cost items of one running kernel on a strip of `format`: on a
/// surround bus one kernel per channel group, and the fold of a keyed kind.
fn insert_cost(ops: &mut Vec<OpCount>, format: BusFormat, insert: &FxPlan) {
    if !format.is_surround() {
        add(ops, Op::Fx(insert.kind, insert.width), 1);
        return;
    }
    for group in format.groups() {
        let width = if group.len() == 2 {
            Width::Stereo
        } else {
            Width::Mono
        };
        add(ops, Op::Fx(insert.kind, width), 1);
    }
    if insert.kind.takes_key() {
        add(ops, wide_op(WideOp::Source, format.channels()), 1);
    }
}

/// The op of a strip stage at `format`: the measured op of a mono or
/// stereo strip, the per-channel price of a surround bus.
fn strip_op(op: WideOp, format: BusFormat) -> Op {
    match (op, format.width()) {
        (WideOp::Strip, Some(width)) => Op::Strip(width),
        (WideOp::BusInput, Some(width)) => Op::BusInput(width),
        (WideOp::Source, Some(width)) => Op::Source(width),
        (op, None) => wide_op(op, format.channels()),
    }
}

/// `channels` channels of `op`, at the per-channel price.
fn wide_op(op: WideOp, channels: usize) -> Op {
    Op::Wide(op, u16::try_from(channels).unwrap_or(u16::MAX))
}

/// Adds `count` times `op` to `ops`, with one entry per op.
fn add(ops: &mut Vec<OpCount>, op: Op, count: usize) {
    let count = u32::try_from(count).unwrap_or(u32::MAX);
    if count == 0 {
        return;
    }
    match ops.iter_mut().find(|item| item.op == op) {
        Some(item) => item.count = item.count.saturating_add(count),
        None => ops.push(OpCount { op, count }),
    }
}
