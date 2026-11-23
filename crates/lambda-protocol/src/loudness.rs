//! The meters of the metered taps: loudness, true peak, correlation and
//! the goniometer (`spec/dsp/meters.md`).

use lambda_model::LoudnessTap;
use minicbor::{Decode, Encode};

/// The goniometer pairs in one meter frame.
pub const GONIOMETER_PAIRS: usize = 256;

/// How an engine meters the taps of [`lambda_model::Show::loudness`].
/// CDDL `loudness-support`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct LoudnessSupport {
    /// Key 0: the most metered taps that it runs at a time.
    #[n(0)]
    pub taps: u8,
    /// Key 1: the goniometer pairs in a meter frame.
    #[n(1)]
    pub goniometer_pairs: u16,
}

/// What a [`LoudnessRequest`] does. CDDL `loudness-action`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum LoudnessAction {
    /// The integrated loudness and the range take blocks again, from the
    /// first gating block wholly after the start.
    #[n(0)]
    Start,
    /// The integrated loudness and the range hold. Momentary, short-term,
    /// the true peak and the correlation run on.
    #[n(1)]
    Stop,
    /// Clears the integrated loudness, the range and the held true peak;
    /// the gating windows start empty.
    #[n(2)]
    Reset,
}

/// Starts, stops or resets the meters of one metered tap. The state is the
/// engine's, not the show's: it is not in the document, not in a delta and
/// not undone. Answer: `Done`, or `Failed(Unsupported)` if the show does
/// not meter the tap. CDDL `loudness-request`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct LoudnessRequest {
    /// Key 0: the metered tap.
    #[n(0)]
    pub tap: LoudnessTap,
    /// Key 1: the action.
    #[n(1)]
    pub action: LoudnessAction,
}

/// The meters of one metered tap. Loudness in LUFS and LU, peaks in dBTP;
/// `-inf` is silence or no value yet; `+inf` in `integrated` and `range` is
/// over range. CDDL `loudness-meter`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct LoudnessMeter {
    /// Key 0: the tap.
    #[n(0)]
    pub tap: LoudnessTap,
    /// Key 1: momentary loudness (400 ms).
    #[cbor(n(1), with = "lambda_model::cbor::float")]
    pub momentary: f32,
    /// Key 2: short-term loudness (3 s).
    #[cbor(n(2), with = "lambda_model::cbor::float")]
    pub short_term: f32,
    /// Key 3: integrated loudness since the last reset, gated.
    #[cbor(n(3), with = "lambda_model::cbor::float")]
    pub integrated: f32,
    /// Key 4: loudness range since the last reset, in LU.
    #[cbor(n(4), with = "lambda_model::cbor::float")]
    pub range: f32,
    /// Key 5: the true peak of each side since the last frame, left or
    /// mono first.
    #[cbor(n(5), with = "lambda_model::cbor::floats")]
    pub true_peak: Vec<f32>,
    /// Key 6: the held true-peak maximum of each side since the last
    /// reset.
    #[cbor(n(6), with = "lambda_model::cbor::floats")]
    pub true_peak_max: Vec<f32>,
    /// Key 7: the phase correlation, -1 to +1. Absent for a mono tap.
    #[cbor(n(7), with = "lambda_model::cbor::opt_float", has_nil)]
    pub correlation: Option<f32>,
    /// Key 8: true while the integrated loudness and the range run.
    #[n(8)]
    pub running: bool,
    /// Key 9: frames of the tap that the engine dropped since the tap
    /// started, because its ring was full. Absent at 0.
    #[cbor(n(9), default, skip_if = "is_zero")]
    pub dropped: u64,
}

/// The goniometer of one metered tap: the latest
/// [`GONIOMETER_PAIRS`] thinned (left, right) pairs, oldest first. CDDL
/// `goniometer`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Goniometer {
    /// Key 0: the tap.
    #[n(0)]
    pub tap: LoudnessTap,
    /// Key 1: the pairs: left, right, left, right... Each byte is a signed
    /// value (two's complement), `round(127 * clamp(x, -1, 1))`.
    #[cbor(n(1), with = "minicbor::bytes")]
    pub pairs: Vec<u8>,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the derive passes the field by reference"
)]
fn is_zero(value: &u64) -> bool {
    *value == 0
}
