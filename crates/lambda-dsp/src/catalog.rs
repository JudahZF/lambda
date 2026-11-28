//! The FX catalogue: every FX kind and its fixed facts.
//!
//! [`FxKind::params`] and [`FxKind::latency`] come from the kernel modules
//! (see `fx/mod.rs`). This module owns the wire codes, names, families
//! and the Qubit baseline.
//!
//! [`FxKind::Plugin`] has no kernel here: an engine hosts it (a VST3 rack).
//! Its parameters belong to each instance, not to this catalogue, so its
//! parameter list is empty and its kernel latency is zero.

use std::fmt;

/// An FX kind. The discriminant is the stable wire code: never change or
/// reuse one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum FxKind {
    /// One EQ band: bell, low shelf or high shelf.
    EqBand = 1,
    /// One high-pass or low-pass section, 12 or 24 dB/oct.
    HpLp = 2,
    /// Four EQ bands.
    Eq4 = 3,
    /// Eight EQ bands.
    Eq8 = 4,
    /// Compressor.
    Compressor = 5,
    /// Gate.
    Gate = 6,
    /// Downward expander.
    Expander = 7,
    /// Wideband de-esser.
    DeEsser = 8,
    /// Basic tone and a 2x oversampled saturation preamp model.
    ToneSaturation = 9,
    /// Reverb.
    Reverb = 10,
    /// Delay.
    Delay = 11,
    /// A hosted VST3 plug-in. It has no kernel in this crate, no catalogue
    /// parameters and no fixed latency: the engine runs it in a rack.
    Plugin = 12,
    /// 31-band graphic EQ on ISO third-octave centres.
    GraphicEq = 13,
    /// A British console-style EQ with stepped bands and transformer drive.
    ConsoleEq = 14,
    /// Four bands of dynamic EQ.
    DynamicEq = 15,
    /// A four-band multiband compressor.
    Multiband = 16,
    /// A compressor with selectable circuit models (VCA, bus, FET, opto and more).
    CharacterCompressor = 17,
    /// A dual-threshold downward expander with a key filter.
    DualExpander = 18,
    /// A transient shaper: attack and sustain gain.
    TransientShaper = 19,
    /// A gated reverb.
    GatedReverb = 20,
    /// Chorus, ensemble, dimension and doubler models.
    Chorus = 21,
    /// Flanger.
    Flanger = 22,
    /// Phaser with 4, 8 or 12 stages.
    Phaser = 23,
    /// Two-voice pitch shifter and pitch doubler.
    PitchShift = 24,
    /// A rotary speaker: horn and drum.
    Rotary = 25,
    /// Sub-harmonic and harmonic bass enhancer.
    BassEnhancer = 26,
    /// A look-ahead peak limiter: no output sample above the ceiling.
    Limiter = 27,
    /// Twelve EQ bands: bells, shelves and 12 dB/oct cuts.
    Eq12 = 28,
    /// Live monophonic vocal pitch correction to a key and scale.
    VocalTuner = 29,
    /// A four-voice vocal harmoniser: scale-aware or fixed intervals.
    Harmoniser = 30,
    /// A guitar and bass amplifier with a cabinet.
    AmpCab = 31,
}

/// A family of FX kinds: kinds that an operator finds together and that a
/// UI shows with the same kind of view. [`FxKind::family`] is the one
/// source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FxFamily {
    /// Parametric and filter EQs, with a frequency response.
    Eq,
    /// The graphic EQ: a fader for each band.
    GraphicEq,
    /// Single-band dynamics: compressors, gates, expanders, the de-esser,
    /// the transient shaper and the limiter.
    Dynamics,
    /// The multiband compressor.
    Multiband,
    /// Reverbs and delays.
    Time,
    /// Modulation and pitch: chorus, flanger, phaser, pitch shifter,
    /// rotary speaker, vocal tuner and harmoniser.
    Modulation,
    /// Tone and colour: saturation, bass enhancement and the amp.
    Colour,
    /// A hosted plug-in.
    Plugin,
}

impl FxFamily {
    /// Every family, in the order that a UI lists them.
    pub const ALL: [Self; 8] = [
        Self::Eq,
        Self::GraphicEq,
        Self::Dynamics,
        Self::Multiband,
        Self::Time,
        Self::Modulation,
        Self::Colour,
        Self::Plugin,
    ];

    /// The name shown to operators.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Eq => "EQ",
            Self::GraphicEq => "Graphic EQ",
            Self::Dynamics => "Dynamics",
            Self::Multiband => "Multiband",
            Self::Time => "Reverb and delay",
            Self::Modulation => "Modulation and pitch",
            Self::Colour => "Tone and colour",
            Self::Plugin => "Plug-in",
        }
    }
}

impl FxKind {
    /// Every kind, in wire-code order.
    pub const ALL: [Self; 31] = [
        Self::EqBand,
        Self::HpLp,
        Self::Eq4,
        Self::Eq8,
        Self::Compressor,
        Self::Gate,
        Self::Expander,
        Self::DeEsser,
        Self::ToneSaturation,
        Self::Reverb,
        Self::Delay,
        Self::Plugin,
        Self::GraphicEq,
        Self::ConsoleEq,
        Self::DynamicEq,
        Self::Multiband,
        Self::CharacterCompressor,
        Self::DualExpander,
        Self::TransientShaper,
        Self::GatedReverb,
        Self::Chorus,
        Self::Flanger,
        Self::Phaser,
        Self::PitchShift,
        Self::Rotary,
        Self::BassEnhancer,
        Self::Limiter,
        Self::Eq12,
        Self::VocalTuner,
        Self::Harmoniser,
        Self::AmpCab,
    ];

    /// Every kind with a kernel in this crate, in wire-code order: all
    /// kinds but [`FxKind::Plugin`].
    pub const KERNELS: [Self; 30] = [
        Self::EqBand,
        Self::HpLp,
        Self::Eq4,
        Self::Eq8,
        Self::Compressor,
        Self::Gate,
        Self::Expander,
        Self::DeEsser,
        Self::ToneSaturation,
        Self::Reverb,
        Self::Delay,
        Self::GraphicEq,
        Self::ConsoleEq,
        Self::DynamicEq,
        Self::Multiband,
        Self::CharacterCompressor,
        Self::DualExpander,
        Self::TransientShaper,
        Self::GatedReverb,
        Self::Chorus,
        Self::Flanger,
        Self::Phaser,
        Self::PitchShift,
        Self::Rotary,
        Self::BassEnhancer,
        Self::Limiter,
        Self::Eq12,
        Self::VocalTuner,
        Self::Harmoniser,
        Self::AmpCab,
    ];

    /// The name shown to operators.
    pub const fn name(self) -> &'static str {
        match self {
            Self::EqBand => "EQ band",
            Self::HpLp => "HP/LP filter",
            Self::Eq4 => "4-band EQ",
            Self::Eq8 => "8-band EQ",
            Self::Compressor => "Compressor",
            Self::Gate => "Gate",
            Self::Expander => "Expander",
            Self::DeEsser => "De-esser",
            Self::ToneSaturation => "Valve Preamp",
            Self::Reverb => "Reverb",
            Self::Delay => "Delay",
            Self::Plugin => "Plug-in",
            Self::GraphicEq => "Graphic EQ",
            Self::ConsoleEq => "Inductor 73",
            Self::DynamicEq => "Dynamic EQ",
            Self::Multiband => "Multiband compressor",
            Self::CharacterCompressor => "Character compressor",
            Self::DualExpander => "Source Expander",
            Self::TransientShaper => "Transient shaper",
            Self::GatedReverb => "Gated reverb",
            Self::Chorus => "Chorus",
            Self::Flanger => "Flanger",
            Self::Phaser => "Phaser",
            Self::PitchShift => "Pitch shifter",
            Self::Rotary => "Rotary 122",
            Self::BassEnhancer => "Sub Synth",
            Self::Limiter => "Limiter",
            Self::Eq12 => "12-band EQ",
            Self::VocalTuner => "Vocal Tuner",
            Self::Harmoniser => "Harmoniser",
            Self::AmpCab => "Amp + Cab",
        }
    }

    /// The family of the kind.
    pub const fn family(self) -> FxFamily {
        match self {
            Self::EqBand
            | Self::HpLp
            | Self::Eq4
            | Self::Eq8
            | Self::Eq12
            | Self::ConsoleEq
            | Self::DynamicEq => FxFamily::Eq,
            Self::GraphicEq => FxFamily::GraphicEq,
            Self::Compressor
            | Self::Gate
            | Self::Expander
            | Self::DualExpander
            | Self::DeEsser
            | Self::CharacterCompressor
            | Self::TransientShaper
            | Self::Limiter => FxFamily::Dynamics,
            Self::Multiband => FxFamily::Multiband,
            Self::Reverb | Self::GatedReverb | Self::Delay => FxFamily::Time,
            Self::Chorus
            | Self::Flanger
            | Self::Phaser
            | Self::PitchShift
            | Self::Rotary
            | Self::VocalTuner
            | Self::Harmoniser => FxFamily::Modulation,
            Self::ToneSaturation | Self::BassEnhancer | Self::AmpCab => FxFamily::Colour,
            Self::Plugin => FxFamily::Plugin,
        }
    }

    /// True if this crate has a kernel for the kind.
    pub const fn has_kernel(self) -> bool {
        !matches!(self, Self::Plugin)
    }

    /// True if the kind's kernel reports gain reduction for a meter: its
    /// [`crate::Fx::gain_reduction_db`] can be above 0. False for kinds
    /// that always report 0 and for [`FxKind::Plugin`].
    pub const fn reports_gain_reduction(self) -> bool {
        matches!(
            self,
            Self::Compressor
                | Self::Gate
                | Self::Expander
                | Self::DeEsser
                | Self::DynamicEq
                | Self::Multiband
                | Self::CharacterCompressor
                | Self::DualExpander
                | Self::TransientShaper
                | Self::Limiter
        )
    }

    /// True if the kind's detector can read a side-chain key
    /// ([`crate::Kernel::process_keyed`]): the compressors, the gate, the
    /// expanders, the de-esser, the dynamic EQ and the multiband
    /// compressor. Not the limiter or the transient shaper.
    pub const fn takes_key(self) -> bool {
        matches!(
            self,
            Self::Compressor
                | Self::Gate
                | Self::Expander
                | Self::DeEsser
                | Self::DynamicEq
                | Self::Multiband
                | Self::CharacterCompressor
                | Self::DualExpander
        )
    }

    /// True if the kind is in the Qubit FX baseline: the kinds up to
    /// [`FxKind::ToneSaturation`]. Qubit does not run reverb, delay,
    /// plug-ins or the kinds from code 13 on; the Qubit role decides when
    /// it adopts them.
    pub const fn in_qubit_baseline(self) -> bool {
        (self as u16) <= Self::ToneSaturation as u16
    }
}

impl From<FxKind> for u16 {
    fn from(kind: FxKind) -> Self {
        kind as Self
    }
}

/// A wire code that names no FX kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownFxKind(pub u16);

impl fmt::Display for UnknownFxKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown FX kind code {}", self.0)
    }
}

impl std::error::Error for UnknownFxKind {}

impl TryFrom<u16> for FxKind {
    type Error = UnknownFxKind;

    fn try_from(code: u16) -> Result<Self, Self::Error> {
        Self::ALL
            .into_iter()
            .find(|kind| u16::from(*kind) == code)
            .ok_or(UnknownFxKind(code))
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "these tests check exact values")]
mod tests {
    use std::collections::HashSet;

    use crate::{Kernel, ParamDesc, ParamKind, Taper, Unit, base::Base};

    use super::*;

    #[test]
    fn wire_codes_are_unique_and_round_trip() {
        assert!(FxKind::KERNELS.iter().all(|kind| kind.has_kernel()));
        assert_eq!(
            FxKind::ALL
                .into_iter()
                .filter(|kind| !kind.has_kernel())
                .collect::<Vec<_>>(),
            [FxKind::Plugin]
        );
        let codes: HashSet<u16> = FxKind::ALL.into_iter().map(u16::from).collect();
        assert_eq!(codes.len(), FxKind::ALL.len());
        for kind in FxKind::ALL {
            assert_eq!(FxKind::try_from(u16::from(kind)), Ok(kind));
        }
        assert_eq!(FxKind::try_from(0), Err(UnknownFxKind(0)));
    }

    /// Every family has a kind and every kind one family; the families of
    /// the curve views hold exactly the kinds that have their curve, and
    /// only the plug-in kind is in the plug-in family.
    #[test]
    fn families_cover_every_kind() {
        use crate::{Response, SampleRate, Transfer};
        for family in FxFamily::ALL {
            assert!(
                FxKind::ALL.iter().any(|kind| kind.family() == family),
                "{family:?} has no kind"
            );
        }
        let rate = SampleRate::Hz48000;
        for kind in FxKind::ALL {
            let response = Response::new(kind, [], rate).is_some();
            let bands = Transfer::new(kind, [], rate).map(|transfer| transfer.band_count());
            let transfer = bands.is_some();
            match kind.family() {
                FxFamily::Eq | FxFamily::GraphicEq => assert!(response, "{kind:?}"),
                FxFamily::Dynamics => {
                    assert!(transfer || kind == FxKind::TransientShaper, "{kind:?}");
                    assert!(kind.reports_gain_reduction(), "{kind:?}");
                }
                FxFamily::Multiband => assert!(bands > Some(1), "{kind:?}"),
                FxFamily::Time | FxFamily::Modulation | FxFamily::Colour => {
                    assert!(!response && !transfer, "{kind:?}");
                }
                FxFamily::Plugin => assert_eq!(kind, FxKind::Plugin),
            }
        }
    }

    #[test]
    fn qubit_baseline_ends_at_tone_saturation() {
        let inside: Vec<FxKind> = FxKind::ALL
            .into_iter()
            .filter(|kind| kind.in_qubit_baseline())
            .collect();
        assert_eq!(inside, FxKind::KERNELS[..9]);
        assert_eq!(inside.last(), Some(&FxKind::ToneSaturation));
    }

    /// Every descriptor list (each FX kind and the base strip) is well formed.
    #[test]
    fn param_descriptors_are_valid() {
        let lists = FxKind::KERNELS
            .into_iter()
            .map(|kind| (kind.name(), kind.params()))
            .chain([("base", Base::PARAMS)]);
        for (owner, params) in lists {
            assert!(!params.is_empty(), "{owner}: no parameters");
            let ids: HashSet<u16> = params.iter().map(|p| p.id.0).collect();
            assert_eq!(ids.len(), params.len(), "{owner}: duplicate param id");
            let keys: HashSet<&str> = params.iter().map(|p| p.key).collect();
            assert_eq!(keys.len(), params.len(), "{owner}: duplicate param key");
            for param in params {
                check_param(owner, param);
            }
        }
    }

    fn check_param(owner: &str, p: &ParamDesc) {
        let at = format!("{owner}.{}", p.key);
        assert!(is_snake_case(p.key), "{at}: key is not snake_case");
        assert!(!p.name.is_empty(), "{at}: empty name");
        assert!(p.min < p.max, "{at}: min is not below max");
        assert!(p.max.is_finite(), "{at}: max is not finite");
        assert!(
            p.min.is_finite() || (p.unit == Unit::Db && p.min == f32::NEG_INFINITY),
            "{at}: only a dB minimum may be -inf"
        );
        assert!(
            (p.min..=p.max).contains(&p.default),
            "{at}: default outside range"
        );
        if p.taper == Taper::Log {
            assert!(p.min > 0.0, "{at}: log taper needs min > 0");
        }
        match p.kind {
            ParamKind::Continuous => {}
            ParamKind::Toggle => {
                assert!(p.min == 0.0 && p.max == 1.0, "{at}: toggle range");
                assert!(p.default.fract() == 0.0, "{at}: toggle default");
            }
            ParamKind::Choice(labels) => {
                assert!(labels.len() >= 2, "{at}: choice needs two labels");
                assert!(p.min == 0.0, "{at}: choice min");
                let last = labels.iter().skip(1).fold(0.0, |i, _| i + 1.0);
                assert!(p.max == last, "{at}: choice range does not match labels");
                assert!(p.default.fract() == 0.0, "{at}: choice default");
            }
        }
    }

    /// Groups name one part each: one index has one name and one name has
    /// one index. A `band{n}_…` key is in group `Band n`, index `n`. A
    /// default lies on its step grid.
    #[test]
    fn param_groups_and_steps_are_consistent() {
        let lists = FxKind::KERNELS
            .into_iter()
            .map(|kind| (kind.name(), kind.params()))
            .chain([("base", Base::PARAMS)]);
        for (owner, params) in lists {
            let groups: HashSet<(u8, &str)> = params
                .iter()
                .filter_map(|p| p.group.map(|group| (group.index, group.name)))
                .collect();
            let indices: HashSet<u8> = groups.iter().map(|(index, _)| *index).collect();
            let names: HashSet<&str> = groups.iter().map(|(_, name)| *name).collect();
            assert_eq!(
                indices.len(),
                groups.len(),
                "{owner}: an index has two names"
            );
            assert_eq!(names.len(), groups.len(), "{owner}: a name has two indices");
            assert!(!indices.contains(&0), "{owner}: group indices start at 1");
            for p in params {
                if let Some(band) = p
                    .key
                    .strip_prefix("band")
                    .and_then(|rest| rest.split_once('_'))
                    .and_then(|(number, _)| number.parse::<u8>().ok())
                {
                    let group = p.group.expect("a band key has a group");
                    assert_eq!(group.index, band, "{owner}.{}", p.key);
                    assert_eq!(group.name, format!("Band {band}"), "{owner}.{}", p.key);
                }
                if let Some(step) = p.step {
                    assert!(step > 0.0 && step.is_finite(), "{owner}.{}: step", p.key);
                    let steps = (p.default - p.min) / step;
                    assert!(steps.fract() == 0.0, "{owner}.{}: default off grid", p.key);
                }
            }
        }
    }

    fn is_snake_case(key: &str) -> bool {
        key.starts_with(|c: char| c.is_ascii_lowercase())
            && !key.ends_with('_')
            && !key.contains("__")
            && key
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    }
}
