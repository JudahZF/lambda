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
    #[inline]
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

    /// The frames that tick before the one that settles the ramp; `None`
    /// when no ramp runs.
    pub(crate) fn frames_before_settling(&self) -> Option<u32> {
        self.remaining.checked_sub(1)
    }

    /// True when the value equals the target and no ramp is running.
    pub fn is_settled(&self) -> bool {
        self.remaining == 0
    }
}

/// A switch between discrete states (an input side, a polarity) that
/// crossfades over the 5 ms tap crossfade of the alignment delay
/// (`spec/dsp/base.md`, "Engine switches"), with its queue rule: a request
/// during a fade waits, and the next fade starts on the frame after the
/// current one ends. No allocation.
#[derive(Clone, Copy, Debug)]
pub struct Crossfade<T> {
    current: T,
    destination: T,
    requested: T,
    elapsed: u32,
    frames: u32,
}

/// One frame of a [`Crossfade`]: the state that plays, or two states and
/// the share `alpha` of the second.
#[derive(Clone, Copy, Debug)]
pub enum Blend<T> {
    /// No fade runs.
    Settled(T),
    /// A fade between two states.
    Fade {
        /// The state that fades out.
        from: T,
        /// The state that fades in.
        to: T,
        /// The share of `to`, in `(0, 1)`.
        alpha: f64,
    },
}

impl<T: Copy + PartialEq> Crossfade<T> {
    /// A switch settled at `value`, with the 5 ms tap crossfade.
    pub fn new(value: T, rate: SampleRate) -> Self {
        Self::with_ms(value, rate, crate::base::DELAY_CROSSFADE_MS)
    }

    /// A switch settled at `value`, with a crossfade of `fade_ms`.
    pub fn with_ms(value: T, rate: SampleRate, fade_ms: f32) -> Self {
        let frames = crate::base::ramp_frames(rate, fade_ms).max(1);
        Self {
            current: value,
            destination: value,
            requested: value,
            elapsed: frames,
            frames,
        }
    }

    /// Requests a state. A fade to it starts on the next frame, or after
    /// the fade that runs.
    pub fn set(&mut self, value: T) {
        self.requested = value;
    }

    /// The state of every next frame while no request comes. `None` while
    /// a fade runs or waits.
    #[inline]
    pub fn settled(&self) -> Option<T> {
        (self.elapsed == self.frames && self.requested == self.current).then_some(self.current)
    }

    /// Ends any fade and settles on the last requested state.
    pub fn settle(&mut self) {
        self.current = self.requested;
        self.destination = self.requested;
        self.elapsed = self.frames;
    }

    /// Advances one frame.
    #[inline]
    pub fn advance(&mut self) -> Blend<T> {
        if self.elapsed == self.frames && self.requested != self.current {
            self.destination = self.requested;
            self.elapsed = 0;
        }
        if self.elapsed == self.frames {
            return Blend::Settled(self.current);
        }
        self.elapsed += 1;
        if self.elapsed == self.frames {
            self.current = self.destination;
            return Blend::Settled(self.current);
        }
        Blend::Fade {
            from: self.current,
            to: self.destination,
            alpha: f64::from(self.elapsed) / f64::from(self.frames),
        }
    }
}

impl<T: Copy> Blend<T> {
    /// The sample of this frame: `read` of the settled state, unchanged, or
    /// `F(round_f32(u + (v - u) * alpha))` of the two states, in `f64`.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio samples use f32 precision"
    )]
    #[inline]
    pub fn mix(self, mut read: impl FnMut(T) -> f32) -> f32 {
        match self {
            Self::Settled(state) => read(state),
            Self::Fade { from, to, alpha } => {
                let old = f64::from(read(from));
                let new = f64::from(read(to));
                crate::flush_subnormal((old + (new - old) * alpha) as f32)
            }
        }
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
