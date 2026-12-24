//! The cost model, calibration and admission (owner: cost).
//!
//! - The compiler describes each task as a list of [`Op`]s ([`TaskCost`]),
//!   from [`Layout::costs`](crate::plan::Layout::costs).
//! - A [`CostModel`] gives the p99 time of each op, of one parameter record,
//!   and of the pool's wake and one barrier at each worker count, for one
//!   rate and block size. [`calibrate`] measures
//!   it on this machine. The host must calibrate (at first start, and when
//!   the rate, block size or hardware changes) and store the table;
//!   [`CostModel::estimate`] is only a fallback.
//! - [`admit`] checks the hard caps and the DSP budget and picks the worker
//!   count. The bound is the lead's work before the workers start (the
//!   parameter records of a full recall and the wake), then for each layer
//!   the time in which the workers claim its tasks at their prices, plus one
//!   barrier. It must be at most the budget share of one block period.
//!
//! Everything here runs on the control thread (or the host's calibrate
//! command) and may allocate.

mod admit;
mod calibrate;
mod model;

use std::num::NonZeroU16;

use lambda_dsp::{BusFormat, FxKind, Width};
use lambda_model::BusProfile;

pub use admit::{Admission, admit, clock_io};
pub(crate) use admit::{Schedule, admit_layout};
pub use calibrate::calibrate;
pub use model::{CalibrationError, CostModel};

/// The bus input profiles that the PC engine runs.
pub const BUS_PROFILES: &[BusProfile] = BusProfile::ALL;

/// The bus formats that the PC engine runs (capabilities key 41).
pub const BUS_FORMATS: &[BusFormat] = &BusFormat::ALL;

/// One unit of DSP work that the cost model prices. Each op runs one block
/// at the model's rate and block size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    /// The base operations of one channel or bus strip: trim, polarity,
    /// alignment delay, mute (and the record of its gain for the sends),
    /// fader, pan or balance, and the three meter taps (a bus skips the
    /// input stages).
    Strip(Width),
    /// The trim, polarity and delay (a 680 ms ring) of one bus.
    BusInput(Width),
    /// The stereo mode and width of one stereo channel.
    StereoImage,
    /// One FX instance, not bypassed.
    Fx(FxKind, Width),
    /// One source summed into a bus or the cue bus: the strip's mute gain
    /// on a pre-fader tap, send gain and pan (or `sum_into`), its on/off
    /// ramp and compensation delay. Also bounds output compensation. The
    /// width is the source's.
    Source(Width),
    /// One source summed into a mono bus: as [`Op::Source`], with the send
    /// gain and no pan, which is most of the price of a moving mono source.
    /// A table with no entry for it prices it as [`Op::Source`], which
    /// bounds it.
    MonoSource(Width),
    /// One I/O channel copied in (patch input) or out (output patch).
    IoChannel,
    /// The signal generator: one block of its costliest kind, with its
    /// level and on ramps. The sum into each destination bus is one mono
    /// [`Op::Source`].
    Generator,
    /// Talkback: one block of its input through its level and on ramps.
    /// The sum into each destination bus is one mono [`Op::Source`].
    Talkback,
    /// One member of an automix group, at its channel's width: its
    /// detector and gain, and the group's pass over two members, in the
    /// costlier mode (the pass costs the same per member at any member
    /// count). Its alignment pad is an [`Op::Source`] with its stages.
    Automix(Width),
    /// The preamp model stage of one channel whose model is on, at its
    /// width, in its costlier model.
    PreampModel(Width),
    /// An op on a bus with more than two channels, for that many channels.
    /// It has no entry in the cost table: [`CostModel::op_ns`] prices it at
    /// the count times the per-channel cost of the op, the larger of its
    /// mono cost and half its stereo cost. A surround stage runs the same
    /// per-channel primitives as the mono and stereo ops, so no channel
    /// costs less than the cheaper of the two measured per-channel costs;
    /// taking the larger keeps the price from being optimistic.
    Wide(WideOp, u16),
}

/// The base op of an [`Op::Wide`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WideOp {
    /// [`Op::Strip`].
    Strip,
    /// [`Op::BusInput`].
    BusInput,
    /// [`Op::Source`]: a source channel into a bus channel, a fold, an
    /// output channel.
    Source,
}

impl WideOp {
    /// The measured op of this kind at `width`.
    pub const fn at(self, width: Width) -> Op {
        match self {
            Self::Strip => Op::Strip(width),
            Self::BusInput => Op::BusInput(width),
            Self::Source => Op::Source(width),
        }
    }
}

/// `count` times one op.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpCount {
    /// The op.
    pub op: Op,
    /// How many times the task runs it per block.
    pub count: u32,
}

/// The work of one task. The task time is the sum of its op times.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskCost {
    /// The ops, in any order.
    pub ops: Vec<OpCount>,
}

/// The share of a block period that admission may fill, in percent,
/// `1..=100`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BudgetPercent(u8);

impl BudgetPercent {
    /// The default: 70% of a block period.
    pub const DEFAULT: Self = Self(70);

    /// A share, or `None` outside `1..=100`.
    pub const fn new(percent: u8) -> Option<Self> {
        if percent == 0 || percent > 100 {
            None
        } else {
            Some(Self(percent))
        }
    }

    /// The percent.
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl Default for BudgetPercent {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// How admission picks the worker count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorkerChoice {
    /// The fewest workers that fit; the others sleep. Live use.
    #[default]
    Fewest,
    /// Every worker of the pool. Offline renders and tests use it to run a
    /// set worker count.
    All,
}

/// The admission settings of an engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// The pool size, with the lead: the most workers a plan may use.
    pub pool: NonZeroU16,
    /// How to pick the worker count.
    pub workers: WorkerChoice,
    /// The share of a block period that a plan may fill.
    pub budget: BudgetPercent,
}
