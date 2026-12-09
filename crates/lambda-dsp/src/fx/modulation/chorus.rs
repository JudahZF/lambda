//! Chorus with four models: chorus, ensemble, dimension and doubler.

use lambda_catalogue::fx::modulation::chorus::MAX_DELAY_MS;

use super::{
    DelayLine, HALF_TURN, QUARTER_TURN, RandomLfo, SIXTH_TURN, Shape, THIRD_TURN, TWO_THIRDS_TURN,
    low_pass_pole, mix, phase_step,
};
use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, flush_subnormal,
};

/// The largest excursion of any model, in ms.
const MAX_EXCURSION_MS: f32 = 4.0;
/// The gain of each of the three ensemble voices.
const ENSEMBLE_VOICE_GAIN: f32 = 0.4;
/// The cross-feed of the dimension model: each side subtracts this much of
/// the other voice.
const DIMENSION_CROSS: f32 = 0.5;
/// The LFO phase of each ensemble voice.
const ENSEMBLE_VOICES: [u32; 3] = [0, THIRD_TURN, TWO_THIRDS_TURN];
/// The xorshift32 seeds of the doubler's left and right random LFOs.
const DOUBLER_SEEDS: [u32; 2] = [0x2545_F491, 0x9E37_79B9];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Model {
    Chorus,
    Ensemble,
    Dimension,
    Doubler,
}

impl Model {
    fn from_param(value: f32) -> Self {
        match value {
            1.0 => Self::Ensemble,
            2.0 => Self::Dimension,
            3.0 => Self::Doubler,
            _ => Self::Chorus,
        }
    }

    /// The delay excursion at depth 100%, in ms.
    fn excursion_ms(self) -> f32 {
        match self {
            Self::Chorus => 3.0,
            Self::Ensemble => MAX_EXCURSION_MS,
            Self::Dimension => 1.0,
            Self::Doubler => 2.0,
        }
    }
}

/// A modulated-delay chorus. Models: a one-voice chorus, a three-voice
/// ensemble, an anti-phase dimension widener and a random-drift doubler.
#[derive(Debug)]
pub struct Chorus {
    rate: SampleRate,
    channels: usize,
    frames_per_ms: f32,
    model: Model,
    lines: [DelayLine; 2],
    phase: u32,
    step: u32,
    random: [RandomLfo; 2],
    depth: Smoother,
    delay_frames: Smoother,
    width: Smoother,
    high_cut_pole: Smoother,
    tone: [f32; 2],
    mix: Smoother,
}

/// The smoothed controls of one frame.
#[derive(Clone, Copy, Debug)]
struct Controls {
    centre: f64,
    excursion: f64,
    width: f32,
    pole: f32,
    wet_fraction: f32,
}

impl Chorus {
    /// The model's wet signal for each channel, before width and tone.
    fn voices(&self, centre: f64, excursion: f64) -> [f32; 2] {
        let last = self.channels - 1;
        let tap = |channel: usize, value: f64| self.lines[channel].read(centre + excursion * value);
        let mut wet = [0.0; 2];
        match self.model {
            Model::Chorus => {
                for (channel, offset) in [0, QUARTER_TURN]
                    .into_iter()
                    .enumerate()
                    .take(self.channels)
                {
                    let phase = self.phase.wrapping_add(offset);
                    wet[channel] = tap(channel, Shape::Triangle.value(phase));
                }
            }
            Model::Ensemble => {
                for (channel, offset) in [0, SIXTH_TURN].into_iter().enumerate().take(self.channels)
                {
                    let base = self.phase.wrapping_add(offset);
                    wet[channel] = ENSEMBLE_VOICES.iter().fold(0.0, |sum, &voice| {
                        let value = Shape::Sine.value(base.wrapping_add(voice));
                        sum + ENSEMBLE_VOICE_GAIN * tap(channel, value)
                    });
                }
            }
            Model::Dimension => {
                let a = tap(0, Shape::Triangle.value(self.phase));
                let b = tap(
                    last,
                    Shape::Triangle.value(self.phase.wrapping_add(HALF_TURN)),
                );
                wet = [a - DIMENSION_CROSS * b, b - DIMENSION_CROSS * a];
            }
            Model::Doubler => {
                let rise = RandomLfo::rise(self.phase);
                for (channel, wet) in wet.iter_mut().enumerate().take(self.channels) {
                    *wet = tap(channel, self.random[channel].value(rise));
                }
            }
        }
        wet
    }

    /// Advances the smoothers by one frame.
    fn tick_controls(&mut self) -> Controls {
        let depth = self.depth.tick().clamp(0.0, 1.0);
        let centre = self.delay_frames.tick();
        let width = self.width.tick().clamp(0.0, 1.0);
        let pole = self.high_cut_pole.tick().clamp(0.0, 1.0);
        let wet_fraction = self.mix.tick().clamp(0.0, 1.0);
        let limit = (self.model.excursion_ms() * self.frames_per_ms).min(0.9 * centre);
        Controls {
            centre: f64::from(centre),
            excursion: f64::from(depth * limit),
            width,
            pole,
            wet_fraction,
        }
    }

    fn settled(&self) -> bool {
        [
            &self.depth,
            &self.delay_frames,
            &self.width,
            &self.high_cut_pole,
            &self.mix,
        ]
        .iter()
        .all(|smoother| smoother.is_settled())
    }

    /// Runs one frame with `controls`.
    fn frame(&mut self, channels: &mut [&mut [f32]], frame: usize, controls: Controls) {
        let Controls {
            centre,
            excursion,
            width,
            pole,
            wet_fraction,
        } = controls;
        let mut wet = self.voices(centre, excursion);
        if self.channels == 2 {
            let mid = 0.5 * (wet[0] + wet[1]);
            let side = 0.5 * (wet[0] - wet[1]);
            wet = [mid + width * side, mid - width * side];
        }
        for (channel, samples) in channels.iter_mut().enumerate() {
            self.tone[channel] =
                flush_subnormal((1.0 - pole) * wet[channel] + pole * self.tone[channel]);
            let dry = samples[frame];
            samples[frame] = mix(dry, self.tone[channel], wet_fraction);
            self.lines[channel].push(dry);
        }
        let (phase, wrapped) = self.phase.overflowing_add(self.step);
        self.phase = phase;
        if wrapped {
            for random in &mut self.random {
                random.advance();
            }
        }
    }
}

impl Kernel for Chorus {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::modulation::chorus::CHORUS_PARAMS;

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
        let line = || DelayLine::new(MAX_DELAY_MS + MAX_EXCURSION_MS, rate);
        Self {
            rate,
            channels: config.width().channels(),
            frames_per_ms,
            model: Model::Chorus,
            lines: [line(), line()],
            phase: 0,
            step: phase_step(0.8, rate),
            random: DOUBLER_SEEDS.map(RandomLfo::new),
            depth: Smoother::new(0.5, rate, PARAM_RAMP_MS),
            delay_frames: Smoother::new(8.0 * frames_per_ms, rate, PARAM_RAMP_MS),
            width: Smoother::new(1.0, rate, PARAM_RAMP_MS),
            high_cut_pole: Smoother::new(low_pass_pole(12_000.0, rate), rate, PARAM_RAMP_MS),
            tone: [0.0; 2],
            mix: Smoother::new(0.5, rate, PARAM_RAMP_MS),
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        let rate = self.rate;
        match id.0 {
            1 => self.model = Model::from_param(value),
            2 => self.step = phase_step(value, rate),
            3 => self.depth.set_target(value / 100.0),
            4 => self.delay_frames.set_target(value * self.frames_per_ms),
            5 => self.width.set_target(value / 100.0),
            6 => self.high_cut_pole.set_target(low_pass_pole(value, rate)),
            7 => self.mix.set_target(value / 100.0),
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
        for line in &mut self.lines {
            line.clear();
        }
        for random in &mut self.random {
            random.reset();
        }
        self.phase = 0;
        self.tone = [0.0; 2];
        for smoother in [
            &mut self.depth,
            &mut self.delay_frames,
            &mut self.width,
            &mut self.high_cut_pole,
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
    use lambda_catalogue::fx::modulation::HIGH_CUT_OFF_HZ;

    use super::super::testing::{awkward_input, make, render, same_bits, sine};
    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width};

    const AT_REST: [(u16, f32); 4] = [(3, 0.0), (4, 1.0), (6, HIGH_CUT_OFF_HZ), (7, 100.0)];

    /// At depth 0 every model is a fixed delay of `delay_ms`, with the
    /// model's voice gains and cross-feed.
    #[test]
    fn rest_delay_is_exact_with_model_gains() {
        for rate in SampleRate::ALL {
            let delay = (rate.hz() / 1_000) as usize;
            for width in Width::ALL {
                // Expected [left, right] at the delay for a left impulse.
                let cases: [(f32, [f32; 2]); 4] = [
                    (0.0, [1.0, 0.0]),
                    (1.0, [1.2, 0.0]),
                    (
                        2.0,
                        if width == Width::Stereo {
                            [1.0, -0.5]
                        } else {
                            [0.5, 0.0]
                        },
                    ),
                    (3.0, [1.0, 0.0]),
                ];
                for (model, expected) in cases {
                    let mut params = AT_REST.to_vec();
                    params.push((1, model));
                    let mut chorus: Chorus = make(rate, width, &params);
                    let mut audio = vec![vec![0.0; delay * 3]; width.channels()];
                    audio[0][0] = 1.0;
                    render(&mut chorus, &mut audio, 37);
                    for (channel, audio) in audio.iter().enumerate() {
                        for (frame, &sample) in audio.iter().enumerate() {
                            let want = if frame == delay {
                                expected[channel]
                            } else {
                                0.0
                            };
                            assert!(
                                (sample - want).abs() < 1e-6,
                                "{rate:?} {width:?} model {model} ch {channel} frame {frame}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn zero_mix_is_bit_exact_dry() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                for model in 0..4_u8 {
                    let params = [(1, f32::from(model)), (3, 100.0), (2, 10.0), (7, 0.0)];
                    let mut chorus: Chorus = make(rate, width, &params);
                    let input = awkward_input(width.channels(), 4_000);
                    let mut audio = input.clone();
                    render(&mut chorus, &mut audio, 61);
                    assert!(
                        same_bits(&audio, &input),
                        "{rate:?} {width:?} model {model}"
                    );
                }
            }
        }
    }

    /// The chorus model's right LFO runs a quarter turn ahead of the left.
    /// Width 0 makes the two sides equal.
    #[test]
    fn stereo_lfo_offset_and_width() {
        for rate in SampleRate::ALL {
            let period = (rate.hz() / 2) as usize;
            let params = [(2, 2.0), (3, 100.0), (6, HIGH_CUT_OFF_HZ), (7, 100.0)];
            let mut chorus: Chorus = make(rate, Width::Stereo, &params);
            let mut audio = sine(rate, 2, 1_000.0, 0.5, period * 3);
            render(&mut chorus, &mut audio, MAX_BLOCK_FRAMES);
            let quarter = period / 4;
            for n in period..period * 2 {
                assert!(
                    (audio[1][n] - audio[0][n + quarter]).abs() < 1e-3,
                    "{rate:?} frame {n}"
                );
            }
            assert!(
                audio[0][period..]
                    .iter()
                    .zip(&audio[1][period..])
                    .any(|(l, r)| l != r)
            );

            let mut mono_wide: Chorus = make(rate, Width::Stereo, &[(5, 0.0), (1, 1.0)]);
            let mut audio = sine(rate, 2, 440.0, 0.5, 4_000);
            render(&mut mono_wide, &mut audio, 100);
            assert_eq!(audio[0], audio[1]);
        }
    }

    #[test]
    fn block_splits_and_reset_do_not_change_audio() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut one: Chorus = make(rate, width, &[(2, 3.0), (3, 80.0)]);
                let mut many: Chorus = make(rate, width, &[(2, 3.0), (3, 80.0)]);
                for segment in 0..6 {
                    let params: &[(u16, f32)] = match segment {
                        1 => &[(1, 1.0), (4, 20.0), (5, 30.0)],
                        2 => &[(1, 2.0), (6, 2_000.0), (7, 100.0)],
                        3 => &[(1, 3.0), (2, 10.0), (4, 40.0)],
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
                // Reset gives the same output as a fresh instance at the same targets.
                many.reset();
                let mut fresh: Chorus = make(
                    rate,
                    width,
                    &[
                        (1, 3.0),
                        (2, 10.0),
                        (3, 80.0),
                        (4, 40.0),
                        (5, 30.0),
                        (6, 2_000.0),
                        (7, 100.0),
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
