//! The ranges of the automatic microphone mixer's settings. The contract is
//! `spec/dsp/automix.md`.

use std::ops::RangeInclusive;

/// The range of a member's weight, dB.
pub const WEIGHT_DB: RangeInclusive<f32> = -12.0..=12.0;
/// The range of the NOM gate threshold, dB below the loudest member.
pub const THRESHOLD_DB: RangeInclusive<f32> = -20.0..=0.0;
/// The NOM gate threshold of a new group, dB.
pub const DEFAULT_THRESHOLD_DB: f32 = -6.0;
/// The range of the NOM step, dB for each doubling of open microphones.
pub const NOM_STEP_DB: RangeInclusive<f32> = 0.0..=6.0;
/// The NOM step of a new group, dB.
pub const DEFAULT_NOM_STEP_DB: f32 = 3.0;
