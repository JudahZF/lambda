//! The plan compiler and the plan (owner: compiler).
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
//! The plan implements [`Program`](crate::exec::Program):
//!
//! - Layer 0: channel batches, and the signals task while a bus reads the
//!   generator or talkback. A batch holds the channels of a run that weigh
//!   at most [`BATCH_CHANNELS`] plain mono channels by the estimated op
//!   costs, and at least one channel. The tasks of every layer run
//!   heaviest first. The signals task
//!   renders the generator and takes the talkback input through its level
//!   and on stages, once per block, into buffers that it owns. A
//!   channel task runs: patch input (source A or B), trim, polarity,
//!   alignment delay, inserts in order (bypass crossfades to the delayed dry
//!   path), the strip fade, the pre-fader tap, mute, fader, post-fader tap,
//!   pan or balance, meters. The members of an automix group run in one
//!   task of their layer (`spec/dsp/automix.md`): each member up to its
//!   inserts and its alignment pad, the group's detectors and sum, then
//!   each member's gain (before the strip fade) and the rest of its strip.
//!   Channels with the same inserts share batches where admission has room
//!   for them ([`admit_batched`]), so that equal kernels share SIMD lanes.
//! - Layers 1 to D: one layer per bus depth. Depth 1 holds the buses fed
//!   only by channels (and buses with no source), depth 2 the buses fed by
//!   depth-1 buses, and so on. A strip with a side-chain key runs at least
//!   one layer after its key strip: each strip has a level (a channel 0, a
//!   bus 1 or more, one more than each strip that sends to it and each key
//!   strip), and layer L holds the channels and buses of level L. A keyed
//!   instance reads its key tap with a compensation delay of its own (see
//!   Latency). A bus task gathers its own sources in a fixed
//!   order: each channel or bus send at its tap, with its level and pan,
//!   through a compensation delay so that all sources arrive aligned; then
//!   the generator and talkback where it is their destination, at unity
//!   with no delay. Then inserts, mute, fader, pan, taps and meters.
//! - The last layer: parallel tasks. A cue task (one for Cue A, one for
//!   Cue B) sums its cue bus (PFL or AFL of the strips soloed on it, or its
//!   idle source; a PFL source after the PFL trim), adds its external input,
//!   then runs mono, the cue level, dim and the output delay; it exists only
//!   if an output plays that cue bus. Each output task takes up to
//!   [`OUTPUT_BATCH`] bus or direct entries of the output patch and delays
//!   each signal by its output compensation.
//! - After the pool, the lead assembles the output block
//!   ([`Plan::output`]): silence, then each patch entry in patch order (a
//!   later entry overwrites an earlier one on the same output channel).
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
//! - A plan has no DCA or mute group: every fader and mute target is the
//!   strip's acting value, with its groups folded in (the control thread
//!   does it for parameter records).
//! - Parameters that may change without a compile (source side, send tap,
//!   send on, bypass, solo) select paths at run time. So a bus gathers every
//!   strip that has a send to it, and the cue task can read the PFL and AFL
//!   tap of every strip.
//!
//! Signal widths (the contract with the exact arithmetic is
//! `spec/dsp/base.md`, "Engine signal widths"):
//!
//! - A strip has three taps: pre-fader (strip width), post-fader before pan
//!   (strip width) and post-fader after pan or balance (always stereo).
//! - Into a stereo bus, a pre-fader send uses the send pan (mono source) or
//!   balance (stereo source). A post-fader send takes the strip's panned
//!   signal and uses the send pan as balance.
//! - Into a mono bus, a send takes the tap before pan. A stereo source adds
//!   `(left + right) / 2`. The send pan has no effect.
//! - An output of a mono bus is its post-fader signal before pan; an output
//!   of a stereo bus is its signal after balance.
//! - Channel direct outputs have channel width and never pan. Pre-insert
//!   reads after trim, polarity and alignment; pre-fader reads after inserts;
//!   post-fader reads after mute and fader, before pan.
//! - A cue bus is stereo. A mono strip feeds both sides at its PFL tap;
//!   channel AFL is the panned tap. Bus AFL and the idle source use the bus
//!   output signal; a mono bus feeds both cue sides before pan.
//! - A surround bus (LCR and up, `spec/dsp/base.md`, "Bus formats") has
//!   N-channel taps and no pan stage: its output is the post-fader tap. A
//!   send into it reads the tap before pan and runs the panner
//!   (`SurroundPan`: the send's own position, or with follow pan the
//!   channel's) and the LFE level. From it, a send to its own format is
//!   channel for channel; to a stereo or mono bus, the cue bus, a key or the
//!   analyser it plays its fold to stereo. A native FX runs one kernel per
//!   channel group; a keyed kind keys every group from the fold (linked). A
//!   plug-in on it is a placeholder. Meters carry one peak per channel.
//!
//! Latency:
//!
//! - The latency of a strip is the fixed FX latency of its inserts (also
//!   when bypassed: a bypassed insert delays by its latency) plus, for a
//!   bus, the latest arrival of its sources. Its aligned latency leaves out
//!   uncompensated FX: alignment uses it; keys and fills use the real one.
//! - Each bus source has a compensation delay, so that all sources of a bus
//!   arrive aligned, each at the tap that its send uses now.
//! - Every output plays at the latency of its alignment group
//!   ([`Plan::group_latencies`]): the longest path to an output of the
//!   group, or the group's fixed latency less one block if that is longer.
//!   A bus or direct output delays its signal; the cue bus delays each solo
//!   source and its idle source. If an output of a group plays the cue bus,
//!   the group's paths cover every strip, because any strip can be soloed.
//!   The plan latency ([`Layout::latency`]) is the largest group latency.
//!   The runtime adds one block.
//! - A pre-insert direct tap has zero compensated latency. Other direct
//!   taps have the channel insert latency. Placeholder inserts have no
//!   kernel, latency or cost and leave samples unchanged. A disabled insert
//!   is not in the plan at all: its position is empty.
//! - Compensation does not cover the alignment delay: that is the
//!   operator's deliberate offset. It is not part of the plan latency, and a
//!   change to it does not compile.
//! - A cue solo delay runs only while its strip is soloed or fades out; a
//!   new solo starts with a clear delay and fades in at its input, so it
//!   plays silence for its delay length first, then rises.
//! - Switches with no ramp of their own (source side, polarity, send tap,
//!   follow pan, solo, key listen) fade over 5 ms (`spec/dsp/base.md`,
//!   "Engine switches").
//! - A side-chain key is delayed by the latency of the audio at its
//!   instance less the latency of its tap. A tap with more latency than
//!   the audio is used late; the plan reports it ([`Plan::key_lags`]). The
//!   audio is never delayed for a key.
//! - Key listen: the cue task of the asking client's cue bus plays the
//!   filtered key of one instance in place of the solos
//!   ([`Plan::request_listen`]).
//! - Solo in place and input priority are not in a plan: the control
//!   thread folds them into the mute and solo targets.
//!
//! Meters (architecture section 5.2): each plan has its meter cells
//! ([`Meters`]) and its analyser slots, with the stereo meter slots of the
//! metered taps after them. FX detail meters, output meters and spectrum
//! slots run only while a client asks for them, the meter slots while the
//! show meters a tap; the control thread sets them in every plan that the
//! lead may run.
//!
//! Carry-over: [`Plan::build`] pairs the state of surviving objects with
//! the previous plan; `Plan::install` swaps it in, so effects, delay
//! lines (also output and cue compensation) and ramps continue. A new strip
//! or send fades in. A strip whose width changed is new in this sense: its
//! strip state, sends, FX kernels and rack start again at the new width.
//! A change of a strip's structure first fades the strip down in the plan
//! before ([`Plan::build`], architecture section 5, "Recompile"); the lead
//! holds the new plan until then.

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
