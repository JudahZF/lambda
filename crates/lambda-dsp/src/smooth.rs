//! Parameter smoothing.

use crate::SampleRate;

/// The default ramp time for parameter changes, in milliseconds.
pub const PARAM_RAMP_MS: f32 = 20.0;

/// A per-sample linear ramp from the current value to a target.
///
/// A new target starts a new ramp of the full ramp time from the current
/// value. The last step lands exactly on the target. Linear ramps end in a
/// known number of frames, so the PC kernels and the Qubit RTL can match
/// them exactly. A kernel spec says which domain (dB, linear gain, Hz) it
/// ramps in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Smoother {
    value: f32,
    target: f32,
    step: f32,
    remaining: u32,
    ramp_frames: u32,
}

impl Smoother {
    /// Makes a smoother that is settled at `value`. The ramp lasts
    /// `ramp_ms`, rounded to whole frames, at least one frame.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the value is clamped to 1..=u32::MAX first"
    )]
    pub fn new(value: f32, rate: SampleRate, ramp_ms: f32) -> Self {
        let frames = (f64::from(ramp_ms) * f64::from(rate.hz()) / 1000.0).round();
        Self {
            value,
            target: value,
            step: 0.0,
            remaining: 0,
            ramp_frames: frames.clamp(1.0, f64::from(u32::MAX)) as u32,
        }
    }

    /// Starts a ramp to `target`.
    #[allow(
        clippy::cast_precision_loss,
        reason = "ramp lengths are far below 2^24 frames"
    )]
    pub fn set_target(&mut self, target: f32) {
        self.target = target;
        self.remaining = self.ramp_frames;
        self.step = (target - self.value) / self.ramp_frames as f32;
    }

    /// Advances one frame and returns the new value.
    pub fn tick(&mut self) -> f32 {
        match self.remaining {
            0 => {}
            1 => {
                self.remaining = 0;
                self.value = self.target;
            }
            _ => {
                self.remaining -= 1;
                self.value += self.step;
            }
        }
        self.value
    }

    /// Sets the value and target to `value` with no ramp.
    pub fn jump(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.remaining = 0;
    }

    /// The current value.
    pub fn value(&self) -> f32 {
        self.value
    }

    /// The target value.
    pub fn target(&self) -> f32 {
        self.target
    }

    /// True when the value equals the target and no ramp is running.
    pub fn is_settled(&self) -> bool {
        self.remaining == 0
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "these tests check exact values")]
mod tests {
    use super::*;

    /// The ramp is linear, lasts exactly the ramp time and ends on the target.
    #[test]
    fn ramp_is_linear_and_exact() {
        // 1 ms at 48 kHz is 48 frames.
        let mut s = Smoother::new(0.0, SampleRate::Hz48000, 1.0);
        s.set_target(1.0);
        let values: Vec<f32> = (0..48).map(|_| s.tick()).collect();
        assert!((values[23] - 0.5).abs() < 1e-6);
        assert!(values[47] == 1.0);
        assert!(s.is_settled());
        assert!(s.tick() == 1.0);
    }

    /// A new target during a ramp starts a full ramp from the current value.
    #[test]
    fn retarget_starts_from_current_value() {
        let mut s = Smoother::new(0.0, SampleRate::Hz96000, 1.0);
        s.set_target(1.0);
        for _ in 0..48 {
            s.tick();
        }
        let mid = s.value();
        s.set_target(0.0);
        for _ in 0..95 {
            s.tick();
        }
        assert!(s.value() > 0.0 && s.value() < mid);
        assert!(s.tick() == 0.0);
    }
}
