//! The lead loop: plan install, parameter apply, block run.

use std::cmp::Ordering;
use std::iter;
use std::mem;
use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release, SeqCst};
use std::sync::atomic::fence;
use std::thread;
use std::time::{Duration, Instant};

use lambda_model::VIRTUAL_BASE;
use rtrb::{Consumer, Producer};

use super::gain::{GainAt, GainState, INPUT_GAINS_PER_BLOCK, InputGain};
use super::io::BlockSlots;
use super::{RING_BLOCKS, Shared};
use crate::exec::{Pool, Priority};
use crate::plan::{MeterTx, ParamRecord, Plan, PlanId};

/// The lead's ring ends.
pub(super) struct Rings {
    pub(super) plans: Consumer<Arc<Plan>>,
    pub(super) returns: Producer<Arc<Plan>>,
    pub(super) params: Consumer<ParamRecord>,
    pub(super) gains: Consumer<InputGain>,
    /// The input blocks, from the I/O side.
    pub(super) input: Arc<BlockSlots>,
    /// The output blocks, to the I/O side.
    pub(super) output: Arc<BlockSlots>,
    /// One per analyser slot.
    pub(super) spectrum: Vec<Producer<f32>>,
    /// One per meter slot.
    pub(super) meters: MeterTx,
}

/// The host's virtual devices: plan inputs and outputs from
/// [`VIRTUAL_BASE`], beside the clock's channels (a player and a
/// recorder). They have no I/O rings: the lead copies them into and out of
/// the plan, only as many as are in use. It calls each method once per
/// block, so every method is real-time: no allocation, no lock, no wait.
pub trait VirtualIo: Send {
    /// Starts a block of `frames` frames. Returns how many virtual inputs,
    /// from the first, go into the plan in this block.
    fn begin(&mut self, frames: usize) -> usize;
    /// Virtual input `channel` (0 is plan input [`VIRTUAL_BASE`]) of this
    /// block.
    fn input(&self, channel: usize) -> Option<&[f32]>;
    /// How many virtual outputs, from the first, come out of the plan in
    /// this block.
    fn outputs(&self) -> usize;
    /// Virtual output `channel`, to fill with the plan's output.
    fn output(&mut self, channel: usize) -> Option<&mut [f32]>;
    /// Ends the block: the outputs hold the plan's block.
    fn end(&mut self);
}

/// The first virtual channel, as an index.
const BASE: usize = VIRTUAL_BASE as usize;

/// What one [`Lead::step`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// It ran one block.
    Ran,
    /// No full input block was ready. Control changes were still applied.
    Idle,
    /// The runtime is stopped.
    Stopped,
}

/// The DSP lead worker. It owns the pool and the plan that runs.
///
/// The host moves it to a thread that it has promoted to real-time
/// priority at or above the helpers ([`exec::promote`](crate::exec::promote)),
/// then calls [`Lead::run`].
pub struct Lead {
    pool: Pool<Plan>,
    /// The installed plan. The pool holds another reference; so does the
    /// control thread.
    current: Arc<Plan>,
    rings: Rings,
    shared: Arc<Shared>,
    period: Duration,
    /// Input blocks taken. The lead owns `Shared::taken`.
    taken: u64,
    /// Output blocks written. The lead owns `Shared::published`.
    published: u64,
    /// True if the last block had an analyser slot.
    analysing: bool,
    /// The plan at the front of the plan ring that waits for the installed
    /// plan to hand over ([`Plan::prepare`]), and the frames left.
    hold: Option<(PlanId, u32)>,
    /// The compensation gain of each engine input. Not part of a plan.
    gains: Vec<GainState>,
    /// The next input gain record of each engine input whose frame is in
    /// a later block. Records of other inputs pass it.
    pending: Vec<Option<InputGain>>,
    /// The host's virtual devices, if any.
    virtual_io: Option<Box<dyn VirtualIo>>,
    /// The virtual inputs that the last block wrote into the plan.
    virtual_inputs: usize,
}

impl Lead {
    pub(super) fn new(
        pool: Pool<Plan>,
        current: Arc<Plan>,
        rings: Rings,
        shared: Arc<Shared>,
        period: Duration,
    ) -> Self {
        Self {
            pool,
            current,
            shared,
            period,
            taken: 0,
            published: 0,
            analysing: false,
            hold: None,
            gains: vec![GainState::UNITY; rings.input.channels()],
            pending: vec![None; rings.input.channels()],
            rings,
            virtual_io: None,
            virtual_inputs: 0,
        }
    }

    /// Adds the host's virtual devices: from then on the plan's channels
    /// from [`VIRTUAL_BASE`] come from and go to them. Call it before the
    /// lead runs. Control thread.
    pub fn set_virtual(&mut self, virtual_io: Box<dyn VirtualIo>) {
        self.virtual_io = Some(virtual_io);
    }

    /// Runs blocks until [`RuntimeLink::stop`](super::RuntimeLink::stop).
    /// Between blocks it parks; the I/O side unparks it. Then it drops the
    /// pool (joins the helpers) and its plan reference, after the stop, so
    /// off the audio path.
    pub fn run(mut self) {
        self.serve();
    }

    /// The loop of [`Lead::run`], without the final drop. Real-time.
    ///
    /// Before each park it sets `Shared::clocked` to whether it ran a block
    /// since the last park: while the I/O side drives it, the senders of
    /// parameter and input gain records do not wake it, and the next block
    /// applies their records. A lead with no clock clears it, so those
    /// senders wake it at once.
    pub(super) fn serve(&mut self) {
        // `set` fails only if this lead served before, on this thread.
        let _ = self.shared.lead.set(thread::current());
        // Pair with the sender fences: registration must precede checking work.
        fence(SeqCst);
        let mut ran = false;
        loop {
            match self.step() {
                Step::Ran => ran = true,
                // A wake that comes before the park makes the park return
                // at once, so no block is missed.
                Step::Idle => {
                    // A clockless lead must still make room for control.
                    // The idle pass immediately after a block must not
                    // consume a second batch of parameter records.
                    if !ran {
                        self.apply_params();
                    }
                    self.shared.clocked.store(mem::take(&mut ran), Relaxed);
                    thread::park();
                }
                Step::Stopped => return,
            }
        }
    }

    /// Runs one block if a full input block is ready, else returns at once.
    /// For one block, in order:
    ///
    /// 0. If an input block is ready, wake the pool helpers
    ///    ([`Pool::wake_helpers`]), so that they wake during steps 1 to 3.
    /// 1. Install every plan in the plan ring, in order, while the return
    ///    ring has room: `new.install(&current)`, `pool.install(new)`, push
    ///    the old plan into the return ring, update `installed`. A plan that
    ///    changes the structure of a strip or removes a send or an output
    ///    ([`Plan::hold_frames`]) first asks the current plan to hand over
    ///    and waits that many frames of blocks; the plans behind it wait
    ///    too. Before the first block (or
    ///    with no clock) nothing plays, so a plan installs at once.
    /// 2. Apply parameter records: a record for an older plan is dropped (the
    ///    new plan already holds the show value); a record for a newer plan
    ///    stays in the ring until that plan is installed.
    /// 3. Latch the analyser taps. Copy the input block into the plan and
    ///    apply the input gains ([`InputGain`]) at their frames
    ///    (`take_input`), run the pool, copy the plan's output
    ///    block into the output rings, and
    ///    push the analyser blocks into the spectrum rings. If the I/O side
    ///    has not taken the older output blocks (only after a long lead
    ///    stall), the new output block is not written.
    /// 4. Count the block, its time, and a deadline miss if it took longer
    ///    than one period.
    ///
    /// Real-time: no allocation, no free, no lock, no wait.
    ///
    /// # Panics
    ///
    /// If a DSP task panicked (see [`Pool::run_block`]).
    pub fn step(&mut self) -> Step {
        if self.shared.stop.load(Acquire) {
            return Step::Stopped;
        }
        let start = Instant::now();
        // Only the lead takes input blocks, so a block that is ready now
        // still is after the steps below.
        if self.shared.captured.load(Acquire) != self.taken {
            self.pool.wake_helpers();
        }
        self.install_plans();
        if self.shared.captured.load(Acquire) == self.taken {
            return Step::Idle;
        }
        self.apply_params();
        self.analysing = self.current.latch_taps(self.analysing);
        self.take_input();
        self.pool.run_block();
        if let Some((_, frames)) = &mut self.hold {
            let block = u32::try_from(self.current.config().block.frames()).unwrap_or(u32::MAX);
            *frames = frames.saturating_sub(block);
        }
        self.publish_output();
        if self.analysing {
            self.current
                .push_taps(&mut self.rings.spectrum, &mut self.rings.meters);
        }
        let elapsed = start.elapsed();

        let shared = &*self.shared;
        shared.blocks.fetch_add(1, Relaxed);
        let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        shared.block_ns.fetch_add(nanos, Relaxed);
        if elapsed > self.period {
            shared.deadline_misses.fetch_add(1, Relaxed);
        }
        Step::Ran
    }

    /// The priority that each pool helper got. Entry `i` is worker `i + 1`.
    pub fn priorities(&self) -> &[Priority] {
        self.pool.priorities()
    }

    /// Installs every queued plan in order. It reserves the return slot of
    /// the old plan before it takes the new one, so the old plan always has
    /// a place to go and is never dropped here.
    fn install_plans(&mut self) {
        while let Ok(slot) = self.rings.returns.write_chunk_uninit(1) {
            let Ok(next) = self.rings.plans.peek() else {
                return;
            };
            if self.taken > 0
                && let Some(frames) = next.hold_frames(&self.current)
            {
                match self.hold {
                    Some((id, 0)) if id == next.id() => {}
                    Some((id, _)) if id == next.id() => return,
                    _ => {
                        next.prepare(&self.current);
                        self.hold = Some((next.id(), frames));
                        return;
                    }
                }
            }
            self.hold = None;
            let Ok(new) = self.rings.plans.pop() else {
                return;
            };
            new.install(&self.current);
            // `current` still holds the old plan, so this is not the last
            // reference.
            drop(self.pool.install(Arc::clone(&new)));
            let old = mem::replace(&mut self.current, new);
            let returned = slot.fill_from_iter(iter::once(old));
            debug_assert_eq!(returned, 1, "the slot was reserved");
            self.shared.installed.store(self.current.id().0, Release);
        }
    }

    /// Applies the queued parameter records of the installed plan.
    fn apply_params(&mut self) {
        let id = self.current.id();
        // Repeated writes to one slot and concurrent refills can exceed
        // a full recall. Leave excess records in order for the next block.
        for _ in 0..self.current.record_limit() {
            let Ok(&record) = self.rings.params.peek() else {
                break;
            };
            match record.plan.cmp(&id) {
                Ordering::Greater => return,
                Ordering::Equal => self.current.apply(record.slot, record.value),
                Ordering::Less => {}
            }
            // A `ParamRecord` is `Copy`: popping frees nothing.
            let _ = self.rings.params.pop();
        }
    }

    /// Copies one input block from its input slot into the plan, then
    /// applies the input gain records whose frame is in or before this
    /// block, each from its frame.
    ///
    /// Each input has one slot for its next record of a later block: the
    /// lead first applies the slot records that are due, then takes at
    /// most [`INPUT_GAINS_PER_BLOCK`] records from the ring, in ring order.
    /// A due record applies; a later one goes to its input's slot, so the
    /// records of other inputs behind it pass. A record of an input whose
    /// slot is full stays at the front of the ring with the records behind
    /// it (the control side sends no such record: it holds an input's next
    /// record until its slot is free). A record for a frame before this
    /// block applies from its first frame and counts as late. A record
    /// that is not sane ([`InputGain::is_sane`]) or names an input that the
    /// runtime does not have is dropped.
    fn take_input(&mut self) {
        let mut input = self.current.input_mut();
        let frames = self.current.config().block.frames();
        let channels = self.rings.input.channels();
        // The block counters guarantee that the I/O side has released the
        // slot; silence if not.
        match self.rings.input.read(self.taken) {
            Some(slot) => {
                for (from, to) in slot.chunks_exact(frames).zip(input.iter_mut()) {
                    to.copy_from_slice(from);
                }
            }
            None => {
                for channel in input.iter_mut().take(channels) {
                    channel.fill(0.0);
                }
            }
        }
        let start = self.taken * frames as u64;
        let end = start + frames as u64;
        let shared = &*self.shared;
        // The offset of `record` in this block, or `None` for a later block.
        let offset_of = |record: &InputGain| match record.at {
            GainAt::Next => Some(0),
            GainAt::Frame(frame) if frame >= end => None,
            GainAt::Frame(frame) if frame < start => {
                shared.late_gains.fetch_add(1, Relaxed);
                shared.late_frames.fetch_max(start - frame, Relaxed);
                Some(0)
            }
            // Inside this block: below `frames`.
            GainAt::Frame(frame) => Some(usize::try_from(frame - start).unwrap_or(0)),
        };
        let channels = input.channels().min(self.gains.len());
        for (index, slot) in self.pending.iter_mut().enumerate().take(channels) {
            if let Some(record) = slot
                && let Some(offset) = offset_of(record)
            {
                let state = &mut self.gains[index];
                state.run(input.channel_mut(index), offset);
                state.set(record.gain, record.ramp);
                *slot = None;
            }
        }
        for _ in 0..INPUT_GAINS_PER_BLOCK {
            let Ok(&record) = self.rings.gains.peek() else {
                break;
            };
            let index = usize::from(record.input.0);
            if index < channels && record.is_sane() {
                if self.pending[index].is_some() {
                    break;
                }
                match offset_of(&record) {
                    Some(offset) => {
                        let state = &mut self.gains[index];
                        state.run(input.channel_mut(index), offset);
                        state.set(record.gain, record.ramp);
                    }
                    None => self.pending[index] = Some(record),
                }
            }
            // An `InputGain` is `Copy`: popping frees nothing.
            let _ = self.rings.gains.pop();
        }
        for (state, channel) in self.gains.iter_mut().zip(input.iter_mut()) {
            state.run(channel, frames);
            state.next_block();
        }
        if let Some(virtual_io) = &mut self.virtual_io {
            let count = virtual_io.begin(frames);
            let virtual_inputs = input.channels().saturating_sub(BASE);
            for index in 0..count.min(virtual_inputs) {
                if let Some(samples) = virtual_io.input(index) {
                    let channel = input.channel_mut(BASE + index);
                    for (to, from) in channel.iter_mut().zip(samples) {
                        *to = *from;
                    }
                }
            }
            // An input that is no longer in use is silent in the plan.
            for index in count..self.virtual_inputs.min(virtual_inputs) {
                input.channel_mut(BASE + index).fill(0.0);
            }
            self.virtual_inputs = count;
        }
        drop(input);
        self.taken += 1;
        self.shared.taken.store(self.taken, Release);
    }

    /// Copies the plan's output block into its output slot and the
    /// virtual outputs that are in use. The virtual outputs get every
    /// block, also one that the full output slots drop.
    fn publish_output(&mut self) {
        let shared = &*self.shared;
        let output = self.current.output();
        if let Some(virtual_io) = &mut self.virtual_io {
            let count = virtual_io.outputs();
            for index in 0..count.min(output.channels().saturating_sub(BASE)) {
                if let Some(samples) = virtual_io.output(index) {
                    for (to, from) in samples.iter_mut().zip(output.channel(BASE + index)) {
                        *to = *from;
                    }
                }
            }
            virtual_io.end();
        }
        // Like the input side: fewer than `RING_BLOCKS` waiting blocks means
        // that the slot is free.
        if self.published - shared.played.load(Acquire) >= RING_BLOCKS as u64 {
            return;
        }
        let slot = self.rings.output.write(self.published);
        debug_assert!(slot.is_some(), "the block counters guarantee a free slot");
        let Some(mut slot) = slot else {
            return;
        };
        let frames = self.rings.output.frames();
        for (to, from) in slot.chunks_exact_mut(frames).zip(output.iter()) {
            to.copy_from_slice(from);
        }
        drop(slot);
        drop(output);
        self.published += 1;
        shared.published.store(self.published, Release);
    }
}
