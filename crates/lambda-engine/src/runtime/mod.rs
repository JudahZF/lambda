//! The real-time side: the I/O side, the lead loop, the rings between them
//! and the control thread, plan install and return (owner: runtime).
//!
//! [`start`] makes three parts:
//!
//! - [`IoSide`]: the host's I/O callback calls [`IoSide::process`] once per
//!   block.
//! - [`Lead`]: the DSP lead worker. It owns the [`Pool`].
//!   The host runs [`Lead::run`] on a real-time thread; the offline runner
//!   calls [`Lead::step`].
//! - [`RuntimeLink`]: the control thread's end. It sends plans and
//!   parameter records, takes old plans back to drop them, and reads the
//!   counters.
//!
//! Rings (single producer, single consumer; all `rtrb` but the I/O
//! slots):
//!
//! | Ring | From | To | Item | Capacity |
//! | --- | --- | --- | --- | --- |
//! | plan | control | lead | `Arc<Plan>` | [`PLAN_RING`] |
//! | return | lead | control | `Arc<Plan>` | [`PLAN_RING`] |
//! | parameter | control | lead | [`ParamRecord`] | [`PARAM_RING`] |
//! | input gain | control | lead | [`InputGain`] | [`INPUT_GAIN_RING`] |
//! | input slots, every clock channel | I/O | lead | planar block | 2 blocks |
//! | output slots, every clock channel | lead | I/O | planar block | 2 blocks |
//! | spectrum, one per analyser slot | lead | control | `f32` | [`SPECTRUM_RING`] |
//! | meter, one per meter slot | lead | control | `f32` (L, R) | [`METER_RING`](crate::plan::METER_RING) |
//!
//! The plan's channels from `VIRTUAL_BASE` (the host's virtual devices)
//! have no slot: the lead copies them itself ([`VirtualIo`]).
//!
//! The I/O slots ([`io::BlockSlots`]) hold whole blocks of every channel.
//! Shared block counters are their head and tail: they tell each side how
//! many whole blocks wait, so that all channels stay in step and a
//! configuration with no input or no output channel still runs.
//!
//! Wakes: the I/O side wakes the lead at every block. Plan, return and
//! stop wake it too. Parameter and input gain records wake it only while
//! it does not run blocks (no clock, `Shared::clocked`) or when their ring
//! is full: else the next block applies them, and a flood of records does
//! not wake the real-time thread once per record.
//!
//! Real-time rules (architecture section 4) apply to [`IoSide::process`],
//! [`Lead::step`] and [`Lead::run`]: no allocation, no free, no lock, no
//! I/O. The lead never drops the last reference to a plan: it takes a plan
//! from the plan ring only when the return ring has room for the plan that
//! it replaces. A plan that changes a strip's structure, or removes a send
//! or an output, waits at the front of the plan ring until the plan before
//! has faded it down ([`Lead::step`]); it counts frames of blocks, so
//! offline runs stay deterministic. [`RuntimeLink::installed`] reads the
//! plan that the lead runs, with no lock.
//!
//! The lead keeps one compensation gain per engine input ([`gain`]) and
//! one slot for its next record of a later block. They are not part of a
//! plan, so they stay through plan swaps; the gain is 1 at start. The lead
//! takes at most [`INPUT_GAINS_PER_BLOCK`] records from the ring per block.

mod gain;
mod io;
mod lead;
#[cfg(test)]
mod tests;

use std::sync::atomic::Ordering::{Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;
use std::time::Duration;

use rtrb::{Consumer, Producer, PushError, RingBuffer};

use crate::exec::{Pool, PoolConfig, StartError, Telemetry, WorkerHooks};
use crate::plan::{
    IoChannels, MeterRx, ParamRecord, Plan, PlanConfig, PlanId, SPECTRUM_TAPS, meter_rings,
};

pub use gain::{GainAt, INPUT_GAIN_RING, INPUT_GAINS_PER_BLOCK, InputGain, MAX_INPUT_GAIN_DB};
use io::BlockSlots;
pub use io::{IoBlock, IoSide};
pub use lead::{Lead, Step, VirtualIo};

/// Plans that may wait in the plan ring.
pub const PLAN_RING: usize = 8;

/// Parameter records that may wait in the parameter ring.
pub const PARAM_RING: usize = 4096;

/// Samples that each spectrum ring holds: 0.17 s at 96 kHz. The control
/// thread drains the rings at every tick; a full ring drops a block.
pub const SPECTRUM_RING: usize = 16_384;

/// Blocks that each direction of I/O holds. The I/O side keeps one block
/// of latency; the second block absorbs a late lead.
const RING_BLOCKS: usize = 2;

/// State that the I/O side, the lead and the control thread share. Atomics
/// only, so no side waits for another.
#[derive(Debug)]
struct Shared {
    /// Set by [`RuntimeLink::stop`]. The lead loop returns.
    stop: AtomicBool,
    /// The lead thread, set when [`Lead::run`] starts. The I/O side unparks
    /// it.
    lead: OnceLock<Thread>,
    /// True while the I/O side drives the lead: it ran a block since its
    /// last park. Only the lead writes it ([`Lead::run`]).
    clocked: AtomicBool,
    /// The ID of the plan that the lead runs.
    installed: AtomicU64,
    /// Input blocks that the I/O side wrote, all channels. Only the I/O
    /// side writes it.
    captured: AtomicU64,
    /// Input blocks that the lead took. Only the lead writes it.
    taken: AtomicU64,
    /// Output blocks that the lead wrote, all channels. Only the lead
    /// writes it.
    published: AtomicU64,
    /// Output blocks that the I/O side took (played or skipped). Only the
    /// I/O side writes it.
    played: AtomicU64,
    /// I/O callbacks that found no output block ready.
    underruns: AtomicU64,
    /// I/O callbacks that found no room for the input block.
    overruns: AtomicU64,
    /// Blocks whose DSP time exceeded one block period.
    deadline_misses: AtomicU64,
    /// Blocks that the lead ran.
    blocks: AtomicU64,
    /// Total time of the blocks that the lead ran, from input to output, in
    /// nanoseconds.
    block_ns: AtomicU64,
    /// Input gain records that came after their frame.
    late_gains: AtomicU64,
    /// The most frames by which an input gain record came late.
    late_frames: AtomicU64,
}

/// A read of the runtime counters. Counts are from runtime start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeCounters {
    /// The plan that the lead runs.
    pub installed: PlanId,
    /// Blocks that the lead ran.
    pub blocks: u64,
    /// Total lead time of those blocks: plan install, parameter apply,
    /// input copy, the pool run and the output copy.
    pub block_time: Duration,
    /// I/O callbacks that found no output block ready (silence played).
    pub underruns: u64,
    /// I/O callbacks that found no room for the input block (input lost).
    pub overruns: u64,
    /// Blocks whose lead time exceeded one block period.
    pub deadline_misses: u64,
    /// Input gain records that came after their frame: each applied from
    /// the next block.
    pub late_gains: u64,
    /// The most frames by which an input gain record came late.
    pub late_frames: u64,
}

/// The control thread's end of the runtime.
pub struct RuntimeLink {
    /// The configuration of every plan of this runtime.
    config: PlanConfig,
    plans: Producer<Arc<Plan>>,
    returns: Consumer<Arc<Plan>>,
    params: Producer<ParamRecord>,
    gains: Producer<InputGain>,
    /// The mono blocks of each analyser slot, in order.
    spectrum: Vec<Consumer<f32>>,
    /// The stereo blocks of each meter slot.
    meters: MeterRx,
    shared: Arc<Shared>,
    telemetry: Arc<Telemetry>,
}

impl RuntimeLink {
    /// Sends a plan to the lead. The lead installs plans in the order sent,
    /// so build each plan with the previous one sent as `previous`. A plan
    /// that changes a strip's structure installs after that strip's fade.
    /// No wait.
    ///
    /// # Errors
    ///
    /// The plan ring is full: the plan comes back. Nothing was sent.
    ///
    /// # Panics
    ///
    /// If the plan's configuration is not the runtime's (a bug: the block
    /// size and I/O channels are fixed for the life of a runtime).
    pub fn send_plan(&mut self, plan: Arc<Plan>) -> Result<(), Arc<Plan>> {
        assert_eq!(
            plan.config(),
            &self.config,
            "a plan must have the configuration of its runtime"
        );
        self.plans
            .push(plan)
            .map_err(|PushError::Full(plan)| plan)?;
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        if let Some(lead) = self.shared.lead.get() {
            lead.unpark();
        }
        Ok(())
    }

    /// Sends one parameter record. No wait.
    ///
    /// # Errors
    ///
    /// The parameter ring is full: the record comes back. Keep it and send
    /// it again later.
    pub fn send_param(&mut self, record: ParamRecord) -> Result<(), ParamRecord> {
        let sent = self.params.push(record);
        self.wake_for_record(sent.is_err());
        sent.map_err(|PushError::Full(record)| record)
    }

    /// Sends one input gain record. The lead applies the records of one
    /// input in the order sent, each at its frame, and drops a record that
    /// is not sane ([`InputGain::is_sane`]). It holds one record of a later
    /// block per input; a record of an input whose record waits stays in
    /// the ring and holds the records behind it, so send the next record
    /// of an input only after the frame of its last one has run
    /// ([`EngineControl::set_input_gain`](crate::EngineControl::set_input_gain)
    /// does). No wait.
    ///
    /// # Errors
    ///
    /// The input gain ring is full: the record comes back.
    pub fn send_input_gain(&mut self, gain: InputGain) -> Result<(), InputGain> {
        let sent = self.gains.push(gain);
        self.wake_for_record(sent.is_err());
        sent.map_err(|PushError::Full(gain)| gain)
    }

    /// Wakes the lead after a parameter or input gain record, unless the
    /// I/O side drives it: then its next block applies the record. A full
    /// ring always wakes it, so that a lead whose clock stopped still
    /// drains the ring.
    fn wake_for_record(&self, full: bool) {
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        if (full || !self.shared.clocked.load(Relaxed))
            && let Some(lead) = self.shared.lead.get()
        {
            lead.unpark();
        }
    }

    /// Takes every plan that the lead returned and drops it here. Returns
    /// how many. Call it on every control tick.
    pub fn collect_returned(&mut self) -> usize {
        let mut count = 0;
        while let Ok(plan) = self.returns.pop() {
            drop(plan);
            count += 1;
        }
        if count > 0
            && let Some(lead) = self.shared.lead.get()
        {
            lead.unpark();
        }
        count
    }

    /// The ID of the plan that the lead runs.
    pub fn installed(&self) -> PlanId {
        PlanId(self.shared.installed.load(Relaxed))
    }

    /// Reads the counters.
    pub fn counters(&self) -> RuntimeCounters {
        let shared = &*self.shared;
        RuntimeCounters {
            installed: PlanId(shared.installed.load(Relaxed)),
            blocks: shared.blocks.load(Relaxed),
            block_time: Duration::from_nanos(shared.block_ns.load(Relaxed)),
            underruns: shared.underruns.load(Relaxed),
            overruns: shared.overruns.load(Relaxed),
            deadline_misses: shared.deadline_misses.load(Relaxed),
            late_gains: shared.late_gains.load(Relaxed),
            late_frames: shared.late_frames.load(Relaxed),
        }
    }

    /// The pool telemetry: block and per-worker DSP time.
    pub fn telemetry(&self) -> &Arc<Telemetry> {
        &self.telemetry
    }

    /// The spectrum ring of each analyser slot, by slot: the mono blocks of
    /// the slot's source, oldest first. Drain them at every control tick.
    pub fn spectrum_rings(&mut self) -> &mut [Consumer<f32>] {
        &mut self.spectrum
    }

    /// The meter rings, by meter slot. Drain them at every control tick.
    pub fn meter_rings(&mut self) -> &mut MeterRx {
        &mut self.meters
    }

    /// Tells the lead to stop. [`Lead::run`] returns after its current
    /// block; [`Lead::step`] returns [`Step::Stopped`]. The I/O side then
    /// plays silence.
    pub fn stop(&self) {
        self.shared.stop.store(true, Release);
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        if let Some(lead) = self.shared.lead.get() {
            lead.unpark();
        }
    }
}

/// Starts the runtime with `plan` installed. Starts the pool helpers (see
/// [`Pool::start`]) and makes every ring, and the I/O slots of every
/// channel of `clock`: the clock's own channels, at most the plan's. The
/// plan's other channels (the host's virtual devices) have no slot. The block size and
/// I/O channel counts come from `plan.config()` and stay fixed: to change
/// them, the host stops this runtime and starts a new one.
///
/// Control thread; allocates.
///
/// # Errors
///
/// A pool helper did not start.
pub fn start<H: WorkerHooks>(
    plan: Arc<Plan>,
    clock: IoChannels,
    pool: PoolConfig,
    hooks: H,
) -> Result<(RuntimeLink, IoSide, Lead), StartError> {
    let config = *plan.config();
    let frames = config.block.frames();
    let shared = Arc::new(Shared {
        stop: AtomicBool::new(false),
        lead: OnceLock::new(),
        clocked: AtomicBool::new(false),
        installed: AtomicU64::new(plan.id().0),
        captured: AtomicU64::new(0),
        taken: AtomicU64::new(0),
        published: AtomicU64::new(0),
        played: AtomicU64::new(0),
        underruns: AtomicU64::new(0),
        overruns: AtomicU64::new(0),
        deadline_misses: AtomicU64::new(0),
        blocks: AtomicU64::new(0),
        block_ns: AtomicU64::new(0),
        late_gains: AtomicU64::new(0),
        late_frames: AtomicU64::new(0),
    });
    let (plans_tx, plans_rx) = RingBuffer::new(PLAN_RING);
    let (returns_tx, returns_rx) = RingBuffer::new(PLAN_RING);
    let (params_tx, params_rx) = RingBuffer::new(PARAM_RING);
    let (gains_tx, gains_rx) = RingBuffer::new(INPUT_GAIN_RING);
    let (spectrum_tx, spectrum_rx): (Vec<_>, Vec<_>) = (0..SPECTRUM_TAPS)
        .map(|_| RingBuffer::new(SPECTRUM_RING))
        .unzip();
    let (meters_tx, meters_rx) = meter_rings();
    let input = Arc::new(BlockSlots::new(
        usize::from(clock.inputs.min(config.io.inputs)),
        frames,
    ));
    let output = Arc::new(BlockSlots::new(
        usize::from(clock.outputs.min(config.io.outputs)),
        frames,
    ));
    let pool = Pool::start(pool, hooks, Arc::clone(&plan))?;
    let link = RuntimeLink {
        config,
        plans: plans_tx,
        returns: returns_rx,
        params: params_tx,
        gains: gains_tx,
        spectrum: spectrum_rx,
        meters: meters_rx,
        shared: Arc::clone(&shared),
        telemetry: Arc::clone(pool.telemetry()),
    };
    let io = IoSide::new(Arc::clone(&input), Arc::clone(&output), Arc::clone(&shared));
    let lead = Lead::new(
        pool,
        plan,
        lead::Rings {
            plans: plans_rx,
            returns: returns_tx,
            params: params_rx,
            gains: gains_rx,
            input,
            output,
            spectrum: spectrum_tx,
            meters: meters_tx,
        },
        shared,
        config.period(),
    );
    Ok((link, io, lead))
}
