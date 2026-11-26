//! Engine control: transactions, parameter sets, revisions, the delta
//! history, subscriptions, scenes and their ramps, meters and telemetry
//! (owner: control).
//!
//! [`EngineControl`] lives on the control thread. It applies one request
//! at a time and never waits for the DSP side. The host gives it requests
//! with [`EngineControl::handle`] and calls [`EngineControl::tick`] about
//! every [`TICK`]. Messages for clients go into an `out` list; the host
//! sends each request's response first, then `out` in order.
//!
//! Commit rules:
//!
//! - A transaction is stale if a structural commit (`Change::Edits`,
//!   `Change::Combined` or `Change::Show`) came after its base revision. Parameter commits do not
//!   make it stale.
//! - Every commit, structural or parameter, increments the revision by one
//!   and becomes one [`Delta`](lambda_protocol::Delta) in the bounded
//!   history and to every state subscriber, including the sender.
//! - A transaction or show load that changes the rate commits after the
//!   hard caps at the new rate, without a plan. The old plan runs on, and
//!   [`EngineControl::restart`] tells the host to start a new engine.
//! - Edits that do not change the DSP graph (names, colours, scenes, safes,
//!   templates, MIDI and OSC settings, groups and their members, the solo
//!   mode) commit without a new plan.
//! - Groups: a plan has no DCA or mute group. Every fader and mute target
//!   that goes to a plan is the acting value of its strip: its own value
//!   with the values of its groups folded in. A group value, or a member
//!   edit, becomes new fader and mute targets of the strips it touches.
//! - Gangs: the sets of a `Set` or `Changes` request take the sets that
//!   they fan out to gang members (`Show::gang_sets`), in the same commit.
//!   No other set fans out: a recall, its undo, a followed change and the
//!   engine's own sets commit as they are.
//! - Solo: in exclusive mode, a set that turns a solo on also turns every
//!   other solo off, in the same commit. `ClearSolo` turns every solo off
//!   in one commit.
//! - Signals: a start and a show load clear the generator's and
//!   talkback's on switches. The client whose set turned talkback on holds
//!   it; when that client detaches, the next tick turns talkback off in one
//!   commit. The cue dim target is the acting dim, with dim on talkback
//!   folded in, as a group folds into the fader and mute targets.
//! - A rejected transaction names, in its `dsp-budget` reason, the strips
//!   and FX instances that it adds.
//! - Parameter sets: apply to the show
//!   ([`Show::apply_sets`](lambda_model::Show::apply_sets)), then resolve
//!   each target with [`Plan::param_slot`](crate::plan::Plan::param_slot)
//!   of the latest committed plan and push a
//!   [`ParamRecord`](crate::plan::ParamRecord). A full plan ring keeps an
//!   ordered control-side queue. Records for an unsent plan stay here until
//!   that plan is sent. Full parameter rings also retry at the next tick;
//!   a newer value for the same slot replaces the waiting value.
//! - Ramps longer than the built-in smoothing (a set with a ramp, or a
//!   scene recall) run here: about every [`RAMP_STEP`] the control thread
//!   sends the next intermediate target. A later set of the same target
//!   cancels the ramp and any delayed recall switch (last writer wins).
//!   The show and deltas hold final continuous targets; intermediate DSP
//!   records do not add revisions. A recall changes a switch that closes
//!   a path at the start and one that opens a path at the end, except for
//!   a fade (`lambda_model::scene`, "Recall timing"); other switches
//!   change at the end.
//! - A recall (`Recall` or `Go`, from any origin) commits its edits, its
//!   `SetScenePointers` edit and the sets of its start as one change, then
//!   keeps the undo record. Undo takes the same path. Next, Previous and
//!   `SetNext` commit the pointer edit alone; when the pointers stay the
//!   same they commit nothing and answer `Done`.
//! - Meters: about every [`METER_INTERVAL`], read the meters of the
//!   installed plan ([`RuntimeLink::installed`](crate::runtime::RuntimeLink::installed))
//!   once for the union of subscribed strips, and send each client its
//!   strips, and its FX detail, cue, output and spectrum meters
//!   (architecture section 5.2). A subscription change turns the FX detail
//!   and output meters and the analyser slots on and off in every plan
//!   that the lead may run; a new plan gets them before it is sent.
//!   Spectrum taps get slots in client order; a tap past
//!   [`SPECTRUM_TAPS`](crate::plan::SPECTRUM_TAPS) is refused
//!   ([`TapLimit`](lambda_protocol::TapLimit)) until a slot frees. The
//!   show's metered taps have meter slots of their own; their meters run
//!   on this thread at every tick, with or without a client, and survive
//!   plan swaps (`loudness`).
//! - Telemetry: about every [`TELEMETRY_INTERVAL`], from the pool telemetry
//!   and the runtime counters.

mod groups;
mod history;
mod loudness;
mod ramp;
mod spectrum;

mod engine_control;

use std::time::Duration;

use lambda_model::SampleRate;
use lambda_protocol::EngineMessage;

pub use engine_control::{EngineControl, QueuedSend};

/// How often the host should call [`EngineControl::tick`].
pub const TICK: Duration = Duration::from_millis(10);

/// The interval between scene ramp targets.
pub const RAMP_STEP: Duration = Duration::from_millis(10);

/// The interval between meter frames (about 30 Hz).
pub const METER_INTERVAL: Duration = Duration::from_millis(33);

/// The interval between telemetry reports.
pub const TELEMETRY_INTERVAL: Duration = Duration::from_secs(1);

/// The ID that the host gives a connected client. Unique while the client
/// is connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClientId(pub u64);

/// Where a request comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    /// A connected client.
    Client(ClientId),
    /// The engine host itself: MIDI, OSC, the offline runner. It has no
    /// subscriptions; its commits still go to every subscriber.
    Local,
}

/// Why the host must start a new engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    /// The show runs at this rate, and the running engine does not. The
    /// new engine needs a clock at this rate.
    Rate(SampleRate),
}

/// A message for one client.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    /// The client.
    pub to: ClientId,
    /// The message.
    pub message: EngineMessage,
}
