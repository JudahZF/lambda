//! The plan compiler and the plan.
//!
//! The compiler turns a validated show into a [`Plan`] in two steps, both on
//! the control thread:
//!
//! 1. [`Layout::new`] decides the structure: layers, tasks, the source order
//!    of each bus, latency compensation, the parameter slot index and the
//!    cost items of each task ([`Layout::costs`], for [`crate::cost::admit`]).
//!    It allocates no DSP state, so a rejected transaction costs little.
//! 2. [`Plan::build`] makes every buffer, every FX instance and all strip
//!    state, and the carry-over map from the previous plan.
//!
//! The plan implements [`Program`](crate::exec::Program). `docs/architecture.md`
//! section 5 has its layers, the latency and the carry-over ("Recompile"),
//! section 5.2 the meters, and `spec/dsp/base.md` the signal widths ("Engine
//! signal widths", "Bus formats") and the switches ("Engine switches"). The
//! order in each task:
//!
//! - A channel: patch input (source A or B), trim, polarity, preamp model,
//!   stereo image, alignment delay, inserts in order (bypass crossfades to the
//!   delayed dry path), the strip fade, the pre-fader tap, mute, fader,
//!   post-fader tap, pan or balance, meters. The members of an automix group
//!   run in one task (`spec/dsp/automix.md`).
//! - A bus: its sources in a fixed order, each at its tap, with its level and
//!   pan, through a compensation delay; then the generator and talkback, at
//!   unity with no delay. Then inserts, mute, fader, pan, taps and meters.
//! - A cue bus: the PFL or AFL of the strips soloed on it or its idle source,
//!   its external input, mono, the cue level, dim and the output delay.
//! - An output task: up to [`OUTPUT_BATCH`] entries of the output patch, each
//!   delayed by its output compensation.
//! - After the pool, the lead assembles the output block ([`Plan::output`]):
//!   silence, then each patch entry in patch order (a later entry overwrites
//!   an earlier one on the same output channel).
//!
//! Rules:
//!
//! - A strip task wakes the workers of each rack of the strip once it has
//!   published the rack's input, on its own worker.
//! - A task writes only buffers that it owns. Shared buffers and FX state
//!   sit in `AtomicRefCell`; the layer schedule rules out conflicts, and a
//!   conflict panics (a bug).
//! - Each bus sums its sources in a fixed order (the show order of the
//!   sending strips: channels, then buses), so the output is bit-identical
//!   for any worker count.
//! - Use the `lambda_dsp::base` primitives (`GainStage`, `Polarity`,
//!   `AlignmentDelay`, `Mute`, `Pan`, `Send`, `PeakMeter`, `sum_into`); do
//!   not reimplement them.
//! - A plan has no DCA or mute group, solo in place or input priority: every
//!   fader, mute and solo target is the acting value, which the control
//!   thread folds.
//! - Parameters that may change without a compile (source side, send tap,
//!   send on, bypass, solo) select paths at run time. So a bus gathers every
//!   strip that has a send to it, and the cue task can read the PFL and AFL
//!   tap of every strip.
//! - A strip has two latencies: the aligned one leaves out uncompensated FX
//!   and serves alignment; keys and fills use the real one. A bypassed insert
//!   keeps its latency. The plan latency ([`Layout::latency`]) is the largest
//!   group latency ([`Plan::group_latencies`]); the runtime adds one block.

mod analyser;
mod automix;
mod buffer;
mod build;
mod layout;
mod meters;
mod mix;
mod rack;
mod signals;
mod state;
#[cfg(test)]
mod tests;

use std::time::Duration;

use lambda_dsp::{MAX_BLOCK_FRAMES, SampleRate};
use lambda_model::ParamValue;

pub use analyser::{
    METER_HEADER, METER_RING, METER_TAPS, MeterRx, MeterSource, MeterTx, SPECTRUM_TAPS, TapSource,
    meter_rings,
};
pub use buffer::{Channels, ChannelsMut, Planar};
pub use build::Plan;
pub use layout::Layout;
pub(crate) use layout::{RackPlan, admit_batched, non_strip_params};
pub use meters::{FxCells, MeteredFx, Meters};

/// The batch weight of one layer-0 task, in plain mono channels: a batch
/// takes channels while their estimated cost is at most this many plain
/// mono channels, and at least one channel.
pub const BATCH_CHANNELS: usize = 8;

/// The most output patch entries in one output task of the last layer.
pub const OUTPUT_BATCH: usize = 8;

/// The ID of a plan. The control thread gives each plan the next ID, so
/// later plans have larger IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PlanId(pub u64);

/// The frames of one block, `1..=MAX_BLOCK_FRAMES`. Fixed for the life of a
/// runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlockFrames(u16);

impl BlockFrames {
    /// A block size, or `None` outside `1..=MAX_BLOCK_FRAMES`.
    pub const fn new(frames: u16) -> Option<Self> {
        if frames == 0 || frames as usize > MAX_BLOCK_FRAMES {
            None
        } else {
            Some(Self(frames))
        }
    }

    /// The frames, as on the wire.
    pub const fn get(self) -> u16 {
        self.0
    }

    /// The frames, for indexing.
    pub const fn frames(self) -> usize {
        self.0 as usize
    }
}

/// The I/O channel counts of the active backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IoChannels {
    /// Input channels.
    pub inputs: u16,
    /// Output channels.
    pub outputs: u16,
}

/// The fixed facts that a plan is built for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanConfig {
    /// The system rate of the running device.
    pub rate: SampleRate,
    /// The block size.
    pub block: BlockFrames,
    /// The I/O channels of the active backend.
    pub io: IoChannels,
}

impl PlanConfig {
    /// The time of one block.
    pub fn period(&self) -> Duration {
        Duration::from_nanos(
            u64::from(self.block.get()) * 1_000_000_000 / u64::from(self.rate.hz()),
        )
    }
}

/// The index of one parameter target in a plan. Valid only for the plan
/// that made it ([`Plan::param_slot`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ParamSlot(pub u32);

/// One parameter change for the lead. The control thread makes it and
/// pushes it into the parameter ring; the lead applies it before the next
/// block. Fixed size and `Copy`: no allocation on either side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamRecord {
    /// The plan whose slot index `slot` comes from.
    pub plan: PlanId,
    /// The target.
    pub slot: ParamSlot,
    /// The new target value. Kernels and base primitives smooth it.
    pub value: ParamValue,
}
