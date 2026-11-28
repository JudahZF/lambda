//! The real-time state of one plug-in rack (see [`crate::rack`]).
//!
//! # Bypass
//!
//! While every plug-in is bypassed, the rack crossfades to its own delayed
//! dry signal over 10 ms. The worker bypasses its slots itself, so the
//! order matters: when the bypass turns on, the rack keeps sending the
//! worker the bypass that it had until the crossfade ends, then sends the
//! new one; when it turns off, the rack sends it at once and stays dry
//! until the worker's output of that request leaves the wet delay (one
//! block, then `reserve − latency` frames), then crossfades to wet.
//!
//! # Slots that are off
//!
//! When the plan's slots that are off ([`RackPlan::off`]) differ from what
//! the worker runs, the rack asks the lane ([`RackLane::switch`]) after its
//! read, publishes nothing and plays dry until the switch is done. The
//! strip task holds the strip fade down meanwhile, for at most
//! [`SWITCH_WAIT`] of blocks. Past that, or at once when the lane answers
//! [`Switch::Unavailable`], the rack stops the hold and plays its fallback
//! ([`RackFault::Switch`]); it keeps asking, and recovers as after a new
//! worker when the lane is done.
//!
//! While a request waits, the rack does not know which slots the worker
//! runs: the host may still apply it. So a new plan asks the lane again,
//! also for the slots that the worker had before the request, and only
//! `Done` for the newest request settles it.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64};
use std::time::Duration;

use lambda_dsp::SampleRate;
use lambda_dsp::base::GainStage;
use lambda_protocol::{RackFault, RackState, RackTime};

use crate::rack::{
    DRY_DELAY_CAPACITY, MEASURE_BLOCKS, Publish, RackLane, Read, SWITCH_WAIT, Switch,
    WET_RECOVERY_BLOCKS,
};

use super::Planar;
use super::layout::RackPlan;
use super::state::Compensation;

/// The fade from the fallback to wet audio, in frames.
const FADE_FRAMES: u16 = 16;

/// The width of one block-time bucket, in nanoseconds.
const TIME_BUCKET_NS: u32 = 2_000;
/// The block-time buckets: 2 µs each, to 8.19 ms. The last one also holds
/// every longer time.
const TIME_BUCKETS: usize = 4096;

/// The counters and state of one rack. The rack writes them on a DSP
/// worker; the control thread reads them for the host report. The plan
/// keeps them outside the rack cell, so a rack that carries over keeps its
/// counters.
#[derive(Debug, Default)]
pub(crate) struct RackStats {
    misses: AtomicU64,
    faults: AtomicU64,
    fallbacks: AtomicU64,
    replacements: AtomicU64,
    latency: AtomicU32,
    state: AtomicU8,
    /// The block times of the last period (about one second), packed as
    /// `max_ns << 32 | p99_ns`; 0 before the first period with a time.
    time: AtomicU64,
    /// The 99th percentile of the last [`MEASURE_BLOCKS`] block times, in
    /// nanoseconds; 0 before the first such span.
    measured: AtomicU32,
}

/// A copy of [`RackStats`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RackCounts {
    pub(crate) state: RackState,
    pub(crate) misses: u64,
    pub(crate) faults: u64,
    pub(crate) fallbacks: u64,
    pub(crate) replacements: u64,
    pub(crate) latency: u32,
    /// The block times of the last period.
    pub(crate) time: Option<RackTime>,
    /// The 99th percentile of the last [`MEASURE_BLOCKS`] block times.
    pub(crate) measured: Option<Duration>,
}

impl RackStats {
    pub(crate) fn read(&self) -> RackCounts {
        RackCounts {
            state: decode_state(self.state.load(Relaxed)),
            misses: self.misses.load(Relaxed),
            faults: self.faults.load(Relaxed),
            fallbacks: self.fallbacks.load(Relaxed),
            replacements: self.replacements.load(Relaxed),
            latency: self.latency.load(Relaxed),
            time: match self.time.load(Relaxed) {
                0 => None,
                packed => {
                    let p99_ns = u32::try_from(packed & u64::from(u32::MAX)).unwrap_or(0);
                    let max_ns = u32::try_from(packed >> 32).unwrap_or(u32::MAX);
                    Some(RackTime { p99_ns, max_ns })
                }
            },
            measured: match self.measured.load(Relaxed) {
                0 => None,
                nanos => Some(Duration::from_nanos(u64::from(nanos))),
            },
        }
    }
}

/// A histogram of a rack's block times, on the DSP worker.
#[derive(Debug)]
struct Times {
    buckets: Box<[u32]>,
    blocks: u32,
    max_ns: u32,
}

impl Times {
    /// Allocates the buckets.
    fn new() -> Self {
        Self {
            buckets: vec![0; TIME_BUCKETS].into_boxed_slice(),
            blocks: 0,
            max_ns: 0,
        }
    }

    /// Records one time of at least 1 ns, so that 0 means "no time" in
    /// [`RackStats`].
    fn record(&mut self, time: Duration) {
        let nanos = u32::try_from(time.as_nanos()).unwrap_or(u32::MAX).max(1);
        let bucket = usize::try_from(nanos / TIME_BUCKET_NS).unwrap_or(usize::MAX);
        let count = &mut self.buckets[bucket.min(TIME_BUCKETS - 1)];
        *count = count.saturating_add(1);
        self.blocks = self.blocks.saturating_add(1);
        self.max_ns = self.max_ns.max(nanos);
    }

    /// The 99th percentile and the largest time, in nanoseconds, and clears
    /// the histogram. The percentile is the upper edge of its bucket, or
    /// the largest time if that is less or the bucket is the last one.
    /// `None` without a time.
    fn take(&mut self) -> Option<RackTime> {
        if self.blocks == 0 {
            return None;
        }
        let used = usize::try_from(self.max_ns / TIME_BUCKET_NS)
            .unwrap_or(usize::MAX)
            .min(TIME_BUCKETS - 1)
            + 1;
        let rank = self.blocks - self.blocks / 100;
        let mut seen = 0_u32;
        let bucket = (self.buckets[..used].iter())
            .position(|count| {
                seen = seen.saturating_add(*count);
                seen >= rank
            })
            .unwrap_or(used - 1);
        let edge = u32::try_from(bucket + 1)
            .unwrap_or(u32::MAX)
            .saturating_mul(TIME_BUCKET_NS);
        let p99_ns = if bucket == TIME_BUCKETS - 1 {
            self.max_ns
        } else {
            edge.min(self.max_ns)
        };
        let time = RackTime {
            p99_ns,
            max_ns: self.max_ns,
        };
        self.buckets[..used].fill(0);
        self.blocks = 0;
        self.max_ns = 0;
        Some(time)
    }
}

fn count(counter: &AtomicU64) {
    counter.fetch_add(1, Relaxed);
}

fn encode_state(state: RackState) -> u8 {
    match state {
        RackState::Starting => 0,
        RackState::Running => 1,
        RackState::Recovering => 2,
        RackState::Fallback(RackFault::Miss) => 3,
        RackState::Fallback(RackFault::Worker) => 4,
        RackState::Fallback(RackFault::Latency) => 5,
        RackState::Fallback(RackFault::Switch) => 6,
    }
}

fn decode_state(code: u8) -> RackState {
    match code {
        1 => RackState::Running,
        2 => RackState::Recovering,
        3 => RackState::Fallback(RackFault::Miss),
        4 => RackState::Fallback(RackFault::Worker),
        5 => RackState::Fallback(RackFault::Latency),
        6 => RackState::Fallback(RackFault::Switch),
        _ => RackState::Starting,
    }
}

/// The gate of one rack: Superposition's `RackGate`, with one live
/// request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    /// No worker: at start (`None`) or after a fault. The lane is not used
    /// until it reports a fresh worker.
    Waiting(Option<RackFault>),
    /// A worker runs. `pending` is true while a published request waits
    /// for its read.
    Open { pending: bool },
}

/// What the slots of a rack need this block ([`Rack::switch`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slots {
    /// The worker runs the plan's slots, or the rack has no worker.
    Run,
    /// A switch waits: publish nothing, play dry and hold the strip down.
    Hold,
    /// A switch waits past its limit, or the host cannot apply it now:
    /// publish nothing and play the fallback with the strip up.
    Fallback,
}

/// How long a rack has waited for a switch of its slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwitchWait {
    /// The blocks that the current switch has waited: 0 when none waits.
    Held(u32),
    /// Past the limit, or the host cannot switch now: the rack plays its
    /// fallback ([`RackFault::Switch`]) until the switch comes.
    Late,
}

/// The run-time state of one rack.
pub(super) struct Rack {
    /// The host's lane. `None` in a new plan until a carried rack swaps it
    /// in at install.
    lane: Option<Box<dyn RackLane>>,
    gate: Gate,
    /// Valid reads since the worker started, saturating.
    valid: u8,
    /// True if the reported latency is above the reserve.
    over_reserve: bool,
    /// True if this block published a request.
    published: bool,
    /// The last reported latency, in frames.
    latency: u32,
    reserve: u32,
    /// The least worker window of this plan ([`crate::rack::RackSpec::window`]).
    window: Duration,
    /// The rack output that the lane reads, then the delayed wet signal.
    wet: Planar,
    /// The dry input, delayed to the declared latency.
    dry: Planar,
    /// The block times of this period.
    period_times: Times,
    /// The block times of this measurement span ([`MEASURE_BLOCKS`]).
    measure_times: Times,
    /// The blocks of one period: about one second.
    period: u32,
    /// The blocks of this period so far.
    blocks: u32,
    /// Delays the wet signal by `reserve − latency`, one per side.
    wet_delay: Box<[Compensation]>,
    /// Delays the dry signal by one block plus `reserve`, one per side;
    /// `None` if that is above [`DRY_DELAY_CAPACITY`]: the fallback is
    /// silence.
    dry_delay: Option<Box<[Compensation]>>,
    /// The wet share of the output, 0 to 1: the fade-in position.
    mix: f32,
    /// The share that bypass leaves, 0 to 1: a 10 ms crossfade to the dry
    /// signal while every plug-in is bypassed (`spec/dsp/base.md`, "Insert
    /// bypass").
    unbypassed: GainStage,
    /// The bypass that the worker got last, one bit per slot.
    sent: u8,
    /// True if `sent` bypasses every enabled slot: the worker's output is
    /// the dry signal.
    worker_dry: bool,
    /// Frames before the bypass share may rise again: the worker's first
    /// output with its plug-ins on has not left the wet delay yet.
    hold: u32,
    /// The slots of the plan that are off, one bit per slot.
    off: u8,
    /// The slots that are on, one bit per slot.
    on: u8,
    /// The slots that are off as the worker runs them; `None` until the
    /// lane says, and while a request waits for its answer.
    running: Option<u8>,
    /// The wait for a switch of the slots.
    wait: SwitchWait,
    /// The most blocks that a switch holds the strip: [`SWITCH_WAIT`].
    switch_limit: u32,
    stats: Arc<RackStats>,
}

impl std::fmt::Debug for Rack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rack")
            .field("gate", &self.gate)
            .field("valid", &self.valid)
            .field("reserve", &self.reserve)
            .finish_non_exhaustive()
    }
}

impl Rack {
    /// The rack of `plan`, of `channels` sides, that waits for its first
    /// worker. Allocates its buffers and delays.
    pub(super) fn new(
        rate: SampleRate,
        frames: usize,
        channels: usize,
        plan: &RackPlan,
        lane: Option<Box<dyn RackLane>>,
        stats: Arc<RackStats>,
    ) -> Self {
        let (reserve, window) = (plan.reserve, plan.window);
        let off = plan.off_mask();
        let slots = (0..u8::BITS)
            .take(plan.ids.len())
            .fold(0_u8, |mask, bit| mask | 1 << bit);
        let declared = u32::try_from(frames)
            .unwrap_or(u32::MAX)
            .saturating_add(reserve);
        let block_ns = u128::from(u32::try_from(frames).unwrap_or(u32::MAX)) * 1_000_000_000;
        let switch_limit =
            (SWITCH_WAIT.as_nanos() * u128::from(rate.hz())).div_ceil(block_ns.max(1));
        let delays = |frames: u32| -> Box<[Compensation]> {
            (0..channels)
                .map(|_| Compensation::new(rate, frames))
                .collect()
        };
        Self {
            lane,
            gate: Gate::Waiting(None),
            valid: 0,
            over_reserve: false,
            published: false,
            latency: 0,
            reserve,
            window,
            wet: Planar::new(channels, frames),
            dry: Planar::new(channels, frames),
            period_times: Times::new(),
            measure_times: Times::new(),
            period: u32::try_from(usize::try_from(rate.hz()).unwrap_or(usize::MAX) / frames.max(1))
                .unwrap_or(u32::MAX)
                .max(1),
            blocks: 0,
            wet_delay: delays(reserve),
            dry_delay: (declared <= DRY_DELAY_CAPACITY).then(|| delays(declared)),
            mix: 0.0,
            unbypassed: GainStage::new(rate, 0.0),
            sent: 0,
            worker_dry: false,
            hold: 0,
            off,
            on: slots & !off,
            running: None,
            wait: SwitchWait::Held(0),
            switch_limit: u32::try_from(switch_limit).unwrap_or(u32::MAX).max(1),
            stats,
        }
    }

    /// Takes over the worker of `old`, the same rack in the plan before:
    /// its lane, gate, counts, block times, the bypass and the slots that
    /// the worker has, and gives the lane this plan's window.
    /// With `same_delays` (same reserve and block) it also takes the delay
    /// lines and the fades, so audio continues. No allocation.
    pub(super) fn take_over(&mut self, old: &mut Self, same_delays: bool) {
        std::mem::swap(&mut self.lane, &mut old.lane);
        if self.window != old.window
            && let Some(lane) = &mut self.lane
        {
            lane.set_window(self.window);
        }
        self.gate = old.gate;
        self.valid = old.valid;
        std::mem::swap(&mut self.period_times, &mut old.period_times);
        std::mem::swap(&mut self.measure_times, &mut old.measure_times);
        self.blocks = old.blocks;
        self.latency = old.latency;
        self.over_reserve = old.latency > self.reserve;
        self.sent = old.sent;
        self.worker_dry = old.worker_dry;
        self.running = old.running;
        self.wait = old.wait;
        if same_delays {
            std::mem::swap(&mut self.wet_delay, &mut old.wet_delay);
            std::mem::swap(&mut self.dry_delay, &mut old.dry_delay);
            std::mem::swap(&mut self.unbypassed, &mut old.unbypassed);
            self.mix = old.mix;
            self.hold = old.hold;
        } else if !self.over_reserve {
            for delay in &mut self.wet_delay {
                delay.set(self.reserve - self.latency);
                delay.reset();
            }
        }
    }

    /// Wakes the workers if this block published. The strip task calls it
    /// right after [`Rack::process`], on its own worker, so the wakes of
    /// one layer do not wait for each other on one thread.
    pub(super) fn wake(&self) {
        if self.published
            && let Some(lane) = &self.lane
        {
            lane.wake();
        }
    }

    /// Runs one block in place on `signal`: reads the last block's output,
    /// publishes this block's input, and writes wet audio or the fallback.
    /// `bypass` has bit `i` set if slot `i` is bypassed; `all_bypassed`
    /// (every enabled slot) crossfades to the delayed dry signal while the
    /// rack keeps running. Returns true while the rack holds the strip for
    /// a switch of its slots: then it publishes nothing and plays dry.
    pub(super) fn process(&mut self, signal: &mut Planar, bypass: u8, all_bypassed: bool) -> bool {
        self.delay_dry(signal);
        self.published = false;
        self.read();
        let slots = self.switch();
        if slots == Slots::Run {
            let held = all_bypassed && self.unbypassed.settled() != Some(0.0);
            self.publish(signal, if held { self.sent } else { bypass });
        }
        let wet_share = !all_bypassed && self.hold == 0;
        self.unbypassed
            .set_gain_db(if wet_share { 0.0 } else { f32::NEG_INFINITY });
        if slots == Slots::Run {
            let wet = self.plays_wet();
            self.write_output(signal, wet);
        } else {
            self.play_dry(signal);
        }
        self.hold = self
            .hold
            .saturating_sub(u32::try_from(signal.frames()).unwrap_or(u32::MAX));
        self.stats.state.store(encode_state(self.state()), Relaxed);
        self.blocks += 1;
        if self.blocks >= self.period {
            self.blocks = 0;
            let packed = self.period_times.take().map_or(0, |time| {
                u64::from(time.max_ns) << 32 | u64::from(time.p99_ns)
            });
            self.stats.time.store(packed, Relaxed);
        }
        slots == Slots::Hold
    }

    /// Asks the lane for the plan's slots when a worker may run other ones.
    /// Runs after the read, so no request is in flight.
    fn switch(&mut self) -> Slots {
        let (Some(lane), Gate::Open { pending: false }) = (&mut self.lane, self.gate) else {
            return Slots::Run;
        };
        if self.running == Some(self.off) {
            return Slots::Run;
        }
        let answer = lane.switch(self.off);
        if answer != Switch::Done {
            // The host may still apply this request: the worker's slots are
            // unknown until `Done`.
            self.running = None;
        }
        match answer {
            Switch::Done => {
                self.running = Some(self.off);
                if std::mem::replace(&mut self.wait, SwitchWait::Held(0)) == SwitchWait::Late {
                    // As after a new worker: wet returns after three valid
                    // blocks, with the fade in.
                    self.valid = 0;
                }
                Slots::Run
            }
            Switch::Waiting => {
                if let SwitchWait::Held(blocks) = &mut self.wait {
                    *blocks = blocks.saturating_add(1);
                    if *blocks > self.switch_limit {
                        self.switch_fallback();
                    }
                }
                match self.wait {
                    SwitchWait::Late => Slots::Fallback,
                    SwitchWait::Held(_) => Slots::Hold,
                }
            }
            Switch::Unavailable => {
                self.switch_fallback();
                Slots::Fallback
            }
            Switch::Fault => {
                count(&self.stats.faults);
                self.close(RackFault::Worker);
                self.wait = SwitchWait::Held(0);
                Slots::Run
            }
        }
    }

    /// Plays the fallback for a switch that did not come, with the strip
    /// up. Counts a fallback once if the rack played wet before.
    fn switch_fallback(&mut self) {
        if self.wait != SwitchWait::Late {
            if self.plays_wet() {
                count(&self.stats.fallbacks);
            }
            self.wait = SwitchWait::Late;
            self.mix = 0.0;
        }
    }

    /// Records the worker's time for a block.
    fn record(&mut self, time: Duration) {
        self.period_times.record(time);
        self.measure_times.record(time);
        if self.measure_times.blocks >= MEASURE_BLOCKS
            && let Some(time) = self.measure_times.take()
        {
            self.stats.measured.store(time.p99_ns, Relaxed);
        }
    }

    /// Takes a fresh worker, or reads the request of the last block.
    fn read(&mut self) {
        let Some(lane) = &mut self.lane else { return };
        match self.gate {
            Gate::Waiting(fault) => {
                if lane.fresh_worker() {
                    if fault.is_some() {
                        count(&self.stats.replacements);
                    }
                    self.valid = 0;
                    self.running = None;
                    self.wait = SwitchWait::Held(0);
                    self.gate = Gate::Open { pending: false };
                }
            }
            Gate::Open { pending: true } => match lane.read(&mut self.wet) {
                Read::Ready { latency, time } => {
                    self.gate = Gate::Open { pending: false };
                    if let Some(time) = time {
                        self.record(time);
                    }
                    self.accept(latency);
                }
                Read::Late => {
                    count(&self.stats.misses);
                    self.close(RackFault::Miss);
                }
                Read::Fault => {
                    count(&self.stats.faults);
                    self.close(RackFault::Worker);
                }
            },
            Gate::Open { pending: false } => {}
        }
    }

    /// Publishes this block's input while a worker runs, with `bypass` for
    /// the worker. A worker whose plug-ins come out of bypass makes the
    /// bypass share wait until this request's output leaves the wet delay.
    fn publish(&mut self, signal: &Planar, bypass: u8) {
        let (Some(lane), Gate::Open { .. }) = (&mut self.lane, self.gate) else {
            return;
        };
        match lane.publish(signal, bypass) {
            Publish::Sent => {
                self.published = true;
                self.gate = Gate::Open { pending: true };
                let dry = bypass & self.on == self.on;
                if self.worker_dry && !dry {
                    let frames = u32::try_from(signal.frames()).unwrap_or(u32::MAX);
                    self.hold = frames.saturating_add(self.reserve.saturating_sub(self.latency));
                }
                self.worker_dry = dry;
                self.sent = bypass;
            }
            Publish::Fault => {
                count(&self.stats.faults);
                self.close(RackFault::Worker);
            }
        }
    }

    /// Takes a valid read: checks the reported latency against the reserve
    /// and delays the wet signal to the declared latency.
    fn accept(&mut self, latency: u32) {
        self.stats.latency.store(latency, Relaxed);
        if latency > self.reserve {
            if !self.over_reserve && self.plays_wet() {
                count(&self.stats.fallbacks);
            }
            self.over_reserve = true;
            self.valid = 0;
        } else {
            if latency != self.latency || self.over_reserve {
                for delay in &mut self.wet_delay {
                    delay.set(self.reserve - latency);
                }
            }
            self.over_reserve = false;
            self.valid = self.valid.saturating_add(1);
        }
        self.latency = latency;
        for (side, delay) in self.wet.iter_mut().zip(&mut self.wet_delay) {
            delay.process(side);
        }
    }

    /// Closes the gate for `fault` and counts a fallback if the rack played
    /// wet.
    fn close(&mut self, fault: RackFault) {
        if self.plays_wet() {
            count(&self.stats.fallbacks);
        }
        self.valid = 0;
        self.gate = Gate::Waiting(Some(fault));
    }

    /// True if the rack may play wet audio this block.
    fn plays_wet(&self) -> bool {
        matches!(self.gate, Gate::Open { .. })
            && self.valid >= WET_RECOVERY_BLOCKS
            && !self.over_reserve
            && self.wait != SwitchWait::Late
    }

    fn state(&self) -> RackState {
        match self.gate {
            Gate::Waiting(None) => RackState::Starting,
            Gate::Waiting(Some(fault)) => RackState::Fallback(fault),
            Gate::Open { .. } if self.wait == SwitchWait::Late => {
                RackState::Fallback(RackFault::Switch)
            }
            Gate::Open { .. } if self.over_reserve => RackState::Fallback(RackFault::Latency),
            Gate::Open { .. } if self.valid >= WET_RECOVERY_BLOCKS => RackState::Running,
            Gate::Open { .. } => RackState::Recovering,
        }
    }

    /// Copies `signal` into the dry buffer and delays it to the declared
    /// latency, or silences it without dry delay capacity.
    fn delay_dry(&mut self, signal: &Planar) {
        match &mut self.dry_delay {
            Some(delays) => {
                for ((dry, input), delay) in self.dry.iter_mut().zip(signal.iter()).zip(delays) {
                    dry.copy_from_slice(input);
                    delay.process(dry);
                }
            }
            None => self.dry.fill(0.0),
        }
    }

    /// Writes the output: the fallback, or wet audio that fades in from the
    /// fallback, times the bypass share. The cut to the fallback is at
    /// once: the wet audio is gone.
    fn write_output(&mut self, signal: &mut Planar, wet: bool) {
        if !wet || self.unbypassed.settled() == Some(0.0) {
            if !wet {
                self.mix = 0.0;
            }
            self.play_dry(signal);
            return;
        }
        // Faded in, and no bypass share: every frame plays the wet signal.
        let unbypassed = self.unbypassed.settled();
        if self.mix >= 1.0 && unbypassed.is_some_and(|share| share >= 1.0) {
            for (output, wet) in signal.iter_mut().zip(self.wet.iter()) {
                output.copy_from_slice(wet);
            }
            return;
        }
        let step = 1.0 / f32::from(FADE_FRAMES);
        for frame in 0..signal.frames() {
            self.mix = (self.mix + step).min(1.0);
            let mix = self.mix * self.unbypassed.next_gain();
            let sides = signal.iter_mut().zip(self.wet.iter()).zip(self.dry.iter());
            for ((output, wet), dry) in sides {
                output[frame] = if mix >= 1.0 {
                    wet[frame]
                } else {
                    wet[frame] * mix + dry[frame] * (1.0 - mix)
                };
            }
        }
    }

    /// Writes the delayed dry signal and advances the bypass share. The
    /// fade-in position stays.
    fn play_dry(&mut self, signal: &mut Planar) {
        if self.unbypassed.settled().is_none() {
            for _ in 0..signal.frames() {
                self.unbypassed.next_gain();
            }
        }
        for (output, dry) in signal.iter_mut().zip(self.dry.iter()) {
            output.copy_from_slice(dry);
        }
    }
}
