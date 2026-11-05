//! The FX catalogue: every FX kind and its fixed facts.
//!
//! [`FxKind::params`] and [`FxKind::latency`] come from the kernel modules
//! (see `fx/mod.rs`). This module owns the wire codes, names and the Qubit
//! baseline.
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
}

impl FxKind {
    /// Every kind, in wire-code order.
    pub const ALL: [Self; 12] = [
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
    ];

    /// Every kind with a kernel in this crate, in wire-code order: all
    /// kinds but [`FxKind::Plugin`].
    pub const KERNELS: [Self; 11] = [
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
            Self::ToneSaturation => "Tone + saturation",
            Self::Reverb => "Reverb",
            Self::Delay => "Delay",
            Self::Plugin => "Plug-in",
        }
    }

    /// True if this crate has a kernel for the kind.
    pub const fn has_kernel(self) -> bool {
        !matches!(self, Self::Plugin)
    }

    /// True if the kind is in the Qubit FX baseline. Qubit does not run
    /// reverb, delay or plug-ins.
    pub const fn in_qubit_baseline(self) -> bool {
        !matches!(self, Self::Reverb | Self::Delay | Self::Plugin)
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

    #[test]
    fn qubit_baseline_excludes_reverb_delay_and_plugins_only() {
        let outside: Vec<FxKind> = FxKind::ALL
            .into_iter()
            .filter(|kind| !kind.in_qubit_baseline())
            .collect();
        assert_eq!(outside, [FxKind::Reverb, FxKind::Delay, FxKind::Plugin]);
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

    fn is_snake_case(key: &str) -> bool {
        key.starts_with(|c: char| c.is_ascii_lowercase())
            && !key.ends_with('_')
            && !key.contains("__")
            && key
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    }
}
