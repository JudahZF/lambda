//! Input gains: the gain compensation of each engine input, which the lead
//! applies to the input block before any channel reads it (architecture
//! section 8.10).
//!
//! The gains belong to the inputs, not to a plan: the lead keeps them
//! across plan swaps. They start at 1 and are lost when the runtime
//! stops.

use lambda_model::IoChannel;

/// Input gain records that may wait in the input gain ring.
pub const INPUT_GAIN_RING: usize = 256;

/// Input gain records that the lead takes from the ring in one block, at
/// most. The rest wait for the next block, so a burst cannot make the lead
/// miss its deadline.
pub const INPUT_GAINS_PER_BLOCK: usize = 64;

/// The widest compensation gain, dB, either way: a gain outside ±72 dB is
/// no compensation of a real preamp, and the engine refuses it.
pub const MAX_INPUT_GAIN_DB: f32 = 72.0;

/// [`MAX_INPUT_GAIN_DB`] as a linear gain: 10^(72/20).
const MAX_LINEAR: f32 = 3_981.071_7;

/// From which engine input frame an [`InputGain`] applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GainAt {
    /// From the first frame of the next block. Never late.
    Next,
    /// From this engine input frame: frame 0 is the first input frame of
    /// the runtime. A frame that the lead has already taken applies from
    /// the first frame of the next block, and counts as late.
    Frame(u64),
}

/// "Engine input `input` gets gain `gain` from `at`". The control thread
/// sends it to the lead ([`RuntimeLink::send_input_gain`](super::RuntimeLink::send_input_gain)).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputGain {
    /// The engine input. An input that the runtime does not have is
    /// ignored.
    pub input: IoChannel,
    /// The linear gain, 1 for none.
    pub gain: f32,
    /// The first frame at the new gain.
    pub at: GainAt,
    /// 0: a step at `at`, exact. Above 0: a linear ramp over this many
    /// frames from `at`.
    pub ramp: u32,
}

impl InputGain {
    /// True if the gain is finite and inside ±[`MAX_INPUT_GAIN_DB`]. No
    /// other record may reach the audio.
    pub fn is_sane(&self) -> bool {
        (1.0 / MAX_LINEAR..=MAX_LINEAR).contains(&self.gain)
    }
}

/// The gain of one engine input in the lead.
#[derive(Clone, Copy, Debug)]
pub(super) struct GainState {
    gain: f32,
    target: f32,
    step: f32,
    /// Frames left in the ramp; 0: no ramp.
    left: u32,
    /// The first frame of the block that is not yet processed.
    done: usize,
}

impl GainState {
    pub(super) const UNITY: Self = Self {
        gain: 1.0,
        target: 1.0,
        step: 0.0,
        left: 0,
        done: 0,
    };

    /// Applies the gain to `samples[done..to]`. At unity with no ramp the
    /// samples stay bit-exact. Real-time.
    pub(super) fn run(&mut self, samples: &mut [f32], to: usize) {
        let to = to.min(samples.len());
        let from = self.done.min(to);
        self.done = to;
        let samples = &mut samples[from..to];
        if self.left == 0 {
            #[allow(clippy::float_cmp, reason = "unity is exact: no gain to apply")]
            if self.gain != 1.0 {
                for sample in samples {
                    *sample *= self.gain;
                }
            }
            return;
        }
        for sample in samples {
            if self.left > 0 {
                self.left -= 1;
                self.gain = if self.left == 0 {
                    self.target
                } else {
                    self.gain + self.step
                };
            }
            *sample *= self.gain;
        }
    }

    /// Takes a new gain from the current frame on: a step, or a ramp.
    pub(super) fn set(&mut self, gain: f32, ramp: u32) {
        self.target = gain;
        if ramp == 0 {
            self.gain = gain;
            self.left = 0;
        } else {
            #[allow(clippy::cast_precision_loss, reason = "a ramp is short")]
            let frames = ramp as f32;
            self.step = (gain - self.gain) / frames;
            self.left = ramp;
        }
    }

    /// Starts the next block.
    pub(super) fn next_block(&mut self) {
        self.done = 0;
    }
}
