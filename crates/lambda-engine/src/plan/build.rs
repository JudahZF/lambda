//! The plan: all buffers and DSP state of one show, and the layered program
//! that the pool runs.

use std::collections::HashMap;
use std::mem;

use atomic_refcell::{AtomicRef, AtomicRefCell, AtomicRefMut};
use lambda_dsp::base::{GainStage, PeakMeter, alignment_samples, sum_into};
use lambda_dsp::{SampleRate, Width};
use lambda_model::{BusSend, FxInstance, ParamRef, ParamValue, Show, Solo, Tap};

use crate::exec::{Program, Task};

use super::layout::{Job, OutputPlan, Target, side_index};
use super::state::{
    Compensation, Cue, InputStage, Insert, Source, StripState, Taps, linked_gain, pan_into,
    polarity,
};
use super::{Layout, MeterTap, Meters, ParamSlot, PlanConfig, PlanId, Planar};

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
    /// The I/O output block. The cue task writes it; the lead reads it
    /// after the block.
    output: AtomicRefCell<Planar>,
    /// By strip index.
    strips: Box<[StripCell]>,
    /// By FX index of the layout.
    fx: Box<[AtomicRefCell<Insert>]>,
    /// By source index of the layout.
    sources: Box<[AtomicRefCell<Source>]>,
    /// One work buffer (stereo) per bus, by strip index minus the channel
    /// count.
    scratch: Box<[AtomicRefCell<Planar>]>,
    cue: AtomicRefCell<Cue>,
    /// Scratch and compensation owned by the output task, in patch order.
    outputs: Box<[AtomicRefCell<OutputState>]>,
    carry: Carry,
    meters: Meters,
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

/// The carry-over map: pairs of (old, new) indices of the state that moves
/// from the plan `from` into this plan at install.
#[derive(Debug, Default)]
struct Carry {
    from: Option<PlanId>,
    strips: Vec<(usize, usize)>,
    fx: Vec<(usize, usize)>,
    sources: Vec<(usize, usize)>,
    outputs: Vec<(usize, usize)>,
}

impl Carry {
    /// Pairs every strip by ID and width, every FX instance by ID, kind and
    /// width, and every bus source by (sending strip, bus) when its delay
    /// stages match.
    fn new(old: &Plan, new: &Layout, rate: SampleRate) -> Self {
        let before = &old.layout;
        let by_strip: HashMap<_, _> = (before.strips.iter().enumerate())
            .map(|(i, strip)| (strip.strip, i))
            .collect();
        let by_fx: HashMap<_, _> = (before.fx.iter().enumerate())
            .map(|(i, fx)| (fx.id, i))
            .collect();
        let by_source: HashMap<_, _> = (before.sources.iter().enumerate())
            .map(|(i, source)| ((before.strips[source.from].strip, source.bus), i))
            .collect();
        let by_output: HashMap<_, _> = before
            .outputs
            .iter()
            .enumerate()
            .map(|(i, output)| ((output.origin, output.first), i))
            .collect();
        Self {
            from: Some(old.id),
            strips: (new.strips.iter().enumerate())
                .filter_map(|(n, strip)| {
                    let o = *by_strip.get(&strip.strip)?;
                    (before.strips[o].width == strip.width).then_some((o, n))
                })
                .collect(),
            fx: (new.fx.iter().enumerate())
                .filter_map(|(n, fx)| {
                    let o = *by_fx.get(&fx.id)?;
                    let same = before.fx[o].kind == fx.kind && before.fx[o].width == fx.width;
                    same.then_some((o, n))
                })
                .collect(),
            sources: (new.sources.iter().enumerate())
                .filter_map(|(n, source)| {
                    let o = *by_source.get(&(new.strips[source.from].strip, source.bus))?;
                    Source::same_stages(rate, before.sources[o].delay, source.delay)
                        .then_some((o, n))
                })
                .collect(),
            outputs: new
                .outputs
                .iter()
                .enumerate()
                .filter_map(|(n, output)| {
                    let o = *by_output.get(&(output.origin, output.first))?;
                    let old = &before.outputs[o];
                    (old.channels == output.channels
                        && Compensation::stages(rate, old.delay)
                            == Compensation::stages(rate, output.delay))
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
    /// ID; send and compensation state by (sending strip, bus). With a
    /// `previous` plan, a new strip or send fades in from off.
    pub fn build(
        id: PlanId,
        layout: Layout,
        show: &Show,
        workers: usize,
        previous: Option<&Plan>,
    ) -> Self {
        let config = *layout.config();
        let rate = config.rate;
        let frames = config.block.frames();
        let fade = previous.is_some();

        let states = (show.channels.iter())
            .map(|channel| StripState::channel(rate, channel, fade))
            .chain(
                show.buses
                    .iter()
                    .map(|bus| StripState::bus(rate, bus, fade)),
            );
        let strips = (layout.strips.iter().zip(states))
            .map(|(plan, state)| StripCell {
                taps: AtomicRefCell::new(Taps::new(plan.width, frames)),
                state: AtomicRefCell::new(state),
            })
            .collect();
        let fx = (layout.fx.iter())
            .map(|plan| {
                let insert = match show.fx(plan.id) {
                    Ok(instance) => Insert::new(rate, frames, instance),
                    Err(_) => Insert::new(
                        rate,
                        frames,
                        &FxInstance::new(plan.id, plan.kind, plan.width),
                    ),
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
                AtomicRefCell::new(Source::new(rate, &send, plan.delay, fade))
            })
            .collect();
        let scratch = (layout.channels..layout.strips.len())
            .map(|_| AtomicRefCell::new(Planar::new(2, frames)))
            .collect();
        let solos = (show.channels.iter().map(|channel| channel.solo))
            .chain(show.buses.iter().map(|bus| bus.solo))
            .collect();
        let cue = Cue {
            solos,
            level: GainStage::new(rate, show.cue.level_db),
            bus: Planar::new(2, frames),
        };
        let meters = Meters::new(layout.strips.iter().map(|strip| {
            let fx = layout.fx[strip.inserts.clone()].iter().map(|fx| fx.id);
            (strip.strip, strip.width, fx.collect())
        }));
        let outputs = layout
            .outputs
            .iter()
            .map(|output| {
                AtomicRefCell::new(OutputState {
                    scratch: Planar::new(output.channels, frames),
                    delays: (0..output.channels)
                        .map(|_| Compensation::new(rate, output.delay))
                        .collect(),
                })
            })
            .collect();
        let carry = previous.map_or_else(Carry::default, |old| Carry::new(old, &layout, rate));

        Self {
            id,
            config,
            workers: workers.max(1),
            layers: layout.layers.iter().map(Vec::len).collect(),
            input: AtomicRefCell::new(Planar::new(usize::from(config.io.inputs), frames)),
            output: AtomicRefCell::new(Planar::new(usize::from(config.io.outputs), frames)),
            strips,
            fx,
            sources,
            scratch,
            cue: AtomicRefCell::new(cue),
            outputs,
            carry,
            meters,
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

    /// The meter cells. The control thread reads them.
    pub fn meters(&self) -> &Meters {
        &self.meters
    }

    /// Makes this plan ready to replace `old`: moves the state of every
    /// surviving FX instance, strip, send and compensation delay from `old`
    /// into this plan (swaps cell contents, so `old` takes the unused new
    /// state), then applies the show value of every slot as a target.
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
            for &(o, n) in &self.carry.sources {
                swap(&self.sources[n], &old.sources[o]);
                self.sources[n]
                    .borrow_mut()
                    .set_delay(self.layout.sources[n].delay);
            }
            for &(o, n) in &self.carry.outputs {
                swap(&self.outputs[n], &old.outputs[o]);
                for delay in &mut self.outputs[n].borrow_mut().delays {
                    delay.set(self.layout.outputs[n].delay);
                }
            }
            mem::swap(
                &mut self.cue.borrow_mut().level,
                &mut old.cue.borrow_mut().level,
            );
        }
        for (slot, value) in (0..).zip(&self.layout.values) {
            self.apply(ParamSlot(slot), *value);
        }
    }

    /// Sets the target of one slot. The lead calls it between blocks. A
    /// slot out of range or a value of the wrong kind is ignored. No
    /// allocation.
    ///
    /// Source side, polarity, send tap, bypass and solo change at the next
    /// frame; send on/off, levels, pan and FX parameters are smoothed by their
    /// primitive or kernel.
    pub(crate) fn apply(&self, slot: ParamSlot, value: ParamValue) {
        let Some(&target) = (usize::try_from(slot.0).ok()).and_then(|i| self.layout.targets.get(i))
        else {
            return;
        };
        let rate = self.config.rate;
        match (target, value) {
            (Target::Source(strip), ParamValue::Source(side)) => {
                self.with_input(strip, |input| input.source = side);
            }
            (Target::Trim(strip), ParamValue::Number(db)) => {
                self.with_input(strip, |input| input.trim.set_gain_db(db));
            }
            (Target::Invert(strip, side), ParamValue::Switch(invert)) => {
                self.with_input(strip, |input| {
                    if let Some(slot) = input.polarity.get_mut(side) {
                        *slot = polarity(invert);
                    }
                });
            }
            (Target::Align(strip), ParamValue::Number(ms)) => {
                let samples = alignment_samples(rate, ms);
                self.with_input(strip, |input| {
                    for delay in &mut input.align {
                        delay.set_delay_samples(samples);
                    }
                });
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
                if let Some(slot) = self.cue.borrow_mut().solos.get_mut(strip) {
                    *slot = solo;
                }
            }
            (Target::CueLevel, ParamValue::Number(db)) => {
                self.cue.borrow_mut().level.set_gain_db(db);
            }
            _ => {}
        }
    }

    /// The I/O input block, for the lead to fill before the block.
    pub(crate) fn input_mut(&self) -> AtomicRefMut<'_, Planar> {
        self.input.borrow_mut()
    }

    /// The I/O output block, for the lead to copy out after the block.
    pub(crate) fn output(&self) -> AtomicRef<'_, Planar> {
        self.output.borrow()
    }

    /// Runs `change` on the input stage of a channel. A bus has none.
    fn with_input(&self, strip: usize, change: impl FnOnce(&mut InputStage)) {
        if let Some(input) = &mut self.strips[strip].state.borrow_mut().input {
            change(input);
        }
    }

    /// One channel: patch input, trim, polarity, alignment, then
    /// [`Plan::finish`].
    fn run_channel(&self, index: usize) {
        let cell = &self.strips[index];
        let mut taps = cell.taps.borrow_mut();
        let mut state = cell.state.borrow_mut();
        let (taps, state) = (&mut *taps, &mut *state);
        if let Some(input) = &mut state.input {
            let first = self.layout.strips[index].inputs[side_index(input.source)];
            let io = self.input.borrow();
            for (side, channel) in taps.pre.iter_mut().enumerate() {
                match first {
                    Some(first) => channel.copy_from_slice(io.channel(first + side)),
                    None => channel.fill(0.0),
                }
            }
            drop(io);
            self.peak(index, MeterTap::Input, &taps.pre);
            linked_gain(&mut taps.pre, || input.trim.next_gain());
            let stages = taps
                .pre
                .iter_mut()
                .zip(input.polarity)
                .zip(&mut input.align);
            for ((channel, polarity), delay) in stages {
                polarity.process(channel);
                delay.process(channel);
            }
        }
        self.finish(index, taps, state);
    }

    /// One bus: gathers its sources in order, then [`Plan::finish`].
    fn run_bus(&self, index: usize) {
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
            source.borrow_mut().mix(&from, &mut scratch, &mut taps.pre);
        }
        self.peak(index, MeterTap::Input, &taps.pre);
        self.finish(index, &mut taps, &mut state);
    }

    /// The common strip end: inserts, pre-fader tap, mute, fader, pan,
    /// post-fader tap, meters. The post-fader meter reads before pan on a
    /// mono strip and after balance on a stereo strip.
    fn finish(&self, index: usize, taps: &mut Taps, state: &mut StripState) {
        let inserts = &self.fx[self.layout.strips[index].inserts.clone()];
        for (position, insert) in inserts.iter().enumerate() {
            let mut insert = insert.borrow_mut();
            insert.process(&mut taps.pre);
            if !insert.bypass {
                (self.meters).reduction(index, position, insert.fx.gain_reduction_db());
            }
        }
        self.peak(index, MeterTap::PreFader, &taps.pre);
        for (post, pre) in taps.post.iter_mut().zip(&taps.pre) {
            post.copy_from_slice(pre);
        }
        linked_gain(&mut taps.post, || state.mute.next_gain());
        linked_gain(&mut taps.post, || state.fader.next_gain());
        pan_into(&mut state.pan, &taps.post, &mut taps.panned);
        self.peak(index, MeterTap::PostFader, taps.output());
    }

    /// The last task: the cue bus, then the output patch.
    fn run_cue(&self) {
        let mut cue = self.cue.borrow_mut();
        let Cue { solos, level, bus } = &mut *cue;
        bus.fill(0.0);
        let mut sides = bus.iter_mut();
        if let (Some(left), Some(right)) = (sides.next(), sides.next()) {
            if solos.iter().any(|solo| *solo != Solo::Off) {
                for (index, (strip, solo)) in self.strips.iter().zip(solos.iter()).enumerate() {
                    let taps = strip.taps.borrow();
                    let signal = match solo {
                        Solo::Off => continue,
                        Solo::Pfl => &taps.pre,
                        Solo::Afl if index >= self.layout.channels => taps.output(),
                        Solo::Afl => &taps.panned,
                    };
                    if let Some((from_left, from_right)) = stereo(signal) {
                        sum_into(from_left, 1.0, left);
                        sum_into(from_right, 1.0, right);
                    }
                }
            } else if let Some(idle) = self.layout.cue_idle {
                let taps = self.strips[idle].taps.borrow();
                if let Some((from_left, from_right)) = stereo(taps.output()) {
                    left.copy_from_slice(from_left);
                    right.copy_from_slice(from_right);
                }
            }
        }
        linked_gain(bus, || level.next_gain());

        let mut output = self.output.borrow_mut();
        output.fill(0.0);
        for (plan, state) in self.layout.outputs.iter().zip(&self.outputs) {
            match plan.source {
                Some(strip) => {
                    let taps = self.strips[strip].taps.borrow();
                    let mut state = state.borrow_mut();
                    let OutputState { scratch, delays } = &mut *state;
                    for ((destination, source), delay) in
                        scratch.iter_mut().zip(taps.output()).zip(delays)
                    {
                        destination.copy_from_slice(source);
                        delay.process(destination);
                    }
                    copy_out(&mut output, plan, scratch);
                }
                None => copy_out(&mut output, plan, bus),
            }
        }
    }

    /// Adds the sample peaks of `signal` to one meter tap of a strip.
    fn peak(&self, strip: usize, tap: MeterTap, signal: &Planar) {
        let mut sides = signal.iter();
        let peaks = match (sides.next(), sides.next()) {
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
            _ => return,
        };
        self.meters.peak(strip, tap, peaks);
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
            Some(Job::Channels(channels)) => channels.clone().for_each(|i| self.run_channel(i)),
            Some(Job::Bus(bus)) => self.run_bus(*bus),
            Some(Job::Cue) => self.run_cue(),
            None => {}
        }
    }
}

/// Swaps the contents of two cells. No allocation.
fn swap<T>(a: &AtomicRefCell<T>, b: &AtomicRefCell<T>) {
    mem::swap(&mut *a.borrow_mut(), &mut *b.borrow_mut());
}

/// The left and right sides of `signal`; a mono signal gives its one side
/// twice.
fn stereo(signal: &Planar) -> Option<(&[f32], &[f32])> {
    let mut sides = signal.iter();
    let left = sides.next()?;
    Some((left, sides.next().unwrap_or(left)))
}

/// Copies `signal` to the output channels of one patch entry.
fn copy_out(output: &mut Planar, plan: &OutputPlan, signal: &Planar) {
    for (offset, side) in signal.iter().take(plan.channels).enumerate() {
        output
            .channel_mut(plan.first + offset)
            .copy_from_slice(side);
    }
}
