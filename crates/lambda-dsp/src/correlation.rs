//! The phase correlation of a stereo signal. The contract is
//! `spec/dsp/meters.md` ("Correlation").

use crate::SampleRate;

/// The smoothing time constant, in ms.
pub const CORRELATION_MS: f64 = 300.0;

/// Below this product of the two smoothed energies (each side about
/// -100 dBFS), the correlation reads 0.
const SILENCE: f64 = 1e-20;

/// `sum(L·R) / sqrt(sum(L²)·sum(R²))`, with each sum a one-pole average of
/// time constant [`CORRELATION_MS`]. +1 is the same signal on both sides,
/// -1 is one side inverted, 0 is unrelated sides or silence. No allocation.
#[derive(Clone, Debug)]
pub struct Correlation {
    coefficient: f64,
    lr: f64,
    ll: f64,
    rr: f64,
}

impl Correlation {
    /// A meter at `rate`, at rest.
    pub fn new(rate: SampleRate) -> Self {
        Self {
            coefficient: -(-1_000.0 / (CORRELATION_MS * f64::from(rate.hz()))).exp_m1(),
            lr: 0.0,
            ll: 0.0,
            rr: 0.0,
        }
    }

    /// Adds frames. `left` and `right` have the same length.
    pub fn process(&mut self, left: &[f32], right: &[f32]) {
        let c = self.coefficient;
        for (&l, &r) in left.iter().zip(right) {
            let (l, r) = (f64::from(l), f64::from(r));
            self.lr += c * (l * r - self.lr);
            self.ll += c * (l * l - self.ll);
            self.rr += c * (r * r - self.rr);
        }
    }

    /// The correlation now, from -1 to +1.
    #[allow(clippy::cast_possible_truncation, reason = "a value from -1 to 1")]
    pub fn read(&self) -> f32 {
        let energy = self.ll * self.rr;
        if energy < SILENCE {
            return 0.0;
        }
        (self.lr / energy.sqrt()).clamp(-1.0, 1.0) as f32
    }
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss, reason = "test signals are short")]
mod tests {
    use super::*;

    fn noise(frames: usize, mut seed: u32) -> Vec<f32> {
        (0..frames)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / 8_388_608.0 - 1.0
            })
            .collect()
    }

    /// The spec's checks: L = R reads +1, L = -R reads -1, two independent
    /// noise sources read near 0, and silence reads 0.
    #[test]
    fn correlation_of_equal_inverted_and_unrelated_sides() {
        let rate = SampleRate::Hz48000;
        let left = noise(48_000, 1);
        let inverted: Vec<f32> = left.iter().map(|x| -x).collect();
        let other = noise(48_000, 2);
        for (right, expected, tolerance) in [
            (&left, 1.0, 1e-6),
            (&inverted, -1.0, 1e-6),
            (&other, 0.0, 0.1),
        ] {
            let mut meter = Correlation::new(rate);
            meter.process(&left, right);
            let value = meter.read();
            assert!(
                (value - expected).abs() <= tolerance,
                "{value} vs {expected}"
            );
        }
        let mut silent = Correlation::new(rate);
        let silence = vec![0.0; 4_800];
        silent.process(&silence, &silence);
        assert!(silent.read().abs() < f32::EPSILON);
    }
}
