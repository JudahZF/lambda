//! A rotary speaker: a horn and a drum. See `spec/dsp/rotary.md`.
//!
//! A 4th-order Linkwitz-Riley crossover splits the mono input. Each band
//! feeds a rotor. A rotor turns with first-order inertia and gives each mic
//! an amplitude modulation and a Doppler delay. Two mics sit at the spread
//! angle; mono output is their mean.

use std::cell::Cell;
use std::f64::consts::{SQRT_2, TAU};

use lambda_catalogue::fx::rotary::SPEEDS;

use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, flush_subnormal,
};

use super::block::{FRAMES, TURN_ERROR, fill, read_within, turn_cosine};
use super::eq::{Coefficients, Design, FilterState, tangent};
use super::pitch::{mix_run, mono_input};

const CROSSOVER_HZ: f32 = 800.0;

/// The largest error of a facing cosine against the sum of products of the
/// spec from libm's sines: that of the cosine, and room for the roundings of
/// the products and of the angle.
const FACING_ERROR: f64 = 2.0 * TURN_ERROR;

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
/// 96 kHz, needs 128 and the frames of one run.
const LINE_FRAMES: usize = 256;

/// The Doppler line of a rotor.
#[derive(Debug)]
struct DopplerLine {
    buffer: [f32; LINE_FRAMES],
    newest: usize,
    /// The clamp of `pitch::DelayLine` for a line of this length.
    max_delay: f64,
}

impl DopplerLine {
    #[allow(
        clippy::cast_precision_loss,
        reason = "the length is at most LINE_FRAMES"
    )]
    fn new(max_delay_frames: usize) -> Self {
        let len = (max_delay_frames + 3).next_power_of_two();
        debug_assert!(len + FRAMES <= LINE_FRAMES, "{len}");
        Self {
            buffer: [0.0; LINE_FRAMES],
            newest: 0,
            max_delay: (len - 3) as f64,
        }
    }

    fn push(&mut self, samples: &[f32]) {
        for &sample in samples {
            self.newest = (self.newest + 1) % LINE_FRAMES;
            self.buffer[self.newest] = flush_subnormal(sample);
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
    line: DopplerLine,
}

impl Rotor {
    fn target_hz(&self) -> f64 {
        self.model.rates_hz[self.speed]
    }

    /// Writes the samples at one mic for a run whose samples are in the
    /// line. `facing` holds the cosine of the angle between the rotor and
    /// the mic of each frame, within [`FACING_ERROR`]; `exact(n)` gives it for
    /// frame `n` without an error.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the modulation is in 0..=1"
    )]
    fn mic(
        &self,
        facing: &[f64],
        exact: impl Fn(usize) -> f64,
        frames_per_ms: f64,
        out: &mut [f32; FRAMES],
    ) {
        let model = self.model;
        let away = |facing: f64| 0.5 * (1.0 - facing);
        let delay = |facing: f64| {
            let delay = (model.base_delay_ms + model.doppler_ms * away(facing)) * frames_per_ms;
            delay.clamp(1.0, self.line.max_delay)
        };
        let gain = |facing: f64| 1.0 - model.am_depth * away(facing) as f32;

        let mut delays = [0.0; FRAMES];
        let mut gains = [0.0; FRAMES];
        let mut certain = true;
        for ((delay_out, gain_out), &facing) in delays.iter_mut().zip(&mut gains).zip(facing) {
            *delay_out = delay(facing);
            *gain_out = gain(facing - FACING_ERROR);
            certain &= gain_out.to_bits() == gain(facing + FACING_ERROR).to_bits();
        }
        if !certain {
            for (n, gain_out) in gains[..facing.len()].iter_mut().enumerate() {
                if gain_out.to_bits() != gain(facing[n] + FACING_ERROR).to_bits() {
                    *gain_out = gain(exact(n));
                }
            }
        }
        // The error of the facing, and the roundings of `delay` twice.
        let delay_error = 0.5 * model.doppler_ms * frames_per_ms * FACING_ERROR
            + 4.0 * f64::EPSILON * self.line.max_delay;
        let origin = (self.line.newest + 1).wrapping_sub(facing.len());
        read_within(
            &self.line.buffer,
            origin,
            &delays[..facing.len()],
            delay_error,
            |n| delay(exact(n)),
            out,
        );
        for (out, gain) in out[..facing.len()].iter_mut().zip(&gains) {
            *out *= gain;
        }
    }

    fn reset(&mut self) {
        self.rate_hz = self.target_hz();
        self.phase = self.model.start_phase;
        self.line.clear();
    }
}

/// Advances the speed and angle of two rotors by `frames` frames and writes
/// the new angles of each, in turns. The rotors are lanes of one loop.
fn turn(rotors: [&mut Rotor; 2], rate_hz: f64, frames: usize, phases: &mut [[f64; FRAMES]; 2]) {
    let targets = rotors.each_ref().map(|rotor| rotor.target_hz());
    let steps = rotors.each_ref().map(|rotor| [rotor.accel, rotor.brake]);
    // The state stays in locals, out of memory, for the run.
    let mut speeds = rotors.each_ref().map(|rotor| rotor.rate_hz);
    let mut angles = rotors.each_ref().map(|rotor| rotor.phase);
    // A speed that a frame does not change stays for the run.
    let next_speeds = |speeds: [f64; 2]| -> [f64; 2] {
        std::array::from_fn(|i| {
            let [accel, brake] = steps[i];
            let step = if targets[i] > speeds[i] { accel } else { brake };
            let speed = speeds[i] + step * (targets[i] - speeds[i]);
            if speed.abs() < 1e-20 { 0.0 } else { speed }
        })
    };
    let steady = next_speeds(speeds).map(f64::to_bits) == speeds.map(f64::to_bits);
    let mut moves = speeds.map(|speed| speed / rate_hz);
    let [first, second] = phases;
    for (first, second) in first[..frames].iter_mut().zip(second) {
        if !steady {
            speeds = next_speeds(speeds);
            moves = speeds.map(|speed| speed / rate_hz);
        }
        for (i, phase) in [first, second].into_iter().enumerate() {
            // The phase is in 0..1 and the step is not negative and far
            // below one turn, so `next - next.floor()` is this, with no
            // libm call.
            let next = angles[i] + moves[i];
            angles[i] = if next >= 1.0 { next - 1.0 } else { next };
            *phase = angles[i];
        }
    }
    for ((rotor, speed), angle) in rotors.into_iter().zip(speeds).zip(angles) {
        (rotor.rate_hz, rotor.phase) = (speed, angle);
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

    /// Splits `input` into its low and high bands.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; filter state stays f64"
    )]
    fn split(&mut self, input: &[f32], low: &mut [f32], high: &mut [f32]) {
        // The states stay in locals, out of memory, for the run.
        let ([mut low0, mut low1], [mut high0, mut high1]) = (self.low, self.high);
        for ((&input, low), high) in input.iter().zip(low).zip(high) {
            let x = f64::from(input);
            *low = low1.tick_lone(low0.tick_lone(x, self.low_pass), self.low_pass) as f32;
            *high = high1.tick_lone(high0.tick_lone(x, self.high_pass), self.high_pass) as f32;
        }
        (self.low, self.high) = ([low0, low1], [high0, high1]);
    }

    fn reset(&mut self) {
        self.low = [FilterState::default(); 2];
        self.high = [FilterState::default(); 2];
    }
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
    mix: Smoother,
}

/// `[cos, sin]` of `turns`, from libm.
fn angle(turns: f64) -> [f64; 2] {
    let (sin, cos) = (TAU * turns).sin_cos();
    [cos, sin]
}

/// Half the mic spread angle in turns: `TAU` times it has the bits of
/// `TAU * 0.25 * spread`, as a quarter is a power of two.
fn half_spread_turns(spread: f32) -> f64 {
    0.25 * f64::from(spread.clamp(0.0, 1.0))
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

    /// Runs in stages over at most [`FRAMES`] frames: the smoothers and
    /// rotors, which do not hear the audio, the crossover, the four mic
    /// reads and the mix. The Doppler lines have no feedback, so each takes
    /// the samples of the whole run before its reads.
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let total = channels[0].len();
        for start in (0..total).step_by(FRAMES) {
            let frames = FRAMES.min(total - start);
            let mut mix = [0.0; FRAMES];
            fill(&mut self.mix, &mut mix[..frames]);
            let mut balance = [0.0; FRAMES];
            fill(&mut self.balance, &mut balance[..frames]);
            let mut spreads = [0.0; FRAMES];
            fill(&mut self.spread, &mut spreads[..frames]);

            let mut input = [0.0; FRAMES];
            mono_input(channels, self.stereo, start, &mut input[..frames]);
            let (mut low, mut high) = ([0.0; FRAMES], [0.0; FRAMES]);
            self.crossover
                .split(&input[..frames], &mut low[..frames], &mut high[..frames]);
            self.horn.line.push(&high[..frames]);
            self.drum.line.push(&low[..frames]);

            let mut phases = [[0.0; FRAMES]; 2];
            turn(
                [&mut self.horn, &mut self.drum],
                self.rate_hz,
                frames,
                &mut phases,
            );
            let mut wet = [[0.0; FRAMES]; 2];
            // The horn is quieter at a negative balance, the drum at a
            // positive one.
            for ((rotor, side), phases) in [(&self.horn, 1.0), (&self.drum, -1.0)]
                .into_iter()
                .zip(&phases)
            {
                // The left mic is at -spread/2, the right mic at +spread/2.
                for (wet, mic) in wet.iter_mut().zip([-1.0, 1.0]) {
                    // `cos(phase - mic * spread / 2)`. The cosine is even and
                    // repeats every turn, which brings both sides to 0..=1.
                    let mut facing = [0.0; FRAMES];
                    let turns = if mic < 0.0 { 1.0 } else { 0.0 };
                    for ((facing, phase), &spread) in
                        facing[..frames].iter_mut().zip(phases).zip(&spreads)
                    {
                        let angle = phase - mic * half_spread_turns(spread);
                        *facing = turn_cosine((angle - turns).abs());
                    }
                    // A stopped rotor asks for the same facing again.
                    let last = Cell::new(None);
                    let exact = |n: usize| {
                        let key = (phases[n].to_bits(), spreads[n].to_bits());
                        if let Some((asked, facing)) = last.get()
                            && asked == key
                        {
                            return facing;
                        }
                        let ([cos, sin], [c, s]) =
                            (angle(phases[n]), angle(half_spread_turns(spreads[n])));
                        let facing = cos * c + mic * (sin * s);
                        last.set(Some((key, facing)));
                        facing
                    };
                    let mut heard = [0.0; FRAMES];
                    rotor.mic(&facing[..frames], exact, self.frames_per_ms, &mut heard);
                    for ((wet, heard), balance) in
                        wet[..frames].iter_mut().zip(&heard).zip(&balance)
                    {
                        *wet += (1.0 + side * balance.clamp(-1.0, 1.0)).min(1.0) * heard;
                    }
                }
            }

            if !self.stereo {
                let [left, right] = &mut wet;
                for (left, right) in left[..frames].iter_mut().zip(right) {
                    *left = 0.5 * (*left + *right);
                }
            }
            for (samples, wet) in channels.iter_mut().zip(&wet) {
                mix_run(&mut samples[start..start + frames], wet, &mix);
            }
        }
    }

    fn reset(&mut self) {
        self.crossover.reset();
        self.horn.reset();
        self.drum.reset();
        self.balance.jump(self.balance.target());
        self.spread.jump(self.spread.target());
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
                    let (mut low, mut high) = ([0.0], [0.0]);
                    crossover.split(&[x], &mut low, &mut high);
                    let ([low], [high]) = (low, high);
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
