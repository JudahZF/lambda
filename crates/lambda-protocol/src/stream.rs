//! Messages that the engine pushes: deltas, meters and telemetry.

use lambda_model::{Change, FxId, StripRef};
use minicbor::{Decode, Encode};

use crate::Revision;
use crate::aes67::Aes67Telemetry;
use crate::plugin::PluginLive;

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

/// A meter tap of a strip (`spec/dsp/base.md`, "Engine meters"). CDDL
/// `meter-tap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(index_only)]
pub enum MeterTap {
    /// Channel: after source selection, before trim. Bus: the summed
    /// sources, before the inserts.
    #[n(0)]
    Input,
    /// After the inserts, before mute.
    #[n(1)]
    PreFader,
    /// After mute and fader: before pan on a mono strip, after balance on a
    /// stereo strip.
    #[n(2)]
    PostFader,
}

/// One meter value of an FX kind (`lambda_dsp::MeterDesc`). CDDL
/// `fx-meter`: `[id, value]`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
pub struct FxMeter {
    /// The meter ID within the kind.
    #[n(0)]
    pub id: u16,
    /// The value, in the meter's unit.
    #[cbor(n(1), with = "lambda_model::cbor::float")]
    pub value: f32,
}

/// The detail meters of one FX instance since the last frame. CDDL
/// `fx-meters`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct FxMeters {
    /// Key 0: the FX instance.
    #[n(0)]
    pub fx: FxId,
    /// Key 1: the sample peaks before the insert, in dBFS, one per channel.
    #[cbor(n(1), with = "lambda_model::cbor::floats")]
    pub input: Vec<f32>,
    /// Key 2: the sample peaks after the insert, in dBFS, one per channel.
    #[cbor(n(2), with = "lambda_model::cbor::floats")]
    pub output: Vec<f32>,
    /// Key 3: the meter values of the kind, in the order of its list. Empty
    /// for a kind without them and for a placeholder. A value with no block
    /// since the last frame is left out.
    #[n(3)]
    pub values: Vec<FxMeter>,
    /// Key 4: the live state of a plug-in instance. Absent for other kinds.
    #[n(4)]
    pub plugin: Option<PluginLive>,
}

/// The signal that a spectrum analyses. CDDL `spectrum-tap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(flat)]
pub enum SpectrumTap {
    /// A strip at a meter tap. A stereo tap is the mean of its sides.
    #[n(0)]
    Strip(#[n(0)] StripRef, #[n(1)] MeterTap),
    /// The cue bus, after the cue level.
    #[n(1)]
    Cue,
}

/// The number of spectrum bands.
pub const SPECTRUM_BANDS: usize = 61;

/// The centre of spectrum band `band` (0 to 60), in Hz:
/// `1000 * 10^((band - 34) / 20)`, from 19.95 Hz to 19 953 Hz, 1/6 octave
/// apart (IEC 61260-1 base 10). Band 34 is 1 kHz. A band holds the
/// frequencies within a factor `10^(1/40)` of its centre.
#[must_use]
pub fn spectrum_band_hz(band: u8) -> f32 {
    let offset = f64::from(band) - 34.0;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "band centres are well inside the f32 range"
    )]
    let hz = (1_000.0 * 10.0_f64.powf(offset / 20.0)) as f32;
    hz
}

/// Why the engine does not analyse a tap: as many different taps as it
/// analyses at a time are in use. CDDL `tap-limit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct TapLimit {
    /// Key 0: the different spectrum taps that clients ask for.
    #[n(0)]
    pub needed: u16,
    /// Key 1: the most taps that the engine analyses at a time
    /// ([`crate::MeterSupport::spectrum_taps`]).
    #[n(1)]
    pub available: u16,
}

/// The spectrum of one tap since the last frame. CDDL `spectrum`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Spectrum {
    /// Key 0: the tap.
    #[n(0)]
    pub tap: SpectrumTap,
    /// Key 1: the level of each of the [`SPECTRUM_BANDS`] bands
    /// ([`spectrum_band_hz`]), in dB: a sine of peak amplitude A in a band
    /// reads `20 * log10(A)` there, so a full-scale sine reads 0. `-inf` is
    /// silence. Empty while refused.
    #[cbor(
        n(1),
        with = "lambda_model::cbor::floats",
        default,
        skip_if = "Vec::is_empty"
    )]
    pub bands: Vec<f32>,
    /// Key 2: why the engine does not analyse the tap. Absent while it
    /// does. A refused tap gets analysed when a slot frees, with no new
    /// subscription.
    #[n(2)]
    pub refused: Option<TapLimit>,
}

/// One meter frame, about 30 per second, for what the client subscribes
/// to. CDDL `meter-frame`.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct MeterFrame {
    /// Key 0: the strips.
    #[n(0)]
    pub strips: Vec<StripMeters>,
    /// Key 1: the cue bus sample peaks after the cue level, in dBFS, left
    /// and right. Empty unless subscribed.
    #[cbor(
        n(1),
        with = "lambda_model::cbor::floats",
        default,
        skip_if = "Vec::is_empty"
    )]
    pub cue: Vec<f32>,
    /// Key 2: the sample peak of each I/O output channel as it leaves the
    /// engine, in dBFS, in channel order. Empty unless subscribed.
    #[cbor(
        n(2),
        with = "lambda_model::cbor::floats",
        default,
        skip_if = "Vec::is_empty"
    )]
    pub outputs: Vec<f32>,
    /// Key 3: the detail meters of the subscribed FX instances that run.
    #[cbor(n(3), default, skip_if = "Vec::is_empty")]
    pub fx: Vec<FxMeters>,
    /// Key 4: the spectrum of the subscribed tap.
    #[n(4)]
    pub spectrum: Option<Spectrum>,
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
