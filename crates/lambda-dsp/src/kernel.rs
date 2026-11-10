//! The kernel contract and the types that configure a kernel.

use std::fmt;

use crate::{MeterDesc, ParamDesc, ParamId};

/// The largest block that the engine gives to a kernel, in frames.
pub const MAX_BLOCK_FRAMES: usize = 1024;

/// A system sample rate. Lambda runs at 48 kHz or 96 kHz only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SampleRate {
    /// 48 000 Hz.
    Hz48000,
    /// 96 000 Hz.
    Hz96000,
}

impl SampleRate {
    /// Every supported rate, lowest first.
    pub const ALL: [Self; 2] = [Self::Hz48000, Self::Hz96000];

    /// The rate in hertz.
    pub const fn hz(self) -> u32 {
        match self {
            Self::Hz48000 => 48_000,
            Self::Hz96000 => 96_000,
        }
    }
}

/// A rate in hertz that Lambda does not support.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnsupportedRate(pub u32);

impl fmt::Display for UnsupportedRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unsupported sample rate {} Hz", self.0)
    }
}

impl std::error::Error for UnsupportedRate {}

impl TryFrom<u32> for SampleRate {
    type Error = UnsupportedRate;

    fn try_from(hz: u32) -> Result<Self, Self::Error> {
        Self::ALL
            .into_iter()
            .find(|rate| rate.hz() == hz)
            .ok_or(UnsupportedRate(hz))
    }
}

/// The channel count of a strip, bus or FX instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Width {
    /// One channel.
    Mono,
    /// Two channels: left, then right.
    Stereo,
}

impl Width {
    /// Both widths, mono first.
    pub const ALL: [Self; 2] = [Self::Mono, Self::Stereo];

    /// The number of planar channels.
    pub const fn channels(self) -> usize {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
        }
    }
}

/// The fixed settings of one kernel instance.
///
/// A value of this type is always valid: `max_frames` is in
/// `1..=MAX_BLOCK_FRAMES`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KernelConfig {
    rate: SampleRate,
    width: Width,
    max_frames: usize,
}

impl KernelConfig {
    /// Makes a config. Returns `None` if `max_frames` is not in
    /// `1..=MAX_BLOCK_FRAMES`.
    pub const fn new(rate: SampleRate, width: Width, max_frames: usize) -> Option<Self> {
        if max_frames == 0 || max_frames > MAX_BLOCK_FRAMES {
            return None;
        }
        Some(Self {
            rate,
            width,
            max_frames,
        })
    }

    /// The sample rate.
    pub const fn rate(&self) -> SampleRate {
        self.rate
    }

    /// The channel width. `process` gets this many channels.
    pub const fn width(&self) -> Width {
        self.width
    }

    /// The largest block that `process` gets, in frames.
    pub const fn max_frames(&self) -> usize {
        self.max_frames
    }
}

/// One DSP kernel: the state and processing of one FX instance or base
/// strip.
///
/// The engine stores kernels in [`crate::Fx`], an enum over the concrete
/// kernel types, not as `Box<dyn Kernel>`. The FX set is closed (each kind
/// has a wire code), so an enum gives exhaustive matches, static dispatch,
/// no extra heap object per instance, and lets this trait have associated
/// constants.
///
/// # Real-time rules
///
/// `new` may allocate. `set_param`, `process`, `process_keyed`, `reset`,
/// `gain_reduction_db` and `meters` run on a DSP worker: they must not allocate, free,
/// lock, do I/O or block, and must not panic on valid input. Keep all state
/// free of subnormal numbers (see [`crate::flush_subnormal`]).
pub trait Kernel: Send + fmt::Debug {
    /// The parameter descriptors. IDs are unique and stable within the kind.
    const PARAMS: &'static [ParamDesc];

    /// The meter values that [`Kernel::meters`] gives, in that order. IDs
    /// are unique and stable within the kind. At most
    /// [`MAX_METERS`](crate::MAX_METERS).
    const METERS: &'static [MeterDesc] = &[];

    /// The latency that the kernel adds, in frames. It is fixed for the kind
    /// and rate and does not depend on parameter values.
    fn latency(rate: SampleRate) -> u32;

    /// Makes an instance with every parameter at its default, in the reset
    /// state. All memory is allocated here.
    fn new(config: &KernelConfig) -> Self;

    /// Sets the target value of one parameter. The kernel smooths the change
    /// where that is audible.
    ///
    /// The caller passes a value inside the descriptor range. Toggle and
    /// choice values are whole numbers. The kernel ignores an unknown `id`.
    fn set_param(&mut self, id: ParamId, value: f32);

    /// Processes one block in place.
    ///
    /// `channels` holds `width.channels()` planar slices of equal length, in
    /// `1..=max_frames` frames.
    fn process(&mut self, channels: &mut [&mut [f32]]);

    /// Processes one block in place with a side-chain key, and writes the
    /// key after the key filter to `listen` (`spec/dsp/dynamics.md`,
    /// "External key").
    ///
    /// `key` holds 1 or 2 read-only key channels with the frames of
    /// `channels`, or is `None`: the kernel then keys from its own input,
    /// bit-identical to [`Kernel::process`]. `listen`, if given, holds 2
    /// channels with those frames; the kernel writes one per key channel.
    /// A kind that takes no key ([`crate::FxKind::takes_key`]) keeps this
    /// default: it ignores the key and writes no listen.
    fn process_keyed(
        &mut self,
        channels: &mut [&mut [f32]],
        _key: Option<&[&[f32]]>,
        _listen: Option<&mut [&mut [f32]]>,
    ) {
        self.process(channels);
    }

    /// Clears all signal state (filter histories, envelopes, delay lines).
    /// Parameter values stay, and smoothers jump to their targets.
    fn reset(&mut self);

    /// The largest gain reduction in the last block, in dB, as a positive
    /// number: 6.0 means 6 dB of attenuation. Used for meters.
    fn gain_reduction_db(&self) -> f32 {
        0.0
    }

    /// Writes the meter values of the last block into `values`, one per
    /// entry of [`Kernel::METERS`], in that order and in its units. Leaves
    /// other entries unchanged. It does not change the kernel state.
    fn meters(&self, _values: &mut [f32]) {}
}

/// Test helpers for kernel modules.
#[cfg(test)]
pub(crate) mod testing {
    use super::{Kernel, KernelConfig, MAX_BLOCK_FRAMES, SampleRate, Width};

    /// Checks that a kernel at its defaults returns its input unchanged, at
    /// both rates and widths. Use it for kernels that must be transparent
    /// by default.
    pub(crate) fn assert_passes_through<K: Kernel>() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES)
                    .expect("MAX_BLOCK_FRAMES is a valid block size");
                let mut kernel = K::new(&config);
                let input: Vec<f32> = std::iter::successors(Some(0.0_f32), |x| Some(x + 0.01))
                    .take(MAX_BLOCK_FRAMES)
                    .map(|x| x.sin() * 0.5)
                    .collect();
                let mut left = input.clone();
                let mut right = input.clone();
                let mut both = [left.as_mut_slice(), right.as_mut_slice()];
                kernel.process(&mut both[..width.channels()]);
                assert_eq!(left, input, "{rate:?} {width:?} left");
                assert_eq!(right, input, "{rate:?} {width:?} right");
            }
        }
    }
}
