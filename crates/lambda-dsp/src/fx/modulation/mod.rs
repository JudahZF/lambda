//! The chorus, flanger and phaser kernels. See `spec/dsp/modulation.md`.
//!
//! This module holds the parts that the three kinds share: the LFO phase
//! accumulator and shapes, the cubic delay line, the one-pole low-pass and
//! the PRNG.

mod chorus;
mod flanger;
mod phaser;

pub use chorus::Chorus;
pub use flanger::Flanger;
pub use phaser::Phaser;

use std::f64::consts::{PI, TAU};

use lambda_catalogue::fx::modulation::HIGH_CUT_OFF_HZ;

use super::block::{self, FRAMES};
use crate::{SUBNORMAL_FLOOR, SampleRate, flush_subnormal};

/// One full LFO turn in phase steps: the phase is a wrapping `u32`.
const TURN: f64 = 4_294_967_296.0;
/// `1 / TURN`. A power of two, so `x * PER_TURN` has the bits of `x / TURN`.
const PER_TURN: f64 = 1.0 / TURN;
/// Fractions of a turn in phase steps, rounded to the nearest step.
const QUARTER_TURN: u32 = 0x4000_0000;
const HALF_TURN: u32 = 0x8000_0000;
const THIRD_TURN: u32 = 0x5555_5555;
const TWO_THIRDS_TURN: u32 = 0xAAAA_AAAB;
const SIXTH_TURN: u32 = 0x2AAA_AAAB;
/// The shortest delay that the cubic read accepts, in frames.
const MIN_DELAY_FRAMES: f64 = 2.0;

/// The LFO phase step per frame for `rate_hz`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "rates are at most 10 Hz, so the step is far below 2^32"
)]
fn phase_step(rate_hz: f32, rate: SampleRate) -> u32 {
    (f64::from(rate_hz) * TURN / f64::from(rate.hz())).round() as u32
}

/// A phase offset of `degrees` (0 to 180) in phase steps.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the clamped offset is in 0..=2^31"
)]
fn phase_offset(degrees: f32) -> u32 {
    let offset = f64::from(degrees.clamp(0.0, 180.0)) / 360.0 * TURN;
    // `round` without the libm call: the offset is not negative, so the
    // cast truncates to its floor, and the fraction below is exact.
    let whole = offset as u32;
    whole + u32::from(offset - f64::from(whole) >= 0.5)
}

/// The pole of a one-pole low-pass at `cutoff_hz`. The off value gives 0.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a filter pole is finite and in 0..=1"
)]
fn low_pass_pole(cutoff_hz: f32, rate: SampleRate) -> f32 {
    if cutoff_hz >= HIGH_CUT_OFF_HZ {
        0.0
    } else {
        (-TAU * f64::from(cutoff_hz) / f64::from(rate.hz())).exp() as f32
    }
}

/// [`flush_subnormal`] as a branch. The predictor learns it, so the flush
/// stays off the dependency chain of a recurrence, where a select would
/// add its latency to every sample. +0 is its own flush, so silence does
/// not take the slow path.
#[inline]
fn flush_chain(x: f32) -> f32 {
    if x.abs() < SUBNORMAL_FLOOR && x.to_bits() != 0 {
        flushed()
    } else {
        x
    }
}

/// The 0 of [`flush_chain`], out of line so that LLVM keeps the branch.
/// `black_box` stops LLVM from folding the constant back into a select.
#[cold]
#[inline(never)]
fn flushed() -> f32 {
    std::hint::black_box(0.0)
}

/// The waveform of a periodic LFO.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Sine,
    Triangle,
}

impl Shape {
    fn from_param(value: f32) -> Self {
        if value >= 1.0 {
            Self::Triangle
        } else {
            Self::Sine
        }
    }

    /// The LFO value in -1..=1 at `phase`. Both shapes are 0 and rising at
    /// phase 0, and +1 at a quarter turn.
    fn value(self, phase: u32) -> f64 {
        match self {
            Self::Sine => (TAU * (f64::from(phase) * PER_TURN)).sin(),
            // `1 - 4 * |fract(turns + 1/4) - 1/2|` in phase steps. Every
            // step of that form is an exact multiple of 2^-32 in -1..=2, so
            // this integer form has the same bits.
            Self::Triangle => {
                let distance = phase.wrapping_add(QUARTER_TURN).abs_diff(HALF_TURN);
                (f64::from(QUARTER_TURN) - f64::from(distance)) / f64::from(QUARTER_TURN)
            }
        }
    }
}

/// A smooth random LFO: a raised-cosine glide from one random target to
/// the next, one target per LFO turn. The PRNG is xorshift32.
#[derive(Debug)]
struct RandomLfo {
    seed: u32,
    state: u32,
    from: f64,
    to: f64,
}

impl RandomLfo {
    fn new(seed: u32) -> Self {
        let mut lfo = Self {
            seed,
            state: seed,
            from: 0.0,
            to: 0.0,
        };
        lfo.reset();
        lfo
    }

    /// Starts again from 0 with the first target of the seed.
    fn reset(&mut self) {
        self.state = self.seed;
        self.from = 0.0;
        self.to = self.draw();
    }

    /// The next xorshift32 value, mapped to -1..1.
    fn draw(&mut self) -> f64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        f64::from(x >> 8) / 8_388_608.0 - 1.0
    }

    /// Moves to the next target. Call it when the LFO phase wraps.
    fn advance(&mut self) {
        self.from = self.to;
        self.to = self.draw();
    }

    /// The raised cosine `1 - cos(pi * turns)` at `phase`.
    fn rise(phase: u32) -> f64 {
        1.0 - (PI * (f64::from(phase) * PER_TURN)).cos()
    }

    /// The value in -1..1 at a [`rise`](Self::rise) within the current glide.
    fn value(&self, rise: f64) -> f64 {
        self.from + (self.to - self.from) * 0.5 * rise
    }
}

/// A circular delay line with a 4-point cubic (Catmull-Rom) read.
#[derive(Debug)]
struct DelayLine {
    buffer: Vec<f32>,
    write: usize,
    max_delay: f64,
}

impl DelayLine {
    /// Makes a line that reads delays up to `max_delay_ms` at `rate`, in any
    /// of the last [`FRAMES`] frames.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "delays are at most 50 ms, so a few thousand frames"
    )]
    fn new(max_delay_ms: f32, rate: SampleRate) -> Self {
        let max_delay = f64::from(max_delay_ms) * f64::from(rate.hz()) / 1_000.0;
        Self {
            buffer: vec![0.0; (max_delay.ceil() as usize + 4 + FRAMES).next_power_of_two()],
            write: 0,
            max_delay,
        }
    }

    /// The sample pushed `age` pushes ago. Age 1 is the latest one.
    fn sample(&self, age: usize) -> f32 {
        self.buffer[self.write.wrapping_sub(age) & (self.buffer.len() - 1)]
    }

    /// Reads `delay` frames back. The delay is clamped to
    /// `MIN_DELAY_FRAMES..=max_delay`. A whole delay reads one stored
    /// sample exactly.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the clamped delay is positive and a few thousand frames"
    )]
    fn read(&self, delay: f64) -> f32 {
        let delay = delay.clamp(MIN_DELAY_FRAMES, self.max_delay);
        // The delay is positive, so the cast is its floor, with no libm call.
        let whole = delay as u32;
        let u = (delay - f64::from(whole)) as f32;
        let k = whole as usize;
        let y0 = self.sample(k);
        if u == 0.0 {
            return y0;
        }
        let ym1 = self.sample(k - 1);
        let y1 = self.sample(k + 1);
        let y2 = self.sample(k + 2);
        let c1 = 0.5 * (y1 - ym1);
        let c2 = ym1 - 2.5 * y0 + 2.0 * y1 - 0.5 * y2;
        let c3 = 0.5 * (y2 - ym1) + 1.5 * (y0 - y1);
        ((c3 * u + c2) * u + c1) * u + y0
    }

    /// Reads `out.len()` frames whose samples are the last pushes, frame `n`
    /// at `delays[n]` frames back, with the clamp and the curve of
    /// [`DelayLine::read`]. `error` is the largest error of a delay from its
    /// LFO; `exact(n)` gives the delay of frame `n` without it.
    fn read_written(
        &self,
        delays: &mut [f64],
        error: f64,
        exact: impl Fn(usize) -> f64,
        out: &mut [f32],
    ) {
        let clamp = |delay: f64| delay.clamp(MIN_DELAY_FRAMES, self.max_delay);
        for delay in &mut *delays {
            *delay = clamp(*delay);
        }
        let origin = self.write.wrapping_sub(out.len());
        if error == 0.0 {
            block::read(&self.buffer, origin, delays, out);
        } else {
            // The delay rounds a few times on its way from the LFO.
            let error = error + 4.0 * f64::EPSILON * self.max_delay;
            block::read_within(
                &self.buffer,
                origin,
                delays,
                error,
                |n| clamp(exact(n)),
                out,
            );
        }
    }

    /// Writes the newest samples, flushed, in frame order.
    fn push(&mut self, samples: &[f32]) {
        for &sample in samples {
            self.buffer[self.write] = flush_subnormal(sample);
            self.write = (self.write + 1) & (self.buffer.len() - 1);
        }
    }

    fn clear(&mut self) {
        self.buffer.fill(0.0);
        self.write = 0;
    }
}

/// The linear dry/wet mix. A wet fraction of 0 copies the dry sample, so
/// mix 0 is bit-exact dry.
fn mix(dry: f32, wet: f32, fraction: f32) -> f32 {
    if fraction <= 0.0 {
        dry
    } else {
        (1.0 - fraction) * dry + fraction * wet
    }
}

/// Test helpers for the modulation kernels.
#[cfg(test)]
#[allow(
    clippy::cast_precision_loss,
    reason = "test frame counts are far below 2^24"
)]
mod testing {
    use crate::{Kernel, KernelConfig, MAX_BLOCK_FRAMES, ParamId, SampleRate, Width};

    pub(super) fn make<K: Kernel>(rate: SampleRate, width: Width, params: &[(u16, f32)]) -> K {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid test config");
        let mut kernel = K::new(&config);
        for &(id, value) in params {
            kernel.set_param(ParamId(id), value);
        }
        kernel.reset();
        kernel
    }

    /// Processes `audio` in blocks of `block_frames`.
    pub(super) fn render<K: Kernel>(kernel: &mut K, audio: &mut [Vec<f32>], block_frames: usize) {
        let frames = audio[0].len();
        for start in (0..frames).step_by(block_frames) {
            let end = (start + block_frames).min(frames);
            let mut channels: Vec<&mut [f32]> = audio
                .iter_mut()
                .map(|channel| &mut channel[start..end])
                .collect();
            kernel.process(&mut channels);
        }
    }

    /// A sine of `frequency_hz` and peak `amplitude` on every channel.
    pub(super) fn sine(
        rate: SampleRate,
        channels: usize,
        frequency_hz: f64,
        amplitude: f64,
        frames: usize,
    ) -> Vec<Vec<f32>> {
        let channel: Vec<f32> = (0..frames)
            .map(|n| {
                let turns = (n as f64 * frequency_hz / f64::from(rate.hz())).fract();
                #[allow(clippy::cast_possible_truncation, reason = "audio is f32")]
                let sample = (amplitude * (std::f64::consts::TAU * turns).sin()) as f32;
                sample
            })
            .collect();
        vec![channel; channels]
    }

    /// Full-scale white noise from a fixed-seed LCG, independent per channel.
    pub(super) fn noise(channels: usize, frames: usize) -> Vec<Vec<f32>> {
        let mut seed = 0x1234_5678_u32;
        let mut audio = vec![vec![0.0; frames]; channels];
        for n in 0..frames {
            for channel in &mut audio {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                channel[n] = f32::from(u16::try_from(seed >> 16).unwrap_or(0)) / 32_768.0 - 1.0;
            }
        }
        audio
    }

    /// Bounded test audio with signed zero and subnormal samples at the start.
    pub(super) fn awkward_input(channels: usize, frames: usize) -> Vec<Vec<f32>> {
        let mut audio: Vec<Vec<f32>> = (0..channels)
            .map(|channel| {
                (0..frames)
                    .map(|n| ((n + channel * 29) as f32 * 0.03).sin() * 0.5)
                    .collect()
            })
            .collect();
        audio[0][..4].copy_from_slice(&[-0.0, 1e-25, -1e-25, 1e-40]);
        audio
    }

    /// True if both signals have the same bits, including signed zero.
    pub(super) fn same_bits(a: &[Vec<f32>], b: &[Vec<f32>]) -> bool {
        a.iter()
            .flatten()
            .zip(b.iter().flatten())
            .all(|(x, y)| x.to_bits() == y.to_bits())
    }

    /// The RMS of `samples`.
    pub(super) fn rms(samples: &[f32]) -> f64 {
        (samples.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "these tests check exact values")]
mod tests {
    use super::*;

    /// The phase step gives the LFO period to within the rounding of one
    /// step per frame, and the shapes start at 0, rising.
    #[test]
    fn lfo_period_start_phase_and_shapes() {
        for rate in SampleRate::ALL {
            for rate_hz in [0.02_f32, 1.0, 10.0] {
                let step = phase_step(rate_hz, rate);
                let period = f64::from(rate.hz()) / f64::from(rate_hz);
                let turns = period * f64::from(step) / TURN;
                assert!(
                    (turns - 1.0).abs() < 0.5 * period / TURN * 1.0001,
                    "{rate_hz}"
                );
            }
        }
        for shape in [Shape::Sine, Shape::Triangle] {
            assert_eq!(shape.value(0), 0.0);
            assert!(shape.value(1 << 20) > 0.0);
            assert!((shape.value(QUARTER_TURN) - 1.0).abs() < 1e-12);
            assert!(shape.value(HALF_TURN).abs() < 1e-12);
            assert!((shape.value(3 * QUARTER_TURN) + 1.0).abs() < 1e-12);
        }
        // The triangle is linear between its corners.
        assert_eq!(Shape::Triangle.value(QUARTER_TURN / 2), 0.5);
        assert_eq!(Shape::Triangle.value(HALF_TURN + QUARTER_TURN / 2), -0.5);
        assert_eq!(phase_offset(180.0), HALF_TURN);
        assert_eq!(phase_offset(90.0), QUARTER_TURN);
    }

    /// The cubic read is exact at whole delays and on a straight line.
    #[test]
    fn cubic_read_is_exact_at_whole_delays_and_on_lines() {
        let mut line = DelayLine::new(1.0, SampleRate::Hz48000);
        for n in 0..40_u8 {
            line.push(&[f32::from(n) * 0.25]);
        }
        // Age 1 holds the last push, 39 * 0.25.
        assert_eq!(line.read(2.0), 38.0 * 0.25);
        assert_eq!(line.read(10.0), 30.0 * 0.25);
        for delay in [2.25, 5.5, 17.875] {
            let expected = (40.0 - delay) * 0.25;
            #[allow(clippy::cast_possible_truncation, reason = "the test value is small")]
            let expected = expected as f32;
            assert_eq!(line.read(delay), expected, "{delay}");
        }
        // Delays below the floor read at the floor.
        assert_eq!(line.read(0.5), line.read(MIN_DELAY_FRAMES));
    }

    /// The random LFO stays in -1..1 and has no step when it wraps.
    #[test]
    fn random_lfo_is_bounded_and_continuous() {
        let mut lfo = RandomLfo::new(0x2545_F491);
        for _ in 0..1_000 {
            let end = lfo.value(RandomLfo::rise(u32::MAX));
            assert!((-1.0..1.0).contains(&end));
            lfo.advance();
            assert!((lfo.value(RandomLfo::rise(0)) - end).abs() < 1e-9);
        }
        lfo.reset();
        assert_eq!(lfo.value(RandomLfo::rise(0)), 0.0);
    }
}
