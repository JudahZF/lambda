//! The plan: all buffers and DSP state of one show, and the layered program
//! that the pool runs.

use std::collections::HashMap;
use std::mem;
use std::ops::Range;
use std::sync::Arc;

use atomic_refcell::{AtomicRef, AtomicRefCell, AtomicRefMut};
use lambda_dsp::base::{
    GainStage, MAX_BUS_DELAY_MS, PeakMeter, StereoMode, delay_samples, sum_into,
};
use lambda_dsp::{MAX_METERS, SampleRate, Width};
use lambda_model::{
    BusSend, CueParam, DirectTap, FxId, FxInstance, ParamRef, ParamValue, Show, Solo, Tap,
};
use lambda_protocol::{KeyLag, MeterTap, RackReport, SpectrumTap};
use rtrb::Producer;

use crate::exec::{Program, Task};
use crate::rack::{RackHost, RackKey, RackRuntime, RackSpec, RuntimeKind};

use super::analyser::{Analyser, TapSource};
use super::layout::{Job, OutputPlan, OutputSignal, Target, side_index};
use super::meters::MeteredFx;
use super::rack::{Rack, RackStats};
use super::signals::{Reads, Signals};
use super::state::{
    Compensation, Cue, CueDelay, Insert, KeyFeed, Listen, Monitor, Source, StripState, Taps,
    linked_gain, pan_into, polarity,
};
use super::{FxCells, Layout, Meters, ParamSlot, PlanConfig, PlanId, Planar};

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
    /// By strip index.
    strips: Box<[StripCell]>,
    /// By FX index of the layout.
    fx: Box<[AtomicRefCell<Insert>]>,
    /// By rack index of the layout.
    racks: Box<[AtomicRefCell<Rack>]>,
    /// The counters of each rack, by rack index. A carried rack shares its
    /// counters with the plan before.
    rack_stats: Box<[Arc<RackStats>]>,
    /// The racks of each layer, by layer.
    layer_racks: Box<[Box<[usize]>]>,
    /// By source index of the layout.
    sources: Box<[AtomicRefCell<Source>]>,
    /// By key index of the layout. The keyed strip's task owns each.
    keys: Box<[AtomicRefCell<KeyFeed>]>,
    listen: Listen,
    /// One work buffer (stereo) per bus, by strip index minus the channel
    /// count.
    scratch: Box<[AtomicRefCell<Planar>]>,
    cue: AtomicRefCell<Cue>,
    /// The generator and talkback. The signals task owns them; the
    /// destination buses read them in later layers.
    signals: AtomicRefCell<Signals>,
    /// Scratch and compensation of each output patch entry, in patch order.
    /// Its output task owns it. A cue entry has none.
    outputs: Box<[AtomicRefCell<OutputState>]>,
    carry: Carry,
    meters: Meters,
    analyser: Analyser,
}

/// The buffers and state of one strip.
#[derive(Debug)]
struct StripCell {
    taps: AtomicRefCell<Taps>,
    state: AtomicRefCell<StripState>,
}

/// The scratch and compensation of one output patch entry.
#[derive(Debug)]
struct OutputState {
    scratch: Planar,
    delays: Box<[Compensation]>,
}

impl OutputState {
    fn new(output: &OutputPlan, rate: SampleRate, frames: usize) -> Self {
        let channels = if output.source == OutputSignal::Cue {
            0
        } else {
            output.channels
        };
        Self {
            scratch: Planar::new(channels, frames),
            delays: (0..channels)
                .map(|_| Compensation::new(rate, output.delay))
                .collect(),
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
    /// Strip pairs whose cue solo delay carries over.
    cue: Vec<(usize, usize)>,
    /// True if the cue idle delay carries over.
    cue_idle: bool,
}

/// What a rack carries over by: its strip, width, plug-in IDs and runtime
/// (kind and epoch).
fn rack_identity<'a>(
    layout: &'a Layout,
    rack: &'a super::layout::RackPlan,
) -> impl Eq + std::hash::Hash + 'a {
    let strip = &layout.strips[rack.strip];
    (strip.strip, strip.width, rack.ids.as_slice(), rack.runtime)
}

impl Carry {
    /// Pairs every strip by ID and width, every FX instance by ID, kind and
    /// width, every bus source by (sending strip, its width, bus), every output by
    /// (origin including direct tap, first channel), the cue delays by
    /// strip, and every rack by strip, width, plug-in IDs and runtime (kind,
    /// with the none reason, and epoch). Delays pair only when their stages
    /// match.
    fn new(old: &Plan, new: &Layout, rate: SampleRate) -> Self {
        let before = &old.layout;
        let by_strip: HashMap<_, _> = (before.strips.iter().enumerate())
            .map(|(i, strip)| (strip.strip, i))
            .collect();
        let by_fx: HashMap<_, _> = (before.fx.iter().enumerate())
            .map(|(i, fx)| (fx.id, i))
            .collect();
        let by_source: HashMap<_, _> = (before.sources.iter().enumerate())
            .map(|(i, source)| {
                let from = &before.strips[source.from];
                ((from.strip, from.width, source.bus), i)
            })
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
        let idle = |layout: &Layout| {
            let strip = &layout.strips[layout.cue_idle?];
            Some((strip.strip, strip.cue_delay))
        };
        let cue_idle = match (idle(before), idle(new)) {
            (Some((old, old_delay)), Some((new, new_delay))) => {
                old == new && same_stages(old_delay, new_delay)
            }
            _ => false,
        };
        Self {
            from: Some(old.id),
            strips: (new.strips.iter().enumerate())
                .filter_map(|(n, strip)| {
                    let o = *by_strip.get(&strip.strip)?;
                    (before.strips[o].width == strip.width).then_some((o, n))
                })
                .collect(),
            cue: (new.strips.iter().enumerate())
                .filter_map(|(n, strip)| {
                    let o = *by_strip.get(&strip.strip)?;
                    same_stages(before.strips[o].cue_delay, strip.cue_delay).then_some((o, n))
                })
                .collect(),
            cue_idle,
            fx: (new.fx.iter().enumerate())
                .filter_map(|(n, fx)| {
                    let o = *by_fx.get(&fx.id)?;
                    let same = before.fx[o].kind == fx.kind
                        && before.fx[o].width == fx.width
                        && before.fx[o].active == fx.active;
                    same.then_some((o, n))
                })
                .collect(),
            sources: (new.sources.iter().enumerate())
                .filter_map(|(n, source)| {
                    let from = &new.strips[source.from];
                    let o = *by_source.get(&(from.strip, from.width, source.bus))?;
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
    /// width, bus); a rack by strip, width, plug-in IDs and runtime (kind
    /// and epoch). With a `previous` plan, a new strip or send fades in
    /// from off, and so does a strip whose width changed, with its sends.
    /// Without a `previous` plan (an engine start), the generator and
    /// talkback start off, whatever the show holds, so power-on never
    /// starts a tone.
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
        let Racks {
            cells: rack_cells,
            stats: rack_stats,
            layers: layer_racks,
        } = Racks::build(&layout, show, &carry, previous, racks);

        let states = (show.channels.iter())
            .map(|channel| StripState::channel(rate, channel, show, fade))
            .chain(
                show.buses
                    .iter()
                    .map(|bus| StripState::bus(rate, bus, show, fade)),
            );
        let strips = (layout.strips.iter().zip(states))
            .map(|(plan, state)| StripCell {
                taps: AtomicRefCell::new(Taps::new(
                    plan.width,
                    frames,
                    plan.pre_insert,
                    plan.sends,
                )),
                state: AtomicRefCell::new(state),
            })
            .collect();
        let fx = (layout.fx.iter())
            .map(|plan| {
                let insert = if plan.active {
                    match show.fx(plan.id) {
                        Ok(instance) => Insert::new(rate, frames, instance),
                        Err(_) => Insert::new(
                            rate,
                            frames,
                            &FxInstance::new(plan.id, plan.kind, plan.width),
                        ),
                    }
                } else {
                    Insert::placeholder()
                };
                AtomicRefCell::new(insert)
            })
            .collect();
        let sources = (layout.sources.iter())
            .map(|plan| {
                let from = layout.strips[plan.from].strip;
                let send = (show.strip(from).ok())
                    .and_then(|strip| strip.sends().iter().find(|s| s.bus == plan.bus).copied())
                    .unwrap_or_else(|| BusSend::new(plan.bus, Tap::PostFader));
                AtomicRefCell::new(Source::new(rate, &send, plan, fade))
            })
            .collect();
        let keys = (layout.keys.iter())
            .map(|key| AtomicRefCell::new(KeyFeed::new(rate, frames, key.width, key.delay)))
            .collect();
        let scratch = (layout.channels..layout.strips.len())
            .map(|_| AtomicRefCell::new(Planar::new(2, frames)))
            .collect();
        let cue = new_cue(&layout, show);
        let signals = Signals::new(rate, frames, show, fade);
        let meters = meter_cells(&layout);
        let outputs = layout
            .outputs
            .iter()
            .map(|output| AtomicRefCell::new(OutputState::new(output, rate, frames)))
            .collect();

        Self {
            id,
            config,
            workers: workers.max(1),
            layers: layout.layers.iter().map(Vec::len).collect(),
            input: AtomicRefCell::new(Planar::new(usize::from(config.io.inputs), frames)),
            output: AtomicRefCell::new(Planar::new(usize::from(config.io.outputs), frames)),
            strips,
            fx,
            racks: rack_cells,
            rack_stats,
            layer_racks,
            sources,
            keys,
            listen: Listen::new(frames),
            scratch,
            cue: AtomicRefCell::new(cue),
            signals: AtomicRefCell::new(signals),
            outputs,
            carry,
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

    /// The longest compensated path from an input to an output, in frames.
    pub fn latency(&self) -> u32 {
        self.layout.latency()
    }

    /// The slot of `target` in this plan, or `None` if the plan has no such
    /// target. Control thread; no allocation.
    pub fn param_slot(&self, target: &ParamRef) -> Option<ParamSlot> {
        self.layout.slots.get(target).copied()
    }

    /// The meter cells. The control thread reads them and turns the detail
    /// and output meters on and off ([`Meters::request`]).
    pub fn meters(&self) -> &Meters {
        &self.meters
    }

    /// The source of `tap` in this plan, or `None` if the plan does not run
    /// it: the strip is not in the plan, or no output plays the cue bus.
    pub fn tap_source(&self, tap: SpectrumTap) -> Option<TapSource> {
        match tap {
            SpectrumTap::Strip(strip, tap) => {
                Some(TapSource::Strip(self.meters.index(strip)?, tap))
            }
            SpectrumTap::Cue => {
                let last = self.layout.layers.last()?;
                last.iter()
                    .any(|job| matches!(job, Job::Cue))
                    .then_some(TapSource::Cue)
            }
        }
    }

    /// Asks the analyser slot `slot` to read `source` in this plan, or
    /// nothing, from the next block. Control thread; no allocation.
    pub fn request_tap(&self, slot: usize, source: Option<TapSource>) {
        self.analyser.request(slot, source);
    }

    /// Asks key listen to play the filtered key of `fx` on the cue bus in
    /// this plan, or nothing, from the next block. An instance that does
    /// not run a kernel that takes a key plays nothing. Control thread; no
    /// allocation.
    pub fn request_listen(&self, fx: Option<FxId>) {
        let index = fx.and_then(|id| {
            (self.layout.fx.iter()).position(|plan| plan.id == id && plan.keyable())
        });
        self.listen.request(index);
    }

    /// The side-chain keys that arrive late at their instance, with the lag
    /// in frames (architecture section 5). Control thread; allocates.
    pub fn key_lags(&self) -> Vec<KeyLag> {
        (self.layout.key_lags())
            .map(|(fx, frames)| KeyLag { fx, frames })
            .collect()
    }

    /// Latches the analyser and key listen requests for the next block.
    /// `active` is the last result. Returns true if an analyser slot reads
    /// a source. The lead calls it before each block. No allocation.
    pub(crate) fn latch_taps(&self, active: bool) -> bool {
        self.listen.latch();
        self.analyser.latch(active)
    }

    /// Pushes the block of each latched analyser slot into its ring. The
    /// lead calls it after a block for which [`Plan::latch_taps`] returned
    /// true. No allocation.
    pub(crate) fn push_taps(&self, rings: &mut [Producer<f32>]) {
        self.analyser.push(rings);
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
                }
            })
            .collect()
    }

    /// True if `fx` is a plug-in in a rack of this plan.
    pub fn runs_plugin(&self, fx: FxId) -> bool {
        self.layout.racks.iter().any(|rack| rack.ids.contains(&fx))
    }

    /// Makes this plan ready to replace `old`: moves the state of every
    /// surviving FX instance, strip, send and compensation delay from `old`
    /// into this plan (swaps cell contents, so `old` takes the unused new
    /// state), and the generator and talkback always, then applies the show
    /// value of every slot as a target. A cue solo delay moves only if its
    /// strip was soloed in `old`: otherwise its history is stale.
    ///
    /// The lead calls it once, between blocks, before
    /// [`Pool::install`](crate::exec::Pool::install). If `old` is not the
    /// plan that was built as `previous`, nothing carries over. No
    /// allocation and no free.
    pub(crate) fn install(&self, old: &Plan) {
        if self.carry.from == Some(old.id) && old.id != self.id {
            for &(o, n) in &self.carry.strips {
                swap(&self.strips[n].state, &old.strips[o].state);
            }
            for &(o, n) in &self.carry.fx {
                swap(&self.fx[n], &old.fx[o]);
            }
            for &(o, n, same_delays) in &self.carry.racks {
                let mut old = old.racks[o].borrow_mut();
                self.racks[n].borrow_mut().take_over(&mut old, same_delays);
            }
            for &(o, n) in &self.carry.sources {
                swap(&self.sources[n], &old.sources[o]);
                self.sources[n]
                    .borrow_mut()
                    .set_plan(&self.layout.sources[n]);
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
            swap(&self.signals, &old.signals);
            let mut cue = self.cue.borrow_mut();
            let mut old_cue = old.cue.borrow_mut();
            mem::swap(&mut cue.level, &mut old_cue.level);
            mem::swap(&mut cue.monitor, &mut old_cue.monitor);
            for &(o, n) in &self.carry.cue {
                if old_cue.solos[o] != Solo::Off {
                    mem::swap(&mut cue.delays[n], &mut old_cue.delays[o]);
                    cue.delays[n].set(self.layout.strips[n].cue_delay);
                }
            }
            if self.carry.cue_idle {
                mem::swap(&mut cue.idle, &mut old_cue.idle);
                if let Some(idle) = self.layout.cue_idle {
                    cue.idle.set(self.layout.strips[idle].cue_delay);
                }
            }
        }
        for (slot, value) in (0..).zip(&self.layout.values) {
            self.apply(ParamSlot(slot), *value);
        }
    }

    /// Sets the target of one slot. The lead calls it between blocks. A
    /// slot out of range or a value of the wrong kind is ignored. No
    /// allocation.
    ///
    /// Source side, polarity, send tap, follow pan, bypass and solo change
    /// at the next frame; send on/off, levels, pan and FX parameters are
    /// smoothed by their primitive or kernel. A send tap with other
    /// compensation crossfades its delay. A new solo clears its cue delay.
    pub(crate) fn apply(&self, slot: ParamSlot, value: ParamValue) {
        let Some(&target) = (usize::try_from(slot.0).ok()).and_then(|i| self.layout.targets.get(i))
        else {
            return;
        };
        let rate = self.config.rate;
        match (target, value) {
            (Target::Source(strip), ParamValue::Source(side)) => {
                self.strips[strip].state.borrow_mut().source = side;
            }
            (Target::Trim(strip), ParamValue::Number(db)) => {
                (self.strips[strip].state.borrow_mut().input.trim).set_gain_db(db);
            }
            (Target::Invert(strip, side), ParamValue::Switch(invert)) => {
                let mut state = self.strips[strip].state.borrow_mut();
                if let Some(slot) = state.input.polarity.get_mut(side) {
                    *slot = polarity(invert);
                }
            }
            (Target::Delay(strip), ParamValue::Number(ms)) => {
                // The model keeps a channel within 10 ms; each ring clamps
                // to its own maximum.
                let samples = delay_samples(rate, ms, MAX_BUS_DELAY_MS);
                for delay in &mut self.strips[strip].state.borrow_mut().input.delay {
                    delay.set_delay_samples(samples);
                }
            }
            (Target::StereoMode(strip), ParamValue::Number(code)) => {
                let mode = StereoMode::from_number(code);
                let mut state = self.strips[strip].state.borrow_mut();
                if let (Some(image), Some(mode)) = (&mut state.input.image, mode) {
                    image.set_mode(mode);
                }
            }
            (Target::StereoWidth(strip), ParamValue::Number(percent)) => {
                if let Some(image) = &mut self.strips[strip].state.borrow_mut().input.image {
                    image.set_width(percent / 100.0);
                }
            }
            (Target::Mute(strip), ParamValue::Switch(muted)) => {
                self.strips[strip].state.borrow_mut().mute.set_muted(muted);
            }
            (Target::Fader(strip), ParamValue::Number(db)) => {
                self.strips[strip].state.borrow_mut().fader.set_gain_db(db);
            }
            (Target::Pan(strip), ParamValue::Number(pan)) => {
                (self.strips[strip].state.borrow_mut().pan).set_position(pan / 100.0);
            }
            (Target::FollowPan(strip), ParamValue::Switch(follow)) => {
                self.strips[strip].state.borrow_mut().follow_pan = follow;
            }
            (Target::SendLevel(source), ParamValue::Number(db)) => {
                self.sources[source].borrow_mut().send.gain.set_gain_db(db);
            }
            (Target::SendPan(source), ParamValue::Number(pan)) => {
                (self.sources[source].borrow_mut().send.pan).set_position(pan / 100.0);
            }
            (Target::SendTap(source), ParamValue::Tap(tap)) => {
                self.sources[source].borrow_mut().set_tap(tap);
            }
            (Target::SendOn(source), ParamValue::Switch(on)) => {
                self.sources[source].borrow_mut().set_on(on);
            }
            (Target::Fx(fx, param), ParamValue::Number(value)) => {
                self.fx[fx].borrow_mut().set_param(param, value);
            }
            (Target::Bypass(fx), ParamValue::Switch(bypass)) => {
                self.fx[fx].borrow_mut().set_bypass(bypass);
            }
            (Target::Solo(strip), ParamValue::Solo(solo)) => {
                let mut cue = self.cue.borrow_mut();
                let Cue { solos, delays, .. } = &mut *cue;
                if let (Some(slot), Some(delay)) = (solos.get_mut(strip), delays.get_mut(strip)) {
                    if *slot == Solo::Off && solo != Solo::Off {
                        delay.reset();
                    }
                    *slot = solo;
                }
            }
            (Target::CueLevel, ParamValue::Number(db)) => {
                self.cue.borrow_mut().level.set_gain_db(db);
            }
            (Target::Cue(param), value) => {
                let monitor = &mut self.cue.borrow_mut().monitor;
                match (param, value) {
                    (CueParam::Dim, ParamValue::Switch(on)) => monitor.set_dim(on),
                    (CueParam::DimLevel, ParamValue::Number(db)) => monitor.set_dim_db(db),
                    (CueParam::Mono, ParamValue::Switch(on)) => monitor.set_mono(on),
                    (CueParam::PflTrim, ParamValue::Number(db)) => monitor.set_pfl_trim(db),
                    _ => {}
                }
            }
            (Target::Generator(param), value) => {
                self.signals.borrow_mut().set_generator(param, value);
            }
            (Target::Talkback(param), value) => {
                self.signals.borrow_mut().set_talkback(param, value);
            }
            _ => {}
        }
    }

    /// The I/O input block, for the lead to fill before the block.
    pub(crate) fn input_mut(&self) -> AtomicRefMut<'_, Planar> {
        self.input.borrow_mut()
    }

    /// Assembles the I/O output block and returns it. The lead calls it
    /// after the block, when every task is done: it clears the block, then
    /// copies each output patch entry in patch order (the delayed bus or
    /// direct signal of its output task, or the cue bus). The result does not
    /// change until the next block. No allocation.
    pub(crate) fn output(&self) -> AtomicRef<'_, Planar> {
        {
            let mut output = self.output.borrow_mut();
            output.fill(0.0);
            let cue = self.cue.borrow();
            for (plan, state) in self.layout.outputs.iter().zip(&self.outputs) {
                match plan.source {
                    OutputSignal::Cue => copy_out(&mut output, plan, &cue.bus),
                    _ => copy_out(&mut output, plan, &state.borrow().scratch),
                }
            }
            if self.meters.outputs_on() {
                self.meters.outputs(output.iter().map(|channel| {
                    let mut meter = PeakMeter::new(Width::Mono);
                    meter.accumulate(&[channel]);
                    meter.read_and_reset()[0]
                }));
            }
        }
        self.output.borrow()
    }

    /// One channel: patch input, trim, polarity, stereo image, alignment,
    /// then [`Plan::finish`]. `analysing` is the analyser mask of the block.
    fn run_channel(&self, index: usize, analysing: u32) {
        let cell = &self.strips[index];
        let mut taps = cell.taps.borrow_mut();
        let mut state = cell.state.borrow_mut();
        let (taps, state) = (&mut *taps, &mut *state);
        let first = self.layout.strips[index].inputs[side_index(state.source)];
        let io = self.input.borrow();
        for (side, channel) in taps.pre.iter_mut().enumerate() {
            match first {
                Some(first) => channel.copy_from_slice(io.channel(first + side)),
                None => channel.fill(0.0),
            }
        }
        drop(io);
        self.tap(index, MeterTap::Input, &taps.pre, analysing);
        state.input.trim(&mut taps.pre);
        state.input.image(&mut taps.pre);
        state.input.delay(&mut taps.pre);
        taps.keep_pre_insert();
        self.finish(index, taps, state, analysing);
    }

    /// One bus: gathers its sources in order, then the generator and
    /// talkback where it is their destination, trim and polarity, then
    /// [`Plan::finish`] (with the bus delay after the inserts).
    fn run_bus(&self, index: usize, analysing: u32) {
        let cell = &self.strips[index];
        let mut taps = cell.taps.borrow_mut();
        let mut state = cell.state.borrow_mut();
        let mut scratch = self.scratch[index - self.layout.channels].borrow_mut();
        taps.pre.fill(0.0);
        let range = self.layout.strips[index].sources.clone();
        for (source, plan) in self.sources[range.clone()]
            .iter()
            .zip(&self.layout.sources[range])
        {
            let from = self.strips[plan.from].taps.borrow();
            (source.borrow_mut()).mix(&from, state.follow_pan, &mut scratch, &mut taps.pre);
        }
        let reads = self.layout.strips[index].signals;
        if reads != Reads::default() {
            self.signals.borrow().mix(reads, &mut taps.pre);
        }
        self.tap(index, MeterTap::Input, &taps.pre, analysing);
        state.input.trim(&mut taps.pre);
        taps.keep_pre_insert();
        self.finish(index, &mut taps, &mut state, analysing);
    }

    /// The common strip end: inserts, the delay of a bus, pre-fader tap,
    /// mute, fader, post-fader tap, pan, meters. The post-fader meter reads
    /// before pan on a mono strip and after balance on a stereo strip.
    ///
    /// An insert's detail meters cost one relaxed load while off. While on,
    /// they add the peaks before and after the insert and the kernel's
    /// meter values. A rack's plug-ins read the rack's input and output.
    fn finish(&self, index: usize, taps: &mut Taps, state: &mut StripState, analysing: u32) {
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
                let input = if detail { peaks(&taps.pre) } else { [0.0; 2] };
                self.run_rack(rack, range, &mut taps.pre);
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
            let cells = self.meters.fx(index, position);
            let detail = cells.is_some_and(FxCells::detail);
            let input = if detail { peaks(&taps.pre) } else { [0.0; 2] };
            let mut insert = self.fx[fx].borrow_mut();
            let plan_fx = &self.layout.fx[fx];
            let key = plan_fx.key.map(|key| self.feed_key(key, index, taps));
            let mut listen = (plan_fx.keyable() && self.listen.running() == Some(fx))
                .then(|| self.listen.key.borrow_mut());
            insert.process(
                &mut taps.pre,
                key.as_deref().map(|key| &key.signal),
                listen.as_deref_mut(),
            );
            drop(listen);
            drop(key);
            let Some(cells) = cells else { continue };
            if !insert.bypass
                && let Some(kernel) = &insert.fx
            {
                cells.reduction(kernel.gain_reduction_db());
            }
            if detail {
                cells.peaks(input, peaks(&taps.pre));
                if let Some(kernel) = &insert.fx {
                    let mut values = [0.0; MAX_METERS];
                    kernel.meters(&mut values);
                    cells.values(&values);
                }
            }
        }
        if index >= self.layout.channels {
            state.input.delay(&mut taps.pre);
        }
        self.tap(index, MeterTap::PreFader, &taps.pre, analysing);
        for (post, pre) in taps.post.iter_mut().zip(&taps.pre) {
            post.copy_from_slice(pre);
        }
        taps.mute.record(&mut state.mute, &mut taps.post);
        linked_gain(&mut taps.post, || state.fader.next_gain());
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
            let from = self.strips[plan.from].taps.borrow();
            feed.feed(match plan.tap {
                DirectTap::PreInsert => from.pre_insert.as_ref(),
                DirectTap::PreFader => Some(&from.pre),
                DirectTap::PostFader => Some(&from.post),
            });
        }
        feed
    }

    /// One rack on `signal`: the bypass of its plug-ins, then
    /// [`Rack::process`]. The bypass of every plug-in selects the delayed
    /// dry signal, as a bypassed insert does.
    fn run_rack(&self, rack: usize, fx: Range<usize>, signal: &mut Planar) {
        let mut bypass = 0_u8;
        let mut all = true;
        for (bit, insert) in (0..u8::BITS).zip(&self.fx[fx]) {
            if insert.borrow().bypass {
                bypass |= 1 << bit;
            } else {
                all = false;
            }
        }
        self.racks[rack].borrow_mut().process(signal, bypass, all);
    }

    /// The cue bus: the sum of the soloed strips at their PFL or AFL tap
    /// (a PFL source after the PFL trim), or the idle source, each through
    /// its compensation delay; then mono, the cue level, dim and the cue
    /// meter.
    fn run_cue(&self, analysing: u32) {
        let mut cue = self.cue.borrow_mut();
        let Cue {
            solos,
            level,
            monitor,
            bus,
            scratch,
            delays,
            idle,
        } = &mut *cue;
        monitor.start_block(self.config.block.frames());
        let soloed = solos.iter().any(|solo| *solo != Solo::Off);
        bus.fill(0.0);
        if let Some(index) = self.layout.cue_idle {
            idle.process(self.strips[index].taps.borrow().output(), scratch);
            if !soloed {
                for (to, from) in bus.iter_mut().zip(scratch.iter()) {
                    to.copy_from_slice(from);
                }
            }
        }
        if soloed {
            let strips = self.strips.iter().zip(solos.iter()).zip(delays.iter_mut());
            for (index, ((strip, solo), delay)) in strips.enumerate() {
                let taps = strip.taps.borrow();
                let signal = match solo {
                    Solo::Off => continue,
                    Solo::Pfl => &taps.pre,
                    Solo::Afl if index >= self.layout.channels => taps.output(),
                    Solo::Afl => &taps.panned,
                };
                delay.process(signal, scratch);
                if *solo == Solo::Pfl {
                    monitor.trim_pfl(scratch);
                }
                for (to, from) in bus.iter_mut().zip(scratch.iter()) {
                    sum_into(from, 1.0, to);
                }
            }
        }
        // Key listen plays in place of the solos and the idle source; the
        // solo delays above keep running.
        if self.listen.running().is_some() {
            for (to, from) in bus.iter_mut().zip(self.listen.key.borrow().iter()) {
                to.copy_from_slice(from);
            }
        }
        monitor.mono(bus);
        linked_gain(bus, || level.next_gain());
        monitor.dim(bus);
        self.meters.cue(peaks(bus));
        self.analyser.copy(analysing, TapSource::Cue, bus);
    }

    /// The non-cue output entries: each bus or channel tap through its
    /// output compensation delay.
    fn run_outputs(&self, entries: Range<usize>) {
        let plans = &self.layout.outputs[entries.clone()];
        for (plan, state) in plans.iter().zip(&self.outputs[entries]) {
            let strip = match plan.source {
                OutputSignal::Cue => continue,
                OutputSignal::Bus(strip) | OutputSignal::Direct { channel: strip, .. } => strip,
            };
            let taps = self.strips[strip].taps.borrow();
            let signal = match plan.source {
                OutputSignal::Bus(_) => taps.output(),
                OutputSignal::Direct {
                    tap: DirectTap::PreInsert,
                    ..
                } => {
                    let Some(signal) = &taps.pre_insert else {
                        continue;
                    };
                    signal
                }
                OutputSignal::Direct {
                    tap: DirectTap::PreFader,
                    ..
                } => &taps.pre,
                OutputSignal::Direct {
                    tap: DirectTap::PostFader,
                    ..
                } => &taps.post,
                OutputSignal::Cue => continue,
            };
            let mut state = state.borrow_mut();
            let OutputState { scratch, delays } = &mut *state;
            for ((destination, source), delay) in scratch.iter_mut().zip(signal).zip(delays) {
                destination.copy_from_slice(source);
                delay.process(destination);
            }
        }
    }

    /// One meter tap of a strip: adds the sample peaks of `signal` to its
    /// meter, and copies it to the analyser slot that reads it, if any.
    fn tap(&self, strip: usize, tap: MeterTap, signal: &Planar, analysing: u32) {
        self.meters.peak(strip, tap, peaks(signal));
        self.analyser
            .copy(analysing, TapSource::Strip(strip, tap), signal);
    }
}

/// The sample peaks of `signal`, left or mono first. A mono signal's right
/// peak is 0.
fn peaks(signal: &Planar) -> [f32; 2] {
    let mut sides = signal.iter();
    match (sides.next(), sides.next()) {
        (Some(left), Some(right)) => {
            let mut meter = PeakMeter::new(Width::Stereo);
            meter.accumulate(&[left, right]);
            meter.read_and_reset()
        }
        (Some(mono), None) => {
            let mut meter = PeakMeter::new(Width::Mono);
            meter.accumulate(&[mono]);
            meter.read_and_reset()
        }
        _ => [0.0; 2],
    }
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
                channels
                    .clone()
                    .for_each(|i| self.run_channel(i, analysing));
            }
            Some(Job::Bus(bus)) => self.run_bus(*bus, self.analyser.mask()),
            Some(Job::Signals) => {
                let input = self.input.borrow();
                (self.signals.borrow_mut()).run(&self.layout.signals, &input);
            }
            Some(Job::Cue) => self.run_cue(self.analyser.mask()),
            Some(Job::Outputs(entries)) => self.run_outputs(entries.clone()),
            None => {}
        }
    }

    /// Wakes the workers of the racks in `layer`, once per block.
    fn layer_done(&self, layer: usize) {
        for &rack in self.layer_racks.get(layer).into_iter().flatten() {
            self.racks[rack].borrow().wake();
        }
    }
}

/// The racks of a new plan, before it moves into the plan.
struct Racks {
    cells: Box<[AtomicRefCell<Rack>]>,
    stats: Box<[Arc<RackStats>]>,
    layers: Box<[Box<[usize]>]>,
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
                    plan.reserve,
                    plan.window,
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
        let layers = (0..layout.layers.len())
            .map(|layer| {
                (layout.racks.iter().enumerate())
                    .filter(|(_, rack)| rack.layer == layer)
                    .map(|(i, _)| i)
                    .collect()
            })
            .collect();
        Self {
            cells,
            stats,
            layers,
        }
    }
}

/// The meter cells of every strip and insert of `layout`, and of its I/O
/// outputs.
/// The cue bus of `layout`, settled at the values of `show`.
fn new_cue(layout: &Layout, show: &Show) -> Cue {
    let rate = layout.config().rate;
    let frames = layout.config().block.frames();
    let solos = (show.channels.iter().map(|channel| channel.solo))
        .chain(show.buses.iter().map(|bus| bus.solo))
        .collect();
    let idle_delay = layout
        .cue_idle
        .map_or(0, |idle| layout.strips[idle].cue_delay);
    Cue {
        solos,
        level: GainStage::new(rate, show.cue.level_db),
        monitor: Monitor::new(rate, frames, &show.cue),
        bus: Planar::new(2, frames),
        scratch: Planar::new(2, frames),
        delays: (layout.strips.iter())
            .map(|strip| CueDelay::new(rate, strip.cue_delay))
            .collect(),
        idle: CueDelay::new(rate, idle_delay),
    }
}

fn meter_cells(layout: &Layout) -> Meters {
    Meters::new(
        layout.strips.iter().map(|strip| {
            let fx = layout.fx[strip.inserts.clone()].iter().map(|fx| MeteredFx {
                id: fx.id,
                kind: fx.kind,
                width: fx.width,
                kernel: fx.active && fx.kind.has_kernel(),
            });
            (strip.strip, strip.width, fx.collect())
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
