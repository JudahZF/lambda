//! The wideband de-esser kernel. See `spec/dsp/deesser.md`.

use super::dynamics::{CHUNK, KeyChunk, apply_reduction, flush_predicted, ramp};
use crate::math::{fast_gain_to_db, fast_level_db, largest};
use crate::{
    Kernel, KernelConfig, MeterDesc, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother,
};
use std::hint::cold_path;

const DETECTOR_MS: f32 = 1.0;
/// The share of the threshold power below which the band level is surely
/// below the threshold: 0.044 dB, far above the 0.000 12 dB error of
/// `fast_gain_to_db`.
const QUIET_MARGIN: f64 = 0.99;

#[derive(Clone, Copy, Debug, Default)]
struct BandState {
    z1: f32,
    z2: f32,
}

impl BandState {
    fn process(&mut self, input: f32, coefficients: BandCoefficients) -> f32 {
        let output = flush_predicted(coefficients.b0 * input + self.z1);
        self.z1 = flush_predicted(-coefficients.a1 * output + self.z2);
        self.z2 = flush_predicted(coefficients.b2 * input - coefficients.a2 * output);
        output
    }
}

#[derive(Clone, Copy, Debug)]
struct BandCoefficients {
    b0: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl BandCoefficients {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the design uses f64; the kernel stores bounded f32 coefficients"
    )]
    fn new(rate: SampleRate, frequency: f32, q: f32) -> Self {
        let omega = std::f64::consts::TAU * f64::from(frequency) / f64::from(rate.hz());
        let alpha = omega.sin() / (2.0 * f64::from(q));
        let a0 = 1.0 + alpha;
        Self {
            b0: (alpha / a0) as f32,
            b2: (-alpha / a0) as f32,
            a1: (-2.0 * omega.cos() / a0) as f32,
            a2: ((1.0 - alpha) / a0) as f32,
        }
    }
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "the exponential is computed in f64 and stored as a coefficient in 0..1"
)]
fn time_coefficient(rate: SampleRate, time_ms: f32) -> f32 {
    (-1000.0 / (f64::from(time_ms) * f64::from(rate.hz()))).exp() as f32
}

/// The reduction in dB that a band level of `level_db` asks for: the excess
/// over the threshold, at most the amount (a hard knee of ratio infinity).
fn wanted_reduction_db(level_db: f32, threshold_db: f32, amount_db: f32) -> f32 {
    (level_db - threshold_db).clamp(0.0, amount_db)
}

/// The settled static curve of a [`DeEsser`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct DeEsserCurve {
    threshold: f32,
    amount: f32,
}

impl DeEsserCurve {
    /// The output level for a band RMS level of `input_db`, both in dBFS.
    pub(crate) fn output_db(self, input_db: f32) -> f32 {
        input_db - wanted_reduction_db(input_db, self.threshold, self.amount)
    }
}

/// A linked wideband de-esser with a band-pass RMS detector.
#[derive(Debug)]
pub struct DeEsser {
    rate: SampleRate,
    frequency: Smoother,
    q: Smoother,
    threshold: Smoother,
    amount: Smoother,
    attack: Smoother,
    release: Smoother,
    coefficients: BandCoefficients,
    bands: [BandState; 2],
    power_coefficient: f32,
    attack_coefficient: f32,
    release_coefficient: f32,
    band_power: f32,
    reduction_db: f32,
    block_reduction_db: f32,
    /// The largest band power of the last block, linear.
    block_power: f32,
}

impl DeEsser {
    /// One block, keyed from `key` or from the audio. See
    /// [`Kernel::process_keyed`]. The listen output is the band-passed key.
    /// Each chunk runs in stages: the ramps and coefficients, the band
    /// filter and its power (serial), the wanted reduction, the reduction
    /// (serial) and the gain.
    fn run(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut listen: Option<&mut [&mut [f32]]>,
    ) {
        self.block_reduction_db = 0.0;
        self.block_power = 0.0;
        // With a settled threshold, a band power below `quiet` asks for no
        // reduction. A moving threshold takes the dB path on every frame.
        let quiet = if self.threshold.is_settled() {
            10.0_f64.powf(f64::from(self.threshold.value()) / 10.0) * QUIET_MARGIN
        } else {
            0.0
        };
        let settled = [&self.frequency, &self.q, &self.threshold]
            .into_iter()
            .chain([&self.amount, &self.attack, &self.release])
            .all(Smoother::is_settled);
        let frames = channels[0].len();
        for start in (0..frames).step_by(CHUNK) {
            let len = CHUNK.min(frames - start);
            if settled {
                self.run_settled(channels, key, &mut listen, start, len, quiet);
                continue;
            }
            let [mut threshold, mut amount] = [[0.0_f32; CHUNK]; 2];
            ramp(&mut self.threshold, &mut threshold[..len]);
            ramp(&mut self.amount, &mut amount[..len]);
            // The coefficients of each frame: the stored ones while their
            // ramps are settled.
            let mut band = [self.coefficients; CHUNK];
            let mut attack = [self.attack_coefficient; CHUNK];
            let mut release = [self.release_coefficient; CHUNK];
            let ramps = [&self.frequency, &self.q, &self.attack, &self.release];
            if !ramps.iter().all(|ramp| ramp.is_settled()) {
                for i in 0..len {
                    let update_band = !self.frequency.is_settled() || !self.q.is_settled();
                    let update_attack = !self.attack.is_settled();
                    let update_release = !self.release.is_settled();
                    let frequency = self.frequency.tick();
                    let q = self.q.tick();
                    let attack_ms = self.attack.tick();
                    let release_ms = self.release.tick();
                    if update_band {
                        self.coefficients = BandCoefficients::new(self.rate, frequency, q);
                    }
                    if update_attack {
                        self.attack_coefficient = time_coefficient(self.rate, attack_ms);
                    }
                    if update_release {
                        self.release_coefficient = time_coefficient(self.rate, release_ms);
                    }
                    band[i] = self.coefficients;
                    attack[i] = self.attack_coefficient;
                    release[i] = self.release_coefficient;
                }
            }
            // The band filter and the band power: frames outside, channels
            // inside, so the recurrences overlap.
            let mut keys = KeyChunk::read(channels, key, start, len);
            let mut band_power = [0.0_f32; CHUNK];
            let power_coefficient = self.power_coefficient;
            for i in 0..len {
                let mut power = 0.0_f32;
                for (samples, state) in keys.channels_mut().iter_mut().zip(&mut self.bands) {
                    samples[i] = state.process(samples[i], band[i]);
                    power = power.max(samples[i] * samples[i]);
                }
                self.band_power = flush_predicted(
                    power_coefficient * self.band_power + (1.0 - power_coefficient) * power,
                );
                band_power[i] = self.band_power;
            }
            keys.listen(&mut listen, start);
            // The wanted reduction. A band power below `quiet` surely asks
            // for none. Both sides are computed and one is selected: the
            // power is noise near the threshold, so a branch mispredicts.
            // The reduction stage clamps by the same amounts, so this clamp
            // panics on no other amount.
            let mut desired = [0.0_f32; CHUNK];
            let loudest = largest(0.0, &band_power[..len]);
            self.block_power = self.block_power.max(loudest);
            let wanting = if f64::from(loudest) < quiet { 0 } else { len };
            for i in 0..wanting {
                // A power in dB is half the amplitude dB of the same value.
                let level_db = 0.5 * fast_gain_to_db(band_power[i]);
                let wanted = wanted_reduction_db(level_db, threshold[i], amount[i]);
                let loud = band_power[i] > 0.0 && f64::from(band_power[i]) >= quiet;
                desired[i] = if loud { wanted } else { 0.0 };
            }
            let mut reduction = [0.0_f32; CHUNK];
            for i in 0..len {
                reduction[i] = self.follow(desired[i], attack[i], release[i], amount[i]);
            }
            self.block_reduction_db = largest(self.block_reduction_db, &reduction[..len]);
            apply_reduction(channels, start, &reduction[..len]);
        }
    }

    /// One chunk of [`Self::run`] while no control moves, with the same bits.
    /// The controls are constants of the loops, not one value per frame.
    fn run_settled(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        listen: &mut Option<&mut [&mut [f32]]>,
        start: usize,
        len: usize,
        quiet: f64,
    ) {
        let (threshold, amount) = (self.threshold.value(), self.amount.value());
        let (attack, release) = (self.attack_coefficient, self.release_coefficient);
        let (band, kept) = (self.coefficients, self.power_coefficient);
        let mut keys = KeyChunk::read(channels, key, start, len);
        let mut band_power = [0.0_f32; CHUNK];
        let mut last = self.band_power;
        for (i, band_power) in band_power[..len].iter_mut().enumerate() {
            let mut power = 0.0_f32;
            for (samples, state) in keys.channels_mut().iter_mut().zip(&mut self.bands) {
                samples[i] = state.process(samples[i], band);
                power = power.max(samples[i] * samples[i]);
            }
            last = flush_predicted(kept * last + (1.0 - kept) * power);
            *band_power = last;
        }
        self.band_power = last;
        keys.listen(listen, start);
        let mut desired = [0.0_f32; CHUNK];
        for (desired, &power) in desired[..len].iter_mut().zip(&band_power) {
            let wanted = wanted_reduction_db(0.5 * fast_level_db(power), threshold, amount);
            let loud = power > 0.0 && f64::from(power) >= quiet;
            *desired = if loud { wanted } else { 0.0 };
        }
        let mut reduction = [0.0_f32; CHUNK];
        let (mut most, mut loudest) = (self.block_reduction_db, self.block_power);
        for i in 0..len {
            reduction[i] = self.follow(desired[i], attack, release, amount);
            most = most.max(reduction[i]);
            loudest = loudest.max(band_power[i]);
        }
        (self.block_reduction_db, self.block_power) = (most, loudest);
        apply_reduction(channels, start, &reduction[..len]);
    }

    /// One frame of the reduction: it follows `desired` dB with the attack
    /// or the release coefficient. Returns the new reduction.
    fn follow(&mut self, desired: f32, attack: f32, release: f32, amount: f32) -> f32 {
        let coefficient = if desired > self.reduction_db {
            attack
        } else {
            release
        };
        let next = desired + coefficient * (self.reduction_db - desired);
        // `next.clamp(0.0, amount)`, with the common case as a branch that the
        // predictor learns, off the dependency chain. In `0..=amount` the
        // clamp returns `next` and cannot panic.
        let next = if (0.0..=amount).contains(&next) {
            next
        } else {
            cold_path();
            next.clamp(0.0, amount)
        };
        self.reduction_db = flush_predicted(next);
        self.reduction_db
    }

    /// The settled static curve.
    pub(crate) fn transfer(&self) -> DeEsserCurve {
        DeEsserCurve {
            threshold: self.threshold.value(),
            amount: self.amount.value(),
        }
    }
}

impl Kernel for DeEsser {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::deesser::DE_ESSER_PARAMS;

    const METERS: &'static [MeterDesc] = lambda_catalogue::fx::deesser::DE_ESSER_METERS;

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let frequency = Self::PARAMS[0].default;
        let threshold = Self::PARAMS[1].default;
        let amount = Self::PARAMS[2].default;
        let q = Self::PARAMS[3].default;
        let attack = Self::PARAMS[4].default;
        let release = Self::PARAMS[5].default;
        Self {
            rate,
            frequency: Smoother::new(frequency, rate, PARAM_RAMP_MS),
            q: Smoother::new(q, rate, PARAM_RAMP_MS),
            threshold: Smoother::new(threshold, rate, PARAM_RAMP_MS),
            amount: Smoother::new(amount, rate, PARAM_RAMP_MS),
            attack: Smoother::new(attack, rate, PARAM_RAMP_MS),
            release: Smoother::new(release, rate, PARAM_RAMP_MS),
            coefficients: BandCoefficients::new(rate, frequency, q),
            bands: [BandState::default(); 2],
            power_coefficient: time_coefficient(rate, DETECTOR_MS),
            attack_coefficient: time_coefficient(rate, attack),
            release_coefficient: time_coefficient(rate, release),
            band_power: 0.0,
            reduction_db: 0.0,
            block_reduction_db: 0.0,
            block_power: 0.0,
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.frequency.set_target(value),
            2 => self.threshold.set_target(value),
            3 => self.amount.set_target(value),
            4 => self.q.set_target(value),
            5 => self.attack.set_target(value),
            6 => self.release.set_target(value),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        self.run(channels, None, None);
    }

    fn process_keyed(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        listen: Option<&mut [&mut [f32]]>,
    ) {
        self.run(channels, key, listen);
    }

    fn reset(&mut self) {
        self.frequency.jump(self.frequency.target());
        self.q.jump(self.q.target());
        self.threshold.jump(self.threshold.target());
        self.amount.jump(self.amount.target());
        self.attack.jump(self.attack.target());
        self.release.jump(self.release.target());
        self.coefficients =
            BandCoefficients::new(self.rate, self.frequency.value(), self.q.value());
        self.attack_coefficient = time_coefficient(self.rate, self.attack.value());
        self.release_coefficient = time_coefficient(self.rate, self.release.value());
        self.bands = [BandState::default(); 2];
        self.band_power = 0.0;
        self.reduction_db = 0.0;
        self.block_reduction_db = 0.0;
        self.block_power = 0.0;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.block_reduction_db
    }

    fn meters(&self, values: &mut [f32]) {
        if let Some(value) = values.first_mut() {
            *value = 10.0 * self.block_power.log10();
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::float_cmp,
    reason = "exact comparisons check linking, reset and block invariance"
)]
mod tests {
    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width, db_to_gain, gain_to_db};

    fn configured(rate: SampleRate, width: Width, parameters: &[(u16, f32)]) -> DeEsser {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid test config");
        let mut kernel = DeEsser::new(&config);
        for &(id, value) in parameters {
            kernel.set_param(ParamId(id), value);
        }
        kernel.reset();
        kernel
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "test samples use f64 phase and f32 audio"
    )]
    fn sine(rate: SampleRate, frequency: f64, amplitude: f64, frames: u32) -> Vec<f32> {
        (0..frames)
            .map(|frame| {
                (amplitude
                    * (std::f64::consts::TAU * frequency * f64::from(frame) / f64::from(rate.hz()))
                        .sin()) as f32
            })
            .collect()
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "test lengths are below 2^24 frames"
    )]
    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32).sqrt()
    }

    fn process_blocks(kernel: &mut DeEsser, audio: &mut [Vec<f32>], block_sizes: &[usize]) -> f32 {
        let mut offset = 0;
        let mut block = 0;
        let mut maximum = 0.0_f32;
        while offset < audio[0].len() {
            let end = (offset + block_sizes[block % block_sizes.len()]).min(audio[0].len());
            let mut channels: Vec<&mut [f32]> = audio
                .iter_mut()
                .map(|samples| &mut samples[offset..end])
                .collect();
            kernel.process(&mut channels);
            maximum = maximum.max(kernel.gain_reduction_db());
            offset = end;
            block += 1;
        }
        maximum
    }

    #[test]
    fn in_band_sine_matches_rms_static_curve() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let input = sine(rate, 6_500.0, 0.5, rate.hz());
                for threshold in [-6.0, -12.0, -18.0, -30.0] {
                    let mut audio = vec![input.clone(); width.channels()];
                    let mut kernel = configured(rate, width, &[(2, threshold), (3, 12.0)]);
                    process_blocks(&mut kernel, &mut audio, &[MAX_BLOCK_FRAMES]);
                    let tail = input.len() - 4_096;
                    let measured = gain_to_db(rms(&input[tail..]) / rms(&audio[0][tail..]));
                    let expected = (gain_to_db(0.5 / 2.0_f32.sqrt()) - threshold).clamp(0.0, 12.0);
                    assert!(
                        (measured - expected).abs() < 0.5,
                        "{rate:?} {width:?} threshold={threshold}: {measured}"
                    );
                    assert!((kernel.gain_reduction_db() - expected).abs() < 0.5);
                }
            }
        }
    }

    #[test]
    fn low_frequency_sine_does_not_trigger_reduction() {
        for rate in SampleRate::ALL {
            let input = sine(rate, 200.0, 0.5, rate.hz());
            let mut audio = vec![input.clone()];
            let mut kernel = configured(rate, Width::Mono, &[(2, -18.0), (3, 12.0)]);
            process_blocks(&mut kernel, &mut audio, &[MAX_BLOCK_FRAMES]);
            assert_eq!(audio[0], input);
            assert_eq!(kernel.gain_reduction_db(), 0.0);
        }
    }

    #[test]
    fn reduction_is_capped_even_while_amount_falls() {
        for rate in SampleRate::ALL {
            let input = sine(rate, 6_500.0, 0.9, rate.hz());
            let mut audio = vec![input.clone()];
            let mut kernel = configured(rate, Width::Mono, &[(2, -60.0)]);
            let maximum = process_blocks(&mut kernel, &mut audio, &[MAX_BLOCK_FRAMES]);
            assert!(maximum <= 6.0);
            assert!((kernel.gain_reduction_db() - 6.0).abs() < 0.001);
            for (&original, &output) in input.iter().zip(&audio[0]) {
                assert!(output.abs() + 1e-6 >= original.abs() * db_to_gain(-6.0));
            }
            kernel.set_param(ParamId(3), 1.0);
            for sample in sine(rate, 6_500.0, 0.9, rate.hz() / 25) {
                let mut frame = [sample];
                kernel.process(&mut [&mut frame]);
                assert!(kernel.gain_reduction_db() <= kernel.amount.value());
            }
            assert_eq!(kernel.amount.value(), 1.0);
            assert!((kernel.gain_reduction_db() - 1.0).abs() < 0.01);
            kernel.set_param(ParamId(3), 0.0);
            for sample in sine(rate, 6_500.0, 0.9, rate.hz() / 25) {
                let mut frame = [sample];
                kernel.process(&mut [&mut frame]);
                assert!(kernel.gain_reduction_db() <= kernel.amount.value());
                if kernel.amount.is_settled() {
                    assert_eq!(kernel.reduction_db, 0.0);
                    assert_eq!(frame, [sample]);
                }
            }
            assert_eq!(kernel.amount.value(), 0.0);
            assert_eq!(kernel.reduction_db, 0.0);
        }
    }

    #[test]
    fn stereo_uses_one_gain_without_phase_cancellation() {
        for rate in SampleRate::ALL {
            let input = sine(rate, 6_500.0, 0.5, rate.hz() / 5);
            let parameters = [(2, -18.0), (3, 12.0)];
            let mut mono = configured(rate, Width::Mono, &parameters);
            let mut mono_audio = vec![input.clone()];
            process_blocks(&mut mono, &mut mono_audio, &[MAX_BLOCK_FRAMES]);
            for loud_channel in 0..2 {
                let mut audio = vec![input.clone(), input.clone()];
                for sample in &mut audio[1 - loud_channel] {
                    *sample *= -0.5;
                }
                let mut stereo = configured(rate, Width::Stereo, &parameters);
                process_blocks(&mut stereo, &mut audio, &[MAX_BLOCK_FRAMES]);
                assert_eq!(audio[loud_channel], mono_audio[0]);
                assert_eq!(stereo.gain_reduction_db(), mono.gain_reduction_db());
                for (&loud, &quiet) in audio[loud_channel].iter().zip(&audio[1 - loud_channel]) {
                    assert_eq!(quiet, -0.5 * loud);
                }
            }
        }
    }

    #[test]
    fn parameter_ramps_are_independent_of_block_partition() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let input = sine(rate, 6_500.0, 0.5, 4_096);
                let config =
                    KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid config");
                let mut whole_kernel = DeEsser::new(&config);
                let mut split_kernel = DeEsser::new(&config);
                let initial = [
                    (1, 16_000.0),
                    (2, -40.0),
                    (3, 24.0),
                    (4, 12.0),
                    (5, 50.0),
                    (6, 5.0),
                ];
                let retargeted = [(1, 2_000.0), (4, 0.25)];
                let retarget_frame = usize::try_from(rate.hz() / 100).expect("10 ms fits usize");
                for (frames, parameters) in [
                    (0..retarget_frame, initial.as_slice()),
                    (retarget_frame..input.len(), retargeted.as_slice()),
                ] {
                    for &(id, value) in parameters {
                        whole_kernel.set_param(ParamId(id), value);
                        split_kernel.set_param(ParamId(id), value);
                    }
                    let mut whole = vec![input[frames].to_vec(); width.channels()];
                    let mut split = whole.clone();
                    let whole_max =
                        process_blocks(&mut whole_kernel, &mut whole, &[MAX_BLOCK_FRAMES]);
                    let split_max = process_blocks(&mut split_kernel, &mut split, &[1, 7, 31, 257]);
                    assert_eq!(whole, split, "{rate:?} {width:?}");
                    assert_eq!(whole_max, split_max);
                    assert!(whole.iter().flatten().all(|sample| sample.is_finite()));
                }
                assert_eq!(whole_kernel.frequency.value(), 2_000.0);
                assert_eq!(whole_kernel.q.value(), 0.25);
                assert!(whole_kernel.frequency.is_settled() && whole_kernel.q.is_settled());
            }
        }
    }

    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "test time points round to positive frame counts below 100000"
    )]
    fn attack_and_release_are_one_pole_db_time_constants() {
        for rate in SampleRate::ALL {
            for (attack, release) in [(0.1, 5.0), (1.0, 80.0), (50.0, 1_000.0)] {
                let mut kernel = configured(
                    rate,
                    Width::Mono,
                    &[(2, -20.0), (3, 24.0), (5, attack), (6, release)],
                );
                let tau_attack = f64::from(attack) * f64::from(rate.hz()) / 1000.0;
                let tau_release = f64::from(release) * f64::from(rate.hz()) / 1000.0;
                let attack_frames = tau_attack.round() as u32;
                let release_frames = tau_release.round() as u32;
                let target_db = 10.0 * 0.25_f64.log10() + 20.0;
                let desired = wanted_reduction_db(0.5 * fast_gain_to_db(0.25), -20.0, 24.0);
                let (attack, release) = (kernel.attack_coefficient, kernel.release_coefficient);
                for _ in 0..attack_frames {
                    kernel.follow(desired, attack, release, 24.0);
                }
                let expected = target_db * (1.0 - (-f64::from(attack_frames) / tau_attack).exp());
                assert!((f64::from(kernel.reduction_db) - expected).abs() < 0.01);
                let before_release = f64::from(kernel.reduction_db);
                for _ in 0..release_frames {
                    kernel.follow(0.0, attack, release, 24.0);
                }
                let expected = before_release * (-f64::from(release_frames) / tau_release).exp();
                assert!((f64::from(kernel.reduction_db) - expected).abs() < 0.01);
            }
        }
    }

    #[test]
    fn meter_reports_the_current_block_maximum_not_the_last_frame() {
        for rate in SampleRate::ALL {
            let parameters = [(2, -20.0), (3, 24.0), (5, 0.1), (6, 5.0)];
            let mut kernel = configured(rate, Width::Mono, &parameters);
            let mut reference = configured(rate, Width::Mono, &parameters);
            let mut input = sine(rate, 6_500.0, 0.9, 1_024);
            input[400..].fill(0.0);
            let mut maximum = 0.0_f32;
            for &sample in &input {
                let mut frame = [sample];
                reference.process(&mut [&mut frame]);
                maximum = maximum.max(reference.gain_reduction_db());
            }
            kernel.process(&mut [input.as_mut_slice()]);
            assert_eq!(kernel.gain_reduction_db(), maximum);
            assert!(maximum > reference.gain_reduction_db());
            let mut silence = [0.0; 1_024];
            kernel.process(&mut [&mut silence]);
            assert!(kernel.gain_reduction_db() < maximum);
        }
    }

    #[test]
    fn detector_band_has_unity_gain_at_all_frequency_and_q_limits() {
        for rate in SampleRate::ALL {
            for frequency in [2_000.0, 6_500.0, 16_000.0] {
                for q in [0.25, 2.0, 12.0] {
                    let coefficients = BandCoefficients::new(rate, frequency, q);
                    let mut state = BandState::default();
                    let input = sine(rate, f64::from(frequency), 0.5, rate.hz() / 5);
                    let output: Vec<f32> = input
                        .iter()
                        .map(|&sample| state.process(sample, coefficients))
                        .collect();
                    let tail = input.len() / 2;
                    let measured = gain_to_db(rms(&output[tail..]) / rms(&input[tail..]));
                    assert!(
                        measured.abs() < 0.01,
                        "{rate:?} {frequency} Hz Q={q}: {measured}"
                    );
                }
            }
        }
    }

    #[test]
    fn reset_clears_signal_state_and_keeps_parameter_targets() {
        for rate in SampleRate::ALL {
            let mut kernel = configured(rate, Width::Stereo, &[]);
            let mut audio = vec![sine(rate, 6_500.0, 0.9, 4_096); 2];
            process_blocks(&mut kernel, &mut audio, &[MAX_BLOCK_FRAMES]);
            let parameters = [
                (1, 2_000.0),
                (2, -40.0),
                (3, 20.0),
                (4, 12.0),
                (5, 50.0),
                (6, 5.0),
            ];
            for (id, value) in parameters {
                kernel.set_param(ParamId(id), value);
            }
            kernel.set_param(ParamId(u16::MAX), 0.0);
            kernel.reset();
            assert_eq!(kernel.gain_reduction_db(), 0.0);
            let mut reference = configured(rate, Width::Stereo, &parameters);
            let mut actual = vec![sine(rate, 2_000.0, 0.5, 4_096); 2];
            let mut expected = actual.clone();
            process_blocks(&mut kernel, &mut actual, &[MAX_BLOCK_FRAMES]);
            process_blocks(&mut reference, &mut expected, &[MAX_BLOCK_FRAMES]);
            assert_eq!(actual, expected);
            assert_eq!(kernel.gain_reduction_db(), reference.gain_reduction_db());
        }
    }

    #[test]
    fn recursive_state_is_flushed_and_zero_amount_has_no_latency() {
        for rate in SampleRate::ALL {
            let mut kernel = configured(rate, Width::Stereo, &[(3, 12.0)]);
            kernel.bands = [BandState {
                z1: 1e-25,
                z2: -1e-25,
            }; 2];
            kernel.band_power = 1e-25;
            kernel.reduction_db = 1e-25;
            let mut left = [0.0];
            let mut right = [0.0];
            kernel.process(&mut [&mut left, &mut right]);
            for band in kernel.bands {
                assert_eq!(band.z1, 0.0);
                assert_eq!(band.z2, 0.0);
            }
            assert_eq!(kernel.band_power, 0.0);
            assert_eq!(kernel.reduction_db, 0.0);
            kernel.set_param(ParamId(3), 0.0);
            kernel.reset();
            let mut impulse = [0.5, 0.0, 0.0];
            let mut other = impulse;
            kernel.process(&mut [&mut impulse, &mut other]);
            assert_eq!(impulse, [0.5, 0.0, 0.0]);
            assert_eq!(other, impulse);
            assert_eq!(DeEsser::latency(rate), 0);
        }
    }

    /// Spec "Meters": a centre sine reads its RMS band level, A / sqrt(2),
    /// as the detector level, within the detector ripple.
    #[test]
    fn detector_meter_reads_the_rms_band_level() {
        for rate in SampleRate::ALL {
            let mut kernel = configured(rate, Width::Mono, &[(2, -30.0)]);
            let mut audio = vec![sine(rate, 6_500.0, 0.5, rate.hz() / 5)];
            process_blocks(&mut kernel, &mut audio, &[256]);
            let mut values = [f32::NAN];
            kernel.meters(&mut values);
            let expected = gain_to_db(0.5 / std::f32::consts::SQRT_2);
            assert!(
                (values[0] - expected).abs() < 0.5,
                "{rate:?}: {} dB, expected {expected} dB",
                values[0]
            );
            kernel.reset();
            kernel.meters(&mut values);
            assert_eq!(values[0], f32::NEG_INFINITY);
        }
    }
}
