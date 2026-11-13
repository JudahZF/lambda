//! Phaser with 4, 8 or 12 first-order all-pass stages.

use std::f64::consts::PI;

use super::{SHAPES, Shape, mix, phase_offset, phase_step};
use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, Unit,
    flush_subnormal,
};

const STAGES: &[&str] = &["4", "8", "12"];
const MAX_STAGES: usize = 12;
/// The sweep at depth 100%, in octaves either side of the centre.
const SWEEP_OCTAVES: f64 = 2.0;
const MIN_BREAK_HZ: f64 = 20.0;
const MAX_BREAK_HZ: f64 = 20_000.0;
const MAX_FEEDBACK: f32 = 0.95;

/// The state of one first-order all-pass stage.
#[derive(Clone, Copy, Debug, Default)]
struct Stage {
    input: f32,
    output: f32,
}

/// A swept all-pass phaser with feedback around the stage chain.
#[derive(Debug)]
pub struct Phaser {
    rate: SampleRate,
    stage_count: usize,
    shape: Shape,
    stages: [[Stage; MAX_STAGES]; 2],
    feedback_state: [f32; 2],
    phase: u32,
    step: u32,
    depth: Smoother,
    centre_hz: Smoother,
    feedback: Smoother,
    stereo_phase_deg: Smoother,
    mix: Smoother,
}

impl Phaser {
    /// The all-pass coefficient for a break frequency of `centre_hz`
    /// shifted by `octaves`.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the coefficient is finite and in -1..1"
    )]
    fn coefficient(&self, centre_hz: f32, octaves: f64) -> f32 {
        let break_hz = (f64::from(centre_hz) * octaves.exp2()).clamp(MIN_BREAK_HZ, MAX_BREAK_HZ);
        let t = (PI * break_hz / f64::from(self.rate.hz())).tan();
        ((t - 1.0) / (t + 1.0)) as f32
    }
}

impl Kernel for Phaser {
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::choice(1, "stages", "Stages", STAGES, 0),
        ParamDesc::log(2, "rate_hz", "Rate", Unit::Hz, 0.02, 10.0, 0.5),
        ParamDesc::linear(3, "depth_percent", "Depth", Unit::Percent, 0.0, 100.0, 70.0),
        ParamDesc::log(4, "centre_hz", "Centre", Unit::Hz, 100.0, 5_000.0, 800.0),
        ParamDesc::linear(
            5,
            "feedback_percent",
            "Feedback",
            Unit::Percent,
            -95.0,
            95.0,
            30.0,
        ),
        ParamDesc::linear(
            6,
            "stereo_phase_deg",
            "Stereo phase",
            Unit::Degrees,
            0.0,
            180.0,
            90.0,
        ),
        ParamDesc::linear(7, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 50.0),
        ParamDesc::choice(8, "shape", "LFO shape", SHAPES, 0),
    ];

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        Self {
            rate,
            stage_count: 4,
            shape: Shape::Sine,
            stages: [[Stage::default(); MAX_STAGES]; 2],
            feedback_state: [0.0; 2],
            phase: 0,
            step: phase_step(0.5, rate),
            depth: Smoother::new(0.7, rate, PARAM_RAMP_MS),
            centre_hz: Smoother::new(800.0, rate, PARAM_RAMP_MS),
            feedback: Smoother::new(0.3, rate, PARAM_RAMP_MS),
            stereo_phase_deg: Smoother::new(90.0, rate, PARAM_RAMP_MS),
            mix: Smoother::new(0.5, rate, PARAM_RAMP_MS),
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => {
                self.stage_count = match value {
                    1.0 => 8,
                    2.0 => 12,
                    _ => 4,
                };
                // Unused stages restart from silence when they come back.
                for stages in &mut self.stages {
                    stages[self.stage_count..].fill(Stage::default());
                }
            }
            2 => self.step = phase_step(value, self.rate),
            3 => self.depth.set_target(value / 100.0),
            4 => self.centre_hz.set_target(value),
            5 => self.feedback.set_target(value / 100.0),
            6 => self.stereo_phase_deg.set_target(value),
            7 => self.mix.set_target(value / 100.0),
            8 => self.shape = Shape::from_param(value),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        for frame in 0..channels[0].len() {
            let depth = self.depth.tick().clamp(0.0, 1.0);
            let centre_hz = self.centre_hz.tick();
            let feedback = self.feedback.tick().clamp(-MAX_FEEDBACK, MAX_FEEDBACK);
            let offset = phase_offset(self.stereo_phase_deg.tick());
            let wet_fraction = self.mix.tick().clamp(0.0, 1.0);
            for (channel, samples) in channels.iter_mut().enumerate() {
                let phase = if channel == 0 {
                    self.phase
                } else {
                    self.phase.wrapping_add(offset)
                };
                let octaves = SWEEP_OCTAVES * f64::from(depth) * self.shape.value(phase);
                let a = self.coefficient(centre_hz, octaves);
                let dry = samples[frame];
                let mut signal = flush_subnormal(dry + feedback * self.feedback_state[channel]);
                for stage in &mut self.stages[channel][..self.stage_count] {
                    let output = flush_subnormal(a * (signal - stage.output) + stage.input);
                    stage.input = signal;
                    stage.output = output;
                    signal = output;
                }
                self.feedback_state[channel] = signal;
                samples[frame] = mix(dry, signal, wet_fraction);
            }
            self.phase = self.phase.wrapping_add(self.step);
        }
    }

    fn reset(&mut self) {
        self.stages = [[Stage::default(); MAX_STAGES]; 2];
        self.feedback_state = [0.0; 2];
        self.phase = 0;
        for smoother in [
            &mut self.depth,
            &mut self.centre_hz,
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
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "tests use small frame and stage counts"
)]
mod tests {
    use super::super::testing::{awkward_input, make, noise, render, rms, same_bits, sine};
    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width};

    /// At depth 0, with mix 50% and no feedback, the notches sit where the
    /// stage chain shifts the phase by an odd multiple of 180 degrees:
    /// `tan(pi f / Fs) = tan(pi fc / Fs) * tan((2k + 1) pi / (2 N))`.
    #[test]
    fn rest_notches_match_the_all_pass_phase() {
        for rate in SampleRate::ALL {
            let fs = f64::from(rate.hz());
            let frames = rate.hz() as usize / 5;
            let warm = frames / 2;
            for (stages, count) in [(0.0, 4_u32), (1.0, 8), (2.0, 12)] {
                let params = [(1, stages), (3, 0.0), (4, 1_000.0), (5, 0.0), (7, 50.0)];
                let t = (PI * 1_000.0 / fs).tan();
                for k in 0..count / 2 {
                    let angle = f64::from(2 * k + 1) * PI / f64::from(2 * count);
                    let notch_hz = (t * angle.tan()).atan() * fs / PI;
                    let mut phaser: Phaser = make(rate, Width::Mono, &params);
                    let input = sine(rate, 1, notch_hz, 0.5, frames);
                    let mut audio = input.clone();
                    render(&mut phaser, &mut audio, MAX_BLOCK_FRAMES);
                    let ratio = rms(&audio[0][warm..]) / rms(&input[0][warm..]);
                    assert!(
                        ratio < 1e-3,
                        "{rate:?} {count} stages, {notch_hz} Hz: {ratio}"
                    );
                }
                // Between the notches the response is not cut.
                let mut phaser: Phaser = make(rate, Width::Mono, &params);
                let input = sine(rate, 1, 30.0, 0.5, frames);
                let mut audio = input.clone();
                render(&mut phaser, &mut audio, MAX_BLOCK_FRAMES);
                assert!(rms(&audio[0][warm..]) / rms(&input[0][warm..]) > 0.9);
            }
        }
    }

    #[test]
    fn zero_mix_is_bit_exact_dry() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                for stages in [0.0, 1.0, 2.0] {
                    let params = [(1, stages), (3, 100.0), (5, 95.0), (7, 0.0)];
                    let mut phaser: Phaser = make(rate, width, &params);
                    let input = awkward_input(width.channels(), 4_000);
                    let mut audio = input.clone();
                    render(&mut phaser, &mut audio, 61);
                    assert!(same_bits(&audio, &input), "{rate:?} {width:?} {stages}");
                }
            }
        }
    }

    /// The right LFO runs the stereo phase ahead of the left, and the
    /// output repeats once per LFO period.
    #[test]
    fn stereo_phase_and_lfo_period() {
        for rate in SampleRate::ALL {
            let period = (rate.hz() / 2) as usize;
            let params = [(2, 2.0), (3, 100.0), (5, 0.0), (6, 180.0)];
            let mut phaser: Phaser = make(rate, Width::Stereo, &params);
            let mut audio = sine(rate, 2, 1_000.0, 0.5, period * 2);
            render(&mut phaser, &mut audio, MAX_BLOCK_FRAMES);
            let half = period / 2;
            for n in half..period {
                assert!(
                    (audio[1][n] - audio[0][n + half]).abs() < 1e-3,
                    "{rate:?} frame {n}"
                );
                assert!(
                    (audio[0][n] - audio[0][n + period]).abs() < 1e-3,
                    "{rate:?} frame {n}"
                );
            }
        }
    }

    /// Full-scale noise at the feedback limits stays finite and bounded.
    #[test]
    fn maximum_feedback_stays_finite() {
        for rate in SampleRate::ALL {
            for stages in [0.0, 1.0, 2.0] {
                for feedback in [-95.0, 95.0] {
                    for rate_hz in [0.1, 10.0] {
                        let params = [
                            (1, stages),
                            (2, rate_hz),
                            (3, 100.0),
                            (4, 5_000.0),
                            (5, feedback),
                            (7, 100.0),
                        ];
                        let mut phaser: Phaser = make(rate, Width::Stereo, &params);
                        let mut audio = noise(2, 2 * rate.hz() as usize);
                        render(&mut phaser, &mut audio, MAX_BLOCK_FRAMES);
                        let peak = audio.iter().flatten().fold(0.0_f32, |m, x| m.max(x.abs()));
                        assert!(
                            peak.is_finite() && peak < 100.0,
                            "{stages} fb {feedback} {rate_hz} Hz: {peak}"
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
                let mut one: Phaser = make(rate, width, &[(2, 3.0)]);
                let mut many: Phaser = make(rate, width, &[(2, 3.0)]);
                for segment in 0..6 {
                    let params: &[(u16, f32)] = match segment {
                        1 => &[(1, 2.0), (4, 3_000.0), (5, -80.0), (6, 0.0)],
                        2 => &[(1, 1.0), (8, 1.0), (7, 100.0), (3, 30.0)],
                        3 => &[(2, 10.0), (5, 95.0), (6, 180.0), (1, 2.0)],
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
                let mut fresh: Phaser = make(
                    rate,
                    width,
                    &[
                        (1, 2.0),
                        (2, 10.0),
                        (3, 30.0),
                        (4, 3_000.0),
                        (5, 95.0),
                        (6, 180.0),
                        (7, 100.0),
                        (8, 1.0),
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
