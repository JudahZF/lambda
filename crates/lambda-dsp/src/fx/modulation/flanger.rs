//! Flanger with soft, vintage and through-zero models.

use lambda_catalogue::fx::modulation::flanger::MAX_MANUAL_MS;

use super::{DelayLine, Shape, low_pass_pole, mix, phase_offset, phase_step};
use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, flush_subnormal,
};

/// The largest sweep of any model, in ms.
const MAX_SWEEP_MS: f32 = 5.0;
/// The low-pass cutoff in the soft model's feedback path, in Hz.
const SOFT_DAMPING_HZ: f32 = 2_500.0;
const MAX_FEEDBACK: f32 = 0.95;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Model {
    Soft,
    Vintage,
    ThroughZero,
}

impl Model {
    fn from_param(value: f32) -> Self {
        match value {
            0.0 => Self::Soft,
            2.0 => Self::ThroughZero,
            _ => Self::Vintage,
        }
    }

    /// The sweep at depth 100%, in ms. Soft and vintage sweep up from the
    /// manual delay by this much. Through-zero sweeps this much either side
    /// of its reference tap.
    fn sweep_ms(self) -> f32 {
        match self {
            Self::Soft => 4.0,
            Self::Vintage => MAX_SWEEP_MS,
            Self::ThroughZero => 2.0,
        }
    }
}

/// A feedback flanger. The through-zero model compares a swept tap with a
/// fixed reference tap, so its notches sweep through zero delay.
#[derive(Debug)]
pub struct Flanger {
    rate: SampleRate,
    frames_per_ms: f32,
    model: Model,
    shape: Shape,
    /// The swept line, with feedback.
    swept: [DelayLine; 2],
    /// The reference line of the through-zero model: the dry input only.
    reference: [DelayLine; 2],
    damping_pole: f32,
    damping: [f32; 2],
    phase: u32,
    step: u32,
    depth: Smoother,
    manual_frames: Smoother,
    feedback: Smoother,
    stereo_phase_deg: Smoother,
    mix: Smoother,
}

/// The smoothed controls of one frame.
#[derive(Clone, Copy, Debug)]
struct Controls {
    manual: f32,
    feedback: f32,
    offset: u32,
    wet_fraction: f32,
    sweep: f64,
}

impl Flanger {
    /// Advances the smoothers by one frame.
    fn tick_controls(&mut self) -> Controls {
        let depth = self.depth.tick().clamp(0.0, 1.0);
        Controls {
            manual: self.manual_frames.tick(),
            feedback: self.feedback.tick().clamp(-MAX_FEEDBACK, MAX_FEEDBACK),
            offset: phase_offset(self.stereo_phase_deg.tick()),
            wet_fraction: self.mix.tick().clamp(0.0, 1.0),
            sweep: f64::from(depth * self.model.sweep_ms() * self.frames_per_ms),
        }
    }

    fn settled(&self) -> bool {
        [
            &self.depth,
            &self.manual_frames,
            &self.feedback,
            &self.stereo_phase_deg,
            &self.mix,
        ]
        .iter()
        .all(|smoother| smoother.is_settled())
    }

    /// Runs one frame with `controls`.
    fn frame(&mut self, channels: &mut [&mut [f32]], frame: usize, controls: Controls) {
        let Controls {
            manual,
            feedback,
            offset,
            wet_fraction,
            sweep,
        } = controls;
        let sweep_ms = self.model.sweep_ms();
        for (channel, samples) in channels.iter_mut().enumerate() {
            let phase = if channel == 0 {
                self.phase
            } else {
                self.phase.wrapping_add(offset)
            };
            let value = self.shape.value(phase);
            let (swept, wet) = if self.model == Model::ThroughZero {
                let centre = f64::from(manual + sweep_ms * self.frames_per_ms);
                let swept = self.swept[channel].read(centre + sweep * value);
                let reference = self.reference[channel].read(centre);
                (swept, 0.5 * (reference - swept))
            } else {
                let delay = f64::from(manual) + sweep * 0.5 * (1.0 + value);
                let swept = self.swept[channel].read(delay);
                (swept, swept)
            };
            self.damping[channel] = flush_subnormal(
                (1.0 - self.damping_pole) * swept + self.damping_pole * self.damping[channel],
            );
            let returned = if self.model == Model::Soft {
                self.damping[channel]
            } else {
                swept
            };
            let dry = samples[frame];
            samples[frame] = mix(dry, wet, wet_fraction);
            self.swept[channel].push(&[dry + feedback * returned]);
            self.reference[channel].push(&[dry]);
        }
        self.phase = self.phase.wrapping_add(self.step);
    }
}

impl Kernel for Flanger {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::modulation::flanger::FLANGER_PARAMS;

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "rates in kHz are 48 or 96, exact in f32"
    )]
    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let frames_per_ms = (rate.hz() / 1_000) as f32;
        let line = || DelayLine::new(MAX_MANUAL_MS + MAX_SWEEP_MS, rate);
        Self {
            rate,
            frames_per_ms,
            model: Model::Vintage,
            shape: Shape::Triangle,
            swept: [line(), line()],
            reference: [line(), line()],
            damping_pole: low_pass_pole(SOFT_DAMPING_HZ, rate),
            damping: [0.0; 2],
            phase: 0,
            step: phase_step(0.25, rate),
            depth: Smoother::new(0.7, rate, PARAM_RAMP_MS),
            manual_frames: Smoother::new(frames_per_ms, rate, PARAM_RAMP_MS),
            feedback: Smoother::new(0.5, rate, PARAM_RAMP_MS),
            stereo_phase_deg: Smoother::new(90.0, rate, PARAM_RAMP_MS),
            mix: Smoother::new(0.5, rate, PARAM_RAMP_MS),
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.model = Model::from_param(value),
            2 => self.step = phase_step(value, self.rate),
            3 => self.depth.set_target(value / 100.0),
            4 => self.manual_frames.set_target(value * self.frames_per_ms),
            5 => self.feedback.set_target(value / 100.0),
            6 => self.stereo_phase_deg.set_target(value),
            7 => self.mix.set_target(value / 100.0),
            8 => self.shape = Shape::from_param(value),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let frames = channels[0].len();
        let mut start = 0;
        while start < frames {
            let controls = self.tick_controls();
            // Settled smoothers give the same value on every tick, so one
            // set of controls serves the rest of the block.
            let end = if self.settled() { frames } else { start + 1 };
            for frame in start..end {
                self.frame(channels, frame, controls);
            }
            start = end;
        }
    }

    fn reset(&mut self) {
        for line in self.swept.iter_mut().chain(&mut self.reference) {
            line.clear();
        }
        self.damping = [0.0; 2];
        self.phase = 0;
        for smoother in [
            &mut self.depth,
            &mut self.manual_frames,
            &mut self.feedback,
            &mut self.stereo_phase_deg,
            &mut self.mix,
        ] {
            smoother.jump(smoother.target());
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::float_cmp,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "tests check exact values and use small frame counts"
)]
mod tests {
    use super::super::testing::{awkward_input, make, noise, render, rms, same_bits, sine};
    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width};

    /// At depth 0 the flanger is a fixed comb: with a 1 ms manual delay,
    /// mix 50% and no feedback, 500 Hz and 1500 Hz cancel and 1 kHz passes.
    #[test]
    fn rest_comb_notches_and_through_zero_null() {
        for rate in SampleRate::ALL {
            let frames = rate.hz() as usize / 10;
            let warm = frames / 2;
            for model in [0.0, 1.0] {
                let params = [(1, model), (3, 0.0), (4, 1.0), (5, 0.0), (7, 50.0)];
                for (frequency, gain) in [(500.0, 0.0), (1_000.0, 1.0), (1_500.0, 0.0)] {
                    let mut flanger: Flanger = make(rate, Width::Mono, &params);
                    let input = sine(rate, 1, frequency, 0.5, frames);
                    let mut audio = input.clone();
                    render(&mut flanger, &mut audio, MAX_BLOCK_FRAMES);
                    let ratio = rms(&audio[0][warm..]) / rms(&input[0][warm..]);
                    assert!(
                        (ratio - gain).abs() < 1e-5,
                        "{rate:?} {frequency} Hz: {ratio}"
                    );
                }
            }
            // Through-zero at depth 0: the swept and reference taps meet.
            let params = [(1, 2.0), (3, 0.0), (5, 0.0), (7, 100.0)];
            let mut flanger: Flanger = make(rate, Width::Stereo, &params);
            let mut audio = awkward_input(2, 4_000);
            render(&mut flanger, &mut audio, 77);
            assert!(audio.iter().flatten().all(|&sample| sample == 0.0));
        }
    }

    #[test]
    fn zero_mix_is_bit_exact_dry() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                for model in [0.0, 1.0, 2.0] {
                    let params = [(1, model), (3, 100.0), (5, 95.0), (7, 0.0)];
                    let mut flanger: Flanger = make(rate, width, &params);
                    let input = awkward_input(width.channels(), 4_000);
                    let mut audio = input.clone();
                    render(&mut flanger, &mut audio, 61);
                    assert!(
                        same_bits(&audio, &input),
                        "{rate:?} {width:?} model {model}"
                    );
                }
            }
        }
    }

    /// With equal input on both sides, the right output is the left output
    /// shifted by the stereo phase: half an LFO period at 180 degrees.
    #[test]
    fn stereo_phase_offsets_the_right_lfo() {
        for rate in SampleRate::ALL {
            for shape in [0.0, 1.0] {
                let period = (rate.hz() / 2) as usize;
                let params = [(2, 2.0), (3, 100.0), (5, 0.0), (6, 180.0), (8, shape)];
                let mut flanger: Flanger = make(rate, Width::Stereo, &params);
                let mut audio = sine(rate, 2, 1_000.0, 0.5, period * 2);
                render(&mut flanger, &mut audio, MAX_BLOCK_FRAMES);
                let half = period / 2;
                for n in half..period {
                    assert!(
                        (audio[1][n] - audio[0][n + half]).abs() < 1e-3,
                        "{rate:?} shape {shape} frame {n}"
                    );
                }
                // The LFO period: the output repeats after one period.
                for n in half..period {
                    assert!(
                        (audio[0][n] - audio[0][n + period]).abs() < 1e-3,
                        "frame {n}"
                    );
                }
            }
        }
    }

    /// Full-scale noise at the feedback limits stays finite and bounded.
    #[test]
    fn maximum_feedback_stays_finite() {
        for rate in SampleRate::ALL {
            for model in [0.0, 1.0, 2.0] {
                for feedback in [-95.0, 95.0] {
                    for rate_hz in [0.1, 10.0] {
                        let params = [
                            (1, model),
                            (2, rate_hz),
                            (3, 100.0),
                            (4, 0.1),
                            (5, feedback),
                            (7, 100.0),
                            (8, 0.0),
                        ];
                        let mut flanger: Flanger = make(rate, Width::Stereo, &params);
                        let mut audio = noise(2, 2 * rate.hz() as usize);
                        render(&mut flanger, &mut audio, MAX_BLOCK_FRAMES);
                        let peak = audio.iter().flatten().fold(0.0_f32, |m, x| m.max(x.abs()));
                        assert!(
                            peak.is_finite() && peak < 100.0,
                            "model {model} fb {feedback} {rate_hz} Hz: {peak}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn block_splits_and_reset_do_not_change_audio() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut one: Flanger = make(rate, width, &[(2, 3.0)]);
                let mut many: Flanger = make(rate, width, &[(2, 3.0)]);
                for segment in 0..6 {
                    let params: &[(u16, f32)] = match segment {
                        1 => &[(1, 0.0), (4, 5.0), (5, -80.0), (6, 0.0)],
                        2 => &[(1, 2.0), (8, 0.0), (7, 100.0), (3, 30.0)],
                        3 => &[(2, 10.0), (5, 95.0), (6, 180.0)],
                        _ => &[],
                    };
                    for &(id, value) in params {
                        one.set_param(ParamId(id), value);
                        many.set_param(ParamId(id), value);
                    }
                    let input = sine(
                        rate,
                        width.channels(),
                        330.0 + 100.0 * f64::from(segment),
                        0.3,
                        1_500,
                    );
                    let mut expected = input.clone();
                    let mut actual = input;
                    render(&mut one, &mut expected, 1);
                    render(&mut many, &mut actual, 113);
                    assert_eq!(actual, expected, "{rate:?} {width:?} segment {segment}");
                }
                many.reset();
                let mut fresh: Flanger = make(
                    rate,
                    width,
                    &[
                        (1, 2.0),
                        (2, 10.0),
                        (3, 30.0),
                        (4, 5.0),
                        (5, 95.0),
                        (6, 180.0),
                        (7, 100.0),
                        (8, 0.0),
                    ],
                );
                let input = sine(rate, width.channels(), 500.0, 0.3, 3_000);
                let mut expected = input.clone();
                let mut actual = input;
                render(&mut fresh, &mut expected, 64);
                render(&mut many, &mut actual, 64);
                assert_eq!(actual, expected, "{rate:?} {width:?} reset");
            }
        }
    }
}
