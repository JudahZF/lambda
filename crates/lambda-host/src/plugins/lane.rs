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
//! - `wake` is the lane's futex wake.
//! - `fresh_worker` advances the bank handoff that the supervisor drives and
//!   reports each worker that it installed once.
//!
//! The engine keeps its own gate, dry delay and fades, so the lane's fader
//! (`sp_rack_lane::LaneFader`) is not used. Every method is real-time: no
//! allocation, no lock, no blocking call. Bank creation and reset run only
//! on the supervisor thread; the lane maps both banks and touches every page
//! that it uses before it reaches the engine, so the DSP threads take no
//! page fault on them.

use std::hint::black_box;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use lambda_engine::plan::Planar;
use lambda_engine::rack::{Publish, RackLane, Read};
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
        close: (RackId, Sender<Command>),
    ) -> Self {
        for index in 0..2 {
            if let Some(region) = lane.banks().bank(index) {
                prefault(region.bank());
            }
        }
        Self {
            inner: Mutex::new(Box::new(lane)),
            shared,
            clock,
            channels,
            frames,
            plugins,
            window: clock.duration_to_ticks(window),
            block: 0,
            begun: false,
            seen: 0,
            latency: 0,
            bypass: None,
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
            for (channel, side) in output.iter_mut().enumerate().take(channels) {
                for (frame, sample) in side.iter_mut().enumerate() {
                    *sample = wet[frame * 2 + channel];
                }
            }
            return Read::Ready {
                latency: self.latency,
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

    fn wake(&self) {
        if let Ok(lane) = self.inner.try_lock() {
            lane.wake();
        }
    }

    fn set_window(&mut self, window: Duration) {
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
