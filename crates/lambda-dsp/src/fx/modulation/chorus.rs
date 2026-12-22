//! Chorus with four models: chorus, ensemble, dimension and doubler.

use lambda_catalogue::fx::modulation::chorus::MAX_DELAY_MS;

use super::{
    DelayLine, HALF_TURN, PER_TURN, QUARTER_TURN, RandomLfo, SIXTH_TURN, Shape, THIRD_TURN,
    TWO_THIRDS_TURN, flush_chain, low_pass_pole, phase_step,
};
use crate::fx::block::{FRAMES, TURN_ERROR, fill, turn_cosine, turn_sine};
use crate::fx::pitch::mix_run;
use crate::{Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother};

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

/// The smoothed controls of each frame of a run.
#[derive(Debug)]
struct Controls {
    centre: [f64; FRAMES],
    excursion: [f64; FRAMES],
    width: [f32; FRAMES],
    pole: [f32; FRAMES],
}

/// The LFO of one voice.
#[derive(Clone, Copy, Debug)]
enum Lfo<'a> {
    Triangle,
    Sine,
    /// The glide between two random targets.
    Random(&'a RandomLfo),
}

impl Lfo<'_> {
    /// The value in -1..=1 at `phase`, as the spec computes it.
    fn exact(self, phase: u32) -> f64 {
        match self {
            Self::Triangle => Shape::Triangle.value(phase),
            Self::Sine => Shape::Sine.value(phase),
            Self::Random(random) => random.value(RandomLfo::rise(phase)),
        }
    }

    /// Writes the value of each frame, with a phase of `phase` in frame 0
    /// and `step` more in each next one. Returns the largest error.
    fn fill(self, phase: u32, step: u32, values: &mut [f64]) -> f64 {
        let phases = (0_u32..).map(|n| phase.wrapping_add(step.wrapping_mul(n)));
        let values = values.iter_mut().zip(phases);
        match self {
            Self::Triangle => {
                for (value, phase) in values {
                    *value = Shape::Triangle.value(phase);
                }
                0.0
            }
            Self::Sine => {
                for (value, phase) in values {
                    *value = turn_sine(f64::from(phase) * PER_TURN);
                }
                TURN_ERROR
            }
            Self::Random(random) => {
                for (value, phase) in values {
                    let rise = 1.0 - turn_cosine(f64::from(phase) * (0.5 * PER_TURN));
                    *value = random.value(rise);
                }
                // Two targets are at most 2 apart; the second one is for roundings.
                2.0 * TURN_ERROR
            }
        }
    }
}

impl Chorus {
    /// One voice on the line of `channel`, with its LFO `offset` ahead of
    /// the phase of the run. The samples of the run are in the line.
    fn tap(
        &self,
        channel: usize,
        lfo: Lfo,
        offset: u32,
        controls: &Controls,
        frames: usize,
    ) -> [f32; FRAMES] {
        let Controls {
            centre, excursion, ..
        } = controls;
        let phase = self.phase.wrapping_add(offset);
        let mut delays = [0.0; FRAMES];
        let error = lfo.fill(phase, self.step, &mut delays[..frames]);
        let mut largest = 0.0_f64;
        for ((delay, centre), excursion) in delays[..frames].iter_mut().zip(centre).zip(excursion) {
            *delay = centre + excursion * *delay;
            largest = largest.max(*excursion);
        }
        let exact = |n: usize| {
            let turned = (0..n).fold(phase, |phase, _| phase.wrapping_add(self.step));
            centre[n] + excursion[n] * lfo.exact(turned)
        };
        let mut out = [0.0; FRAMES];
        self.lines[channel].read_written(
            &mut delays[..frames],
            error * largest,
            exact,
            &mut out[..frames],
        );
        out
    }

    /// The model's wet signal for each channel, before width and tone.
    fn voices(&self, controls: &Controls, frames: usize) -> [[f32; FRAMES]; 2] {
        let tap = |channel, lfo, offset| self.tap(channel, lfo, offset, controls, frames);
        let mut wet = [[0.0; FRAMES]; 2];
        match self.model {
            Model::Chorus => {
                for ((channel, wet), offset) in (wet.iter_mut().enumerate())
                    .zip([0, QUARTER_TURN])
                    .take(self.channels)
                {
                    *wet = tap(channel, Lfo::Triangle, offset);
                }
            }
            Model::Ensemble => {
                for ((channel, wet), offset) in (wet.iter_mut().enumerate())
                    .zip([0, SIXTH_TURN])
                    .take(self.channels)
                {
                    for voice in ENSEMBLE_VOICES {
                        let heard = tap(channel, Lfo::Sine, offset.wrapping_add(voice));
                        for (wet, heard) in wet[..frames].iter_mut().zip(heard) {
                            *wet += ENSEMBLE_VOICE_GAIN * heard;
                        }
                    }
                }
            }
            Model::Dimension => {
                let a = tap(0, Lfo::Triangle, 0);
                let b = tap(self.channels - 1, Lfo::Triangle, HALF_TURN);
                let [left, right] = &mut wet;
                for (n, (left, right)) in left[..frames].iter_mut().zip(right).enumerate() {
                    *left = a[n] - DIMENSION_CROSS * b[n];
                    *right = b[n] - DIMENSION_CROSS * a[n];
                }
            }
            Model::Doubler => {
                for (channel, wet) in wet.iter_mut().enumerate().take(self.channels) {
                    *wet = tap(channel, Lfo::Random(&self.random[channel]), 0);
                }
            }
        }
        wet
    }

    /// Advances the smoothers, but not the mix, over `frames` frames.
    fn tick_controls(&mut self, frames: usize) -> Controls {
        let mut controls = Controls {
            centre: [0.0; FRAMES],
            excursion: [0.0; FRAMES],
            width: [0.0; FRAMES],
            pole: [0.0; FRAMES],
        };
        let mut depths = [0.0; FRAMES];
        let mut centres = [0.0; FRAMES];
        for (smoother, values) in [
            (&mut self.depth, &mut depths),
            (&mut self.delay_frames, &mut centres),
            (&mut self.width, &mut controls.width),
            (&mut self.high_cut_pole, &mut controls.pole),
        ] {
            fill(smoother, &mut values[..frames]);
        }
        for values in [&mut depths, &mut controls.width, &mut controls.pole] {
            for value in &mut values[..frames] {
                *value = value.clamp(0.0, 1.0);
            }
        }
        let most = self.model.excursion_ms() * self.frames_per_ms;
        let delays = controls.centre[..frames]
            .iter_mut()
            .zip(&mut controls.excursion);
        for (((centre, excursion), &depth), &delay) in delays.zip(&depths).zip(&centres) {
            *centre = f64::from(delay);
            *excursion = f64::from(depth * most.min(0.9 * delay));
        }
        controls
    }

    /// The frames, at most `limit`, until the LFO phase wraps.
    fn frames_to_wrap(&self, limit: usize) -> usize {
        let left = (1_u64 << 32) - u64::from(self.phase);
        usize::try_from(left.div_ceil(u64::from(self.step.max(1)))).map_or(limit, |n| n.min(limit))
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

    /// Runs in stages over at most [`FRAMES`] frames, up to the frame where
    /// the LFO wraps and the random LFOs take new targets: the controls, the
    /// voices, then the width, the tone and the mix. The lines have no
    /// feedback, so each takes the samples of the whole run before its
    /// reads.
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let total = channels[0].len();
        let mut start = 0;
        while start < total {
            let frames = self.frames_to_wrap(FRAMES.min(total - start));
            let run = start..start + frames;
            let controls = self.tick_controls(frames);
            let mut mix = [0.0; FRAMES];
            fill(&mut self.mix, &mut mix[..frames]);
            for (line, samples) in self.lines.iter_mut().zip(channels.iter()) {
                line.push(&samples[run.clone()]);
            }
            let mut wet = self.voices(&controls, frames);
            if self.channels == 2 {
                let [left, right] = &mut wet;
                for ((left, right), width) in
                    left[..frames].iter_mut().zip(right).zip(&controls.width)
                {
                    let mid = 0.5 * (*left + *right);
                    let side = 0.5 * (*left - *right);
                    (*left, *right) = (mid + width * side, mid - width * side);
                }
            }
            for ((samples, wet), tone) in channels.iter_mut().zip(&mut wet).zip(&mut self.tone) {
                let mut state = *tone;
                for (wet, pole) in wet[..frames].iter_mut().zip(&controls.pole) {
                    state = flush_chain((1.0 - pole) * *wet + pole * state);
                    *wet = state;
                }
                *tone = state;
                mix_run(&mut samples[run.clone()], wet, &mix);
            }
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a run is at most FRAMES frames"
            )]
            let turned = self.step.wrapping_mul(frames as u32);
            let phase = self.phase.wrapping_add(turned);
            // A run ends at the first wrap, and a step is far below a turn.
            if phase < self.phase {
                for random in &mut self.random {
                    random.advance();
                }
            }
            self.phase = phase;
            start = run.end;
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
