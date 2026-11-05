//! Messages that the engine pushes: deltas, meters and telemetry.

use lambda_model::{Change, FxId, StripRef};
use minicbor::{Decode, Encode};

use crate::Revision;
use crate::aes67::Aes67Telemetry;

/// A committed change and the new revision, from any client, MIDI, OSC or
/// a scene recall. Every client applies it to its copy of the show. CDDL
/// `delta`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Delta {
    /// Key 0: the revision after the change.
    #[n(0)]
    pub revision: Revision,
    /// Key 1: the change.
    #[n(1)]
    pub change: Change,
}

/// The gain reduction of one FX instance. CDDL `fx-reduction`:
/// `[fx, db]`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
pub struct FxReduction {
    /// The FX instance.
    #[n(0)]
    pub fx: FxId,
    /// The largest reduction since the last frame, in positive dB.
    #[cbor(n(1), with = "lambda_model::cbor::float")]
    pub db: f32,
}

/// The meters of one strip. Peaks are sample peaks in dBFS, one per
/// channel of the strip, since the last frame. `-inf` is silence. CDDL
/// `strip-meters`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct StripMeters {
    /// Key 0: the strip.
    #[n(0)]
    pub strip: StripRef,
    /// Key 1: peaks at the input tap.
    #[cbor(n(1), with = "lambda_model::cbor::floats")]
    pub input: Vec<f32>,
    /// Key 2: peaks at the pre-fader tap.
    #[cbor(n(2), with = "lambda_model::cbor::floats")]
    pub pre_fader: Vec<f32>,
    /// Key 3: peaks at the post-fader tap.
    #[cbor(n(3), with = "lambda_model::cbor::floats")]
    pub post_fader: Vec<f32>,
    /// Key 4: the gain reduction of the strip's FX that report it.
    #[n(4)]
    pub reduction: Vec<FxReduction>,
}

/// One meter frame, about 30 per second, for the subscribed strips. CDDL
/// `meter-frame`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct MeterFrame {
    /// Key 0: the strips.
    #[n(0)]
    pub strips: Vec<StripMeters>,
}

/// DSP time over a report interval. CDDL `dsp-time`: `[mean, max]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct DspTime {
    /// The mean, in nanoseconds.
    #[n(0)]
    pub mean_ns: u32,
    /// The largest, in nanoseconds.
    #[n(1)]
    pub max_ns: u32,
}

/// Tunnel receive counters since the engine started. CDDL
/// `tunnel-counters`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct TunnelCounters {
    /// Key 0: packets that arrived after their play time.
    #[n(0)]
    pub late: u64,
    /// Key 1: packets that never arrived.
    #[n(1)]
    pub lost: u64,
}

/// Engine health over a report interval. Counters count from engine start.
/// CDDL `telemetry`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Telemetry {
    /// Key 0: DSP time per block, all workers.
    #[n(0)]
    pub block: DspTime,
    /// Key 1: DSP time per block, per worker.
    #[n(1)]
    pub workers: Vec<DspTime>,
    /// Key 2: blocks that missed their deadline.
    #[n(2)]
    pub deadline_misses: u64,
    /// Key 3: I/O callbacks that found no output block ready.
    #[n(3)]
    pub underruns: u64,
    /// Key 4: Tunnel counters, when Tunnel is the backend.
    #[n(4)]
    pub tunnel: Option<TunnelCounters>,
    /// Key 5: AES67 values, when AES67 is the backend.
    #[n(5)]
    pub aes67: Option<Aes67Telemetry>,
}
