//! The bass enhancer: a sub-octave and upper harmonics from the bass band.

use std::f64::consts::{PI, SQRT_2};

use crate::fx::eq::{Coefficients, Design, FilterLanes, FilterState, tangent};
use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, db_to_gain,
    flush_subnormal,
};

/// The corner of the rumble high-passes on the band and the sub, in Hz.
const RUMBLE_HZ: f32 = 20.0;
/// The release time of the harmonics envelope, in ms.
const ENVELOPE_RELEASE_MS: f64 = 50.0;
/// The weights of the 2nd, 3rd and 4th Chebyshev harmonics.
const HARMONIC_WEIGHTS: [f64; 3] = [0.5, 0.35, 0.15];

/// The filter coefficients that follow `freq_hz`.
#[derive(Clone, Copy, Debug)]
struct Filters {
    band: [Coefficients; 2],
    sub: [Coefficients; 2],
    harmonics: Coefficients,
}

impl Filters {
    fn new(freq_hz: f32, rate_hz: f64) -> Self {
        let low_pass = |g: f64| {
            [
                Design::hp_lp(g, 2.0 * (PI / 8.0).cos(), 1.0).into(),
                Design::hp_lp(g, 2.0 * (3.0 * PI / 8.0).cos(), 1.0).into(),
            ]
        };
        // The band and the harmonics share one `tan`.
        let g = tangent(freq_hz, rate_hz);
        Self {
            band: low_pass(g),
            sub: low_pass(tangent(freq_hz / 2.0, rate_hz)),
            harmonics: Design::hp_lp(g, SQRT_2, 0.0).into(),
        }
    }
}

/// The generator state. It runs once per frame on the mid signal.
#[derive(Clone, Copy, Debug)]
struct Generator {
    band: [FilterState; 2],
    band_rumble: FilterState,
    sub: [FilterState; 2],
    sub_rumble: FilterState,
    harmonics: FilterState,
    previous: f64,
    sign: f64,
    envelope: f64,
}

impl Default for Generator {
    fn default() -> Self {
        Self {
            band: [FilterState::default(); 2],
            band_rumble: FilterState::default(),
            sub: [FilterState::default(); 2],
            sub_rumble: FilterState::default(),
            harmonics: FilterState::default(),
            previous: 0.0,
            sign: 1.0,
            envelope: 0.0,
        }
    }
}

/// The frames of one chunk of `BassEnhancer::process`.
const CHUNK_FRAMES: usize = 64;

/// The filters on the band, and on the sub: two sections and the rumble
/// high-pass.
const SERIES: usize = 3;

impl Generator {
    /// Runs one chunk with settled filters: `mid` in, the sub and the
    /// harmonics out.
    ///
    /// The band and the sub have three filters in series each. Filter `k` of
    /// both shares one SIMD register, and it takes the output of filter
    /// `k - 1` one step later, so no filter waits for another. In step `n`
    /// band filter `k` runs frame `n - k`, and the sub is [`SERIES`] frames
    /// behind the band. Each state sees the same updates in the same order
    /// as frame after frame.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; the generator runs in f64"
    )]
    fn run(
        &mut self,
        mid: &[f64],
        filters: &Filters,
        rumble: Coefficients,
        release: f64,
        sub: &mut [f32],
        harmonics: &mut [f32],
    ) {
        let frames = mid.len();
        let ([band0, band1], [sub0, sub1]) = (filters.band, filters.sub);
        let mut lanes = [[band0, sub0], [band1, sub1], [rumble, rumble]].map(FilterLanes::new);
        let mut states = [
            [self.band[0], self.band[1], self.band_rumble],
            [self.sub[0], self.sub[1], self.sub_rumble],
        ];
        let mut outputs = [[0.0; 2]; SERIES];
        for step in 0..frames + 2 * SERIES - 1 {
            let [first, second, [band, _]] = outputs;
            let mut octave = 0.0;
            if let Some(harmonics) = (step.checked_sub(SERIES)).and_then(|at| harmonics.get_mut(at))
            {
                octave = self.divide(band);
                *harmonics = self.harmonics(band, filters, release) as f32;
            }
            // Each state is set right before the first frame of its filter.
            if step < 2 * SERIES {
                let (series, k) = (step / SERIES, step % SERIES);
                lanes[k].set_state(series, states[series][k]);
            }
            let input = mid.get(step).copied().unwrap_or(0.0);
            outputs = [
                lanes[0].tick(&[input, octave]),
                lanes[1].tick(&first),
                lanes[2].tick(&second),
            ];
            // And it is taken right after the last one.
            if let Some(filter) = (step + 1).checked_sub(frames) {
                let (series, k) = (filter / SERIES, filter % SERIES);
                states[series][k] = lanes[k].state(series);
            }
            if let Some(sub) = (step + 1)
                .checked_sub(2 * SERIES)
                .and_then(|at| sub.get_mut(at))
            {
                *sub = outputs[2][1] as f32;
            }
        }
        [
            [self.band[0], self.band[1], self.band_rumble],
            [self.sub[0], self.sub[1], self.sub_rumble],
        ] = states;
    }

    /// The bass band of one mid sample.
    fn band(&mut self, mid: f64, filters: &Filters, rumble: Coefficients) -> f64 {
        let low = self.band[0].tick(mid, filters.band[0]);
        let low = self.band[1].tick(low, filters.band[1]);
        self.band_rumble.tick(low, rumble)
    }

    /// The octave divider: the sign flips on each upward zero crossing.
    fn divide(&mut self, band: f64) -> f64 {
        if self.previous <= 0.0 && band > 0.0 {
            self.sign = -self.sign;
        }
        self.previous = band;
        self.sign * band
    }

    /// The sub-octave of one band sample.
    fn sub(&mut self, band: f64, filters: &Filters, rumble: Coefficients) -> f64 {
        let octave = self.divide(band);
        let sub = self.sub[0].tick(octave, filters.sub[0]);
        let sub = self.sub[1].tick(sub, filters.sub[1]);
        self.sub_rumble.tick(sub, rumble)
    }

    /// The harmonics of one band sample, before their high-pass.
    fn shape(&mut self, band: f64, release: f64) -> f64 {
        // The envelope is never below |band|, so |u| <= 1.
        self.envelope = flush_envelope(band.abs().max(self.envelope * release));
        let u = if self.envelope > 0.0 {
            band / self.envelope
        } else {
            0.0
        };
        let u2 = u * u;
        let [w2, w3, w4] = HARMONIC_WEIGHTS;
        let shaped = w2 * (2.0 * u2 - 1.0)
            + w3 * (4.0 * u2 - 3.0) * u
            + w4 * (8.0 * u2 * u2 - 8.0 * u2 + 1.0);
        self.envelope * shaped
    }

    /// The upper harmonics of one band sample.
    fn harmonics(&mut self, band: f64, filters: &Filters, release: f64) -> f64 {
        let shaped = self.shape(band, release);
        self.harmonics.tick(shaped, filters.harmonics)
    }
}

fn flush_envelope(value: f64) -> f64 {
    if value < f64::from(crate::SUBNORMAL_FLOOR) {
        0.0
    } else {
        value
    }
}

/// A bass enhancer. It adds a sub-octave (an octave divider on the bass
/// band) and upper harmonics of the bass band (for small speakers) to the
/// dry signal. Both come from the mid signal and go to every channel.
#[derive(Debug)]
pub struct BassEnhancer {
    channel_count: usize,
    rate_hz: f64,
    frequency: Smoother,
    sub: Smoother,
    harmonics: Smoother,
    dry: Smoother,
    output: Smoother,
    filters: Filters,
    rumble: Coefficients,
    release: f64,
    generator: Generator,
}

impl Kernel for BassEnhancer {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::enhancer::bass::BASS_ENHANCER_PARAMS;

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let rate_hz = f64::from(rate.hz());
        let params = Self::PARAMS;
        let gain =
            |index: usize| Smoother::new(db_to_gain(params[index].default), rate, PARAM_RAMP_MS);
        Self {
            channel_count: config.width().channels(),
            rate_hz,
            frequency: Smoother::new(params[0].default, rate, PARAM_RAMP_MS),
            sub: gain(1),
            harmonics: gain(2),
            dry: gain(3),
            output: gain(4),
            filters: Filters::new(params[0].default, rate_hz),
            rumble: Design::hp_lp(tangent(RUMBLE_HZ, rate_hz), SQRT_2, 0.0).into(),
            release: (-1000.0 / (ENVELOPE_RELEASE_MS * rate_hz)).exp(),
            generator: Generator::default(),
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.frequency.set_target(value),
            2 => self.sub.set_target(db_to_gain(value)),
            3 => self.harmonics.set_target(db_to_gain(value)),
            4 => self.dry.set_target(db_to_gain(value)),
            5 => self.output.set_target(db_to_gain(value)),
            _ => {}
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; the generator runs in f64"
    )]
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let channels = &mut channels[..self.channel_count];
        let frames = channels[0].len();
        let (rumble, release) = (self.rumble, self.release);
        let generator = &mut self.generator;
        for start in (0..frames).step_by(CHUNK_FRAMES) {
            let end = (start + CHUNK_FRAMES).min(frames);
            let mut mid = [0.0; CHUNK_FRAMES];
            let mid = &mut mid[..end - start];
            for (frame, mid) in (start..end).zip(mid.iter_mut()) {
                *mid = match channels {
                    [mono] => f64::from(mono[frame]),
                    [left, right, ..] => 0.5 * (f64::from(left[frame]) + f64::from(right[frame])),
                    [] => 0.0,
                };
            }
            let mut sub = [0.0; CHUNK_FRAMES];
            let mut harmonics = [0.0; CHUNK_FRAMES];
            let (sub, harmonics) = (&mut sub[..mid.len()], &mut harmonics[..mid.len()]);
            if self.frequency.is_settled() {
                generator.run(mid, &self.filters, rumble, release, sub, harmonics);
            } else {
                for ((&mid, sub), harmonics) in mid.iter().zip(&mut *sub).zip(&mut *harmonics) {
                    if !self.frequency.is_settled() {
                        self.filters = Filters::new(self.frequency.tick(), self.rate_hz);
                    }
                    let band = generator.band(mid, &self.filters, rumble);
                    *sub = generator.sub(band, &self.filters, rumble) as f32;
                    *harmonics = generator.harmonics(band, &self.filters, release) as f32;
                }
            }
            for ((frame, &sub), &harmonics) in (start..end).zip(&*sub).zip(&*harmonics) {
                let sub_gain = self.sub.tick();
                let harmonics_gain = self.harmonics.tick();
                let dry_gain = self.dry.tick();
                let output_gain = self.output.tick();
                for channel in channels.iter_mut() {
                    // A term with zero gain is not added, so the defaults are exact.
                    let mut wet = dry_gain * channel[frame];
                    if sub_gain != 0.0 {
                        wet += sub_gain * sub;
                    }
                    if harmonics_gain != 0.0 {
                        wet += harmonics_gain * harmonics;
                    }
                    channel[frame] = flush_subnormal(output_gain * wet);
                }
            }
        }
    }

    fn reset(&mut self) {
        self.generator = Generator::default();
        for smoother in [
            &mut self.frequency,
            &mut self.sub,
            &mut self.harmonics,
            &mut self.dry,
            &mut self.output,
        ] {
            smoother.jump(smoother.target());
        }
        self.filters = Filters::new(self.frequency.value(), self.rate_hz);
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "bounded test indices and exact comparisons check the DSP contract"
)]
mod tests {
    use super::super::testing::{amplitude, kernel, process_mono, sine, whole_and_split};
    use super::*;
    use crate::{Width, kernel::testing::assert_passes_through};

    const SUB_ONLY: [(u16, f32); 3] = [(1, 150.0), (2, 0.0), (4, f32::NEG_INFINITY)];

    /// Renders `seconds` of a sine and returns the last second.
    fn settled(rate: SampleRate, params: &[(u16, f32)], hz: f64, level: f64) -> Vec<f32> {
        let second = rate.hz() as usize;
        let mut kernel: BassEnhancer = kernel(rate, Width::Mono, params);
        let mut signal = sine(rate, hz, level, 2 * second);
        process_mono(&mut kernel, &mut signal, 1024);
        signal.split_off(second)
    }

    #[test]
    fn defaults_pass_audio_through_bit_exactly() {
        assert_passes_through::<BassEnhancer>();
    }

    /// The sub of a 100 Hz sine is at 50 Hz, with little 100 or 150 Hz.
    #[test]
    fn sub_octave_of_100_hz_is_50_hz() {
        for rate in SampleRate::ALL {
            let out = settled(rate, &SUB_ONLY, 100.0, 0.5);
            let sub = amplitude(&out, rate, 50.0);
            assert!(sub > 0.15, "{rate:?}: 50 Hz {sub}");
            for hz in [100.0, 150.0, 200.0] {
                let other = amplitude(&out, rate, hz);
                assert!(other < 0.1 * sub, "{rate:?}: {hz} Hz {other} vs {sub}");
            }
        }
    }

    /// The sub and the harmonics follow the source level linearly.
    #[test]
    fn sub_and_harmonics_track_the_level() {
        for rate in SampleRate::ALL {
            let harmonics_only = [(1, 100.0), (3, 0.0), (4, f32::NEG_INFINITY)];
            for (params, hz, measure) in [
                (&SUB_ONLY[..], 100.0, 50.0),
                (&harmonics_only[..], 60.0, 120.0),
                (&harmonics_only[..], 60.0, 180.0),
            ] {
                let loud = amplitude(&settled(rate, params, hz, 0.316), rate, measure);
                let quiet = amplitude(&settled(rate, params, hz, 0.0316), rate, measure);
                let step_db = 20.0 * (loud / quiet).log10();
                assert!(
                    (step_db - 20.0).abs() < 0.1,
                    "{rate:?}, {measure} Hz: {step_db} dB"
                );
            }
        }
    }

    /// The harmonics path adds the 2nd to 4th harmonics and removes the
    /// fundamental.
    #[test]
    fn harmonics_sit_above_the_band() {
        for rate in SampleRate::ALL {
            let out = settled(
                rate,
                &[(1, 100.0), (3, 0.0), (4, f32::NEG_INFINITY)],
                60.0,
                0.5,
            );
            let fundamental = amplitude(&out, rate, 60.0);
            for hz in [120.0, 180.0, 240.0] {
                let harmonic = amplitude(&out, rate, hz);
                assert!(harmonic > 0.02, "{rate:?}: {hz} Hz {harmonic}");
                assert!(harmonic > fundamental, "{rate:?}: {hz} Hz vs fundamental");
            }
        }
    }

    /// Loud noise at the maximum settings stays finite and bounded.
    #[test]
    fn loud_noise_at_maximum_settings_stays_finite() {
        for rate in SampleRate::ALL {
            let mut kernel: BassEnhancer = kernel(
                rate,
                Width::Stereo,
                &[(1, 30.0), (2, 12.0), (3, 12.0), (5, 12.0)],
            );
            let mut seed = 0x1234_5678_u32;
            let mut noise = || {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (f64::from(seed) / f64::from(u32::MAX)).mul_add(2.0, -1.0) as f32
            };
            let mut peak = 0.0_f32;
            for block in 0..(5 * rate.hz() as usize / 1024) {
                if block == 100 {
                    kernel.set_param(ParamId(1), 250.0);
                }
                let mut left: Vec<f32> = (0..1024).map(|_| noise()).collect();
                let mut right: Vec<f32> = (0..1024).map(|_| noise()).collect();
                kernel.process(&mut [&mut left, &mut right]);
                for sample in left.iter().chain(&right) {
                    assert!(sample.is_finite(), "{rate:?}");
                    peak = peak.max(sample.abs());
                }
            }
            assert!(peak < 64.0, "{rate:?}: peak {peak}");
        }
    }

    /// Stereo uses the mid for the generator; equal channels match mono.
    /// The output does not depend on the block size.
    #[test]
    fn stereo_uses_the_mid_and_is_block_invariant() {
        for rate in SampleRate::ALL {
            let params = [(1, 120.0), (2, -3.0), (3, -6.0), (4, -2.0), (5, -1.0)];
            let left = sine(rate, 80.0, 0.5, 4096);
            let (whole, split) = whole_and_split::<BassEnhancer>(rate, &params, &left, &left);
            assert_eq!(whole, split, "{rate:?}");
            assert_eq!(whole[0], whole[1], "{rate:?}");
            let mut mono: BassEnhancer = kernel(rate, Width::Mono, &params);
            let mut signal = left.clone();
            process_mono(&mut mono, &mut signal, 1024);
            assert_eq!(whole[0], signal, "{rate:?}");
        }
    }

    #[test]
    fn reset_clears_state_and_keeps_targets() {
        for rate in SampleRate::ALL {
            let params = [(1, 60.0), (2, 6.0), (3, 0.0), (4, -6.0), (5, 3.0)];
            let mut used: BassEnhancer = kernel(rate, Width::Mono, &[]);
            let mut history = sine(rate, 70.0, 0.5, 3000);
            process_mono(&mut used, &mut history, 1024);
            for &(id, value) in &params {
                used.set_param(ParamId(id), value);
            }
            process_mono(&mut used, &mut history[..173], 1024);
            used.reset();
            let mut fresh: BassEnhancer = kernel(rate, Width::Mono, &params);
            let mut a = sine(rate, 90.0, 0.3, 4096);
            let mut b = a.clone();
            process_mono(&mut used, &mut a, 1024);
            process_mono(&mut fresh, &mut b, 1024);
            assert_eq!(a, b, "{rate:?}");
        }
    }
}
