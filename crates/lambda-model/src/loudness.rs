//! Metered taps: the strips whose loudness, true peak and correlation the
//! engine measures for the whole show (`spec/dsp/meters.md`), and the
//! loudness marks of the show.

use minicbor::{Decode, Encode};

use crate::id::StripRef;

/// The most metered taps of a show.
pub const MAX_LOUDNESS_TAPS: usize = 4;

/// The range of a loudness target, in LUFS.
pub const LOUDNESS_TARGET_LUFS: (f32, f32) = (-60.0, 0.0);

/// The range of a true-peak limit, in dBTP.
pub const TRUE_PEAK_LIMIT_DB: (f32, f32) = (-24.0, 0.0);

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

/// A strip at a meter tap. CDDL `loudness-tap`: `[strip, tap]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
pub struct LoudnessTap {
    /// The strip.
    #[n(0)]
    pub strip: StripRef,
    /// The meter tap.
    #[n(1)]
    pub tap: MeterTap,
}

/// The loudness marks of a show: a target and a true-peak limit. A view
/// draws them; the engine enforces neither. CDDL `loudness-marks`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct LoudnessMarks {
    /// Key 0: the loudness target, in LUFS (for example -23). Absent: none.
    #[cbor(n(0), with = "crate::cbor::opt_float", has_nil)]
    pub target_lufs: Option<f32>,
    /// Key 1: the true-peak limit, in dBTP (for example -1). Absent: none.
    #[cbor(n(1), with = "crate::cbor::opt_float", has_nil)]
    pub true_peak_db: Option<f32>,
}

/// The metered taps and the loudness marks of a show. CDDL `loudness`.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Loudness {
    /// Key 0: the metered taps, at most [`MAX_LOUDNESS_TAPS`], each once.
    #[cbor(n(0), default, skip_if = "Vec::is_empty")]
    pub taps: Vec<LoudnessTap>,
    /// Key 1: the marks. Absent at their default (no marks).
    #[cbor(n(1), default, skip_if = "crate::cbor::is_default")]
    pub marks: LoudnessMarks,
}

impl Loudness {
    /// True if the show has no metered tap and no mark.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}
