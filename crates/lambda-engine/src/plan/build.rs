//! The plan: all buffers and DSP state of one show, and the layered program
//! that the pool runs.

use std::collections::{HashMap, HashSet};
use std::mem;
use std::ops::Range;
use std::sync::Arc;

use atomic_refcell::{AtomicRef, AtomicRefCell, AtomicRefMut};
use lambda_dsp::automix::Member;
use lambda_dsp::base::{
    AlignmentDelay, GAIN_RAMP_MS, GainStage, MAX_BUS_DELAY_MS, MUTE_RAMP_MS, Mute, StereoMode,
    StripGains, delay_samples, gain_into, peak, strip_end, sum_into,
};
use lambda_dsp::fx::batch::{LANES, process_batch};
use lambda_dsp::{BusFormat, FxLatency, MAX_BUS_CHANNELS, MAX_METERS, SampleRate, Width};
use lambda_model::{
    AutomixGroupParam, AutomixMemberParam, BusId, BusSend, CueId, DirectTap, FxId, FxInstance,
    ParamRef, ParamValue, Show, Solo, SourceSide, StripRef, Tap,
};
use lambda_protocol::{GroupLatency, KeyLag, MeterTap, RackReport, SpectrumTap};
use rtrb::Producer;

use crate::exec::{Program, Task};
use crate::rack::{RackHost, RackKey, RackRuntime, RackSpec, RuntimeKind};

use super::analyser::{Analyser, MeterSource, MeterTx, TapSource};
use super::automix::GroupState;
use super::layout::{CuePlan, Job, OutputPlan, OutputSignal, SourcePlan, Target, side_index};
use super::meters::MeteredFx;
use super::mix::{COPIES, Lane, PASS, TapHistory, TapPlace, add_pass};
use super::rack::{Rack, RackStats};
use super::signals::{Reads, Signals};
use super::state::{
    Compensation, Cue, CueDelay, CueSource, External, Insert, KeyFeed, Listen, Monitor, Source,
    Step, StripState, Taps, gain_chunks, is_flushed, linked_gain, pan_into, polarity, rising,
    stage_gain,
};
use super::{ChannelsMut, FxCells, Layout, Meters, ParamSlot, PlanConfig, PlanId, Planar};

/// One compiled show: every buffer, FX instance and strip state, ready to
/// run. It implements [`Program`].
///
/// The control thread builds it and keeps an `Arc` of it (for meters). The
/// lead installs it and runs it once per block. It goes back to the control
/// thread through the return ring and is dropped there: never drop the last
/// reference on a real-time thread.
#[derive(Debug)]
pub struct Plan {
    id: PlanId,
    config: PlanConfig,
    /// The admitted worker count, at least 1.
    workers: usize,
    layout: Layout,
    /// The task count of each layer.
    layers: Vec<usize>,
    /// The I/O input block. The lead writes it before the block; channel
    /// tasks read it.
    input: AtomicRefCell<Planar>,
    /// The I/O output block. [`Plan::output`] assembles it after the
    /// block.
    output: AtomicRefCell<Planar>,
    /// The state of each strip, by strip index.
    strips: Box<[AtomicRefCell<StripState>]>,
    /// The taps of the strips, one bank per task that writes them.
    taps: Box<[AtomicRefCell<Box<[TapHistory]>>]>,
    /// The place of each strip's taps, by strip index.
    places: Box<[TapPlace]>,
    /// By FX index of the layout.
    fx: Box<[AtomicRefCell<Insert>]>,
    /// By rack index of the layout.
    racks: Box<[AtomicRefCell<Rack>]>,
    /// The counters of each rack, by rack index. A carried rack shares its
    /// counters with the plan before.
    rack_stats: Box<[Arc<RackStats>]>,
    /// By strip index minus the channel count. The bus's task owns each.
    buses: Box<[AtomicRefCell<BusMix>]>,
    /// By key index of the layout. The keyed strip's task owns each.
    keys: Box<[AtomicRefCell<KeyFeed>]>,
    /// The key listen of Cue A and of Cue B, by [`CueId::index`].
    listens: [Listen; 2],
    /// Cue A and Cue B, by [`CueId::index`]; `None` for a cue bus that no
    /// output plays. Its cue task owns it; [`Plan::output`] reads it.
    cues: [Option<AtomicRefCell<Cue>>; 2],
    /// The generator and talkback. The signals task owns them; the
    /// destination buses read them in later layers.
    signals: AtomicRefCell<Signals>,
    /// Scratch and compensation of each output patch entry, in patch order.
    /// Its output task owns it. A cue entry has none.
    outputs: Box<[AtomicRefCell<OutputState>]>,
    /// By automix group index of the layout. The group's task owns each.
    automix: Box<[AtomicRefCell<GroupState>]>,
    carry: Carry,
    /// The slots that [`Plan::install`] applies after it takes the state of
    /// the plan in `carry` ([`install_slots`]).
    install: Box<[u32]>,
    handover: Handover,
    meters: Meters,
    analyser: Analyser,
}

/// The sources of one bus and their work buffers.
#[derive(Debug)]
struct BusMix {
    /// In source order: those of [`StripPlan::sources`](super::layout::StripPlan).
    sources: Box<[Source]>,
    /// As wide as the widest source, and at least stereo.
    scratch: Planar,
    /// The work buffer of [`add_pass`].
    copies: Planar,
    /// The early sources ([`StripPlan::early`](super::layout::StripPlan))
    /// and the others.
    parts: [BusPart; 2],
}

/// The sources of a bus that one task adds.
#[derive(Debug)]
struct BusPart {
    /// The settled sources, in source order.
    lanes: Vec<Lane>,
    /// The follow pan switch of the last block, while every source of the
    /// part is off or in `lanes` and nothing set a value of one since: then
    /// the lanes hold for this block too. [`Plan::source`] clears it.
    steady: Option<bool>,
}

/// The scratch, compensation and fade of one output patch entry.
#[derive(Debug)]
struct OutputState {
    scratch: Planar,
    delays: Box<[Compensation]>,
    /// The 5 ms fade of the entry, at the input of its delay (a cue entry:
    /// on its copy into the output block). A new entry in a running engine
    /// rises from zero, so its delay fills with silence; an entry that the
    /// next plan leaves out fades to zero before that plan installs.
    /// Settled at unity otherwise.
    fade: Mute,
}

impl OutputState {
    /// With `fade`, the entry rises from zero.
    fn new(output: &OutputPlan, rate: SampleRate, frames: usize, fade: bool) -> Self {
        let channels = if matches!(output.source, OutputSignal::Cue(_)) {
            0
        } else {
            output.channels
        };
        // A tie line has no compensation delay.
        let delayed = if matches!(output.source, OutputSignal::Tie(_)) {
            0
        } else {
            channels
        };
        Self {
            scratch: Planar::new(channels, frames),
            delays: (0..delayed)
                .map(|_| Compensation::new(rate, output.delay))
                .collect(),
            fade: rising(rate, fade),
        }
    }
}

/// The carry-over map: pairs of (old, new) indices of the state that moves
/// from the plan `from` into this plan at install.
#[derive(Debug, Default)]
struct Carry {
    from: Option<PlanId>,
    strips: Vec<(usize, usize)>,
    fx: Vec<(usize, usize)>,
    sources: Vec<(usize, usize)>,
    keys: Vec<(usize, usize)>,
    outputs: Vec<(usize, usize)>,
    /// Rack pairs, and true if the delays carry too (same reserve).
    racks: Vec<(usize, usize, bool)>,
    /// For each cue bus that both plans build, the strip pairs whose cue
    /// source (solo state, gate and delay) carries over: its delay keeps
    /// its stages.
    cue: [Vec<(usize, usize)>; 2],
    /// True if the idle delay of each cue bus carries over.
    cue_idle: [bool; 2],
    /// Automix members whose state carries over: (old group, old member,
    /// new group, new member, true if the detector carries: the same group,
    /// true if the alignment pad carries: the same stages, in any group).
    automix: Vec<(usize, usize, usize, usize, bool, bool)>,
}

/// What a rack carries over by: its strip, format, plug-in IDs and runtime
/// (kind and epoch).
fn rack_identity<'a>(
    layout: &'a Layout,
    rack: &'a super::layout::RackPlan,
) -> impl Eq + std::hash::Hash + 'a {
    let strip = &layout.strips[rack.strip];
    (strip.strip, strip.format, rack.ids.as_slice(), rack.runtime)
}

impl Carry {
    /// Pairs every strip by ID and width, every FX instance by ID, kind and
    /// width, every bus source by (sending strip, its width, bus), every output by
    /// (origin including direct tap, first channel), the cue delays by
    /// strip, and every rack by strip, width, plug-in IDs and runtime (kind,
    /// with the none reason, and epoch). Delays pair only when their stages
    /// match.
    #[allow(clippy::too_many_lines, reason = "one pairing per kind of state")]
    fn new(old: &Plan, new: &Layout, rate: SampleRate) -> Self {
        let before = &old.layout;
        let by_strip: HashMap<_, _> = (before.strips.iter().enumerate())
            .map(|(i, strip)| (strip.strip, i))
            .collect();
        let by_fx: HashMap<_, _> = (before.fx.iter().enumerate())
            .map(|(i, fx)| (fx.id, i))
            .collect();
        let by_source: HashMap<_, _> = (before.sources.iter().enumerate())
            .map(|(i, source)| (source_identity(before, source), i))
            .collect();
        let key_identity = |layout: &Layout, key: &super::layout::KeyPlan| {
            let from = &layout.strips[key.from];
            (layout.fx[key.fx].id, from.strip, key.tap, key.width)
        };
        let by_key: HashMap<_, _> = (before.keys.iter().enumerate())
            .map(|(i, key)| (key_identity(before, key), i))
            .collect();
        let by_rack: HashMap<_, _> = (before.racks.iter().enumerate())
            .map(|(i, rack)| (rack_identity(before, rack), i))
            .collect();
        let by_output: HashMap<_, _> = before
            .outputs
            .iter()
            .enumerate()
            .map(|(i, output)| ((output.origin, output.first), i))
            .collect();
        let same_stages =
            |old: u32, new: u32| Compensation::stages(rate, old) == Compensation::stages(rate, new);
        let idle = |layout: &Layout, cue: CueId| {
            let strip = &layout.strips[layout.cues[cue.index()]?.idle?];
            Some((strip.strip, strip.cue_delay))
        };
        let automix = automix_pairs(before, new, rate);
        let cue_idle = CueId::ALL.map(|cue| match (idle(before, cue), idle(new, cue)) {
            (Some((old, old_delay)), Some((new, new_delay))) => {
                old == new && same_stages(old_delay, new_delay)
            }
            _ => false,
        });
        let both =
            |cue: CueId| before.cues[cue.index()].is_some() && new.cues[cue.index()].is_some();
        let cue = CueId::ALL.map(|cue| {
            (new.strips.iter().enumerate())
                .filter(|_| both(cue))
                .filter_map(|(n, strip)| {
                    let o = *by_strip.get(&strip.strip)?;
                    same_stages(before.strips[o].cue_delay, strip.cue_delay).then_some((o, n))
                })
                .collect()
        });
        Self {
            from: Some(old.id),
            strips: (new.strips.iter().enumerate())
                .filter_map(|(n, strip)| {
                    let o = *by_strip.get(&strip.strip)?;
                    (before.strips[o].format == strip.format).then_some((o, n))
                })
                .collect(),
            cue,
            cue_idle,

            automix,
            fx: (new.fx.iter().enumerate())
                .filter_map(|(n, fx)| {
                    let o = *by_fx.get(&fx.id)?;
                    let same = before.fx[o].kind == fx.kind
                        && before.fx[o].width == fx.width
                        && before.fx[o].format == fx.format
                        && before.fx[o].active == fx.active;
                    same.then_some((o, n))
                })
                .collect(),
            sources: (new.sources.iter().enumerate())
                .filter_map(|(n, source)| {
                    let o = *by_source.get(&source_identity(new, source))?;
                    same_stages(before.sources[o].capacity(), source.capacity()).then_some((o, n))
                })
                .collect(),
            keys: (new.keys.iter().enumerate())
                .filter_map(|(n, key)| {
                    let o = *by_key.get(&key_identity(new, key))?;
                    same_stages(before.keys[o].delay, key.delay).then_some((o, n))
                })
                .collect(),
            racks: (new.racks.iter().enumerate())
                .filter_map(|(n, rack)| {
                    let o = *by_rack.get(&rack_identity(new, rack))?;
                    Some((o, n, before.racks[o].reserve == rack.reserve))
                })
                .collect(),
            outputs: new
                .outputs
                .iter()
                .enumerate()
                .filter_map(|(n, output)| {
                    let o = *by_output.get(&(output.origin, output.first))?;
                    let old = &before.outputs[o];
                    (old.channels == output.channels && same_stages(old.delay, output.delay))
                        .then_some((o, n))
                })
                .collect(),
        }
    }
}

/// The automix members of `new` whose state carries over from `before`:
/// (old group, old member, new group, new member, true if the detector
/// carries: the same group, true if the alignment pad carries: the same
/// stages, in any group). Members pair by channel and format.
fn automix_pairs(
    before: &Layout,
    new: &Layout,
    rate: SampleRate,
) -> Vec<(usize, usize, usize, usize, bool, bool)> {
    let same_stages =
        |old: u32, new: u32| Compensation::stages(rate, old) == Compensation::stages(rate, new);
    let by_member: HashMap<_, _> = (before.automix.iter().enumerate())
        .flat_map(|(g, group)| {
            (group.members.iter().zip(&group.pads).enumerate()).map(move |(k, (&m, &pad))| {
                let strip = &before.strips[m];
                ((strip.strip, strip.format), (group.id, g, k, pad))
            })
        })
        .collect();
    let by_member = &by_member;
    (new.automix.iter().enumerate())
        .flat_map(|(g, group)| {
            (group.members.iter().zip(&group.pads).enumerate()).filter_map(
                move |(k, (&m, &pad))| {
                    let strip = &new.strips[m];
                    let &(id, og, ok, old) = by_member.get(&(strip.strip, strip.format))?;
                    let pads =
                        (old == 0 && pad == 0) || (old > 0 && pad > 0 && same_stages(old, pad));
                    Some((og, ok, g, k, id == group.id, pads))
                },
            )
        })
        .collect()
}

/// What the plan before does before this plan installs (architecture
/// section 5, "Recompile"): the strips that fade down, the inserts that
/// cross to dry, the sends and outputs that go, and the frames that the
/// lead waits. Empty if the change affects none of them: then the plan
/// installs at once.
#[derive(Debug, Default)]
struct Handover {
    /// Old strip indices, and true if the pre-insert tap fades too.
    fade: Vec<(usize, bool)>,
    /// Old FX indices: instances with no latency that this plan leaves out.
    dry: Vec<usize>,
    /// New strip indices whose carried state fades up at install, with
    /// the frames to wait first: the strip's insert latency, so that new
    /// kernels and racks fill.
    rise: Vec<(usize, u32)>,
    /// Old source indices that this plan leaves out (a removed send): their
    /// gates close.
    sends: Vec<usize>,
    /// Old output entry indices that do not carry: this plan leaves them
    /// out (unpatched, or a new source on the output), or their delay
    /// changes its stage count. They fade out; a new entry fades in.
    outputs: Vec<usize>,
    /// Old automix members (group, member) that do not carry: they leave
    /// their group, so their gain ramps to unity before the plan installs.
    automix: Vec<(usize, usize)>,
    /// The cue buses of both plans whose idle source does not carry (a new
    /// source, or none): the old idle gate closes before the plan installs,
    /// and the new one opens when the new source's delay is full.
    idle: Vec<CueId>,
    /// Frames from the request to the install: the longest of the strip
    /// fade with the flush of the old delays that read a faded strip and
    /// do not carry, the crossfade to dry, the gate of a removed send, and
    /// the fade of a removed output entry with the flush of its delay.
    frames: u32,
}

impl Handover {
    /// The handover from `old` to the plan of `new`: the strips of `old`
    /// that fade ([`fades`]), the inserts that cross to dry instead, the
    /// sends and output entries that go, and the frames to wait.
    fn new(old: &Plan, new: &Layout, carry: &Carry, show: &Show, rate: SampleRate) -> Self {
        let before = &old.layout;
        let mut carried = vec![None; before.strips.len()];
        for &(o, n) in &carry.strips {
            carried[o] = Some(n);
        }
        let (fade, mut dry) = fades(before, new, carry, &carried, show, rate);
        let faded = |strip: usize| fade[strip].is_some();
        dry.retain(|&fx| {
            let strip = (before.strips.iter()).position(|strip| strip.inserts.contains(&fx));
            !strip.is_some_and(faded)
        });
        let ramp = |ms: f32| u32::try_from(delay_samples(rate, ms, ms)).unwrap_or(u32::MAX);
        let fading = fade.iter().any(Option::is_some);
        let fade_frames =
            fading.then(|| ramp(MUTE_RAMP_MS).saturating_add(flush(before, carry, &fade)));
        let dry_frames = (!dry.is_empty()).then(|| ramp(GAIN_RAMP_MS));
        let sources: HashSet<_> = (new.sources.iter())
            .map(|source| source_identity(new, source))
            .collect();
        let sends: Vec<usize> = (before.sources.iter().enumerate())
            .filter(|(_, source)| !sources.contains(&source_identity(before, source)))
            .map(|(i, _)| i)
            .collect();
        let send_frames = (!sends.is_empty()).then(|| ramp(MUTE_RAMP_MS));
        // An entry that goes, or whose delay does not carry, fades out on
        // its own; the new entry fades in. Its strip does not fade for it,
        // so the other outputs of the strip do not move.
        let kept: HashSet<usize> = carry.outputs.iter().map(|&(o, _)| o).collect();
        let outputs: Vec<usize> = (0..before.outputs.len())
            .filter(|o| !kept.contains(o))
            .collect();
        let output_frames = (outputs.iter())
            .map(|&o| ramp(MUTE_RAMP_MS).saturating_add(before.outputs[o].delay))
            .max();
        let kept: HashSet<(usize, usize)> = (carry.automix.iter())
            .filter(|&&(.., detector, _)| detector)
            .map(|&(g, k, ..)| (g, k))
            .collect();
        let automix: Vec<(usize, usize)> = (before.automix.iter().enumerate())
            .flat_map(|(g, group)| (0..group.members.len()).map(move |k| (g, k)))
            .filter(|member| !kept.contains(member))
            .collect();
        let automix_frames = (!automix.is_empty()).then(|| ramp(MUTE_RAMP_MS));
        let idle: Vec<CueId> = CueId::ALL
            .into_iter()
            .filter(|cue| {
                let (old, plan) = (before.cues[cue.index()], new.cues[cue.index()]);
                old.is_some_and(|old| old.idle.is_some())
                    && plan.is_some()
                    && !carry.cue_idle[cue.index()]
            })
            .collect();
        let idle_frames = (!idle.is_empty()).then(|| ramp(MUTE_RAMP_MS));
        Self {
            rise: (carried.iter().enumerate())
                .filter_map(|(o, n)| n.filter(|_| faded(o)))
                .map(|n| (n, insert_latency(&new.strips[n])))
                .collect(),
            fade: (fade.iter().enumerate())
                .filter_map(|(o, pre_insert)| pre_insert.map(|pre_insert| (o, pre_insert)))
                .collect(),
            dry,
            sends,
            outputs,
            automix,
            idle,
            frames: [
                fade_frames,
                dry_frames,
                send_frames,
                output_frames,
                automix_frames,
                idle_frames,
            ]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(0),
        }
    }

    fn is_empty(&self) -> bool {
        self.fade.is_empty()
            && self.dry.is_empty()
            && self.sends.is_empty()
            && self.outputs.is_empty()
            && self.automix.is_empty()
            && self.idle.is_empty()
    }

    /// True for each FX of `layout` that starts dry ([`Insert::new`]): on a
    /// carried strip that does not fade. On a strip that fades, the fade
    /// covers a new FX. All false without a plan before: nothing carries.
    fn starts_dry(&self, layout: &Layout, carry: &Carry) -> Vec<bool> {
        let mut dry = vec![false; layout.fx.len()];
        for &(_, n) in &carry.strips {
            if !self.rise.iter().any(|&(m, _)| m == n) {
                dry[layout.strips[n].inserts.clone()].fill(true);
            }
        }
        dry
    }
}

/// The strips of `before` (by index) that the change to `new` fades, with
/// true if the pre-insert tap fades too, and the old FX that cross to dry
/// instead. A strip fades if:
///
/// - it does not carry (removed, or its width changes): with its
///   pre-insert tap;
/// - its inserts change in a way that a crossfade does not cover
///   ([`insert_change`]);
/// - a delay that reads it (bus source, cue) keeps its identity but does
///   not carry: it starts empty, and the fade covers the gap; with the
///   pre-insert tap if the old or the new source reads it. An output entry
///   whose delay does not carry fades on its own instead
///   (`Handover::outputs`);
/// - a source changes what it reads, between the pre-insert tap and the
///   tap after the inserts (the bus's pre-fader point, or the send's tap
///   in a new plan): with the pre-insert tap;
/// - the side-chain key of an instance that carries comes, goes or does
///   not carry: the key that the instance plays to key listen changes
///   source, so the listen follows the strip fade;
/// - it stays in its automix group and the group's mode or monitor switch
///   changes: its gain law, or the taps that have the gain, change.
fn fades(
    before: &Layout,
    new: &Layout,
    carry: &Carry,
    carried: &[Option<usize>],
    show: &Show,
    rate: SampleRate,
) -> (Vec<Option<bool>>, Vec<usize>) {
    let mut fade: Vec<Option<bool>> = vec![None; before.strips.len()];
    let mut mark = |strip: usize, pre_insert: bool| {
        fade[strip] = Some(fade[strip].unwrap_or(false) || pre_insert);
    };
    let pairs: HashMap<usize, usize> = carry.fx.iter().copied().collect();
    let mut dry = Vec::new();
    for (o, n) in carried.iter().enumerate() {
        // A channel's preamp model that turns on or off moves its
        // pre-insert tap in time.
        if let Some(n) = *n
            && before.strips[o].heard_input != new.strips[n].heard_input
            && matches!(before.strips[o].strip, StripRef::Channel(_))
        {
            mark(o, true);
            continue;
        }
        match n.map(|n| insert_change(before, o, new, n, &pairs, rate)) {
            None => mark(o, true),
            Some(Some(leaving)) => dry.extend(leaving),
            Some(None) => mark(o, false),
        }
    }
    for &(o, n) in &carry.fx {
        let keys = (before.fx[o].key, new.fx[n].key);
        let kept = match keys {
            (None, None) => true,
            (Some(old), Some(new)) => carry.keys.contains(&(old, new)),
            _ => false,
        };
        if !kept && let Some(strip) = (before.strips.iter()).position(|s| s.inserts.contains(&o)) {
            mark(strip, false);
        }
    }
    let kept: HashSet<usize> = carry.sources.iter().map(|&(o, _)| o).collect();
    let taps: HashMap<_, bool> = (new.sources.iter())
        .map(|source| (source_identity(new, source), source.before_inserts))
        .collect();
    for (i, source) in before.sources.iter().enumerate() {
        // A source that goes closes its gate instead (`Handover::sends`).
        let Some(&before_inserts) = taps.get(&source_identity(before, source)) else {
            continue;
        };
        if !kept.contains(&i) || before_inserts != source.before_inserts {
            mark(
                source.from,
                source.pre_insert || source.before_inserts || before_inserts,
            );
        }
    }
    // A cue bus that only the new plan builds starts its solos from zero.
    for cue in CueId::ALL {
        let (Some(old), Some(plan)) = (before.cues[cue.index()], new.cues[cue.index()]) else {
            continue;
        };
        let kept: HashSet<usize> = carry.cue[cue.index()].iter().map(|&(o, _)| o).collect();
        for (n, strip) in new.strips.iter().enumerate() {
            if let Some(o) = carried.iter().position(|&m| m == Some(n))
                && show.acting_solo(cue, strip.strip) != Solo::Off
                && !kept.contains(&o)
            {
                mark(o, false);
            }
        }
        if let (Some(o), Some(n)) = (old.idle, plan.idle)
            && carried[o] == Some(n)
            && !carry.cue_idle[cue.index()]
        {
            mark(o, false);
        }
    }
    for &(og, ok, g, _, same_group, _) in &carry.automix {
        let (old, plan) = (&before.automix[og], &new.automix[g]);
        if same_group && (old.mode, old.monitors) != (plan.mode, plan.monitors) {
            mark(old.members[ok], false);
        }
    }
    (fade, dry)
}

/// The frames that the old delays which read a faded strip and do not
/// carry still need after the fade: they are dropped at install, so by
/// then they must hold only silence. An output entry that does not carry
/// fades on its own and counts its own flush (`Handover::outputs`).
fn flush(before: &Layout, carry: &Carry, fade: &[Option<bool>]) -> u32 {
    let faded = |strip: usize| fade[strip].is_some();
    let kept_sources: HashSet<usize> = carry.sources.iter().map(|&(o, _)| o).collect();
    let sources = (before.sources.iter().enumerate())
        .filter(|(i, source)| faded(source.from) && !kept_sources.contains(i))
        .map(|(_, source)| source.capacity());
    let cue = CueId::ALL
        .into_iter()
        .filter(|cue| before.cues[cue.index()].is_some())
        .flat_map(|cue| {
            let kept: HashSet<usize> = carry.cue[cue.index()].iter().map(|&(o, _)| o).collect();
            (before.strips.iter().enumerate())
                .filter(move |(o, _)| faded(*o) && !kept.contains(o))
                .map(|(_, strip)| strip.cue_delay)
        });

    sources.chain(cue).max().unwrap_or(0)
}

/// The inserts of old strip `o` against new strip `n`. `None` if the strip
/// must fade: its insert latency changes, an FX with latency or a plug-in
/// comes or goes, an FX comes from or goes to another strip, or the FX
/// that stay change order. Otherwise the old FX that cross to dry: the
/// instances with a kernel and no latency that go. A placeholder passes
/// audio, so it does not count.
fn insert_change(
    before: &Layout,
    o: usize,
    new: &Layout,
    n: usize,
    pairs: &HashMap<usize, usize>,
    rate: SampleRate,
) -> Option<Vec<usize>> {
    let (old_strip, new_strip) = (&before.strips[o], &new.strips[n]);
    if insert_latency(old_strip) != insert_latency(new_strip) {
        return None;
    }
    let crossfades =
        |fx: &super::layout::FxPlan| fx.kind.has_kernel() && fx.kind.latency(rate) == 0;
    let mut leaving = Vec::new();
    let mut stay = Vec::new();
    for f in old_strip.inserts.clone() {
        let fx = &before.fx[f];
        match pairs.get(&f) {
            Some(m) if new_strip.inserts.contains(m) => stay.push(*m),
            None if fx.active && crossfades(fx) => leaving.push(f),
            _ if fx.active => return None,
            _ => {}
        }
    }
    if stay.windows(2).any(|pair| pair[0] > pair[1]) {
        return None;
    }
    let carried_in: HashSet<usize> = pairs.values().copied().collect();
    for m in new_strip.inserts.clone() {
        let fx = &new.fx[m];
        let arrives = !stay.contains(&m);
        if arrives && fx.active && (carried_in.contains(&m) || !crossfades(fx)) {
            return None;
        }
    }
    Some(leaving)
}

/// The latency of the inserts of `strip`, in frames.
fn insert_latency(strip: &super::layout::StripPlan) -> u32 {
    strip.latency - strip.heard_input
}

/// The identity of a bus source: (sending strip, its format, bus, its
/// format).
fn source_identity(
    layout: &Layout,
    source: &super::layout::SourcePlan,
) -> (StripRef, BusFormat, BusId, BusFormat) {
    let from = &layout.strips[source.from];
    (
        from.strip,
        from.format,
        source.bus,
        layout.strips[source.to].format,
    )
}

/// The slots that [`Plan::install`] applies when it takes the state of the
/// plan in `carry`: each slot of a carried object (its targets may lag the
/// show: the lead drops the records of the old plan that wait), and each
/// slot whose value is not the one that the new object was built with (a
/// glide, a hold, dim on talkback). A new object is already settled at its
/// show value, so its other slots change nothing. The slots of shared
/// state (the cue monitor, the generator and talkback, automix), and the
/// bypass of every insert, always apply.
fn install_slots(layout: &Layout, carry: &Carry) -> Box<[u32]> {
    let mark = |len: usize, pairs: &[(usize, usize)]| {
        let mut carried = vec![false; len];
        for &(_, n) in pairs {
            carried[n] = true;
        }
        carried
    };
    let strips = mark(layout.strips.len(), &carry.strips);
    let sources = mark(layout.sources.len(), &carry.sources);
    let fx = mark(layout.fx.len(), &carry.fx);
    let cue = CueId::ALL.map(|cue| mark(layout.strips.len(), &carry.cue[cue.index()]));
    let same = |a: &ParamValue, b: &ParamValue| match (a, b) {
        (ParamValue::Number(a), ParamValue::Number(b)) => a.to_bits() == b.to_bits(),
        _ => a == b,
    };
    let slots = layout.targets.iter().zip(&layout.values).zip(&layout.shown);
    (0..)
        .zip(slots)
        .filter(|&(_, ((target, value), shown))| {
            let carried = match *target {
                Target::Source(s)
                | Target::Trim(s)
                | Target::Invert(s, _)
                | Target::Delay(s)
                | Target::StereoMode(s)
                | Target::StereoWidth(s)
                | Target::Preamp(s, _)
                | Target::Mute(s)
                | Target::Fader(s)
                | Target::Pan(s)
                | Target::FollowPan(s)
                | Target::Position(s, _) => strips[s],
                Target::SendLevel(s)
                | Target::SendPan(s)
                | Target::SendTap(s)
                | Target::SendOn(s)
                | Target::SendPosition(s, _)
                | Target::SendLfe(s) => sources[s],
                Target::Fx(f, _) => fx[f],
                Target::Solo(c, s) => cue[c.index()][s],
                Target::Bypass(_)
                | Target::CueLevel(_)
                | Target::Cue(..)
                | Target::Generator(_)
                | Target::Talkback(_)
                | Target::AutomixGroup(..)
                | Target::AutomixMember(..) => true,
            };
            carried || !same(value, shown)
        })
        .map(|(slot, _)| slot)
        .collect()
}

impl Plan {
    /// Builds the plan of `show` from its layout. Control thread; allocates
    /// every buffer and every FX instance (`Fx::new` with the show's
    /// parameter values and bypass).
    ///
    /// `workers` is the admitted worker count (at least 1). `previous` is the
    /// plan that the lead will run just before this one (the last plan sent,
    /// not yet installed). The compiler builds the carry-over map against
    /// it: an FX instance carries over if its ID, kind and width are
    /// unchanged (also after `MoveFx`); strip state carries over by strip
    /// ID and width; send and compensation state by (sending strip, its
    /// width, bus); a rack by strip, format, plug-in IDs and runtime (kind
    /// and epoch). With a `previous` plan, a new strip or send fades in from
    /// off, and so does a strip whose width changed, with its sends. It also
    /// marks what `previous` does before this plan installs
    /// ([`Plan::hold_frames`]): the strips that the change affects fade down
    /// there and up here, an FX with no latency that goes crosses to dry
    /// there (one that comes starts dry here), and a send or output entry
    /// that goes fades out there. A new send or output entry fades in at the
    /// input of its delay, and a new key feeds its detector the instance's
    /// own input until its delay is full. Without a `previous` plan (an
    /// engine start), the generator and talkback start off, whatever the
    /// show holds, so power-on never starts a tone.
    ///
    /// `racks` opens the lane of each new rack ([`RackHost::open`]); a
    /// carried rack keeps its lane. Without it, and for a rack with no
    /// runtime, a new rack has no lane and plays its fallback.
    pub fn build(
        id: PlanId,
        layout: Layout,
        show: &Show,
        workers: usize,
        previous: Option<&Plan>,
        racks: Option<&mut dyn RackHost>,
    ) -> Self {
        let config = *layout.config();
        let rate = config.rate;
        let frames = config.block.frames();
        let fade = previous.is_some();
        let carry = previous.map_or_else(Carry::default, |old| Carry::new(old, &layout, rate));
        let handover = previous.map_or_else(Handover::default, |old| {
            Handover::new(old, &layout, &carry, show, rate)
        });
        let Racks {
            cells: rack_cells,
            stats: rack_stats,
        } = Racks::build(&layout, show, &carry, previous, racks);

        // A new strip state (used only if its strip does not carry) waits
        // for its inserts to fill before its strip fade rises.
        let rise = |index: usize| fade.then(|| insert_latency(&layout.strips[index]));
        let channels = show.channels.len();
        let states = (show.channels.iter().enumerate())
            .map(|(i, channel)| StripState::channel(rate, channel, show, rise(i)))
            .chain(
                (show.buses.iter().enumerate())
                    .map(|(i, bus)| StripState::bus(rate, bus, show, rise(channels + i))),
            );
        let strips = states.map(AtomicRefCell::new).collect();
        let (taps, places) = tap_banks(&layout);
        let starts_dry = handover.starts_dry(&layout, &carry);
        let fx = (layout.fx.iter().zip(starts_dry))
            .map(|(plan, dry)| {
                let insert = if plan.active {
                    match show.fx(plan.id) {
                        Ok(instance) => Insert::new(rate, frames, instance, plan.format, dry),
                        Err(_) => Insert::new(
                            rate,
                            frames,
                            &FxInstance::new(plan.id, plan.kind, plan.width),
                            plan.format,
                            dry,
                        ),
                    }
                } else {
                    Insert::placeholder(rate)
                };
                AtomicRefCell::new(insert)
            })
            .collect();
        let buses = new_buses(&layout, show, fade);
        let keys = (layout.keys.iter())
            .map(|key| AtomicRefCell::new(KeyFeed::new(rate, frames, key.width, key.delay, fade)))
            .collect();
        let cues = CueId::ALL.map(|cue| {
            (layout.cues[cue.index()])
                .map(|plan| AtomicRefCell::new(new_cue(&layout, show, cue, plan, fade)))
        });
        let signals = Signals::new(rate, frames, show, fade);
        let meters = meter_cells(&layout);
        let outputs = layout
            .outputs
            .iter()
            .map(|output| AtomicRefCell::new(OutputState::new(output, rate, frames, fade)))
            .collect();
        let automix = (layout.automix.iter())
            .map(|group| {
                AtomicRefCell::new(GroupState::new(rate, group, &layout.strips, show, fade))
            })
            .collect();

        Self {
            id,
            config,
            workers: workers.max(1),
            layers: layout.layers.iter().map(Vec::len).collect(),
            input: AtomicRefCell::new(Planar::new(usize::from(config.io.inputs), frames)),
            output: AtomicRefCell::new(Planar::new(usize::from(config.io.outputs), frames)),
            strips,
            taps,
            places,
            fx,
            racks: rack_cells,
            rack_stats,
            buses,
            keys,
            listens: [(); 2].map(|()| Listen::new(frames)),
            cues,
            signals: AtomicRefCell::new(signals),
            outputs,
            automix,
            install: install_slots(&layout, &carry),
            carry,
            handover,
            meters,
            analyser: Analyser::new(frames),
            layout,
        }
    }

    /// The ID.
    pub fn id(&self) -> PlanId {
        self.id
    }

    /// The facts that the plan was built for.
    pub fn config(&self) -> &PlanConfig {
        &self.config
    }

    /// The largest compensated path latency of the alignment groups, in
    /// frames.
    pub fn latency(&self) -> u32 {
        self.layout.latency()
    }

    /// One full set of control changes, bounded by the parameter ring.
    pub(crate) fn record_limit(&self) -> usize {
        self.layout.targets.len().min(crate::runtime::PARAM_RING)
    }

    /// The slot of `target` in this plan, or `None` if the plan has no such
    /// target. Control thread; no allocation.
    pub fn param_slot(&self, target: &ParamRef) -> Option<ParamSlot> {
        self.layout.slots.get(target).copied()
    }

    /// The value that the plan installs for `target`, for a test.
    #[cfg(test)]
    pub(crate) fn installed_value(&self, target: &ParamRef) -> Option<ParamValue> {
        let slot = self.param_slot(target)?;
        self.layout.values.get(slot.0 as usize).copied()
    }

    /// The meter cells. The control thread reads them and turns the detail
    /// and output meters on and off ([`Meters::request`]).
    pub fn meters(&self) -> &Meters {
        &self.meters
    }

    /// The source of `tap` in this plan, or `None` if the plan does not run
    /// it: the strip is not in the plan, or no output plays Cue A.
    pub fn tap_source(&self, tap: SpectrumTap) -> Option<TapSource> {
        match tap {
            SpectrumTap::Strip(strip, tap) => {
                Some(TapSource::Strip(self.meters.index(strip)?, tap))
            }
            SpectrumTap::Cue => {
                let last = self.layout.layers.last()?;
                last.contains(&Job::Cue(CueId::A)).then_some(TapSource::Cue)
            }
            SpectrumTap::Fx(id, side) => {
                // A rack's plug-ins read none: their insert is the rack.
                let index = (self.layout.fx.iter()).position(|fx| fx.id == id)?;
                let racked = (self.layout.racks.iter()).any(|rack| rack.fx.contains(&index));
                (!racked).then_some(TapSource::Fx(
                    index,
                    side == lambda_protocol::FxSide::Output,
                ))
            }
        }
    }

    /// Asks the analyser slot `slot` to read `source` in this plan, or
    /// nothing, from the next block. Control thread; no allocation.
    pub fn request_tap(&self, slot: usize, source: Option<TapSource>) {
        self.analyser.request(slot, source);
    }

    /// Asks the meter slot `slot` to read `source` in this plan, from the
    /// next block, with `mark` in the header of each block. Control
    /// thread; no allocation.
    pub fn request_meter(&self, slot: usize, source: MeterSource, mark: u32) {
        self.analyser.request_meter(slot, source, mark);
    }

    /// Asks key listen to play the filtered key of `fx` on the cue bus
    /// `cue` in this plan, or nothing, from the next block. An instance
    /// that does not run a kernel that takes a key plays nothing, and so
    /// does a cue bus that the plan does not build. Control thread; no
    /// allocation.
    pub fn request_listen(&self, fx: Option<FxId>, cue: CueId) {
        let index = fx.and_then(|id| {
            (self.layout.fx.iter()).position(|plan| plan.id == id && plan.keyable())
        });
        let built = self.layout.cues[cue.index()].is_some();
        self.listens[cue.index()].request(index.filter(|_| built));
    }

    /// The side-chain keys that arrive late at their instance, with the lag
    /// in frames (architecture section 5). Control thread; allocates.
    pub fn key_lags(&self) -> Vec<KeyLag> {
        (self.layout.key_lags())
            .map(|(fx, frames)| KeyLag { fx, frames })
            .collect()
    }

    /// The latency of each output alignment group, the default group first
    /// (architecture section 5, "Alignment groups"): one block, the path
    /// latency that its outputs play at and `receive` (the AES67 receive
    /// delay), and its fixed latency plus `receive`. The paths of a group
    /// are those of the taps that its outputs play and, with a cue output,
    /// those of every strip. Every group with a cue output plays at the
    /// largest latency of those groups. Control thread; allocates.
    pub fn group_latencies(&self, receive: u32) -> Vec<GroupLatency> {
        let block = u32::from(self.layout.config().block.get());
        (self.layout.groups.iter())
            .map(|group| GroupLatency {
                group: group.id,
                latency: block.saturating_add(group.latency).saturating_add(receive),
                fixed: group.fixed.map(|fixed| fixed.saturating_add(receive)),
                over: group.over,
            })
            .collect()
    }

    /// True if a change of the tap of the send from `from` to `to` (a
    /// parameter) moves the send in time, so that it needs a new plan, with
    /// the strip fade: the bus takes its pre-fader sources before the
    /// inserts, and the inserts of the sending strip have latency, also
    /// latency that alignment leaves out. Control thread; no allocation.
    pub fn tap_moves_alignment(&self, from: StripRef, to: BusId) -> bool {
        let layout = &self.layout;
        (layout.sources.iter()).any(|source| {
            let strip = &layout.strips[source.from];
            source.bus == to
                && strip.strip == from
                && source.pre_insert
                && insert_latency(strip) > 0
        })
    }

    /// Latches the analyser and key listen requests for the next block.
    /// `active` is the last result. Returns true if an analyser slot reads
    /// a source. The lead calls it before each block. No allocation.
    pub(crate) fn latch_taps(&self, active: bool) -> bool {
        self.listens.iter().for_each(Listen::latch);
        self.analyser.latch(active)
    }

    /// Pushes the block of each latched analyser and meter slot into its
    /// ring. The lead calls it after a block for which [`Plan::latch_taps`]
    /// returned true. No allocation.
    pub(crate) fn push_taps(&self, rings: &mut [Producer<f32>], meters: &mut MeterTx) {
        self.analyser.push(rings, meters);
    }

    /// The state and counters of each rack, in strip order. Control
    /// thread; allocates.
    pub fn rack_reports(&self) -> Vec<RackReport> {
        (self.layout.racks.iter().zip(&self.rack_stats))
            .map(|(rack, stats)| {
                let counts = stats.read();
                RackReport {
                    fx: rack.ids.clone(),
                    state: counts.state,
                    misses: counts.misses,
                    faults: counts.faults,
                    fallbacks: counts.fallbacks,
                    replacements: counts.replacements,
                    latency: counts.latency,
                    runtime: rack.runtime.kind,
                    window_ns: u32::try_from(rack.window.as_nanos()).unwrap_or(u32::MAX),
                    time: counts.time,
                    unmeasured: rack.unmeasured.clone(),
                    costs: Vec::new(),
                    need_ns: 0,
                }
            })
            .collect()
    }

    /// The measured block time of each rack that holds one plug-in: the
    /// 99th percentile of its last [`crate::rack::MEASURE_BLOCKS`] timed
    /// blocks. Control thread; allocates.
    pub fn rack_measurements(&self) -> Vec<(FxId, std::time::Duration)> {
        (self.layout.racks.iter().zip(&self.rack_stats))
            .filter_map(|(rack, stats)| match rack.ids[..] {
                [fx] => Some((fx, stats.read().measured?)),
                _ => None,
            })
            .collect()
    }

    /// True if `fx` is an enabled plug-in in a rack of this plan. A
    /// disabled one is a slot that is off: it does not run.
    pub fn runs_plugin(&self, fx: FxId) -> bool {
        (self.layout.racks.iter())
            .any(|rack| (rack.ids.iter().zip(&rack.off)).any(|(id, off)| *id == fx && !off))
    }

    /// The frames that the lead runs `old` after [`Plan::prepare`] before it
    /// installs this plan, or `None` if this plan installs at once: it
    /// fades no strip, send or output and crosses no insert to dry, or it
    /// was not built against `old`. No allocation.
    pub(crate) fn hold_frames(&self, old: &Plan) -> Option<u32> {
        (self.carry.from == Some(old.id) && old.id != self.id && !self.handover.is_empty())
            .then_some(self.handover.frames)
    }

    /// Asks `old` to hand over: its affected strips fade down, the inserts
    /// with no latency that this plan leaves out cross to dry, and the
    /// sends and output entries that this plan leaves out fade out. The
    /// lead calls it once, between blocks, when [`Plan::hold_frames`] is
    /// `Some`. No allocation.
    pub(crate) fn prepare(&self, old: &Plan) {
        // The handover's indices are those of the plan that this one was
        // built against: no other plan takes them.
        if self.carry.from != Some(old.id) {
            return;
        }
        for &(o, pre_insert) in &self.handover.fade {
            old.strips[o].borrow_mut().fade.down(pre_insert);
        }
        for &fx in &self.handover.dry {
            old.fx[fx].borrow_mut().leave();
        }
        for &source in &self.handover.sends {
            old.source(source).leave();
        }
        for &output in &self.handover.outputs {
            old.outputs[output].borrow_mut().fade.set_muted(true);
        }
        for &(group, member) in &self.handover.automix {
            old.automix[group].borrow_mut().leave(member);
        }
        for cue in &self.handover.idle {
            if let Some(cell) = &old.cues[cue.index()] {
                cell.borrow_mut().idle_hold = usize::MAX;
            }
        }
    }

    /// Makes this plan ready to replace `old`: moves the state of every
    /// surviving FX instance, strip, send and compensation delay from `old`
    /// into this plan (swaps cell contents, so `old` takes the unused new
    /// state), and the generator and talkback always, then applies the show
    /// value of every slot as a target. A carried strip that faded down for
    /// this plan fades up. A cue source moves with its strip while its delay
    /// keeps its stages; a solo that starts clears its stale history.
    ///
    /// With the state of `old`, it applies only the slots of [`install_slots`]:
    /// a new object is already settled at its show value. Otherwise it
    /// applies every slot.
    ///
    /// The lead calls it once, between blocks, before
    /// [`Pool::install`](crate::exec::Pool::install). If `old` is not the
    /// plan that was built as `previous`, nothing carries over. No
    /// allocation and no free.
    pub(crate) fn install(&self, old: &Plan) {
        let carried = self.carry.from == Some(old.id) && old.id != self.id;
        if carried {
            for &(o, n) in &self.carry.strips {
                swap(&self.strips[n], &old.strips[o]);
                (self.taps_mut(n)).take_over(&mut old.taps_mut(o));
                // A preamp model that turns on or off keeps the stage that
                // this plan built; the strip fades over the change.
                let (mut state, mut built) =
                    (self.strips[n].borrow_mut(), old.strips[o].borrow_mut());
                if state.input.preamp.is_some() != built.input.preamp.is_some() {
                    mem::swap(&mut state.input.preamp, &mut built.input.preamp);
                }
            }
            for &(n, wait) in &self.handover.rise {
                self.strips[n].borrow_mut().fade.up(wait);
            }
            for &(o, n) in &self.carry.fx {
                swap(&self.fx[n], &old.fx[o]);
            }
            for &(o, n, same_delays) in &self.carry.racks {
                let mut old = old.racks[o].borrow_mut();
                self.racks[n].borrow_mut().take_over(&mut old, same_delays);
            }
            for &(o, n) in &self.carry.sources {
                let mut source = self.source(n);
                mem::swap(&mut *source, &mut *old.source(o));
                source.set_plan(&self.layout.sources[n]);
            }
            for &(o, n) in &self.carry.keys {
                swap(&self.keys[n], &old.keys[o]);
                self.keys[n].borrow_mut().set(self.layout.keys[n].delay);
            }
            for &(o, n) in &self.carry.outputs {
                swap(&self.outputs[n], &old.outputs[o]);
                for delay in &mut self.outputs[n].borrow_mut().delays {
                    delay.set(self.layout.outputs[n].delay);
                }
            }
            for &(og, ok, g, k, detector, pads) in &self.carry.automix {
                let mut new = self.automix[g].borrow_mut();
                let mut old = old.automix[og].borrow_mut();
                if detector {
                    mem::swap(&mut new.kernels[k], &mut old.kernels[ok]);
                }
                if pads {
                    let (new, old) = (&mut new.members[k], &mut old.members[ok]);
                    mem::swap(&mut new.pad, &mut old.pad);
                    let pad = self.layout.automix[g].pads[k];
                    new.pad.iter_mut().for_each(|delay| delay.set(pad));
                }
            }
            // A group of the same mode keeps its NOM gain. It holds no index
            // into its members: the last microphone is a flag of the member
            // kernel, which moves with its member above or goes with it.
            for (plan, cell) in self.layout.automix.iter().zip(&self.automix) {
                let same = (old.layout.automix.iter())
                    .position(|o| o.id == plan.id && o.mode == plan.mode);
                if let Some(o) = same {
                    let mut new = cell.borrow_mut();
                    mem::swap(&mut new.group, &mut old.automix[o].borrow_mut().group);
                }
            }
            swap(&self.signals, &old.signals);
            for cue in CueId::ALL {
                let (Some(new), Some(old), Some(plan)) = (
                    &self.cues[cue.index()],
                    &old.cues[cue.index()],
                    self.layout.cues[cue.index()],
                ) else {
                    continue;
                };
                let (mut new, mut old) = (new.borrow_mut(), old.borrow_mut());
                new.take_over(&mut old);
                for &(o, n) in &self.carry.cue[cue.index()] {
                    mem::swap(&mut new.sources[n], &mut old.sources[o]);
                    new.sources[n].set(self.layout.strips[n].cue_delay);
                }
                if self.carry.cue_idle[cue.index()] {
                    mem::swap(&mut new.idle, &mut old.idle);
                    if let Some(idle) = plan.idle {
                        new.idle.set(self.layout.strips[idle].cue_delay);
                    }
                } else if let Some(idle) = plan.idle {
                    // A new idle source: its delay starts empty, so its
                    // gate opens from zero once the delay is full. The
                    // source before faded out in the handover, or was
                    // silence.
                    new.idle_gate.set_muted(true);
                    new.idle_gate.reset();
                    let delay = self.layout.strips[idle].cue_delay;
                    new.idle_hold = usize::try_from(delay).unwrap_or(usize::MAX);
                }
            }
        }
        if carried {
            for &slot in &self.install {
                self.apply(ParamSlot(slot), self.layout.values[slot as usize]);
            }
        } else {
            for (slot, value) in (0..).zip(&self.layout.values) {
                self.apply(ParamSlot(slot), *value);
            }
        }
    }

    /// Sets the target of one slot. The lead calls it between blocks. A
    /// slot out of range or a value of the wrong kind is ignored. No
    /// allocation.
    ///
    /// No change steps the audio (`spec/dsp/base.md`, "Engine switches"):
    /// the source side and polarity crossfade over 5 ms; a send tap or
    /// follow pan change dips its sends; a solo fades its cue source; send
    /// on/off, levels, pan, bypass and FX parameters are smoothed by their
    /// primitive or kernel.
    #[allow(clippy::too_many_lines, reason = "one short arm per target kind")]
    pub(crate) fn apply(&self, slot: ParamSlot, value: ParamValue) {
        let Some(&target) = (usize::try_from(slot.0).ok()).and_then(|i| self.layout.targets.get(i))
        else {
            return;
        };
        let rate = self.config.rate;
        match (target, value) {
            (Target::Source(strip), ParamValue::Source(side)) => {
                self.strips[strip].borrow_mut().source.set(side);
            }
            (Target::Trim(strip), ParamValue::Number(db)) => {
                (self.strips[strip].borrow_mut().input.trim).set_gain_db(db);
            }
            (Target::Invert(strip, side), ParamValue::Switch(invert)) => {
                let mut state = self.strips[strip].borrow_mut();
                if let Some(slot) = state.input.polarity.get_mut(side) {
                    slot.set(polarity(invert));
                }
            }
            (Target::Delay(strip), ParamValue::Number(ms)) => {
                // The model keeps a channel within 340 ms; each ring clamps
                // to its own maximum.
                let samples = delay_samples(rate, ms, MAX_BUS_DELAY_MS);
                for delay in &mut self.strips[strip].borrow_mut().input.delay {
                    delay.set_delay_samples(samples);
                }
            }
            (Target::StereoMode(strip), ParamValue::Number(code)) => {
                let mode = StereoMode::from_number(code);
                let mut state = self.strips[strip].borrow_mut();
                if let (Some(image), Some(mode)) = (&mut state.input.image, mode) {
                    image.set_mode(mode);
                }
            }
            (Target::Preamp(strip, param), ParamValue::Number(value)) => {
                if let Some(preamp) = &mut self.strips[strip].borrow_mut().input.preamp {
                    preamp.set_param(param.0, value);
                }
            }
            (Target::StereoWidth(strip), ParamValue::Number(percent)) => {
                if let Some(image) = &mut self.strips[strip].borrow_mut().input.image {
                    image.set_width(percent / 100.0);
                }
            }
            (Target::Mute(strip), ParamValue::Switch(muted)) => {
                self.strips[strip].borrow_mut().mute.set_muted(muted);
                self.automix_member(strip, |group, k| group.set_muted(k, muted));
            }
            (Target::AutomixGroup(group, param), value) => {
                let mut group = self.automix[group].borrow_mut();
                match (param, value) {
                    (AutomixGroupParam::On, ParamValue::Switch(on)) => group.set_on(on),
                    (AutomixGroupParam::Threshold, ParamValue::Number(db)) => {
                        group.group.set_threshold_db(db);
                    }
                    (AutomixGroupParam::NomStep, ParamValue::Number(db)) => {
                        group.group.set_nom_step_db(db);
                    }
                    _ => {}
                }
            }
            (Target::AutomixMember(strip, param), value) => {
                self.automix_member(strip, |group, k| match (param, value) {
                    (AutomixMemberParam::Weight, ParamValue::Number(db)) => {
                        group.kernels[k].set_weight_db(db);
                    }
                    (AutomixMemberParam::Bypass, ParamValue::Switch(bypass)) => {
                        group.set_bypass(k, bypass);
                    }
                    (AutomixMemberParam::Chair, ParamValue::Switch(chair)) => {
                        group.kernels[k].set_chair(chair);
                    }
                    _ => {}
                });
            }
            (Target::Fader(strip), ParamValue::Number(db)) => {
                self.strips[strip].borrow_mut().fader.set_gain_db(db);
            }
            (Target::Pan(strip), ParamValue::Number(pan)) => {
                (self.strips[strip].borrow_mut().pan).set_position(pan / 100.0);
                self.follow(strip, None, pan);
            }
            (Target::FollowPan(strip), ParamValue::Switch(follow)) => {
                self.strips[strip].borrow_mut().follow_pan = follow;
            }
            (Target::SendLevel(source), ParamValue::Number(db)) => {
                self.source(source).send.gain.set_gain_db(db);
            }
            (Target::SendPan(source), ParamValue::Number(pan)) => {
                self.source(source).set_pan(pan);
            }
            (Target::SendTap(source), ParamValue::Tap(tap)) => {
                self.source(source).set_tap(tap);
            }
            (Target::SendOn(source), ParamValue::Switch(on)) => {
                self.source(source).set_on(on);
            }
            (Target::Fx(fx, param), ParamValue::Number(value)) => {
                self.fx[fx].borrow_mut().set_param(param, value);
            }
            (Target::Bypass(fx), ParamValue::Switch(bypass)) => {
                self.fx[fx].borrow_mut().set_bypass(bypass);
            }
            (Target::Solo(cue, strip), ParamValue::Solo(solo)) => {
                if let Some(cue) = &self.cues[cue.index()]
                    && let Some(source) = cue.borrow_mut().sources.get_mut(strip)
                {
                    source.solo = solo;
                }
            }
            (Target::CueLevel(cue), ParamValue::Number(db)) => {
                if let Some(cue) = &self.cues[cue.index()] {
                    cue.borrow_mut().level.set_gain_db(db);
                }
            }
            (Target::Cue(cue, param), value) => {
                if let Some(cue) = &self.cues[cue.index()] {
                    cue.borrow_mut().set(rate, param, value);
                }
            }

            (Target::Generator(param), value) => {
                self.signals.borrow_mut().set_generator(param, value);
            }
            (Target::Talkback(param), value) => {
                self.signals.borrow_mut().set_talkback(param, value);
            }
            (target, ParamValue::Number(value)) => self.apply_surround(target, value),
            _ => {}
        }
    }

    /// Runs `change` on the automix group state and member index of the
    /// strip at `strip`, if it is a member of a group that runs. No
    /// allocation.
    fn automix_member(&self, strip: usize, change: impl FnOnce(&mut GroupState, usize)) {
        if let Some((group, member)) = self.layout.strips[strip].automix {
            change(&mut self.automix[group].borrow_mut(), member);
        }
    }

    /// Sets a position value of a channel or of a send, or a send's LFE
    /// level. Any other target is ignored. No allocation.
    fn apply_surround(&self, target: Target, value: f32) {
        match target {
            Target::Position(strip, param) => self.follow(strip, Some(param), value),
            Target::SendPosition(source, param) => {
                self.source(source).set_position(param, value);
            }
            Target::SendLfe(source) => self.source(source).set_lfe(value),
            _ => {}
        }
    }

    /// Gives the pan (`param` `None`) or a position value of the channel at
    /// strip index `strip` to every source of the channel, for follow pan
    /// into surround buses. No allocation.
    fn follow(&self, strip: usize, param: Option<lambda_model::ChannelParam>, value: f32) {
        let outgoing = &self.layout.outgoing[self.layout.strips[strip].outgoing.clone()];
        for &source in outgoing {
            self.source(source).follow(param, value);
        }
    }

    /// The state of one source, by source index of the layout, for change.
    fn source(&self, index: usize) -> AtomicRefMut<'_, Source> {
        let bus = self.layout.sources[index].to;
        let first = self.layout.strips[bus].sources.start;
        AtomicRefMut::map(self.buses[bus - self.layout.channels].borrow_mut(), |bus| {
            bus.parts.iter_mut().for_each(|part| part.steady = None);
            &mut bus.sources[index - first]
        })
    }

    /// The taps of a strip, by strip index.
    fn taps(&self, strip: usize) -> AtomicRef<'_, TapHistory> {
        let TapPlace { bank, index } = self.places[strip];
        AtomicRef::map(self.taps[bank].borrow(), |bank| &bank[index])
    }

    /// The taps of a strip, by strip index, for its task and for the lead
    /// between blocks. The other strips of the task share the borrow.
    fn taps_mut(&self, strip: usize) -> AtomicRefMut<'_, TapHistory> {
        let TapPlace { bank, index } = self.places[strip];
        AtomicRefMut::map(self.taps[bank].borrow_mut(), |bank| &mut bank[index])
    }

    /// Adds `lanes` to `bus` in order, [`PASS`] or fewer in a pass.
    fn add_lanes(&self, lanes: &[Lane], copies: &mut Planar, bus: &mut Planar) {
        for mut lanes in lanes.chunk_by(Lane::joins) {
            while let Some((pass, rest)) = lanes.split_first_chunk::<PASS>() {
                self.add_pass(pass, copies, bus);
                lanes = rest;
            }
            if let Some((pass, rest)) = lanes.split_first_chunk::<4>() {
                self.add_pass(pass, copies, bus);
                lanes = rest;
            }
            if let Some((pass, rest)) = lanes.split_first_chunk::<2>() {
                self.add_pass(pass, copies, bus);
                lanes = rest;
            }
            if let Some((pass, _)) = lanes.split_first_chunk::<1>() {
                self.add_pass(pass, copies, bus);
            }
        }
    }

    /// One pass of [`Plan::add_lanes`]. Lanes in a row whose taps one task
    /// wrote share a borrow.
    fn add_pass<const N: usize>(&self, lanes: &[Lane; N], copies: &mut Planar, bus: &mut Planar) {
        let banks: [Option<AtomicRef<'_, Box<[TapHistory]>>>; N] = std::array::from_fn(|slot| {
            let bank = lanes[slot].from.bank;
            (slot == 0 || lanes[slot - 1].from.bank != bank).then(|| self.taps[bank].borrow())
        });
        let mut bank: &[TapHistory] = &[];
        let from = std::array::from_fn(|slot| {
            if let Some(next) = &banks[slot] {
                bank = next;
            }
            &bank[lanes[slot].from.index]
        });
        add_pass(from, lanes, copies, bus);
    }

    /// The I/O input block, for the lead to fill before the block.
    pub(crate) fn input_mut(&self) -> AtomicRefMut<'_, Planar> {
        self.input.borrow_mut()
    }

    /// Assembles the I/O output block and returns it. The lead calls it
    /// after the block, when every task is done: it clears the block, then
    /// copies each output patch entry in patch order (the delayed bus or
    /// direct signal of its output task, or a cue bus). The result does not
    /// change until the next block. No allocation.
    pub(crate) fn output(&self) -> AtomicRef<'_, Planar> {
        {
            let mut output = self.output.borrow_mut();
            output.fill(0.0);
            let cues = self
                .cues
                .each_ref()
                .map(|cue| cue.as_ref().map(AtomicRefCell::borrow));
            for (plan, state) in self.layout.outputs.iter().zip(&self.outputs) {
                match plan.source {
                    OutputSignal::Cue(cue) => {
                        let Some(cue) = &cues[cue.index()] else {
                            continue;
                        };
                        copy_out(&mut output, plan, &cue.bus);

                        let fade = &mut state.borrow_mut().fade;
                        if (fade.settled()).is_none_or(|gain| gain.to_bits() != 1.0_f32.to_bits()) {
                            let sides =
                                plan.first..plan.first + plan.channels.min(cue.bus.channels());
                            gain_chunks(
                                output.frames(),
                                |gains| fade.next_gains(gains),
                                |frames, gains| {
                                    for side in sides.clone() {
                                        let samples = &mut output.channel_mut(side)[frames.clone()];
                                        for (sample, gain) in samples.iter_mut().zip(gains) {
                                            *sample = lambda_dsp::flush_subnormal(*sample * gain);
                                        }
                                    }
                                },
                            );
                        }
                    }
                    _ => copy_out(&mut output, plan, &state.borrow().scratch),
                }
            }
            if self.meters.outputs_on() {
                self.meters.outputs(output.iter().map(peak));
            }
        }
        self.output.borrow()
    }

    /// One channel: [`Plan::channel_input`], [`Plan::inserts`], then
    /// [`Plan::finish`]. `analysing` is the analyser mask of the block.
    fn run_channel(&self, index: usize, history: &mut TapHistory, analysing: u32) {
        let mut state = self.strips[index].borrow_mut();
        let (taps, state) = (history.advance(), &mut *state);
        self.channel_input(index, taps, state, analysing);
        self.inserts(index, taps, state, analysing);
        self.finish(index, taps, state, analysing);
    }

    /// The members of one automix group (`spec/dsp/automix.md`): each
    /// member's input, inserts, alignment pad and detector; the group's
    /// pass; then each member's gain, its automix meters and the rest of its
    /// strip. The gain comes after the pre-fader tap, so monitor sends and
    /// PFL do not have it, or before it with the group's monitor switch.
    fn run_automix(&self, group: usize, analysing: u32) {
        let plan = &self.layout.automix[group];
        let frames = self.config.block.frames();
        let mut state = self.automix[group].borrow_mut();
        let GroupState {
            group: kernel,
            kernels,
            members,
        } = &mut *state;
        for ((&index, member), pads) in plan
            .members
            .iter()
            .zip(kernels.iter_mut())
            .zip(members.iter_mut())
        {
            let mut history = self.taps_mut(index);
            let taps = history.advance();
            let mut strip = self.strips[index].borrow_mut();
            self.channel_input(index, taps, &mut strip, analysing);
            self.inserts(index, taps, &mut strip, analysing);
            for (side, pad) in taps.pre.iter_mut().zip(&mut pads.pad) {
                pad.process(side);
            }
            let mut sides: [&[f32]; 2] = [&[]; 2];
            for (slot, side) in sides.iter_mut().zip(taps.pre.iter()) {
                *slot = side;
            }
            member.detect(&sides[..taps.pre.channels().min(2)], frames);
        }
        kernel.mix(kernels, frames);
        let gain = |member: &mut Member, signal: &mut Planar| {
            let mut sides: [&mut [f32]; 2] = [&mut [], &mut []];
            let width = signal.channels().min(2);
            for (slot, side) in sides.iter_mut().zip(signal.iter_mut()) {
                *slot = side;
            }
            member.apply(&mut sides[..width], frames);
        };
        for (&index, member) in plan.members.iter().zip(kernels.iter_mut()) {
            let mut history = self.taps_mut(index);
            let taps = history.now_mut();
            let mut strip = self.strips[index].borrow_mut();
            if plan.monitors {
                gain(member, &mut taps.pre);
                self.pre_fader(index, taps, &mut strip, analysing);
            } else {
                self.pre_fader(index, taps, &mut strip, analysing);
                gain(member, &mut taps.post);
            }
            let (db, open) = member.meter();
            self.meters.automix(index, db, open);
            self.post_fader(index, taps, &mut strip, analysing);
        }
    }

    /// The input of a channel up to its inserts: patch input (a change of
    /// source side crossfades the old input into the new one), trim,
    /// polarity, the preamp model, stereo image and alignment.
    fn channel_input(&self, index: usize, taps: &mut Taps, state: &mut StripState, analysing: u32) {
        let inputs = &self.layout.strips[index].inputs;
        let first = |side: SourceSide| inputs[side_index(side)];
        let io = self.input.borrow();
        if let (Some(side), Some(trim), 0) = (
            state.source.settled(),
            state.input.trim.settled(),
            analysing,
        ) {
            // The common case: the copy, the input meter and the trim in one
            // pass. An unpatched side is silence, whose peak is 0.
            let first = first(side);
            let sides = taps.pre.iter_mut().enumerate();
            let peaks = sides.map(|(offset, channel)| {
                let Some(first) = first else {
                    channel.fill(0.0);
                    return 0.0;
                };
                gain_into(io.channel(first + offset), trim, channel)
            });
            self.meters.peak(index, MeterTap::Input, peaks);
            drop(io);
            state.input.polarity(&mut taps.pre);
            self.align_input(taps, state);
            return;
        }
        if let Some(side) = state.source.settled() {
            for (offset, channel) in taps.pre.iter_mut().enumerate() {
                match first(side) {
                    Some(first) => channel.copy_from_slice(io.channel(first + offset)),
                    None => channel.fill(0.0),
                }
            }
        } else {
            for frame in 0..taps.pre.frames() {
                let blend = state.source.advance();
                for (offset, channel) in taps.pre.iter_mut().enumerate() {
                    channel[frame] = blend.mix(|side| {
                        first(side).map_or(0.0, |first| io.channel(first + offset)[frame])
                    });
                }
            }
        }
        drop(io);
        self.tap(index, MeterTap::Input, &taps.pre, analysing);
        state.input.trim(&mut taps.pre);
        self.align_input(taps, state);
    }

    /// The input of a channel after trim and polarity: the preamp model, the
    /// stereo image and the alignment, then the pre-insert tap.
    #[allow(clippy::unused_self, reason = "a stage of the strip, as the others")]
    fn align_input(&self, taps: &mut Taps, state: &mut StripState) {
        state.input.preamp(&mut taps.pre);
        state.input.image(&mut taps.pre);
        state.input.delay(&mut taps.pre);
        taps.keep_pre_insert();
    }

    /// One bus: gathers its sources in order, then the generator and
    /// talkback where it is their destination, trim and polarity, then
    /// [`Plan::finish`] (with the bus delay after the inserts).
    fn run_bus(&self, index: usize, analysing: u32) {
        let mut history = self.taps_mut(index);
        if self.layout.strips[index].early == 0 {
            history.advance().pre.fill(0.0);
        }
        let taps = history.now_mut();
        let mut state = self.strips[index].borrow_mut();
        self.mix_sources(index, false, state.follow_pan, &mut taps.pre);
        let reads = self.layout.strips[index].signals;
        if reads != Reads::default() {
            self.signals.borrow().mix(reads, &mut taps.pre);
        }
        self.tap(index, MeterTap::Input, &taps.pre, analysing);
        state.input.trim(&mut taps.pre);
        taps.keep_pre_insert();
        self.inserts(index, taps, &mut state, analysing);
        self.finish(index, taps, &mut state, analysing);
    }

    /// Starts the block of a bus with its early sources. [`Plan::run_bus`]
    /// adds the others one layer later.
    fn run_gather(&self, index: usize) {
        let mut history = self.taps_mut(index);
        let taps = history.advance();
        taps.pre.fill(0.0);
        let follow_pan = self.strips[index].borrow().follow_pan;
        self.mix_sources(index, true, follow_pan, &mut taps.pre);
    }

    /// Adds the early sources of the bus at strip index `index`, or the
    /// others, to `bus` in source order: in the lanes of the last block
    /// while every source of the part is steady, else each source on its
    /// own terms.
    fn mix_sources(&self, index: usize, early: bool, follow_pan: bool, bus: &mut Planar) {
        let mut mix = self.buses[index - self.layout.channels].borrow_mut();
        let BusMix {
            sources,
            scratch,
            copies,
            parts: [first, others],
        } = &mut *mix;
        let strip = &self.layout.strips[index];
        let (range, BusPart { lanes, steady }) = if early {
            (0..strip.early, first)
        } else {
            (strip.early..strip.sources.len(), others)
        };
        if *steady == Some(follow_pan) {
            self.add_lanes(lanes, copies, bus);
            return;
        }
        lanes.clear();
        let mut added = 0;
        let mut moving = false;
        let mut bank: Option<(usize, AtomicRef<'_, Box<[TapHistory]>>)> = None;
        let plans = &self.layout.sources[strip.sources.clone()][range.clone()];
        for (source, plan) in sources[range].iter_mut().zip(plans) {
            // Sources in a row whose taps one task wrote share a borrow.
            let place = self.places[plan.from];
            let (_, taps) = match bank.take() {
                Some(held) if held.0 == place.bank => bank.insert(held),
                _ => bank.insert((place.bank, self.taps[place.bank].borrow())),
            };
            let from = &taps[place.index];
            match source.prepare(from, follow_pan, scratch, bus.channels()) {
                Step::Off => {}
                // One lane per source: `lanes` has room for every source.
                Step::Settled(source) => lanes.push(Lane::new(place, source, bus.frames())),
                Step::Moving(samples) => {
                    // The sources before this one come first.
                    if added < lanes.len() {
                        self.add_lanes(&lanes[added..], copies, bus);
                        added = lanes.len();
                    }
                    source.add(samples, from, scratch, bus);
                    moving = true;
                }
            }
        }
        drop(bank);
        self.add_lanes(&lanes[added..], copies, bus);
        *steady = (!moving).then_some(follow_pan);
    }

    /// The inserts of a strip, in order.
    ///
    /// An insert's detail meters cost one relaxed load while off. While on,
    /// they add the peaks before and after the insert and the kernel's
    /// meter values. A rack's plug-ins read the rack's input and output.
    fn inserts(&self, index: usize, taps: &mut Taps, state: &mut StripState, analysing: u32) {
        let plan = &self.layout.strips[index];
        let mut racks = plan.racks.clone().peekable();
        let mut rack_end = plan.inserts.start;
        for (position, fx) in plan.inserts.clone().enumerate() {
            if fx < rack_end {
                // A later plug-in of a rack that already ran.
                continue;
            }
            if let Some(&rack) = racks.peek()
                && self.layout.racks[rack].fx.start == fx
            {
                racks.next();
                let range = self.layout.racks[rack].fx.clone();
                rack_end = range.end;
                let plugins = position..position + range.len();
                let detail = (plugins.clone())
                    .any(|p| self.meters.fx(index, p).is_some_and(FxCells::detail));
                let input = if detail {
                    peaks(&taps.pre)
                } else {
                    [0.0; MAX_BUS_CHANNELS]
                };
                if self.run_rack(rack, range, &mut taps.pre) {
                    // The rack waits for a switch of its slots: the strip
                    // stays down until the new path is full (architecture
                    // 5.1, "Slots that are off").
                    let wait =
                        insert_latency(plan).saturating_add(u32::from(self.config.block.get()));
                    state.fade.hold(wait);
                }
                if detail {
                    let output = peaks(&taps.pre);
                    for cells in plugins.filter_map(|p| self.meters.fx(index, p)) {
                        if cells.detail() {
                            cells.peaks(input, output);
                        }
                    }
                }
                continue;
            }
            self.insert(index, position, fx, taps, analysing);
        }
    }

    /// One insert, not of a rack: the instance `fx` at `position` of the
    /// strip at `index`.
    fn insert(&self, index: usize, position: usize, fx: usize, taps: &mut Taps, analysing: u32) {
        let mut passing = self.enter(index, position, fx, &taps.pre, analysing);
        let plan_fx = &self.layout.fx[fx];
        let key = plan_fx.key.map(|key| self.feed_key(key, index, taps));
        // The first cue bus that listens to this instance takes the
        // key; the other one, if it listens too, gets a copy.
        let mut listens = (self.listens.iter())
            .filter(|listen| plan_fx.keyable() && listen.running() == Some(fx))
            .map(|listen| listen.key.borrow_mut());
        let mut first = listens.next();
        passing.insert.process(
            &mut taps.pre,
            (key.as_deref())
                .filter(|key| key.full)
                .map(|key| &key.signal),
            first.as_deref_mut(),
        );
        if let (Some(first), Some(mut second)) = (&first, listens.next()) {
            for (to, from) in second.iter_mut().zip(first.iter()) {
                to.copy_from_slice(from);
            }
        }
        drop(first);
        drop(key);
        self.leave(&passing, &taps.pre, analysing);
    }

    /// Takes the instance `fx` for the block, and reads `signal` before it.
    fn enter(
        &self,
        index: usize,
        position: usize,
        fx: usize,
        signal: &Planar,
        analysing: u32,
    ) -> Passing<'_> {
        let cells = self.meters.fx(index, position);
        let detail = cells.is_some_and(FxCells::detail);
        // An analyser slot that reads this insert gets its signal
        // before and after it: one relaxed load while none does.
        self.analyser
            .copy(analysing, TapSource::Fx(fx, false), signal);
        Passing {
            fx,
            insert: self.fx[fx].borrow_mut(),
            cells,
            input: detail.then(|| peaks(signal)),
        }
    }

    /// Reads `signal` after the instance, and its meters.
    fn leave(&self, passing: &Passing<'_>, signal: &Planar, analysing: u32) {
        let Passing {
            fx,
            insert,
            cells,
            input,
        } = passing;
        self.analyser
            .copy(analysing, TapSource::Fx(*fx, true), signal);
        let Some(cells) = cells else { return };
        // On a surround bus each channel group has a kernel: the meters
        // take the largest gain reduction, the largest `Max` values and
        // the `Last` values of the group that reduces most.
        if !insert.bypass
            && let Some(kernel) = insert.metered().last()
        {
            cells.reduction(kernel.gain_reduction_db());
        }
        if let Some(input) = *input {
            cells.peaks(input, peaks(signal));
            for kernel in insert.metered() {
                let mut values = [0.0; MAX_METERS];
                kernel.meters(&mut values);
                cells.values(&values);
            }
        }
    }

    /// The channels of a [`Job::Batch`]: as [`Plan::run_channel`] for each,
    /// but every channel runs its insert at one position before any runs the
    /// next, so that equal kernels run side by side. An instance with a key,
    /// or whose key a cue bus plays, runs alone.
    fn run_batch(&self, channels: &[usize], analysing: u32) {
        let Some(&first) = channels.first() else {
            return;
        };
        // The bank of the task holds the taps of its channels, in order.
        let mut bank = self.taps[self.places[first].bank].borrow_mut();
        let mut histories = bank.iter_mut();
        let mut strips: [_; LANES] = std::array::from_fn(|k| {
            let index = *channels.get(k)?;
            let taps = histories.next()?.advance();
            Some((index, taps, self.strips[index].borrow_mut()))
        });
        for (index, taps, state) in strips.iter_mut().flatten() {
            self.channel_input(*index, taps, state, analysing);
        }
        let first = &self.layout.strips[first];
        for position in 0..first.inserts.len() {
            let mut passing = [const { None }; LANES];
            for (strip, passing) in strips.iter_mut().zip(&mut passing) {
                let Some((index, taps, _)) = strip else {
                    continue;
                };
                let fx = self.layout.strips[*index].inserts.start + position;
                let heard = (self.listens.iter()).any(|listen| listen.running() == Some(fx));
                if heard || self.layout.fx[fx].key.is_some() {
                    self.insert(*index, position, fx, taps, analysing);
                } else {
                    *passing = Some(self.enter(*index, position, fx, &taps.pre, analysing));
                }
            }
            let instances = (strips.iter_mut().flatten().zip(&mut passing)).filter_map(
                |((_, taps, _), passing)| {
                    let kernel = passing.as_mut()?.insert.start_batched(&taps.pre)?;
                    Some((kernel, taps.pre.iter_mut()))
                },
            );
            match first.width {
                Width::Mono => process_batch(instances.map(|(fx, sides)| (fx, planes::<1>(sides)))),
                Width::Stereo => {
                    process_batch(instances.map(|(fx, sides)| (fx, planes::<2>(sides))));
                }
            }
            for ((_, taps, _), passing) in strips.iter_mut().flatten().zip(&mut passing) {
                if let Some(passing) = passing {
                    passing.insert.mix_dry(&mut taps.pre, None);
                    self.leave(passing, &taps.pre, analysing);
                }
            }
        }
        for (index, taps, state) in strips.iter_mut().flatten() {
            self.finish(*index, taps, state, analysing);
        }
    }

    /// The common strip end, after the inserts: [`Plan::pre_fader`], then
    /// [`Plan::post_fader`]. While mute, fader and pan are settled, the
    /// taps and their meters come from one pass over the strip.
    fn finish(&self, index: usize, taps: &mut Taps, state: &mut StripState, analysing: u32) {
        let width = match taps.pre.channels() {
            1 => Width::Mono,
            2 => Width::Stereo,
            _ => return self.finish_stages(index, taps, state, analysing),
        };
        let (Some(mute), Some(fader), Some(pan)) = (
            state.mute.settled(),
            state.fader.settled(),
            state.pan.settled(width),
        ) else {
            return self.finish_stages(index, taps, state, analysing);
        };
        self.fade_strip(index, taps, state);
        taps.mute.settle(mute);
        let gains = StripGains { mute, fader };
        let mut outputs = taps.panned.iter_mut().zip(pan);
        let mut pre = [0.0; 2];
        let mut post = [0.0; 2];
        taps.flushed = (taps.pre_insert.iter().flatten()).all(is_flushed);
        for (side, (signal, faded)) in taps.pre.iter().zip(taps.post.iter_mut()).enumerate() {
            let end = match (width, outputs.next()) {
                (Width::Mono, Some(left)) => {
                    let Some(right) = outputs.next() else { return };
                    strip_end(signal, gains, faded, [left, right])
                }
                (Width::Stereo, Some(output)) => strip_end(signal, gains, faded, [output]),
                (_, None) => return,
            };
            (pre[side], post[side]) = (end.pre, end.post);
            taps.flushed &= end.flushed;
        }
        let channels = width.channels();
        for (tap, peaks, signal) in [
            (MeterTap::PreFader, pre, &taps.pre),
            (MeterTap::PostFader, post, taps.output()),
        ] {
            (self.meters).peak(index, tap, peaks.into_iter().take(channels));
            (self.analyser).copy(analysing, TapSource::Strip(index, tap), signal);
        }
    }

    /// [`Plan::finish`] stage by stage.
    fn finish_stages(&self, index: usize, taps: &mut Taps, state: &mut StripState, analysing: u32) {
        self.pre_fader(index, taps, state, analysing);
        self.post_fader(index, taps, state, analysing);
    }

    /// The strip from its inserts to the pre-fader tap: the delay of a bus,
    /// the strip fade, the pre-fader tap and its meter, and the copy into
    /// the post-fader buffer.
    fn pre_fader(&self, index: usize, taps: &mut Taps, state: &mut StripState, analysing: u32) {
        self.fade_strip(index, taps, state);
        self.tap(index, MeterTap::PreFader, &taps.pre, analysing);
        if self.layout.strips[index].sends {
            taps.note_flushed();
        }
        for (post, pre) in taps.post.iter_mut().zip(&taps.pre) {
            post.copy_from_slice(pre);
        }
    }

    /// The delay of a bus, then the strip fade, which leaves the pre-fader
    /// signal.
    fn fade_strip(&self, index: usize, taps: &mut Taps, state: &mut StripState) {
        let plan = &self.layout.strips[index];
        if index >= self.layout.channels {
            state.input.delay(&mut taps.pre);
        }
        let mut listens = self.listens.each_ref().map(|listen| {
            (listen.running())
                .filter(|fx| plan.inserts.contains(fx))
                .map(|_| listen.key.borrow_mut())
        });
        let [first, second] = &mut listens;
        state
            .fade
            .apply(taps, [first.as_deref_mut(), second.as_deref_mut()]);
    }

    /// The strip after the pre-fader tap: mute, fader, the post-fader tap,
    /// pan, meters. The post-fader meter reads before pan on a mono strip
    /// and after balance on a stereo strip.
    fn post_fader(&self, index: usize, taps: &mut Taps, state: &mut StripState, analysing: u32) {
        taps.mute.record(&mut state.mute, &mut taps.post);
        // The mute leaves every sample flushed, so a fader settled at
        // unity (`F(x * 1) == x`) changes nothing.
        match state.fader.settled() {
            Some(gain) if gain.to_bits() == 1.0_f32.to_bits() => {}
            settled => stage_gain(&mut taps.post, settled, |gains| {
                state.fader.next_gains(gains);
            }),
        }
        pan_into(&mut state.pan, &taps.post, &mut taps.panned);
        self.tap(index, MeterTap::PostFader, taps.output(), analysing);
    }

    /// The side-chain key `key` of an instance on strip `index`, fed with
    /// this block of its tap: the strip's own pre-insert tap (in `taps`),
    /// or a tap of a strip of an earlier layer.
    fn feed_key(&self, key: usize, index: usize, taps: &Taps) -> AtomicRefMut<'_, KeyFeed> {
        let plan = &self.layout.keys[key];
        let mut feed = self.keys[key].borrow_mut();
        if plan.from == index {
            feed.feed(taps.pre_insert.as_ref());
        } else {
            let history = self.taps(plan.from);
            let from = history.now();
            feed.feed(match plan.tap {
                DirectTap::PreInsert => from.pre_insert.as_ref(),
                DirectTap::PreFader => Some(&from.pre),
                DirectTap::PostFader => Some(&from.post),
            });
        }
        feed
    }

    /// One rack on `signal`: the bypass of its enabled plug-ins, by slot,
    /// then [`Rack::process`]. The bypass of every enabled plug-in selects
    /// the delayed dry signal, as a bypassed insert does. True while the
    /// rack waits for a switch of its slots.
    fn run_rack(&self, rack: usize, fx: Range<usize>, signal: &mut Planar) -> bool {
        let slots = (0..u8::BITS).zip(&self.layout.racks[rack].off);
        let on = slots.filter(|(_, off)| !**off).map(|(bit, _)| bit);
        let mut bypass = 0_u8;
        let mut all = true;
        for (bit, insert) in on.zip(&self.fx[fx]) {
            if insert.borrow().bypass {
                bypass |= 1 << bit;
            } else {
                all = false;
            }
        }
        let mut cell = self.racks[rack].borrow_mut();
        let held = cell.process(signal, bypass, all);
        cell.wake();
        held
    }

    /// A cue bus: the idle source through its gate, and the sum of the
    /// soloed strips at their PFL or AFL tap (a PFL source through the PFL
    /// trim), each through its compensation delay; the key listen in place
    /// of them; the external input; then mono, the cue level, dim, the cue
    /// meter and the output delay. Every change fades over 5 ms.
    #[allow(clippy::too_many_lines, reason = "one pass over the stages, in order")]
    fn run_cue(&self, id: CueId, analysing: u32) {
        let (Some(cell), Some(plan)) = (&self.cues[id.index()], self.layout.cues[id.index()])
        else {
            return;
        };
        let mut cue = cell.borrow_mut();
        let Cue {
            sources,
            level,
            monitor,
            bus,
            scratch,
            idle,
            idle_gate,
            idle_hold,
            normal,
            listen,
            external,
            delay,
        } = &mut *cue;
        let frames = self.config.block.frames();
        monitor.start_block(frames);
        let soloed = sources.iter().any(|source| source.solo != Solo::Off);
        idle_gate.set_muted(soloed || *idle_hold > 0);
        *idle_hold = idle_hold.saturating_sub(frames);
        bus.fill(0.0);
        if let Some(index) = plan.idle {
            idle.process(self.taps(index).now().output(), scratch, |_| {});
            if idle_gate.settled() != Some(0.0) {
                if idle_gate.settled() != Some(1.0) {
                    linked_gain(scratch, |gains| idle_gate.next_gains(gains));
                }
                for (to, from) in bus.iter_mut().zip(scratch.iter()) {
                    to.copy_from_slice(from);
                }
            }
        }
        for (index, source) in sources.iter_mut().enumerate() {
            let Some(solo) = source.begin(frames) else {
                continue;
            };
            let history = self.taps(index);
            let taps = history.now();
            let signal = match solo {
                Solo::Off => continue,
                Solo::Pfl => &taps.pre,
                Solo::Afl if index >= self.layout.channels => taps.output(),
                Solo::Afl => &taps.panned,
            };
            source.process(signal, monitor, scratch);
            for (to, from) in bus.iter_mut().zip(scratch.iter()) {
                sum_into(from, 1.0, to);
            }
        }
        // Key listen crossfades with the solos and the idle source, whose
        // delays keep running. The listen that runs fades out before
        // another one starts (`Listen::latch`).
        let own = &self.listens[id.index()];
        let running = own.running();
        let wanted = own.wanted();
        normal.set_muted(wanted.is_some());
        match normal.settled() {
            Some(gain) if gain.to_bits() == 1.0_f32.to_bits() => {}
            Some(gain) if gain.to_bits() == 0.0_f32.to_bits() => bus.fill(0.0),
            _ => linked_gain(bus, |gains| normal.next_gains(gains)),
        }
        listen.set_muted(running.is_none() || running != wanted);
        if running.is_none() {
            // No strip writes a key: nothing to fade out.
            listen.reset();
        }
        if listen.settled() != Some(0.0) {
            let key = own.key.borrow();
            if listen.settled() == Some(1.0) {
                for (to, from) in bus.iter_mut().zip(key.iter()) {
                    sum_into(from, 1.0, to);
                }
            } else {
                gain_chunks(
                    frames,
                    |gains| listen.next_gains(gains),
                    |frames, gains| {
                        for (to, from) in bus.iter_mut().zip(key.iter()) {
                            let samples = to[frames.clone()].iter_mut().zip(&from[frames.clone()]);
                            for ((to, from), gain) in samples.zip(gains) {
                                *to += lambda_dsp::flush_subnormal(from * gain);
                            }
                        }
                    },
                );
            }
        }
        own.set_quiet(listen.settled() == Some(0.0));
        if let Some(first) = plan.external {
            external.mix(&self.input.borrow(), first, scratch, bus);
        }
        monitor.mono(bus);
        stage_gain(bus, level.settled(), |gains| level.next_gains(gains));
        monitor.dim(bus);
        self.meters.cue(id, peaks(bus));
        if id == CueId::A {
            self.analyser.copy(analysing, TapSource::Cue, bus);
        }
        for (side, delay) in bus.iter_mut().zip(delay.iter_mut()) {
            delay.process(side);
        }
    }

    /// The non-cue output entries: each bus or channel tap through its
    /// output compensation delay, and each tie line as a plain copy of its
    /// input, so it is bit-exact while its fade is settled.
    fn run_outputs(&self, entries: Range<usize>) {
        let plans = &self.layout.outputs[entries.clone()];
        for (plan, state) in plans.iter().zip(&self.outputs[entries]) {
            let mut state = state.borrow_mut();
            let OutputState {
                scratch,
                delays,
                fade,
            } = &mut *state;
            let (strip, tap) = match plan.source {
                OutputSignal::Cue(_) => continue,
                OutputSignal::Tie(input) => {
                    let io = self.input.borrow();
                    scratch.channel_mut(0).copy_from_slice(io.channel(input));
                    (None, None)
                }
                OutputSignal::Bus(strip) => (Some(strip), None),
                OutputSignal::Direct { channel, tap } => (Some(channel), Some(tap)),
            };
            if let Some(strip) = strip {
                let history = self.taps(strip);
                let taps = history.now();
                let signal = match tap {
                    None => taps.output(),
                    Some(DirectTap::PreInsert) => {
                        let Some(signal) = &taps.pre_insert else {
                            continue;
                        };
                        signal
                    }
                    Some(DirectTap::PreFader) => &taps.pre,
                    Some(DirectTap::PostFader) => &taps.post,
                };
                if (fade.settled()).is_some_and(|gain| gain.to_bits() == 1.0_f32.to_bits()) {
                    let sides = scratch.iter_mut().zip(signal).zip(delays.iter_mut());
                    for ((destination, source), delay) in sides {
                        delay.process_from(source, destination);
                    }
                    continue;
                }
                for (destination, source) in scratch.iter_mut().zip(signal) {
                    destination.copy_from_slice(source);
                }
            }
            if (fade.settled()).is_none_or(|gain| gain.to_bits() != 1.0_f32.to_bits()) {
                linked_gain(scratch, |gains| fade.next_gains(gains));
            }
            for (destination, delay) in scratch.iter_mut().zip(delays.iter_mut()) {
                delay.process(destination);
            }
        }
    }

    /// One meter tap of a strip: adds the sample peaks of `signal` to its
    /// meter, and copies it to the analyser slot that reads it, if any.
    fn tap(&self, strip: usize, tap: MeterTap, signal: &Planar, analysing: u32) {
        self.meters.peak(strip, tap, signal.iter().map(peak));
        self.analyser
            .copy(analysing, TapSource::Strip(strip, tap), signal);
    }
}

/// An instance while its strip's signal passes it.
struct Passing<'a> {
    fx: usize,
    insert: AtomicRefMut<'a, Insert>,
    cells: Option<&'a FxCells>,
    /// The peaks before the instance, while its detail meters are on.
    input: Option<[f32; MAX_BUS_CHANNELS]>,
}

/// The first `W` channels of a buffer that has them.
fn planes<const W: usize>(mut sides: ChannelsMut<'_>) -> [&mut [f32]; W] {
    [(); W].map(|()| sides.next().unwrap_or_default())
}

/// The sample peaks of `signal`, in channel order. Channels past the
/// signal's count are 0.
fn peaks(signal: &Planar) -> [f32; MAX_BUS_CHANNELS] {
    let mut peaks = [0.0; MAX_BUS_CHANNELS];
    for (largest, channel) in peaks.iter_mut().zip(signal) {
        *largest = peak(channel);
    }
    peaks
}

impl Program for Plan {
    fn layers(&self) -> &[usize] {
        &self.layers
    }

    fn workers(&self) -> usize {
        self.workers
    }

    fn run(&self, task: Task) {
        let job = (self.layout.layers.get(task.layer)).and_then(|layer| layer.get(task.index));
        match job {
            Some(Job::Channels(channels)) => {
                let analysing = self.analyser.mask();
                // The bank of the task holds the taps of its channels, in order.
                let mut bank = self.taps[self.places[channels.start].bank].borrow_mut();
                for (index, taps) in channels.clone().zip(bank.iter_mut()) {
                    self.run_channel(index, taps, analysing);
                }
            }
            Some(Job::Batch(channels)) => self.run_batch(channels, self.analyser.mask()),
            Some(Job::Bus(bus)) => self.run_bus(*bus, self.analyser.mask()),
            Some(Job::Gather(bus)) => self.run_gather(*bus),
            Some(Job::Signals) => {
                let input = self.input.borrow();
                (self.signals.borrow_mut()).run(&self.layout.signals, &input);
            }
            Some(Job::Cue(cue)) => self.run_cue(*cue, self.analyser.mask()),

            Some(Job::Outputs(entries)) => self.run_outputs(entries.clone()),
            Some(Job::Automix(group)) => self.run_automix(*group, self.analyser.mask()),
            None => {}
        }
    }
}

/// The racks of a new plan, before it moves into the plan.
struct Racks {
    cells: Box<[AtomicRefCell<Rack>]>,
    stats: Box<[Arc<RackStats>]>,
}

impl Racks {
    /// Makes every rack of `layout`. A carried rack shares the counters of
    /// `previous` and gets its lane at install; `host` opens a lane for each
    /// new rack that has a runtime.
    fn build(
        layout: &Layout,
        show: &Show,
        carry: &Carry,
        previous: Option<&Plan>,
        mut host: Option<&mut dyn RackHost>,
    ) -> Self {
        let config = layout.config();
        let carried = |n: usize| carry.racks.iter().find(|&&(_, new, _)| new == n);
        let stats: Box<[Arc<RackStats>]> = (0..layout.racks.len())
            .map(|n| match (previous, carried(n)) {
                (Some(old), Some(&(o, _, _))) => Arc::clone(&old.rack_stats[o]),
                _ => Arc::default(),
            })
            .collect();
        let cells = (layout.racks.iter().enumerate())
            .map(|(n, plan)| {
                let width = layout.strips[plan.strip].width;
                let runs = !matches!(plan.runtime.kind, RuntimeKind::None(_));
                let lane = match &mut host {
                    Some(host) if runs && carried(n).is_none() => Some(
                        host.open(&RackSpec {
                            strip: layout.strips[plan.strip].strip,
                            width,
                            rate: config.rate,
                            block: config.block,
                            window: plan.window,
                            plugins: (plan.ids.iter())
                                .filter_map(|fx| show.fx(*fx).ok().cloned())
                                .collect(),
                            runtime: plan.runtime,
                        }),
                    ),
                    _ => None,
                };
                AtomicRefCell::new(Rack::new(
                    config.rate,
                    config.block.frames(),
                    width.channels(),
                    plan,
                    lane,
                    Arc::clone(&stats[n]),
                ))
            })
            .collect();
        if let Some(host) = &mut host {
            let planned: Vec<(RackKey, RackRuntime)> = (layout.racks.iter())
                .map(|plan| {
                    let key = RackKey {
                        strip: layout.strips[plan.strip].strip,
                        fx: plan.ids.clone(),
                    };
                    (key, plan.runtime)
                })
                .collect();
            host.planned(&planned);
        }
        Self { cells, stats }
    }
}

/// The meter cells of every strip and insert of `layout`, and of its I/O
/// outputs.
/// The silent taps of the strips of `layout`, one bank per task that writes
/// strips, and the place of each strip in them.
#[allow(clippy::type_complexity, reason = "two fields of the plan")]
fn tap_banks(layout: &Layout) -> (Box<[AtomicRefCell<Box<[TapHistory]>>]>, Box<[TapPlace]>) {
    let PlanConfig { rate, block, .. } = *layout.config();
    let frames = block.frames();
    let mut places = vec![TapPlace::default(); layout.strips.len()].into_boxed_slice();
    let written = layout.layers.iter().flatten().filter_map(|job| match job {
        Job::Channels(channels) => Some(channels.clone().collect()),
        Job::Batch(channels) => Some(channels.clone()),
        Job::Automix(group) => Some(layout.automix[*group].members.clone()),
        Job::Bus(bus) => Some(vec![*bus]),
        Job::Gather(_) | Job::Signals | Job::Cue(_) | Job::Outputs(_) => None,
    });
    let banks = (written.enumerate())
        .map(|(bank, strips): (usize, Vec<usize>)| {
            let taps = strips.into_iter().enumerate().map(|(index, strip)| {
                places[strip] = TapPlace { bank, index };
                let plan = &layout.strips[strip];
                let delay = (layout.outgoing[plan.outgoing.clone()].iter())
                    .map(|&source| {
                        Compensation::capacity_for(rate, layout.sources[source].capacity())
                    })
                    .max();
                TapHistory::new(frames, delay.unwrap_or(0), || {
                    Taps::new(plan.format.channels(), frames, plan.pre_insert, plan.sends)
                })
            });
            AtomicRefCell::new(taps.collect())
        })
        .collect();
    (banks, places)
}

/// The sources of every bus of `layout`, settled at the values of `show`,
/// and their work buffers. With `fade` (a running engine), each source fades
/// in.
fn new_buses(layout: &Layout, show: &Show, fade: bool) -> Box<[AtomicRefCell<BusMix>]> {
    let frames = layout.config().block.frames();
    (layout.strips[layout.channels..].iter())
        .map(|bus| {
            let plans = &layout.sources[bus.sources.clone()];
            let widest = (plans.iter())
                .map(|source| layout.strips[source.from].format.channels())
                .fold(2, usize::max);
            AtomicRefCell::new(BusMix {
                sources: (plans.iter())
                    .map(|plan| new_source(layout, show, plan, fade))
                    .collect(),
                scratch: Planar::new(widest, frames),
                copies: Planar::new(COPIES, frames),
                parts: [bus.early, plans.len() - bus.early].map(|count| BusPart {
                    lanes: Vec::with_capacity(count),
                    steady: None,
                }),
            })
        })
        .collect()
}

/// The state of one bus source of `layout` ([`new_buses`]).
fn new_source(layout: &Layout, show: &Show, plan: &SourcePlan, fade: bool) -> Source {
    let from = layout.strips[plan.from].strip;
    let send = (show.strip(from).ok())
        .and_then(|strip| strip.sends().iter().find(|s| s.bus == plan.bus).copied())
        .unwrap_or_else(|| BusSend::new(plan.bus, Tap::PostFader));
    let channel = match from {
        StripRef::Channel(id) => show.channel(id).ok().map(|ch| (ch.pan, ch.position)),
        StripRef::Bus(_) => None,
    };
    Source::new(
        layout.config().rate,
        layout.config().block.frames(),
        &send,
        plan,
        fade,
        layout.strips[plan.from].format,
        channel,
        layout.strips[plan.to].format,
        (show.buses.iter())
            .find(|bus| bus.id == plan.bus)
            .is_none_or(|bus| bus.follow_pan),
    )
}

/// The cue bus `cue` of `layout`, settled at the values of `show`. With
/// `fade` (a plan in a running engine), a solo of a strip that does not
/// carry fades in. A solo that input priority holds starts off.
/// Allocates.
fn new_cue(layout: &Layout, show: &Show, cue: CueId, plan: CuePlan, fade: bool) -> Cue {
    let rate = layout.config().rate;
    let frames = layout.config().block.frames();
    let solos: Vec<Solo> = (layout.strips.iter())
        .map(|strip| show.acting_solo(cue, strip.strip))
        .collect();
    let idle_delay = plan.idle.map_or(0, |idle| layout.strips[idle].cue_delay);
    let values = show.cue_bus(cue);
    let mut idle_gate = Mute::new(rate);
    idle_gate.set_muted(solos.iter().any(|solo| *solo != Solo::Off));
    idle_gate.reset();
    let mut listen = Mute::new(rate);
    listen.set_muted(true);
    listen.reset();
    Cue {
        sources: (layout.strips.iter().zip(solos))
            .map(|(strip, solo)| CueSource::new(rate, strip.cue_delay, solo, fade))
            .collect(),
        level: GainStage::new(rate, values.level_db),
        monitor: Monitor::new(rate, frames, values),
        bus: Planar::new(2, frames),
        scratch: Planar::new(2, frames),
        idle: CueDelay::new(rate, idle_delay),
        idle_gate,
        idle_hold: 0,
        normal: Mute::new(rate),
        listen,
        external: External::new(rate, values),
        delay: [(); 2].map(|()| {
            let mut delay = AlignmentDelay::new(rate, MAX_BUS_DELAY_MS);
            delay.set_delay_samples(delay_samples(rate, values.delay_ms, MAX_BUS_DELAY_MS));
            delay.reset();
            delay
        }),
    }
}

fn meter_cells(layout: &Layout) -> Meters {
    Meters::new(
        layout.strips.iter().map(|strip| {
            let fx = layout.fx[strip.inserts.clone()].iter().map(|fx| MeteredFx {
                id: fx.id,
                kind: fx.kind,
                channels: strip.format.channels(),
                kernel: fx.active && fx.kind.has_kernel(),
            });
            (
                strip.strip,
                strip.format.channels(),
                fx.collect(),
                strip.automix.is_some(),
            )
        }),
        usize::from(layout.config().io.outputs),
    )
}

/// Swaps the contents of two cells. No allocation.
fn swap<T>(a: &AtomicRefCell<T>, b: &AtomicRefCell<T>) {
    mem::swap(&mut *a.borrow_mut(), &mut *b.borrow_mut());
}

/// Copies `signal` to the output channels of one patch entry.
fn copy_out(output: &mut Planar, plan: &OutputPlan, signal: &Planar) {
    for (offset, side) in signal.iter().take(plan.channels).enumerate() {
        output
            .channel_mut(plan.first + offset)
            .copy_from_slice(side);
    }
}
