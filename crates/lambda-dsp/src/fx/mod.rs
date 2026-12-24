//! FX kernels and [`Fx`], the instance type that the engine stores.
//!
//! Each kernel module owns its kernel types and their parameter lists. The
//! table in this file maps each [`FxKind`] to its kernel type.

pub mod amp_cab;
pub mod batch;
mod block;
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
pub mod pitch_detect;
pub mod reverb;
pub mod rotary;
pub mod saturation;
pub mod vocal_tuner;

use crate::{FxKind, Kernel, KernelConfig, ParamId, SampleRate};

/// A one-entry cache of a pure `f32` function, keyed on the input bits.
///
/// A hit returns the stored output, which has the bits of a new call. Each
/// instance caches one function only; the caller passes that function on
/// every call.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Memo {
    input: u32,
    output: f32,
}

impl Memo {
    /// A cache that holds `f(input)`.
    pub(crate) fn new(input: f32, f: impl FnOnce(f32) -> f32) -> Self {
        Self {
            input: input.to_bits(),
            output: f(input),
        }
    }

    /// `f(input)`, from the cache if the input bits are the last ones.
    #[inline]
    pub(crate) fn get(&mut self, input: f32, f: impl FnOnce(f32) -> f32) -> f32 {
        if input.to_bits() != self.input {
            self.input = input.to_bits();
            self.output = f(input);
        }
        self.output
    }
}

/// One FX instance of any kind.
///
/// Create it on the control thread; call the other methods on a DSP worker.
/// The real-time rules of [`Kernel`] apply. Dropping an `Fx` frees memory,
/// so the engine drops it on the control thread.
#[derive(Debug)]
pub struct Fx {
    config: KernelConfig,
    state: State,
}

/// The kernel latency of an FX kind: the latency that its kernel adds, in
/// frames. It is fixed for the kind and rate. Zero for [`FxKind::Plugin`]:
/// the engine sets a rack's latency.
pub trait FxLatency {
    /// The kernel latency at `rate`, in frames.
    fn latency(self, rate: SampleRate) -> u32;
}

/// Builds `State`, `Fx` dispatch and the latency lookup from one table.
macro_rules! kernels {
    ($($kind:ident => $ty:ty),+ $(,)?) => {
        #[derive(Debug)]
        #[allow(
            clippy::large_enum_variant,
            reason = "instances live in plan storage made before the first \
                      block; a box per instance would add a pointer chase"
        )]
        enum State {
            $($kind($ty)),+
        }

        impl FxLatency for FxKind {
            fn latency(self, rate: SampleRate) -> u32 {
                match self {
                    $(Self::$kind => <$ty as Kernel>::latency(rate),)+
                    Self::Plugin => 0,
                }
            }
        }

        /// The descriptors of each kernel are the catalogue's.
        #[cfg(test)]
        #[test]
        fn kernels_use_the_catalogue_descriptors() {
            $(
                assert_eq!(<$ty as Kernel>::PARAMS, FxKind::$kind.params(), stringify!($kind));
                assert_eq!(<$ty as Kernel>::METERS, FxKind::$kind.meters(), stringify!($kind));
            )+
        }

        impl Fx {
            /// Makes an instance of `kind` with default parameters, or
            /// `None` for a kind without a kernel ([`FxKind::has_kernel`]).
            /// Allocates.
            pub fn new(kind: FxKind, config: &KernelConfig) -> Option<Self> {
                let state = match kind {
                    $(FxKind::$kind => State::$kind(<$ty as Kernel>::new(config)),)+
                    FxKind::Plugin => return None,
                };
                Some(Self { config: *config, state })
            }

            /// The kind of this instance.
            pub fn kind(&self) -> FxKind {
                match self.state {
                    $(State::$kind(_) => FxKind::$kind),+
                }
            }

            /// Sets a parameter target. See [`Kernel::set_param`].
            pub fn set_param(&mut self, id: ParamId, value: f32) {
                match &mut self.state {
                    $(State::$kind(k) => k.set_param(id, value)),+
                }
            }

            /// Processes one block in place. See [`Kernel::process`].
            pub fn process(&mut self, channels: &mut [&mut [f32]]) {
                debug_assert!(
                    channels.len() == self.config.width().channels()
                        && channels.iter().all(|ch| {
                            (1..=self.config.max_frames()).contains(&ch.len())
                                && ch.len() == channels[0].len()
                        }),
                    "a block has `width` channels of 1..=max_frames frames each"
                );
                match &mut self.state {
                    $(State::$kind(k) => k.process(channels)),+
                }
            }

            /// Processes one block in place with a side-chain key and a
            /// listen output. See [`Kernel::process_keyed`]. A kind that
            /// takes no key ignores both.
            pub fn process_keyed(
                &mut self,
                channels: &mut [&mut [f32]],
                key: Option<&[&[f32]]>,
                listen: Option<&mut [&mut [f32]]>,
            ) {
                debug_assert!(
                    key.is_none_or(|key| (1..=2).contains(&key.len())
                        && key.iter().all(|ch| ch.len() == channels[0].len())),
                    "a key has 1 or 2 channels of the block's frames"
                );
                debug_assert!(
                    listen.as_deref().is_none_or(|listen| listen.len() == 2
                        && listen.iter().all(|ch| ch.len() == channels[0].len())),
                    "a listen output has 2 channels of the block's frames"
                );
                match &mut self.state {
                    $(State::$kind(k) => k.process_keyed(channels, key, listen)),+
                }
            }

            /// Clears signal state. See [`Kernel::reset`].
            pub fn reset(&mut self) {
                match &mut self.state {
                    $(State::$kind(k) => k.reset()),+
                }
            }

            /// The gain reduction of the last block, in positive dB.
            pub fn gain_reduction_db(&self) -> f32 {
                match &self.state {
                    $(State::$kind(k) => k.gain_reduction_db()),+
                }
            }

            /// Writes the meter values of the last block, one per entry of
            /// [`FxKind::meters`]. See [`Kernel::meters`].
            pub fn meters(&self, values: &mut [f32]) {
                match &self.state {
                    $(State::$kind(k) => k.meters(values)),+
                }
            }
        }
    };
}

kernels! {
    EqBand => eq::EqBand,
    HpLp => eq::HpLp,
    Eq4 => eq::Eq4,
    Eq8 => eq::Eq8,
    Compressor => dynamics::Compressor,
    Gate => dynamics::Gate,
    Expander => dynamics::Expander,
    DeEsser => deesser::DeEsser,
    ToneSaturation => saturation::ToneSaturation,
    Reverb => reverb::Reverb,
    Delay => delay::Delay,
    GraphicEq => graphic_eq::GraphicEq,
    ConsoleEq => console_eq::ConsoleEq,
    DynamicEq => multiband::DynamicEq,
    Multiband => multiband::Multiband,
    CharacterCompressor => character::CharacterCompressor,
    DualExpander => dynamics::DualExpander,
    TransientShaper => enhancer::TransientShaper,
    GatedReverb => gated_reverb::GatedReverb,
    Chorus => modulation::Chorus,
    Flanger => modulation::Flanger,
    Phaser => modulation::Phaser,
    PitchShift => pitch::PitchShift,
    Rotary => rotary::Rotary,
    BassEnhancer => enhancer::BassEnhancer,
    Limiter => limiter::Limiter,
    Eq12 => eq::Eq12,
    VocalTuner => vocal_tuner::VocalTuner,
    Harmoniser => harmoniser::Harmoniser,
    AmpCab => amp_cab::AmpCab,
}

impl Fx {
    /// The latency that this instance adds, in frames.
    pub fn latency(&self) -> u32 {
        self.kind().latency(self.config.rate())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width};

    /// The dispatch table maps every kind to the kernel of that kind.
    #[test]
    fn every_kind_creates_its_own_kernel() {
        for kind in FxKind::KERNELS {
            for rate in SampleRate::ALL {
                let config =
                    KernelConfig::new(rate, Width::Stereo, MAX_BLOCK_FRAMES).expect("valid config");
                let fx = Fx::new(kind, &config).expect("a kernel kind");
                assert_eq!(fx.kind(), kind);
                assert_eq!(fx.latency(), kind.latency(rate));
            }
        }
        let config = KernelConfig::new(SampleRate::Hz48000, Width::Mono, 64).expect("valid");
        assert!(Fx::new(FxKind::Plugin, &config).is_none());
    }

    /// `FxKind::reports_gain_reduction` agrees with the kernels: a kind that
    /// says true meters some reduction, and a kind that says false never
    /// does. Each kind runs at its defaults, with every parameter at its
    /// minimum and with every parameter at its maximum, on loud noise, then
    /// silence, then noise again.
    #[test]
    fn gain_reduction_flag_matches_the_kernels() {
        let config = KernelConfig::new(SampleRate::Hz48000, Width::Mono, MAX_BLOCK_FRAMES)
            .expect("valid config");
        let mut seed = 0x9e37_79b9_u32;
        let noise: Vec<f32> = (0..MAX_BLOCK_FRAMES * 10)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                f32::from(u16::try_from(seed >> 16).expect("16 bits")) / 32_768.0 - 1.0
            })
            .collect();
        let silence = vec![0.0; noise.len()];
        for kind in FxKind::KERNELS {
            let mut largest = 0.0_f32;
            for extreme in [None, Some(false), Some(true)] {
                let mut fx = Fx::new(kind, &config).expect("a kernel kind");
                if let Some(maximum) = extreme {
                    for param in kind.params() {
                        fx.set_param(param.id, if maximum { param.max } else { param.min });
                    }
                }
                for signal in [&noise, &silence, &noise] {
                    let mut audio = signal.clone();
                    for block in audio.chunks_mut(MAX_BLOCK_FRAMES) {
                        fx.process(&mut [block]);
                        largest = largest.max(fx.gain_reduction_db());
                    }
                }
            }
            assert_eq!(
                kind.reports_gain_reduction(),
                largest > 0.0,
                "{}: largest reduction {largest} dB",
                kind.name()
            );
        }
        assert!(!FxKind::Plugin.reports_gain_reduction());
    }

    /// Meter lists follow the spec rules: at most `MAX_METERS` values,
    /// unique IDs and keys, and each group is a group of the kind's
    /// parameters. A dynamics kind with a transfer curve has a detector
    /// level, so a view can place it on the curve.
    #[test]
    fn meter_lists_follow_the_catalogue_rules() {
        for kind in FxKind::ALL {
            let meters = kind.meters();
            assert!(meters.len() <= crate::MAX_METERS, "{}", kind.name());
            for (index, meter) in meters.iter().enumerate() {
                assert!(
                    meters[index + 1..]
                        .iter()
                        .all(|other| other.id != meter.id && other.key != meter.key),
                    "{}: {} is not unique",
                    kind.name(),
                    meter.key
                );
                if let Some(group) = meter.group {
                    assert!(
                        kind.params().iter().any(|param| param.group == Some(group)),
                        "{}: {} has no parameter group {}",
                        kind.name(),
                        meter.key,
                        group.name
                    );
                }
            }
            let has_detector = meters.contains(&crate::MeterDesc::DETECTOR);
            let curve = crate::Transfer::new(kind, [], SampleRate::Hz48000).is_some();
            assert_eq!(
                has_detector,
                curve && kind != FxKind::Multiband,
                "{}",
                kind.name()
            );
        }
    }

    /// Every family has a kind and every kind one family; the families of
    /// the curve views hold exactly the kinds that have their curve, and
    /// only the plug-in kind is in the plug-in family.
    #[test]
    fn families_cover_every_kind() {
        use crate::{FxFamily, Response, Transfer};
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

    /// The `Kernel` contract: a kernel ignores a parameter ID it does not
    /// list, and does not panic on it.
    #[test]
    fn every_kind_ignores_unknown_param_ids() {
        let config = KernelConfig::new(SampleRate::Hz48000, Width::Mono, 64).expect("valid");
        let input: Vec<f32> = (0..64_u16).map(|n| (f32::from(n) * 0.3).sin()).collect();
        for kind in FxKind::KERNELS {
            let mut plain = Fx::new(kind, &config).expect("a kernel kind");
            let mut probed = Fx::new(kind, &config).expect("a kernel kind");
            for id in 0..=1_024 {
                if kind.params().iter().all(|param| param.id.0 != id) {
                    probed.set_param(ParamId(id), 1.0);
                }
            }
            let mut expected = input.clone();
            let mut actual = input.clone();
            plain.process(&mut [expected.as_mut_slice()]);
            probed.process(&mut [actual.as_mut_slice()]);
            assert_eq!(actual, expected, "{}", kind.name());
        }
    }
}
