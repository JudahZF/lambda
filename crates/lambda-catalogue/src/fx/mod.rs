//! The parameter and meter descriptors of every FX kind, one module for
//! each kernel module of `lambda-dsp`. `spec/dsp/` is the contract for each
//! kind.

pub mod amp_cab;
pub mod character;
pub mod console_eq;
pub mod deesser;
pub mod delay;
pub mod dynamics;
pub mod enhancer;
pub mod eq;
pub mod gated_reverb;
pub mod graphic_eq;
pub mod harmoniser;
pub mod limiter;
pub mod modulation;
pub mod multiband;
pub mod pitch;
pub mod reverb;
pub mod rotary;
pub mod saturation;
pub mod vocal_tuner;

use crate::{FxKind, MeterDesc, ParamDesc};

/// The root note choices, from C.
pub const ROOTS: &[&str] = &[
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

impl FxKind {
    /// The parameter descriptors of this kind. Empty for
    /// [`FxKind::Plugin`]: a plug-in's parameters belong to the instance.
    pub const fn params(self) -> &'static [ParamDesc] {
        match self {
            Self::EqBand => eq::EQ_BAND_PARAMS,
            Self::HpLp => eq::HP_LP_PARAMS,
            Self::Eq4 => eq::EQ4_PARAMS,
            Self::Eq8 => eq::EQ8_PARAMS,
            Self::Compressor => dynamics::COMPRESSOR_PARAMS,
            Self::Gate => dynamics::GATE_PARAMS,
            Self::Expander => dynamics::EXPANDER_PARAMS,
            Self::DeEsser => deesser::DE_ESSER_PARAMS,
            Self::ToneSaturation => saturation::TONE_SATURATION_PARAMS,
            Self::Reverb => reverb::REVERB_PARAMS,
            Self::Delay => delay::DELAY_PARAMS,
            Self::GraphicEq => graphic_eq::GRAPHIC_EQ_PARAMS,
            Self::ConsoleEq => console_eq::CONSOLE_EQ_PARAMS,
            Self::DynamicEq => multiband::DYNAMIC_EQ_PARAMS,
            Self::Multiband => multiband::MULTIBAND_PARAMS,
            Self::CharacterCompressor => character::CHARACTER_COMPRESSOR_PARAMS,
            Self::DualExpander => dynamics::DUAL_EXPANDER_PARAMS,
            Self::TransientShaper => enhancer::transient::TRANSIENT_SHAPER_PARAMS,
            Self::GatedReverb => gated_reverb::GATED_REVERB_PARAMS,
            Self::Chorus => modulation::chorus::CHORUS_PARAMS,
            Self::Flanger => modulation::flanger::FLANGER_PARAMS,
            Self::Phaser => modulation::phaser::PHASER_PARAMS,
            Self::PitchShift => pitch::PITCH_SHIFT_PARAMS,
            Self::Rotary => rotary::ROTARY_PARAMS,
            Self::BassEnhancer => enhancer::bass::BASS_ENHANCER_PARAMS,
            Self::Limiter => limiter::LIMITER_PARAMS,
            Self::Eq12 => eq::EQ12_PARAMS,
            Self::VocalTuner => vocal_tuner::VOCAL_TUNER_PARAMS,
            Self::Harmoniser => harmoniser::HARMONISER_PARAMS,
            Self::AmpCab => amp_cab::AMP_CAB_PARAMS,
            Self::Plugin => &[],
        }
    }

    /// The meter values of this kind beyond the gain reduction, in the
    /// order that a kernel writes them. Empty for most kinds and for
    /// [`FxKind::Plugin`].
    pub const fn meters(self) -> &'static [MeterDesc] {
        match self {
            Self::Compressor => dynamics::COMPRESSOR_METERS,
            Self::Gate => dynamics::GATE_METERS,
            Self::Expander => dynamics::EXPANDER_METERS,
            Self::DeEsser => deesser::DE_ESSER_METERS,
            Self::DynamicEq => multiband::DYNAMIC_EQ_METERS,
            Self::Multiband => multiband::MULTIBAND_METERS,
            Self::CharacterCompressor => character::CHARACTER_COMPRESSOR_METERS,
            Self::DualExpander => dynamics::DUAL_EXPANDER_METERS,
            Self::Limiter => limiter::LIMITER_METERS,
            Self::VocalTuner => vocal_tuner::VOCAL_TUNER_METERS,
            Self::Harmoniser => harmoniser::HARMONISER_METERS,
            Self::AmpCab => amp_cab::AMP_CAB_METERS,
            _ => &[],
        }
    }
}
