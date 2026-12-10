//! Messages that the engine pushes: deltas, meters and telemetry.

use lambda_model::{
    Change, FxId, MemberSetting, MeterTap, NameSetting, ParamRef, ParamSet, PreampSetting, Ramp,
    SceneId, ScenePointers, Setting, StripRef,
};
use minicbor::{Decode, Encode};

use crate::Revision;
use crate::aes67::Aes67Telemetry;
use crate::loudness::{Goniometer, LoudnessMeter};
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
    /// Key 2: the engine's recall state after the change ([`RecallState`]),
    /// by reference: a state in the engine's store that a client fetches
    /// as it fetches a scene body. Present when the change started or
    /// ended a recall, and for a whole show. Absent: it stayed as it was.
    #[n(2)]
    pub recall: Option<lambda_model::StateRef>,
}

/// What an engine keeps of its recalls outside the show: the ends of the
/// ramps that still run, the strips that glide or hold their mute, the
/// undo record and the values that ramp. The engine in control names it,
/// by reference, in the delta of each change that starts or ends a recall
/// and in a subscription's answer, so an engine that follows can finish a
/// running recall and undo the last one when it takes over (architecture
/// section 8.8, "Recalls"). Each time counts from when the engine made the
/// message that names it: its commit, or the answer. CDDL `recall-state`:
/// the bytes of the state.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RecallState {
    /// Key 0: the end of each ramp that still runs, in order.
    #[cbor(n(0), default, skip_if = "Vec::is_empty")]
    pub ends: Vec<PendingEnd>,
    /// Key 1: each strip that glides or holds its mute.
    #[cbor(n(1), default, skip_if = "Vec::is_empty")]
    pub glides: Vec<GlideState>,
    /// Key 2: the undo record. Absent: nothing to undo.
    #[n(2)]
    pub undo: Option<UndoRecord>,
    /// Key 3: each value that ramps now, a recall's or a set's, with a
    /// whole show only (a snapshot or a show change holds the targets): a
    /// delta's sets bring their own ramps.
    #[cbor(n(3), default, skip_if = "Vec::is_empty")]
    pub ramps: Vec<RampState>,
}

/// One value that ramps to its target. CDDL `ramp-state`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RampState {
    /// Key 0: the parameter.
    #[n(0)]
    pub target: ParamRef,
    /// Key 1: the value that the ramp starts from.
    #[cbor(n(1), with = "lambda_model::cbor::float")]
    pub from: f32,
    /// Key 2: the target.
    #[cbor(n(2), with = "lambda_model::cbor::float")]
    pub to: f32,
    /// Key 3: the milliseconds since the ramp started.
    #[n(3)]
    pub elapsed_ms: u32,
    /// Key 4: the length of the ramp in milliseconds.
    #[n(4)]
    pub length_ms: u32,
}

impl RecallState {
    /// True if it holds nothing.
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
            && self.glides.is_empty()
            && self.undo.is_none()
            && self.ramps.is_empty()
    }
}

/// The sets that change at the end of a ramp. CDDL `pending-end`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PendingEnd {
    /// Key 0: the recalled scene. Absent: the undo of a recall.
    #[n(0)]
    pub scene: Option<SceneId>,
    /// Key 1: the milliseconds until the end.
    #[n(1)]
    pub left_ms: u32,
    /// Key 2: the sets.
    #[n(2)]
    pub sets: Vec<ParamSet>,
}

/// One strip whose fader glides to a new membership, or whose mute holds,
/// for the ramp of a recall. CDDL `glide-state`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct GlideState {
    /// Key 0: the strip.
    #[n(0)]
    pub strip: StripRef,
    /// Key 1: the acting fader dB that the glide starts from. Absent: the
    /// fader does not glide.
    #[cbor(n(1), with = "lambda_model::cbor::opt_float", has_nil)]
    pub from_db: Option<f32>,
    /// Key 2: the mute that holds for the ramp. Absent: none holds.
    #[n(2)]
    pub hold: Option<bool>,
    /// Key 3: the milliseconds since the glide started.
    #[n(3)]
    pub elapsed_ms: u32,
    /// Key 4: the length of the glide in milliseconds.
    #[n(4)]
    pub length_ms: u32,
}

/// What the last recall changed, as it was just before it: Undo recalls
/// it. CDDL `undo-record`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct UndoRecord {
    /// Key 0: one value per parameter that the recall set, from the show
    /// (a running ramp counts as its target).
    #[n(0)]
    pub values: Vec<Setting>,
    /// Key 1: the gain and pad of each preamp that the recall changed.
    #[n(1)]
    pub preamps: Vec<PreampSetting>,
    /// Key 2: the name and colour of each strip that the recall renamed
    /// or coloured.
    #[n(2)]
    pub names: Vec<NameSetting>,
    /// Key 3: the groups of each strip whose membership the recall
    /// changed.
    #[n(3)]
    pub members: Vec<MemberSetting>,
    /// Key 4: the pointers before the recall.
    #[n(4)]
    pub pointers: ScenePointers,
    /// Key 5: the ramp time of the recalled scene.
    #[n(5)]
    pub ramp: Ramp,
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
    /// Key 5: the largest automix gain reduction since the last frame, in
    /// positive dB, while the strip is a member of an automix group that
    /// the engine runs (`spec/dsp/automix.md`). Absent otherwise.
    #[cbor(n(5), with = "lambda_model::cbor::opt_float", has_nil)]
    pub automix: Option<f32>,
    /// Key 6: true if the strip, a member of an automix group that the
    /// engine runs, was open since the last frame: its NOM gate, or in gain
    /// sharing a gain of −10 dB or more. Absent while false.
    #[cbor(n(6), default, skip_if = "std::ops::Not::not")]
    pub automix_open: bool,
}

/// One meter value of an FX kind (`lambda_catalogue::MeterDesc`). CDDL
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
    /// An insert of a built-in FX kind, just before or just after it (a
    /// bypassed insert reads the same on both sides). A stereo or surround
    /// signal is analysed as its mean (a surround one as its fold). An
    /// instance that does not run, or a plug-in, reads nothing.
    #[n(2)]
    Fx(#[n(0)] FxId, #[n(1)] FxSide),
}

/// The side of an insert that a spectrum tap reads. CDDL `fx-side`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(index_only)]
pub enum FxSide {
    /// The signal into the insert.
    #[n(0)]
    Input,
    /// The signal out of the insert.
    #[n(1)]
    Output,
}

/// The most spectrum taps of one client ([`crate::Subscribe::spectra`]):
/// an effect view's before and after.
pub const CLIENT_SPECTRA: usize = 2;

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
    /// Key 4: the spectrum of each subscribed tap, in the order of the
    /// subscription.
    #[cbor(n(4), default, skip_if = "Vec::is_empty")]
    pub spectra: Vec<Spectrum>,
    /// Key 5: the meters of every metered tap of the show, in show order,
    /// if the client subscribes to them ([`crate::Subscribe::loudness`]).
    #[cbor(n(5), default, skip_if = "Vec::is_empty")]
    pub loudness: Vec<LoudnessMeter>,
    /// Key 6: the goniometer of the subscribed metered tap.
    #[n(6)]
    pub goniometer: Option<Goniometer>,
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
