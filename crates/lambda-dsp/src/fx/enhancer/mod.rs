//! The transient shaper and bass enhancer kernels. See `spec/dsp/enhancer.md`.

mod bass;
mod transient;

pub use bass::BassEnhancer;
pub use transient::TransientShaper;

use crate::SampleRate;

/// The one-pole coefficient `1 - exp(-1 / (tau * Fs))` for a time constant
/// in milliseconds. Designed in f64, stored in f32.
#[allow(
    clippy::cast_possible_truncation,
    reason = "coefficients are designed in f64 and stored in f32"
)]
fn one_pole(time_ms: f32, rate: SampleRate) -> f32 {
    let frames = f64::from(time_ms) * f64::from(rate.hz()) / 1000.0;
    (1.0 - (-1.0 / frames).exp()) as f32
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "test signals have bounded lengths"
)]
pub(super) mod testing {
    use std::f64::consts::PI;

    use crate::{Kernel, KernelConfig, MAX_BLOCK_FRAMES, ParamId, SampleRate, Width};

    pub(crate) fn kernel<K: Kernel>(rate: SampleRate, width: Width, params: &[(u16, f32)]) -> K {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).unwrap();
        let mut kernel = K::new(&config);
        for &(id, value) in params {
            kernel.set_param(ParamId(id), value);
        }
        kernel.reset();
        kernel
    }

    /// Processes a mono signal in blocks of `block` frames.
    pub(crate) fn process_mono<K: Kernel>(kernel: &mut K, signal: &mut [f32], block: usize) {
        for chunk in signal.chunks_mut(block) {
            kernel.process(&mut [chunk]);
        }
    }

    pub(crate) fn sine(
        rate: SampleRate,
        frequency: f64,
        amplitude: f64,
        frames: usize,
    ) -> Vec<f32> {
        (0..frames)
            .map(|n| {
                (amplitude * (2.0 * PI * frequency * n as f64 / f64::from(rate.hz())).sin()) as f32
            })
            .collect()
    }

    /// The peak amplitude at `frequency`, by complex projection.
    pub(crate) fn amplitude(signal: &[f32], rate: SampleRate, frequency: f64) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (n, &value) in signal.iter().enumerate() {
            let angle = 2.0 * PI * frequency * n as f64 / f64::from(rate.hz());
            re += f64::from(value) * angle.cos();
            im += f64::from(value) * angle.sin();
        }
        2.0 * f64::hypot(re, im) / signal.len() as f64
    }

    /// Renders a stereo signal whole and in 7-frame blocks, and returns
    /// both results.
    pub(crate) fn whole_and_split<K: Kernel>(
        rate: SampleRate,
        params: &[(u16, f32)],
        left: &[f32],
        right: &[f32],
    ) -> ([Vec<f32>; 2], [Vec<f32>; 2]) {
        let render = |block: usize| {
            let mut kernel: K = kernel(rate, Width::Stereo, params);
            let mut out = [left.to_vec(), right.to_vec()];
            let [l, r] = &mut out;
            for (l, r) in l.chunks_mut(block).zip(r.chunks_mut(block)) {
                kernel.process(&mut [l, r]);
            }
            out
        };
        (render(MAX_BLOCK_FRAMES), render(7))
    }
}
