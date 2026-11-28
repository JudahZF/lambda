//! The engine's rack lane over Superposition's lane (`sp_rack_lane`).
//!
//! [`Lane`] implements [`lambda_engine::rack::RackLane`]. It drives the
//! first segment's bank pair through `sp_rack_lane::RackLane`:
//!
//! - `publish` copies the strip into the request slot, adds a bypass event
//!   for each plug-in whose bypass changed (all of them for a new worker),
//!   and publishes with the read deadline: the publication tick plus the
//!   rack's least window ([`lambda_engine::rack::RackSpec::window`]). That is
//!   the earliest time at which the same layer of the next block can read,
//!   while the admitted schedule holds.
//! - `read` is the lane's consume at that read: a completion is
//!   [`Read::Ready`], a miss is [`Read::Late`], and a malformed completion or
//!   a worker that the supervisor saw exit is [`Read::Fault`].
//! - `wake` is the lane's wake: a futex wake on Linux,
//!   `os_sync_wake_by_address_any` on macOS.
//! - `fresh_worker` advances the bank handoff that the supervisor drives and
//!   reports each worker that it installed once.
//! - `switch` writes the slots that the engine wants off
//!   ([`LaneShared::wanted`], with a new sequence number for each new set)
//!   and is done when the supervisor has applied that very request
//!   ([`LaneShared::running`]). The supervisor polls it every 2 ms. While
//!   the supervisor cannot apply it (a scan runs, or the rack gave up:
//!   [`LaneShared::unserved`]) the answer is `Unavailable`, so the engine
//!   plays its fallback at once.
//!
//! Each ready read gives the engine the worker's time for the block, from
//! its claim of the request to its completion (the engine's rack report
//! and measured cost), and records it in a [`Histogram`] (the lane's block
//! timing; `plugins check` reads it with [`super::Plugins::take_block_times`]).
//!
//! A measurement can cap the window (`SupervisorConfig::window_cap`). Then
//! a completion that the worker published after the publication plus the
//! window is a miss, as if the read came at that time.
//!
//! The engine keeps its own gate, dry delay and fades, so the lane's fader
//! (`sp_rack_lane::LaneFader`) is not used. Every method is real-time: no
//! allocation, no lock, no blocking call. Bank creation and reset run only
//! on the supervisor thread; the lane maps both banks and touches every page
//! that it uses before it reaches the engine, so the DSP threads take no
//! page fault on them.

use std::hint::black_box;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use lambda_engine::plan::Planar;
use lambda_engine::rack::{Publish, RackLane, Read, Switch};
use sp_protocol::{BLOCK_EVENT_SLOT_BYPASS, BlockEvent, BlockRequest, BlockSlot};
use sp_rack_lane::{FallbackReason, RackGateState};
use sp_shared_memory::SharedBank;
use sp_shared_memory_os::MonotonicClock;

use super::supervisor::{Command, RackId};

/// What the supervisor tells a lane. The supervisor writes it; the lane
/// reads it on a DSP worker.
#[derive(Debug, Default)]
pub(super) struct LaneShared {
    /// Workers installed for the first segment: 1 after the first start,
    /// one more for each replacement. The supervisor counts a replacement
    /// before it hands the new bank to the lane.
    pub(super) installed: AtomicU64,
    /// True while the first segment's worker process has exited and is not
    /// yet replaced.
    pub(super) exited: AtomicBool,
    /// The worker's time for each block. The lane writes it.
    pub(super) times: Histogram,
    /// The slots that the engine wants off, as `sequence << 8 | mask` (bit
    /// `i` for plug-in `i`). The lane writes it.
    pub(super) wanted: AtomicU64,
    /// The `wanted` value that the workers run. The supervisor writes it
    /// after the last `DeactivateSlot` or `ActivateSlot` (and the values)
    /// of that request, and before it counts a new worker.
    pub(super) running: AtomicU64,
    /// True while the supervisor cannot apply a new `wanted`: during a
    /// plug-in scan, and for good after the rack used up its restarts.
    pub(super) unserved: AtomicBool,
}

impl LaneShared {
    /// The shared state of a new rack whose slots in `off` are off.
    pub(super) fn new(off: u8) -> Self {
        Self {
            wanted: AtomicU64::new(u64::from(off)),
            running: AtomicU64::new(u64::from(off)),
            ..Self::default()
        }
    }
}

/// The width of one [`Histogram`] bucket.
const BUCKET: Duration = Duration::from_micros(2);
/// The buckets: 2 µs each, to 8.19 ms. The last one also holds every longer
/// time.
const BUCKETS: usize = 4096;

/// A histogram of the claim-to-completion times of a lane's blocks. The
/// lane records with relaxed atomics (real-time safe); the control thread
/// takes and clears it ([`Histogram::take`]). A block that a take clears
/// while the lane records it may be lost; that is all.
#[derive(Debug)]
pub(super) struct Histogram {
    buckets: Box<[AtomicU32]>,
    max_ns: AtomicU64,
    window_ns: AtomicU64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            buckets: (0..BUCKETS).map(|_| AtomicU32::new(0)).collect(),
            max_ns: AtomicU64::new(0),
            window_ns: AtomicU64::new(0),
        }
    }
}

impl Histogram {
    fn record(&self, time: Duration) {
        let bucket = usize::try_from(time.as_nanos() / BUCKET.as_nanos()).unwrap_or(usize::MAX);
        self.buckets[bucket.min(BUCKETS - 1)].fetch_add(1, Ordering::Relaxed);
        let nanos = u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
        self.max_ns.fetch_max(nanos, Ordering::Relaxed);
    }

    fn set_window(&self, window: Duration) {
        let nanos = u64::try_from(window.as_nanos()).unwrap_or(u64::MAX);
        self.window_ns.store(nanos, Ordering::Relaxed);
    }

    /// The times since the last take, and clears them.
    pub(super) fn take(&self) -> super::BlockTimes {
        let counts: Vec<u64> = (self.buckets.iter())
            .map(|bucket| u64::from(bucket.swap(0, Ordering::Relaxed)))
            .collect();
        let max = Duration::from_nanos(self.max_ns.swap(0, Ordering::Relaxed));
        let blocks = counts.iter().sum();
        // The upper edge of the bucket that holds the 99th percentile; the
        // largest time if that is less, or if the bucket is the last one.
        let rank = blocks - blocks / 100;
        let mut seen = 0;
        let p99 = (counts.iter().enumerate())
            .find(|(_, count)| {
                seen += **count;
                blocks > 0 && seen >= rank
            })
            .map_or(Duration::ZERO, |(bucket, _)| {
                if bucket == BUCKETS - 1 {
                    max
                } else {
                    (BUCKET * u32::try_from(bucket + 1).unwrap_or(u32::MAX)).min(max)
                }
            });
        super::BlockTimes {
            blocks,
            max,
            p99,
            window: Duration::from_nanos(self.window_ns.load(Ordering::Relaxed)),
        }
    }
}

/// The engine's lane of one rack.
///
/// The engine's trait needs `Sync`: `wake` runs on the thread that ends the
/// strip's layer. Superposition's lane is only `Send`, so it sits in a
/// `Mutex`. The `&mut self` methods reach it with `Mutex::get_mut`, which
/// does not lock. `wake` uses `try_lock`, which never waits: the engine never
/// calls two methods of one lane at the same time, so it always succeeds.
pub(super) struct Lane {
    inner: Mutex<Box<sp_rack_lane::RackLane>>,
    shared: Arc<LaneShared>,
    clock: MonotonicClock,
    channels: usize,
    frames: usize,
    plugins: usize,
    /// The least window, in clock ticks.
    window: u64,
    /// The measurement cap on the window.
    cap: Option<Duration>,
    /// The lane's own block count.
    block: u64,
    /// True once this block has called `begin_block`.
    begun: bool,
    /// The last [`LaneShared::installed`] that `fresh_worker` reported.
    seen: u64,
    /// The latency that the workers last reported.
    latency: u32,
    /// The bypass that the current worker has, or `None` for a new worker.
    bypass: Option<u8>,
    /// The last [`LaneShared::wanted`] that the lane wrote.
    wanted: u64,
    /// Tells the supervisor when the engine drops the lane.
    close: Option<(RackId, Sender<Command>)>,
}

impl Lane {
    /// A lane over `lane`, the first segment's banks. Maps nothing new:
    /// it only touches the pages of both banks that the real-time path uses.
    /// Control thread.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        lane: sp_rack_lane::RackLane,
        shared: Arc<LaneShared>,
        clock: MonotonicClock,
        channels: usize,
        frames: usize,
        plugins: usize,
        window: Duration,
        cap: Option<Duration>,
        close: (RackId, Sender<Command>),
    ) -> Self {
        for index in 0..2 {
            if let Some(region) = lane.banks().bank(index) {
                prefault(region.bank());
            }
        }
        let inner = Mutex::new(Box::new(lane));
        // On macOS std's `Mutex` allocates its pthread mutex at the first
        // lock. Lock it here, so that `wake` on a DSP thread does not.
        drop(inner.try_lock());
        let window = cap.map_or(window, |cap| window.min(cap));
        shared.times.set_window(window);
        let window = clock.duration_to_ticks(window);
        let wanted = shared.wanted.load(Ordering::Acquire);
        Self {
            inner,
            shared,
            clock,
            channels,
            frames,
            plugins,
            window,
            cap,
            block: 0,
            begun: false,
            seen: 0,
            latency: 0,
            bypass: None,
            wanted,
            close: Some(close),
        }
    }

    /// Superposition's lane, without a lock.
    fn lane(&mut self) -> &mut sp_rack_lane::RackLane {
        self.inner.get_mut().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts this block once: advances the bank handoff.
    fn begin(&mut self) {
        if !self.begun {
            self.begun = true;
            self.block += 1;
            let block = self.block;
            self.lane().begin_block(block);
        }
    }

    /// Ends this block.
    fn end(&mut self) {
        if self.begun {
            self.lane().end_block();
            self.begun = false;
        }
    }
}

impl RackLane for Lane {
    fn read(&mut self, output: &mut Planar) -> Read {
        self.end();
        self.begin();
        let (block, channels) = (self.block, self.channels);
        let lane = self.inner.get_mut().unwrap_or_else(PoisonError::into_inner);
        if let Some(latency) = lane.worker_latency_samples() {
            self.latency = latency;
        }
        if let Some(wet) = lane.consume(block) {
            // The wet block is interleaved stereo: read it frame by frame,
            // in order.
            let frames = wet.chunks_exact(2);
            let mut sides = output.iter_mut().take(channels);
            match (sides.next(), sides.next()) {
                (Some(left), Some(right)) => {
                    for ((left, right), frame) in left.iter_mut().zip(right).zip(frames) {
                        *left = frame[0];
                        *right = frame[1];
                    }
                }
                (Some(mono), None) => {
                    for (sample, frame) in mono.iter_mut().zip(frames) {
                        *sample = frame[0];
                    }
                }
                _ => {}
            }
            let timing = lane.completion_timing();
            let time = (timing.is_valid() && timing.worker_claimed_tick != 0).then(|| {
                // The ticks come from the worker's shared memory: a faulty
                // worker must not make this subtraction overflow.
                let ticks = timing
                    .completion_published_tick
                    .saturating_sub(timing.worker_claimed_tick);
                self.clock.ticks_to_duration(ticks)
            });
            if let Some(time) = time {
                self.shared.times.record(time);
            }
            if self.cap.is_some()
                && timing.is_valid()
                && timing.completion_published_tick
                    > timing.request_published_tick.saturating_add(self.window)
            {
                // Closes the gate, so the supervisor replaces the worker.
                lane.close_invalid(block);
                return Read::Late;
            }
            return Read::Ready {
                latency: self.latency,
                time,
            };
        }
        match lane.gate_state() {
            RackGateState::Closed {
                reason: FallbackReason::DeadlineMiss,
                ..
            } if !self.shared.exited.load(Ordering::Acquire) => Read::Late,
            _ => Read::Fault,
        }
    }

    fn publish(&mut self, input: &Planar, bypass: u8) -> Publish {
        self.begin();
        let deadline = self.clock.now_ticks().saturating_add(self.window);
        let (channels, frames) = (self.channels, self.frames);
        let changed = self.bypass.map_or(u8::MAX, |sent| sent ^ bypass);
        let (plugins, block) = (self.plugins, self.block);
        let published = self.lane().publish(block, Some(deadline), |slot| {
            fill(slot, input, channels, frames, plugins, bypass, changed)
        });
        self.end();
        if published {
            self.bypass = Some(bypass);
            Publish::Sent
        } else {
            Publish::Fault
        }
    }

    fn fresh_worker(&mut self) -> bool {
        self.end();
        self.begin();
        let lane = self.lane();
        if lane.is_quiescing() || lane.gate_state() != RackGateState::Open {
            return false;
        }
        let installed = self.shared.installed.load(Ordering::Acquire);
        if installed == self.seen {
            return false;
        }
        self.seen = installed;
        self.bypass = None;
        true
    }

    fn switch(&mut self, off: u8) -> Switch {
        if self.wanted & u64::from(u8::MAX) != u64::from(off) {
            self.wanted = ((self.wanted >> 8) + 1) << 8 | u64::from(off);
            self.shared.wanted.store(self.wanted, Ordering::Release);
        }
        if self.shared.exited.load(Ordering::Acquire) {
            // Closes the gate, so the supervisor replaces the worker.
            self.begin();
            let block = self.block;
            self.lane().close_invalid(block);
            self.end();
            return Switch::Fault;
        }
        if self.shared.running.load(Ordering::Acquire) == self.wanted {
            Switch::Done
        } else if self.shared.unserved.load(Ordering::Acquire) {
            Switch::Unavailable
        } else {
            Switch::Waiting
        }
    }

    fn wake(&self) {
        if let Ok(lane) = self.inner.try_lock() {
            lane.wake();
        }
    }

    fn set_window(&mut self, window: Duration) {
        let window = self.cap.map_or(window, |cap| window.min(cap));
        self.shared.times.set_window(window);
        self.window = self.clock.duration_to_ticks(window);
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        if let Some((rack, commands)) = self.close.take() {
            // A stopped supervisor has already stopped every worker.
            let _ = commands.send(Command::Close(rack));
        }
    }
}

/// Writes one request: the strip input, and a bypass event for each
/// plug-in in `changed`.
fn fill(
    slot: &mut BlockSlot,
    input: &Planar,
    channels: usize,
    frames: usize,
    plugins: usize,
    bypass: u8,
    changed: u8,
) -> BlockRequest {
    for (side, target) in input.iter().zip(slot.input_audio.iter_mut()).take(channels) {
        target[..frames].copy_from_slice(&side[..frames]);
    }
    let mut events = 0;
    for plugin in (0..plugins).filter(|plugin| changed & (1 << plugin) != 0) {
        slot.events[events] = BlockEvent {
            frame_offset: 0,
            event_type: BLOCK_EVENT_SLOT_BYPASS,
            key: 0,
            value: f32::from(u8::from(bypass & (1 << plugin) != 0)),
            // The worker numbers slots from 1.
            flags: u32::try_from(plugin + 1).unwrap_or(u32::MAX),
        };
        events += 1;
    }
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    BlockRequest {
        frame_count: count(frames),
        input_channel_count: count(channels),
        output_channel_count: count(channels),
        midi_event_count: 0,
        event_count: count(events),
        flags: 0,
        sidechain_slots: 0,
    }
}

/// Reads every page of a bank that the real-time path uses, so that this
/// process maps them now and not on a DSP thread.
fn prefault(bank: &SharedBank) {
    let mut sum = 0.0_f32;
    for slot in &bank.slots {
        let _ = black_box(slot.metadata.state());
        for side in slot.input_audio.iter().chain(&slot.output_audio) {
            sum += side.iter().sum::<f32>();
        }
        for event in &slot.events {
            sum += event.value;
        }
    }
    black_box(sum);
    black_box(bank.header.worker_latency_samples.load(Ordering::Relaxed));
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::thread;

    use assert_no_alloc::assert_no_alloc;
    use sp_protocol::SlotState;
    use sp_shared_memory_os::{RackRecoverySignal, RackRecoveryState, SharedMemoryRegion};

    use super::*;

    const FRAMES: usize = 64;

    /// A worker thread on bank `name`: copies each request's input to its
    /// output, `delay` after it claims the request, until `stop`.
    fn echo(name: String, delay: Duration, stop: Arc<AtomicBool>) -> thread::JoinHandle<()> {
        thread::spawn(move || {
            let mut region = SharedMemoryRegion::open(&name).unwrap();
            let clock = MonotonicClock::new().unwrap();
            while !stop.load(Ordering::Acquire) {
                for slot in &mut region.bank_mut().slots {
                    if slot.metadata.state() != Ok(SlotState::Requested) {
                        continue;
                    }
                    let Ok(ticket) = slot.claim_for_processing_at(1, clock.now_ticks()) else {
                        continue;
                    };
                    thread::sleep(delay);
                    slot.output_audio = slot.input_audio;
                    slot.publish_completion_at(1, ticket, clock.now_ticks())
                        .unwrap();
                }
                thread::yield_now();
            }
        })
    }

    /// Real-time rule (architecture section 4): `fresh_worker`, `publish`,
    /// `wake` and `read` do not allocate, a worker's output comes back in the
    /// next read, and a read with no completion is a miss that asks the
    /// supervisor for a quiet bank.
    #[test]
    fn the_lane_reads_publishes_and_misses_without_allocating() {
        let banks = [
            SharedMemoryRegion::create(1).unwrap(),
            SharedMemoryRegion::create(2).unwrap(),
        ];
        let recovery = Arc::new(RackRecoverySignal::new());
        let clock = MonotonicClock::new().unwrap();
        let inner = sp_rack_lane::RackLane::from_live_regions(
            clock,
            [
                SharedMemoryRegion::open(banks[0].name()).unwrap(),
                SharedMemoryRegion::open(banks[1].name()).unwrap(),
            ],
            0,
            Arc::clone(&recovery),
        )
        .unwrap();
        let shared = Arc::new(LaneShared::default());
        let (commands, closed) = std::sync::mpsc::channel();
        let mut lane = Lane::new(
            inner,
            Arc::clone(&shared),
            clock,
            1,
            FRAMES,
            1,
            Duration::from_millis(50),
            None,
            (7, commands),
        );
        let stop = Arc::new(AtomicBool::new(false));
        let worker = echo(
            banks[0].name().to_owned(),
            Duration::ZERO,
            Arc::clone(&stop),
        );
        let mut input = Planar::new(1, FRAMES);
        let mut output = Planar::new(1, FRAMES);

        assert!(!assert_no_alloc(|| lane.fresh_worker()), "no worker yet");
        shared.installed.store(1, Ordering::Release);
        assert!(assert_no_alloc(|| lane.fresh_worker()));
        for block in 0..4_u8 {
            input.fill(f32::from(block) / 8.0);
            assert_no_alloc(|| {
                assert_eq!(lane.publish(&input, 0), Publish::Sent);
                lane.wake();
            });
            thread::sleep(Duration::from_millis(5));
            input.fill(0.0);
            let read = assert_no_alloc(|| lane.read(&mut output));
            assert!(
                matches!(
                    read,
                    Read::Ready {
                        latency: 0,
                        time: Some(_)
                    }
                ),
                "{read:?}"
            );
            assert!(
                output
                    .channel(0)
                    .iter()
                    .all(|&s| s.to_bits() == (f32::from(block) / 8.0).to_bits())
            );
        }

        stop.store(true, Ordering::Release);
        worker.join().unwrap();
        assert_no_alloc(|| {
            assert_eq!(lane.publish(&input, 0), Publish::Sent);
            assert_eq!(lane.read(&mut output), Read::Late);
            assert!(!lane.fresh_worker());
        });
        assert_eq!(recovery.state(), RackRecoveryState::Quiescent);

        drop(lane);
        assert!(matches!(closed.try_recv(), Ok(Command::Close(7))));
    }

    /// Spec (architecture 8.9, "Slots that are off"): every switch request
    /// gets an answer. A new set of slots waits for the supervisor, is
    /// `Unavailable` while the supervisor cannot apply it (a scan, a rack
    /// that gave up), and is `Done` once the supervisor runs that very
    /// request, with no allocation.
    #[test]
    fn a_switch_is_answered_also_when_the_supervisor_cannot_serve_it() {
        let banks = [
            SharedMemoryRegion::create(1).unwrap(),
            SharedMemoryRegion::create(2).unwrap(),
        ];
        let clock = MonotonicClock::new().unwrap();
        let inner = sp_rack_lane::RackLane::from_live_regions(
            clock,
            [
                SharedMemoryRegion::open(banks[0].name()).unwrap(),
                SharedMemoryRegion::open(banks[1].name()).unwrap(),
            ],
            0,
            Arc::new(RackRecoverySignal::new()),
        )
        .unwrap();
        let shared = Arc::new(LaneShared::new(0));
        let (commands, _closed) = std::sync::mpsc::channel();
        let mut lane = Lane::new(
            inner,
            Arc::clone(&shared),
            clock,
            1,
            FRAMES,
            2,
            Duration::from_millis(50),
            None,
            (7, commands),
        );
        assert_eq!(assert_no_alloc(|| lane.switch(0)), Switch::Done);
        assert_eq!(assert_no_alloc(|| lane.switch(0b01)), Switch::Waiting);
        shared.unserved.store(true, Ordering::Release);
        assert_eq!(assert_no_alloc(|| lane.switch(0b01)), Switch::Unavailable);
        shared.unserved.store(false, Ordering::Release);
        let wanted = shared.wanted.load(Ordering::Acquire);
        assert_eq!(wanted & 0xff, 0b01);
        shared.running.store(wanted, Ordering::Release);
        assert_eq!(assert_no_alloc(|| lane.switch(0b01)), Switch::Done);
    }

    /// Spec (measurement window cap): with a cap, a completion that comes
    /// after the publication plus the capped window is a miss and asks the
    /// supervisor for a quiet bank, although it is there at the read. A
    /// worker inside the cap plays. The times are far apart, so a loaded
    /// test machine does not change the result.
    #[test]
    fn a_capped_lane_misses_a_completion_after_the_capped_window() {
        for (delay, cap, late) in [
            (Duration::ZERO, Duration::from_millis(40), false),
            (Duration::from_millis(5), Duration::from_millis(1), true),
        ] {
            let banks = [
                SharedMemoryRegion::create(1).unwrap(),
                SharedMemoryRegion::create(2).unwrap(),
            ];
            let recovery = Arc::new(RackRecoverySignal::new());
            let clock = MonotonicClock::new().unwrap();
            let inner = sp_rack_lane::RackLane::from_live_regions(
                clock,
                [
                    SharedMemoryRegion::open(banks[0].name()).unwrap(),
                    SharedMemoryRegion::open(banks[1].name()).unwrap(),
                ],
                0,
                Arc::clone(&recovery),
            )
            .unwrap();
            let shared = Arc::new(LaneShared::default());
            let (commands, _closed) = std::sync::mpsc::channel();
            let mut lane = Lane::new(
                inner,
                Arc::clone(&shared),
                clock,
                1,
                FRAMES,
                1,
                Duration::from_millis(50),
                Some(cap),
                (7, commands),
            );
            let stop = Arc::new(AtomicBool::new(false));
            let worker = echo(banks[0].name().to_owned(), delay, Arc::clone(&stop));
            let input = Planar::new(1, FRAMES);
            let mut output = Planar::new(1, FRAMES);
            shared.installed.store(1, Ordering::Release);
            assert!(lane.fresh_worker());
            assert_eq!(lane.publish(&input, 0), Publish::Sent);
            lane.wake();
            // The read comes long after the cap, as in a device block.
            thread::sleep(Duration::from_millis(60));
            let read = assert_no_alloc(|| lane.read(&mut output));
            if late {
                assert_eq!(read, Read::Late);
            } else {
                assert!(matches!(read, Read::Ready { latency: 0, .. }), "{read:?}");
            }
            // The next block drives the handoff: a miss makes the bank quiet.
            assert!(!lane.fresh_worker());
            let quiet = recovery.state() == RackRecoveryState::Quiescent;
            assert_eq!(quiet, late, "{delay:?}");
            stop.store(true, Ordering::Release);
            worker.join().unwrap();
        }
    }
}
