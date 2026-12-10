//! A rotary speaker: a horn and a drum. See `spec/dsp/rotary.md`.
//!
//! A 4th-order Linkwitz-Riley crossover splits the mono input. Each band
//! feeds a rotor. A rotor turns with first-order inertia and gives each mic
//! an amplitude modulation and a Doppler delay. Two mics sit at the spread
//! angle; mono output is their mean.

use std::f64::consts::{SQRT_2, TAU};

use lambda_catalogue::fx::rotary::SPEEDS;

use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, flush_subnormal,
};

use super::eq::{Coefficients, Design, FilterState, tangent};
use super::pitch::hermite;

const CROSSOVER_HZ: f32 = 800.0;

/// The fixed facts of one rotor.
#[derive(Debug)]
struct RotorModel {
    /// Rotation rate for Slow, Fast and Stop, in hertz.
    rates_hz: [f64; 3],
    /// Gain loss when the rotor points away from a mic: gain is `1 - depth`.
    am_depth: f32,
    /// Doppler delay when the rotor points at a mic, in ms.
    base_delay_ms: f64,
    /// Extra Doppler delay when the rotor points away from a mic, in ms.
    doppler_ms: f64,
    /// The rotor angle after reset, in turns.
    start_phase: f64,
}

const HORN: RotorModel = RotorModel {
    rates_hz: [0.8, 6.7, 0.0],
    am_depth: 0.6,
    base_delay_ms: 0.5,
    doppler_ms: 0.8,
    start_phase: 0.0,
};

const DRUM: RotorModel = RotorModel {
    rates_hz: [0.7, 5.9, 0.0],
    am_depth: 0.3,
    base_delay_ms: 0.5,
    doppler_ms: 0.3,
    start_phase: 0.25,
};

/// The inertia step for a time constant: `1 - exp(-1 / (tau * Fs))`.
fn inertia(time_ms: f32, rate_hz: f64) -> f64 {
    1.0 - (-1_000.0 / (f64::from(time_ms) * rate_hz)).exp()
}

/// The ring length of a Doppler line: the longest line, the horn's at
/// 96 kHz, needs 128.
const LINE_FRAMES: usize = 128;

/// The Doppler line of a rotor: `pitch::DelayLine` with the same pushes,
/// reads and clamp, in a fixed ring. A larger ring holds the same sample
/// at each delay that the clamp lets a read reach.
#[derive(Debug)]
struct DopplerLine {
    buffer: [f32; LINE_FRAMES],
    newest: usize,
    /// The clamp of `pitch::DelayLine::read` for a line of this length.
    max_delay: f64,
}

impl DopplerLine {
    #[allow(
        clippy::cast_precision_loss,
        reason = "the length is at most LINE_FRAMES"
    )]
    fn new(max_delay_frames: usize) -> Self {
        let len = (max_delay_frames + 3).next_power_of_two();
        debug_assert!(len <= LINE_FRAMES, "{len}");
        Self {
            buffer: [0.0; LINE_FRAMES],
            newest: 0,
            max_delay: (len - 3) as f64,
        }
    }

    fn push(&mut self, sample: f32) {
        self.newest = (self.newest + 1) % LINE_FRAMES;
        self.buffer[self.newest] = flush_subnormal(sample);
    }

    fn at(&self, delay: usize) -> f32 {
        self.buffer[self.newest.wrapping_sub(delay) % LINE_FRAMES]
    }

    /// Reads `delay_frames` before the newest sample, as
    /// `pitch::DelayLine::read` does.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the clamped delay is in 1..LINE_FRAMES"
    )]
    fn read(&self, delay_frames: f64) -> f32 {
        let delay = delay_frames.clamp(1.0, self.max_delay);
        // The delay is positive, so the cast is its floor, with no libm call.
        let whole = delay as u32;
        let fraction = (delay - f64::from(whole)) as f32;
        let whole = whole as usize;
        let x0 = self.at(whole);
        if fraction == 0.0 {
            x0
        } else {
            let points = [
                self.at(whole - 1),
                x0,
                self.at(whole + 1),
                self.at(whole + 2),
            ];
            hermite(points, fraction)
        }
    }

    fn clear(&mut self) {
        self.buffer = [0.0; LINE_FRAMES];
        self.newest = 0;
    }
}

/// One rotor: its speed, angle and Doppler line.
#[derive(Debug)]
struct Rotor {
    model: &'static RotorModel,
    speed: usize,
    accel: f64,
    brake: f64,
    rate_hz: f64,
    phase: f64,
    /// `[cos, sin]` of the angle at the bits of `angle_phase`: a stopped
    /// rotor keeps its angle.
    angle: [f64; 2],
    angle_phase: u64,
    line: DopplerLine,
}

impl Rotor {
    fn target_hz(&self) -> f64 {
        self.model.rates_hz[self.speed]
    }

    /// Advances the speed and angle by one frame and returns `[cos, sin]`
    /// of the new angle.
    fn turn(&mut self, rate_hz: f64) -> [f64; 2] {
        let target = self.target_hz();
        let step = if target > self.rate_hz {
            self.accel
        } else {
            self.brake
        };
        self.rate_hz += step * (target - self.rate_hz);
        if self.rate_hz.abs() < 1e-20 {
            self.rate_hz = 0.0;
        }
        // The phase is in 0..1 and the step is not negative and far below
        // one turn, so `next - next.floor()` is this, with no libm call.
        let next = self.phase + self.rate_hz / rate_hz;
        self.phase = if next >= 1.0 { next - 1.0 } else { next };
        if self.phase.to_bits() != self.angle_phase {
            let (sin, cos) = (TAU * self.phase).sin_cos();
            self.angle = [cos, sin];
            self.angle_phase = self.phase.to_bits();
        }
        self.angle
    }

    /// The sample at one mic. `facing` is the cosine of the angle between
    /// the rotor and the mic.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the modulation is in 0..=1"
    )]
    fn mic(&self, facing: f64, frames_per_ms: f64) -> f32 {
        let away = 0.5 * (1.0 - facing);
        let delay = (self.model.base_delay_ms + self.model.doppler_ms * away) * frames_per_ms;
        let gain = 1.0 - self.model.am_depth * away as f32;
        gain * self.line.read(delay)
    }

    fn reset(&mut self) {
        self.rate_hz = self.target_hz();
        self.phase = self.model.start_phase;
        self.line.clear();
    }
}

/// A 4th-order Linkwitz-Riley split: two Butterworth sections per band.
#[derive(Debug)]
struct Crossover {
    low_pass: Coefficients,
    high_pass: Coefficients,
    low: [FilterState; 2],
    high: [FilterState; 2],
}

impl Crossover {
    fn new(rate_hz: f64) -> Self {
        let g = tangent(CROSSOVER_HZ, rate_hz);
        Self {
            low_pass: Design::hp_lp(g, SQRT_2, 1.0).into(),
            high_pass: Design::hp_lp(g, SQRT_2, 0.0).into(),
            low: [FilterState::default(); 2],
            high: [FilterState::default(); 2],
        }
    }

    /// Splits one sample into `[low, high]`.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; filter state stays f64"
    )]
    fn split(&mut self, input: f32) -> [f32; 2] {
        let input = f64::from(input);
        let low = self.low[0].tick(input, self.low_pass);
        let low = self.low[1].tick(low, self.low_pass);
        let high = self.high[0].tick(input, self.high_pass);
        let high = self.high[1].tick(high, self.high_pass);
        [flush_subnormal(low as f32), flush_subnormal(high as f32)]
    }

    fn reset(&mut self) {
        self.low = [FilterState::default(); 2];
        self.high = [FilterState::default(); 2];
    }
}

/// The frames of one chunk of `Rotary::process`.
const CHUNK_FRAMES: usize = 64;

/// The values of one frame that do not depend on the audio.
#[derive(Clone, Copy, Debug, Default)]
struct Controls {
    mix: f32,
    /// The horn and drum gains.
    gains: [f32; 2],
    half_spread: [f64; 2],
    /// `[cos, sin]` of the horn and the drum angle.
    angles: [[f64; 2]; 2],
}

/// A rotary speaker with a horn and a drum rotor.
#[derive(Debug)]
pub struct Rotary {
    stereo: bool,
    rate_hz: f64,
    frames_per_ms: f64,
    crossover: Crossover,
    horn: Rotor,
    drum: Rotor,
    balance: Smoother,
    spread: Smoother,
    /// `[cos, sin]` of half the mic spread angle.
    half_spread: [f64; 2],
    mix: Smoother,
}

impl Rotary {
    fn update_spread(&mut self) {
        let (sin, cos) = (TAU * 0.25 * f64::from(self.spread.value().clamp(0.0, 1.0))).sin_cos();
        self.half_spread = [cos, sin];
    }
}

impl Kernel for Rotary {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::rotary::ROTARY_PARAMS;

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the Doppler line holds a few hundred frames"
    )]
    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let rate_hz = f64::from(rate.hz());
        let frames_per_ms = rate_hz / 1_000.0;
        let rotor = |model: &'static RotorModel| Rotor {
            model,
            speed: 0,
            accel: 0.0,
            brake: 0.0,
            rate_hz: 0.0,
            phase: 0.0,
            angle: [1.0, 0.0],
            angle_phase: 0.0_f64.to_bits(),
            line: DopplerLine::new(
                ((model.base_delay_ms + model.doppler_ms) * frames_per_ms).ceil() as usize,
            ),
        };
        let mut rotary = Self {
            stereo: config.width().channels() == 2,
            rate_hz,
            frames_per_ms,
            crossover: Crossover::new(rate_hz),
            horn: rotor(&HORN),
            drum: rotor(&DRUM),
            balance: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            spread: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            half_spread: [1.0, 0.0],
            mix: Smoother::new(0.0, rate, PARAM_RAMP_MS),
        };
        for param in Self::PARAMS {
            rotary.set_param(param.id, param.default);
        }
        rotary.reset();
        rotary
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a choice value is a whole number in 0..=2"
    )]
    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.mix.set_target(value / 100.0),
            2 => {
                let speed = (value as usize).min(SPEEDS.len() - 1);
                self.horn.speed = speed;
                self.drum.speed = speed;
            }
            3 => self.horn.accel = inertia(value, self.rate_hz),
            4 => self.horn.brake = inertia(value, self.rate_hz),
            5 => self.drum.accel = inertia(value, self.rate_hz),
            6 => self.drum.brake = inertia(value, self.rate_hz),
            7 => self.balance.set_target(value / 100.0),
            8 => self.spread.set_target(value / 100.0),
            _ => {}
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "mic facing cosines are in -1..=1"
    )]
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        // Each chunk runs in two loops. The first advances everything that
        // does not hear the audio (smoothers, rotors) and makes all the libm
        // calls; the second runs the audio with no call. Each part keeps its
        // own order of updates, so the output is the same.
        let frames = channels[0].len();
        let mut controls = [Controls::default(); CHUNK_FRAMES];
        for start in (0..frames).step_by(CHUNK_FRAMES) {
            let end = (start + CHUNK_FRAMES).min(frames);
            for control in &mut controls[..end - start] {
                let mix = self.mix.tick().clamp(0.0, 1.0);
                let balance = self.balance.tick().clamp(-1.0, 1.0);
                if !self.spread.is_settled() {
                    self.spread.tick();
                    self.update_spread();
                }
                *control = Controls {
                    mix,
                    gains: [(1.0 + balance).min(1.0), (1.0 - balance).min(1.0)],
                    half_spread: self.half_spread,
                    angles: [self.horn.turn(self.rate_hz), self.drum.turn(self.rate_hz)],
                };
            }
            for (frame, control) in (start..end).zip(&controls) {
                let input = if self.stereo {
                    0.5 * (channels[0][frame] + channels[1][frame])
                } else {
                    channels[0][frame]
                };
                let [low, high] = self.crossover.split(input);
                self.horn.line.push(high);
                self.drum.line.push(low);
                let [c, s] = control.half_spread;
                let mut wet = [0.0; 2];
                for ((rotor, gain), [cos, sin]) in [&self.horn, &self.drum]
                    .into_iter()
                    .zip(control.gains)
                    .zip(control.angles)
                {
                    // The left mic is at -spread/2, the right mic at +spread/2.
                    wet[0] += gain * rotor.mic(cos * c - sin * s, self.frames_per_ms);
                    wet[1] += gain * rotor.mic(cos * c + sin * s, self.frames_per_ms);
                }
                if !self.stereo {
                    wet[0] = 0.5 * (wet[0] + wet[1]);
                }
                for (channel, samples) in channels.iter_mut().enumerate() {
                    let dry = samples[frame];
                    if control.mix > 0.0 {
                        samples[frame] = (1.0 - control.mix) * dry + control.mix * wet[channel];
                    }
                }
            }
        }
    }

    fn reset(&mut self) {
        self.crossover.reset();
        self.horn.reset();
        self.drum.reset();
        self.balance.jump(self.balance.target());
        self.spread.jump(self.spread.target());
        self.update_spread();
        self.mix.jump(self.mix.target());
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "test signals have bounded frame counts and some checks are exact"
)]
mod tests {
    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width};

    fn make(rate: SampleRate, width: Width, changes: &[(u16, f32)]) -> Rotary {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid test config");
        let mut rotary = Rotary::new(&config);
        for &(id, value) in changes {
            rotary.set_param(ParamId(id), value);
        }
        rotary.reset();
        rotary
    }

    fn render(kernel: &mut Rotary, audio: &mut [Vec<f32>], block_frames: usize) {
        let frames = audio[0].len();
        for start in (0..frames).step_by(block_frames) {
            let end = (start + block_frames).min(frames);
            let mut channels: Vec<&mut [f32]> =
                audio.iter_mut().map(|ch| &mut ch[start..end]).collect();
            kernel.process(&mut channels);
        }
    }

    fn run_silence(kernel: &mut Rotary, frames: usize) {
        let mut audio = vec![vec![0.0; frames]];
        render(kernel, &mut audio, MAX_BLOCK_FRAMES);
    }

    #[test]
    fn rotors_settle_at_the_rates_of_each_speed() {
        for rate in SampleRate::ALL {
            // Short inertia, so every rotor settles within one second.
            let mut rotary = make(
                rate,
                Width::Mono,
                &[(3, 20.0), (4, 20.0), (5, 40.0), (6, 40.0)],
            );
            for (speed, horn, drum) in [(1.0, 6.7, 5.9), (0.0, 0.8, 0.7), (2.0, 0.0, 0.0)] {
                rotary.set_param(ParamId(2), speed);
                run_silence(&mut rotary, rate.hz() as usize);
                for (rotor, expected) in [(&rotary.horn, horn), (&rotary.drum, drum)] {
                    assert!((rotor.rate_hz - expected).abs() < 1e-9, "{rate:?} {speed}");
                }
                // One more second turns each rotor by its rate in turns.
                let before = [rotary.horn.phase, rotary.drum.phase];
                run_silence(&mut rotary, rate.hz() as usize);
                for (rotor, start, expected) in [
                    (&rotary.horn, before[0], horn),
                    (&rotary.drum, before[1], drum),
                ] {
                    let turned = (rotor.phase - start).rem_euclid(1.0);
                    let expected = f64::rem_euclid(expected, 1.0);
                    assert!((turned - expected).abs() < 1e-6, "{rate:?} {speed}");
                }
            }
        }
    }

    #[test]
    fn speed_changes_follow_the_four_time_constants() {
        for rate in SampleRate::ALL {
            let mut rotary = make(rate, Width::Mono, &[]);
            let cases = [
                // (speed, time constant ms of horn, of drum)
                (1.0, 160.0, 4_000.0),
                (0.0, 320.0, 1_400.0),
            ];
            for (speed, horn_ms, drum_ms) in cases {
                rotary.reset();
                let starts = [rotary.horn.rate_hz, rotary.drum.rate_hz];
                rotary.set_param(ParamId(2), speed);
                let targets = [rotary.horn.target_hz(), rotary.drum.target_hz()];
                let horn_frames = (horn_ms / 1_000.0 * f64::from(rate.hz())).round() as usize;
                let drum_frames = (drum_ms / 1_000.0 * f64::from(rate.hz())).round() as usize;
                run_silence(&mut rotary, horn_frames);
                let horn = (rotary.horn.rate_hz - starts[0]) / (targets[0] - starts[0]);
                run_silence(&mut rotary, drum_frames - horn_frames);
                let drum = (rotary.drum.rate_hz - starts[1]) / (targets[1] - starts[1]);
                let expected = 1.0 - (-1.0_f64).exp();
                assert!(
                    (horn - expected).abs() < 1e-6,
                    "{rate:?} horn {speed}: {horn}"
                );
                assert!(
                    (drum - expected).abs() < 1e-6,
                    "{rate:?} drum {speed}: {drum}"
                );
            }
        }
    }

    #[test]
    fn stop_brakes_both_rotors_to_rest() {
        let rate = SampleRate::Hz48000;
        let mut rotary = make(rate, Width::Mono, &[(2, 1.0), (4, 10.0), (6, 10.0)]);
        rotary.set_param(ParamId(2), 2.0);
        run_silence(&mut rotary, rate.hz() as usize);
        let phases = [rotary.horn.phase, rotary.drum.phase];
        run_silence(&mut rotary, 1_000);
        assert_eq!(rotary.horn.rate_hz, 0.0);
        assert_eq!(rotary.drum.rate_hz, 0.0);
        assert_eq!([rotary.horn.phase, rotary.drum.phase], phases);
    }

    #[test]
    fn crossover_bands_sum_flat_and_meet_at_minus_six_db() {
        for rate in SampleRate::ALL {
            for frequency in [40.0, 200.0, 800.0, 3_000.0, 15_000.0] {
                let mut crossover = Crossover::new(f64::from(rate.hz()));
                let frames = rate.hz() as usize / 2;
                let measure = frames / 2;
                let mut power = [0.0_f64; 4];
                for n in 0..frames {
                    let x = (TAU * frequency * n as f64 / f64::from(rate.hz())).sin() as f32;
                    let [low, high] = crossover.split(x);
                    if n >= frames - measure {
                        for (sum, value) in power.iter_mut().zip([x, low, high, low + high]) {
                            *sum += f64::from(value).powi(2);
                        }
                    }
                }
                let db = |p: f64| 10.0 * (p / power[0]).log10();
                assert!(
                    db(power[3]).abs() < 0.01,
                    "{rate:?} {frequency} Hz sum {}",
                    db(power[3])
                );
                if frequency == 800.0 {
                    assert!((db(power[1]) + 6.02).abs() < 0.05);
                    assert!((db(power[2]) + 6.02).abs() < 0.05);
                }
            }
        }
    }

    #[test]
    fn drum_modulation_repeats_at_the_drum_rate() {
        for rate in SampleRate::ALL {
            // Drum only, both mics together, constant input: the output is
            // the drum gain curve.
            let mut rotary = make(rate, Width::Mono, &[(2, 1.0), (7, -100.0), (8, 0.0)]);
            let frames = rate.hz() as usize;
            let mut audio = vec![vec![0.5; frames]];
            render(&mut rotary, &mut audio, 256);
            let settled = &audio[0][rate.hz() as usize / 10..];
            // Time the rising crossings of the curve midpoint, where it is steep.
            let crossings: Vec<usize> = (1..settled.len())
                .filter(|&n| settled[n - 1] < 0.425 && settled[n] >= 0.425)
                .collect();
            let period = f64::from(rate.hz()) / 5.9;
            assert!(crossings.len() >= 4);
            for pair in crossings.windows(2) {
                assert!(
                    ((pair[1] - pair[0]) as f64 - period).abs() <= 2.0,
                    "{rate:?}"
                );
            }
            let high = settled.iter().copied().fold(f32::MIN, f32::max);
            let low = settled.iter().copied().fold(f32::MAX, f32::min);
            assert!(
                (high - 0.5).abs() < 1e-4 && (low - 0.35).abs() < 1e-4,
                "{low}..{high}"
            );
        }
    }

    #[test]
    fn mono_output_is_the_mean_of_the_two_mics() {
        for rate in SampleRate::ALL {
            let changes = [(2, 1.0), (8, 100.0)];
            let input: Vec<f32> = (0..4_000).map(|n| (n as f32 * 0.13).sin() * 0.5).collect();
            let mut mono = make(rate, Width::Mono, &changes);
            let mut stereo = make(rate, Width::Stereo, &changes);
            let mut one = vec![input.clone()];
            let mut two = vec![input.clone(), input];
            render(&mut mono, &mut one, 128);
            render(&mut stereo, &mut two, 128);
            for n in 0..4_000 {
                assert_eq!(one[0][n], 0.5 * (two[0][n] + two[1][n]));
            }
            assert!(two[0] != two[1], "the spread mics differ");
        }
    }

    #[test]
    fn zero_mix_is_exactly_dry() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut rotary = make(rate, width, &[(1, 0.0), (2, 1.0)]);
                let mut audio: Vec<Vec<f32>> = (0..width.channels())
                    .map(|ch| {
                        (0..2_000)
                            .map(|n| ((n + ch * 3) as f32 * 0.2).sin())
                            .collect()
                    })
                    .collect();
                audio[0][0] = -0.0;
                audio[0][1] = 1e-40;
                let original = audio.clone();
                render(&mut rotary, &mut audio, 100);
                assert!(
                    audio
                        .iter()
                        .flatten()
                        .zip(original.iter().flatten())
                        .all(|(a, b)| a.to_bits() == b.to_bits())
                );
            }
        }
    }

    #[test]
    fn block_splits_do_not_change_the_output() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut one = make(rate, width, &[]);
                let mut many = make(rate, width, &[]);
                for segment in 0..5_usize {
                    let changes: &[(u16, f32)] = match segment {
                        1 => &[(2, 1.0), (8, 100.0), (7, 40.0)],
                        2 => &[(2, 2.0), (1, 60.0), (3, 10.0)],
                        3 => &[(2, 0.0), (7, -100.0), (8, 0.0)],
                        _ => &[],
                    };
                    for &(id, value) in changes {
                        one.set_param(ParamId(id), value);
                        many.set_param(ParamId(id), value);
                    }
                    let input: Vec<Vec<f32>> = (0..width.channels())
                        .map(|ch| {
                            (0..1_501)
                                .map(|n| ((n + segment * 1_501 + ch * 5) as f32 * 0.09).sin() * 0.3)
                                .collect()
                        })
                        .collect();
                    let mut expected = input.clone();
                    let mut actual = input;
                    render(&mut one, &mut expected, 1);
                    render(&mut many, &mut actual, 433);
                    assert_eq!(actual, expected, "{rate:?} {width:?} segment {segment}");
                }
            }
        }
    }

    #[test]
    fn loud_noise_at_every_extreme_stays_finite_and_bounded() {
        for rate in SampleRate::ALL {
            for changes in [
                [(2, 1.0), (7, 100.0), (8, 100.0)],
                [(2, 1.0), (7, -100.0), (8, 0.0)],
                [(2, 2.0), (7, 0.0), (8, 50.0)],
            ] {
                let mut rotary = make(rate, Width::Stereo, &changes);
                let mut seed = 0x2545_F491_u32;
                for _ in 0..(3 * rate.hz() as usize / 1_024) {
                    let mut audio: Vec<Vec<f32>> = (0..2)
                        .map(|_| {
                            (0..1_024)
                                .map(|_| {
                                    seed ^= seed << 13;
                                    seed ^= seed >> 17;
                                    seed ^= seed << 5;
                                    (f64::from(seed) / f64::from(u32::MAX) * 2.0 - 1.0) as f32
                                })
                                .collect()
                        })
                        .collect();
                    render(&mut rotary, &mut audio, 1_024);
                    // Each band is below 2 in peak; two bands, gains at most 1.
                    assert!(
                        audio
                            .iter()
                            .flatten()
                            .all(|x| x.is_finite() && x.abs() < 8.0)
                    );
                }
            }
        }
    }

    #[test]
    fn reset_clears_audio_and_settles_the_rotors() {
        for rate in SampleRate::ALL {
            let mut dirty = make(rate, Width::Stereo, &[]);
            let mut noise = vec![vec![0.5; 4_096]; 2];
            render(&mut dirty, &mut noise, 512);
            let mut clean = make(rate, Width::Stereo, &[]);
            for kernel in [&mut dirty, &mut clean] {
                for (id, value) in [(2, 1.0), (7, 30.0), (8, 80.0), (1, 70.0)] {
                    kernel.set_param(ParamId(id), value);
                }
                kernel.reset();
            }
            assert_eq!(dirty.horn.rate_hz, 6.7);
            let mut actual = vec![vec![0.0; 4_096]; 2];
            actual[0][0] = 1.0;
            let mut expected = actual.clone();
            render(&mut dirty, &mut actual, 77);
            render(&mut clean, &mut expected, 1_024);
            assert_eq!(actual, expected);
        }
    }
}
