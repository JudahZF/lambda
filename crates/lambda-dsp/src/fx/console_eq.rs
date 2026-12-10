//! A British console-style EQ. See `spec/dsp/console_eq.md`.
//!
//! The bands reuse the TPT SVF of [`super::eq`]. The transformer stage
//! reuses the 2x oversampled saturation channel of [`super::saturation`].

use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, db_to_gain,
    flush_subnormal,
};

use super::eq::{Coefficients, Design, FilterState, Shape, flush_state, tangent};
use super::saturation::{
    CHUNK, ChannelState, FrameControls, LATENCY_FRAMES, ShelfKind, StageTwoCurve, process_channels,
    shelf_coefficients,
};
use crate::curve::{Band as ResponseBand, Biquad, Response};

/// High-pass corners, by choice index. `None` is Off.
const HIGH_PASS_HZ: [Option<f32>; 5] = [None, Some(50.0), Some(80.0), Some(160.0), Some(300.0)];
/// Low-shelf frequencies, by choice index. `None` is Off.
const LOW_HZ: [Option<f32>; 5] = [None, Some(35.0), Some(60.0), Some(110.0), Some(220.0)];
/// Mid-bell centres, by choice index.
const MID_HZ: [f32; 6] = [360.0, 700.0, 1600.0, 3200.0, 4800.0, 7200.0];
/// The fixed high-shelf frequency.
const HIGH_HZ: f32 = 12_000.0;

/// Mid Q at 0 dB with High Q off. High Q doubles it.
const MID_Q: f64 = 0.7;
/// The mid gain at which the proportional Q law doubles the Q.
const MID_Q_GAIN_DB: f64 = 18.0;
/// Shelf Q at 0 dB, and its rise at the full shelf gain of 16 dB.
const SHELF_Q: f64 = 0.7;
const SHELF_Q_RISE: f64 = 0.3;
const SHELF_Q_GAIN_DB: f64 = 16.0;
// The transformer channel's fixed delay is the kind's latency.
const _: () = assert!(LATENCY_FRAMES == 32);

/// The smallest core sensitivity; this keeps `1 / c` finite at 0 dB drive.
const MIN_SENSITIVITY: f32 = 1e-3;

/// The index of a whole-number choice value, or 0 if it is out of range.
#[allow(clippy::float_cmp, reason = "choice values are whole numbers")]
fn choice(value: f32, count: usize) -> usize {
    (0..count)
        .zip(0_u8..)
        .find_map(|(index, code)| (f32::from(code) == value).then_some(index))
        .unwrap_or(0)
}

/// The last frequency and its [`tangent`]. A gain ramp redesigns a band on
/// every frame, but its frequency stays.
#[derive(Clone, Copy, Debug)]
struct TangentCache {
    frequency: u32,
    tangent: f64,
}

impl TangentCache {
    fn new(frequency: f32, rate_hz: f64) -> Self {
        Self {
            frequency: frequency.to_bits(),
            tangent: tangent(frequency, rate_hz),
        }
    }

    fn get(&mut self, frequency: f32, rate_hz: f64) -> f64 {
        if frequency.to_bits() != self.frequency {
            *self = Self::new(frequency, rate_hz);
        }
        self.tangent
    }
}

/// Runs `states` over the frames `range` of `channels`, frame by frame, so
/// the recursions of the channels overlap.
#[allow(
    clippy::cast_possible_truncation,
    reason = "audio is f32; recursive state stays f64"
)]
fn run_band(
    states: &mut [FilterState; 2],
    channels: &mut [&mut [f32]],
    range: std::ops::Range<usize>,
    coefficients: Coefficients,
) {
    for frame in range {
        for (state, channel) in states.iter_mut().zip(channels.iter_mut()) {
            let sample = &mut channel[frame];
            *sample = flush_subnormal(state.tick(f64::from(*sample), coefficients) as f32);
        }
    }
}

/// A shelf or bell with a proportional-Q law.
#[derive(Debug)]
struct ToneBand {
    shape: Shape,
    rate_hz: f64,
    frequency: Smoother,
    gain: Smoother,
    /// Shelves: the on weight, 0 when the frequency is Off. Bell: the
    /// High Q weight.
    switch: Smoother,
    coefficients: Coefficients,
    tangent: TangentCache,
    state: [FilterState; 2],
}

impl ToneBand {
    fn new(shape: Shape, rate: SampleRate, frequency: f32, switch: f32) -> Self {
        let mut band = Self {
            shape,
            rate_hz: f64::from(rate.hz()),
            frequency: Smoother::new(frequency, rate, PARAM_RAMP_MS),
            gain: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            switch: Smoother::new(switch, rate, PARAM_RAMP_MS),
            coefficients: Design::band(Shape::Bell, 0.0, 1.0, 1.0, 1.0).into(),
            tangent: TangentCache::new(frequency, f64::from(rate.hz())),
            state: [FilterState::default(); 2],
        };
        band.reset();
        band
    }

    /// The gain after the on weight, in dB. 0 means the band is flat.
    fn effective_gain_db(&self) -> f32 {
        match self.shape {
            Shape::Bell => self.gain.value(),
            // The console EQ has no cut bands; they would switch as shelves do.
            Shape::LowShelf | Shape::HighShelf | Shape::HighPass | Shape::LowPass => {
                self.gain.value() * self.switch.value()
            }
        }
    }

    fn is_settled(&self) -> bool {
        self.frequency.is_settled() && self.gain.is_settled() && self.switch.is_settled()
    }

    fn design(&mut self) -> Coefficients {
        let gain = self.effective_gain_db();
        // A = 1 gives the output mix [1, 0, 0]: a flat frame is exactly dry.
        let a = if gain == 0.0 {
            1.0
        } else {
            10.0_f64.powf(f64::from(gain) / 40.0)
        };
        let magnitude = f64::from(gain.abs());
        let q = match self.shape {
            Shape::Bell => {
                let high_q = f64::from(self.switch.value().clamp(0.0, 1.0));
                MID_Q * (1.0 + high_q) * (1.0 + magnitude / MID_Q_GAIN_DB)
            }
            Shape::LowShelf | Shape::HighShelf | Shape::HighPass | Shape::LowPass => {
                SHELF_Q + SHELF_Q_RISE * magnitude / SHELF_Q_GAIN_DB
            }
        };
        let tangent = self.tangent.get(self.frequency.value(), self.rate_hz);
        Design::band(self.shape, tangent, a, a.sqrt(), q).into()
    }

    /// Runs the band over one block, in place.
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        if self.is_settled() {
            // A flat, settled band is skipped. Its state is already zero.
            if self.effective_gain_db() == 0.0 {
                return;
            }
            let frames = channels.first().map_or(0, |channel| channel.len());
            run_band(&mut self.state, channels, 0..frames, self.coefficients);
            return;
        }
        for frame in 0..channels[0].len() {
            if self.is_settled() {
                if self.effective_gain_db() == 0.0 {
                    return;
                }
            } else {
                self.frequency.tick();
                self.gain.tick();
                self.switch.tick();
                self.coefficients = self.design();
            }
            run_band(
                &mut self.state,
                channels,
                frame..frame + 1,
                self.coefficients,
            );
            if self.is_settled() && self.effective_gain_db() == 0.0 {
                self.state = [FilterState::default(); 2];
            }
        }
    }

    /// The settled response. A flat band's coefficients are the dry path,
    /// as when `process` skips it.
    fn response(&self) -> ResponseBand {
        ResponseBand {
            freq_hz: self.frequency.value(),
            sections: [Biquad::from(self.coefficients), Biquad::UNITY],
        }
    }

    fn reset(&mut self) {
        self.frequency.jump(self.frequency.target());
        self.gain.jump(self.gain.target());
        self.switch.jump(self.switch.target());
        self.coefficients = self.design();
        self.state = [FilterState::default(); 2];
    }
}

/// A third-order Butterworth high-pass: a TPT one-pole, then a TPT SVF
/// section with Q = 1. A dry/wet weight switches it on and off.
#[derive(Debug)]
struct HighPass {
    rate_hz: f64,
    frequency: Smoother,
    on: Smoother,
    /// The one-pole gain `g / (1 + g)`.
    one_pole: f64,
    section: Coefficients,
    tangent: TangentCache,
    one_pole_state: [f64; 2],
    state: [FilterState; 2],
}

impl HighPass {
    fn new(rate: SampleRate, frequency: f32, on: f32) -> Self {
        let mut filter = Self {
            rate_hz: f64::from(rate.hz()),
            frequency: Smoother::new(frequency, rate, PARAM_RAMP_MS),
            on: Smoother::new(on, rate, PARAM_RAMP_MS),
            one_pole: 0.0,
            section: Design::hp_lp(0.0, 1.0, 0.0).into(),
            tangent: TangentCache::new(frequency, f64::from(rate.hz())),
            one_pole_state: [0.0; 2],
            state: [FilterState::default(); 2],
        };
        filter.reset();
        filter
    }

    fn is_settled(&self) -> bool {
        self.frequency.is_settled() && self.on.is_settled()
    }

    /// The settled response: the one-pole high-pass `x - low` of
    /// [`HighPass::tick`], then the SVF section. The on weight is 0 or 1
    /// when settled, and 0 is the dry path.
    fn response(&self) -> ResponseBand {
        // `low = G x + (1 - G) s` and `s' = 2 G x + (1 - 2 G) s` give
        // `x - low = (1 - G)(1 - z^-1) / (1 - (1 - 2 G) z^-1)`.
        let g = self.one_pole;
        let one_pole = Biquad {
            b: [1.0 - g, g - 1.0, 0.0],
            a: [1.0, 2.0 * g - 1.0, 0.0],
        };
        let sections = if self.on.value() == 0.0 {
            [Biquad::UNITY; 2]
        } else {
            [one_pole, Biquad::from(self.section)]
        };
        ResponseBand {
            freq_hz: self.frequency.value(),
            sections,
        }
    }

    fn update(&mut self) {
        let g = self.tangent.get(self.frequency.value(), self.rate_hz);
        self.one_pole = g / (1.0 + g);
        self.section = Design::hp_lp(g, 1.0, 0.0).into();
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; recursive state stays f64"
    )]
    fn tick(&mut self, channel: usize, input: f32, on: f64) -> f32 {
        let x = f64::from(input);
        let state = &mut self.one_pole_state[channel];
        let v = (x - *state) * self.one_pole;
        let low = v + *state;
        *state = flush_state(low + v);
        let high = self.state[channel].tick(x - low, self.section);
        flush_subnormal((x + on * (high - x)) as f32)
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        if self.is_settled() && self.on.value() == 0.0 {
            return;
        }
        for frame in 0..channels[0].len() {
            if !self.is_settled() {
                self.frequency.tick();
                self.on.tick();
                self.update();
            } else if self.on.value() == 0.0 {
                return;
            }
            let on = f64::from(self.on.value().clamp(0.0, 1.0));
            for (index, channel) in channels.iter_mut().enumerate() {
                channel[frame] = self.tick(index, channel[frame], on);
            }
            if self.is_settled() && self.on.value() == 0.0 {
                self.one_pole_state = [0.0; 2];
                self.state = [FilterState::default(); 2];
            }
        }
    }

    fn reset(&mut self) {
        self.frequency.jump(self.frequency.target());
        self.on.jump(self.on.target());
        self.update();
        self.one_pole_state = [0.0; 2];
        self.state = [FilterState::default(); 2];
    }
}

/// A British console-style EQ: a stepped high-pass, a stepped low shelf, a
/// stepped mid bell with proportional Q, a fixed 12 kHz high shelf, then a
/// 2x oversampled transformer drive and an output trim.
///
/// The transformer stage always runs, so the latency is 32 frames at every
/// setting. At 0 dB drive its output is the exact delayed input.
#[derive(Debug)]
pub struct ConsoleEq {
    channel_count: usize,
    high_pass: HighPass,
    low: ToneBand,
    mid: ToneBand,
    high: ToneBand,
    drive: Smoother,
    /// The transformer wet weight: 1 when the drive target is above 0 dB.
    engaged: Smoother,
    controls: FrameControls,
    transformer: [ChannelState; 2],
    output: Smoother,
    output_gain: f32,
    /// The transformer controls of each frame of a chunk while a ramp runs.
    ramp: [FrameControls; CHUNK],
    /// The output trim of each frame of a chunk while a ramp runs, or
    /// `None` at exact unity.
    trims: [Option<f32>; CHUNK],
}

impl ConsoleEq {
    /// Adds the high-pass, low, mid and high bands, then the output trim, to
    /// a settled response. The transformer has unity small-signal gain.
    pub(crate) fn add_response(&self, response: &mut Response) {
        response.push(self.high_pass.response());
        for band in [&self.low, &self.mid, &self.high] {
            response.push(band.response());
        }
        response.set_trim(self.output_gain);
    }

    fn update_controls(&mut self) {
        let sensitivity = (db_to_gain(self.drive.value()) - 1.0).max(MIN_SENSITIVITY);
        self.controls.drive_gain = sensitivity;
        self.controls.output_gain = sensitivity.recip();
        self.controls.mix = self.engaged.value().clamp(0.0, 1.0);
    }
}

impl Kernel for ConsoleEq {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::console_eq::CONSOLE_EQ_PARAMS;

    fn latency(_rate: SampleRate) -> u32 {
        32
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let flat_shelf = shelf_coefficients(ShelfKind::Low, 0.0, 1.0);
        let controls = FrameControls {
            drive_gain: 1.0,
            bass: flat_shelf,
            treble: flat_shelf,
            output_gain: 1.0,
            mix: 0.0,
            // The transformer is one stage: the second stage stays out.
            stage_two_gain: 1.0,
            stage_two_blend: 0.0,
            stage_two_curve: StageTwoCurve::new(rate),
        };
        let mut eq = Self {
            channel_count: config.width().channels(),
            high_pass: HighPass::new(rate, 80.0, 0.0),
            low: ToneBand::new(Shape::LowShelf, rate, 110.0, 1.0),
            mid: ToneBand::new(Shape::Bell, rate, MID_HZ[2], 0.0),
            high: ToneBand::new(Shape::HighShelf, rate, HIGH_HZ, 1.0),
            drive: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            engaged: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            controls,
            transformer: std::array::from_fn(|_| ChannelState::default()),
            output: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            output_gain: 1.0,
            ramp: [controls; CHUNK],
            trims: [None; CHUNK],
        };
        eq.reset();
        eq
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => match HIGH_PASS_HZ[choice(value, HIGH_PASS_HZ.len())] {
                Some(hz) => {
                    self.high_pass.frequency.set_target(hz);
                    self.high_pass.on.set_target(1.0);
                }
                None => self.high_pass.on.set_target(0.0),
            },
            2 => match LOW_HZ[choice(value, LOW_HZ.len())] {
                Some(hz) => {
                    self.low.frequency.set_target(hz);
                    self.low.switch.set_target(1.0);
                }
                None => self.low.switch.set_target(0.0),
            },
            3 => self.low.gain.set_target(value),
            4 => self
                .mid
                .frequency
                .set_target(MID_HZ[choice(value, MID_HZ.len())]),
            5 => self.mid.gain.set_target(value),
            6 => self.mid.switch.set_target(value),
            7 => self.high.gain.set_target(value),
            8 => {
                self.drive.set_target(value);
                self.engaged.set_target(if value > 0.0 { 1.0 } else { 0.0 });
            }
            9 => self.output.set_target(value),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        self.high_pass.process(channels);
        self.low.process(channels);
        self.mid.process(channels);
        self.high.process(channels);
        let count = channels.len().min(self.channel_count);
        let channels = &mut channels[..count];
        let frames = channels.first().map_or(0, |channel| channel.len());
        for start in (0..frames).step_by(CHUNK) {
            let range = start..frames.min(start + CHUNK);
            if self.drive.is_settled() && self.engaged.is_settled() && self.output.is_settled() {
                // A settled frame changes nothing, so one serves the chunk.
                let controls = self.controls;
                process_channels(&mut self.transformer, channels, range.clone(), |_| controls);
                if self.output.value() != 0.0 {
                    for channel in channels.iter_mut() {
                        for sample in &mut channel[range.clone()] {
                            *sample = flush_subnormal(*sample * self.output_gain);
                        }
                    }
                }
                continue;
            }
            for frame in 0..range.len() {
                if !self.drive.is_settled() || !self.engaged.is_settled() {
                    self.drive.tick();
                    self.engaged.tick();
                    self.update_controls();
                }
                if !self.output.is_settled() {
                    self.output_gain = db_to_gain(self.output.tick());
                }
                let unity = self.output.is_settled() && self.output.value() == 0.0;
                self.ramp[frame] = self.controls;
                self.trims[frame] = (!unity).then_some(self.output_gain);
            }
            let ramp = &self.ramp;
            process_channels(&mut self.transformer, channels, range.clone(), |frame| {
                ramp[frame]
            });
            for channel in channels.iter_mut() {
                for (sample, trim) in channel[range.clone()].iter_mut().zip(&self.trims) {
                    if let Some(gain) = trim {
                        *sample = flush_subnormal(*sample * gain);
                    }
                }
            }
        }
    }

    fn reset(&mut self) {
        self.high_pass.reset();
        self.low.reset();
        self.mid.reset();
        self.high.reset();
        self.drive.jump(self.drive.target());
        self.engaged.jump(self.engaged.target());
        self.update_controls();
        self.transformer = std::array::from_fn(|_| ChannelState::default());
        self.output.jump(self.output.target());
        self.output_gain = db_to_gain(self.output.value());
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "test stimuli have small indices and some checks require exact output"
)]
mod tests {
    use std::f64::consts::PI;

    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width, fx::eq::EqBand};

    const LATENCY: usize = 32;

    fn kernel<K: Kernel>(rate: SampleRate, width: Width, params: &[(u16, f32)]) -> K {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid config");
        let mut kernel = K::new(&config);
        for &(id, value) in params {
            kernel.set_param(ParamId(id), value);
        }
        kernel.reset();
        kernel
    }

    fn sine(rate: SampleRate, frequency: f64, amplitude: f64, frames: usize) -> Vec<f32> {
        let fs = f64::from(rate.hz());
        (0..frames)
            .map(|n| (amplitude * (2.0 * PI * frequency * n as f64 / fs).sin()) as f32)
            .collect()
    }

    fn run_mono<K: Kernel>(kernel: &mut K, signal: &mut [f32]) {
        for block in signal.chunks_mut(MAX_BLOCK_FRAMES) {
            kernel.process(&mut [block]);
        }
    }

    /// The settled gain in dB of a 0.01 sine at `frequency`: 1 s warm-up,
    /// then 1 s RMS.
    fn gain_db<K: Kernel>(rate: SampleRate, params: &[(u16, f32)], frequency: f64) -> f64 {
        gain_db_at::<K>(rate, params, frequency, 0.01)
    }

    fn gain_db_at<K: Kernel>(
        rate: SampleRate,
        params: &[(u16, f32)],
        frequency: f64,
        amplitude: f64,
    ) -> f64 {
        let mut kernel = kernel::<K>(rate, Width::Mono, params);
        let frames = 2 * rate.hz() as usize;
        let input = sine(rate, frequency, amplitude, frames);
        let mut output = input.clone();
        run_mono(&mut kernel, &mut output);
        let power = |s: &[f32]| s.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>();
        let half = frames / 2;
        10.0 * (power(&output[half..]) / power(&input[half..])).log10()
    }

    fn eq_band_db(rate: SampleRate, shape: f32, hz: f32, gain: f32, q: f64, probe: f64) -> f64 {
        let params = [(1, shape), (2, hz), (3, gain), (4, q as f32)];
        gain_db::<EqBand>(rate, &params, probe)
    }

    #[test]
    fn defaults_are_the_exact_input_delayed_by_the_latency() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                assert_eq!(ConsoleEq::latency(rate) as usize, LATENCY);
                let mut eq = kernel::<ConsoleEq>(rate, width, &[]);
                let input: Vec<f32> = (0..3000).map(|n| (0.01 * n as f32).sin() * 0.9).collect();
                let mut left = input.clone();
                let mut right = input.clone();
                let mut both = [left.as_mut_slice(), right.as_mut_slice()];
                for start in (0..input.len()).step_by(700) {
                    let end = (start + 700).min(input.len());
                    let mut block: Vec<&mut [f32]> = both[..width.channels()]
                        .iter_mut()
                        .map(|channel| &mut channel[start..end])
                        .collect();
                    eq.process(&mut block);
                }
                for channel in &both[..width.channels()] {
                    assert!(channel[..LATENCY].iter().all(|&x| x == 0.0));
                    assert_eq!(&channel[LATENCY..], &input[..input.len() - LATENCY]);
                }
            }
        }
    }

    /// The mid bell is an RBJ bell with `Q = 0.7 (1 + high_q) (1 + |G| / 18)`.
    #[test]
    fn mid_bell_follows_the_proportional_q_law() {
        for rate in SampleRate::ALL {
            for (index, &centre) in MID_HZ.iter().enumerate() {
                for (gain, high_q) in [(18.0_f32, 0.0_f32), (-9.0, 0.0), (6.0, 1.0), (-18.0, 1.0)] {
                    if index % 2 == 1 && high_q == 1.0 {
                        continue;
                    }
                    let q = 0.7 * (1.0 + f64::from(high_q)) * (1.0 + f64::from(gain.abs()) / 18.0);
                    let params = [(4, index as f32), (5, gain), (6, high_q)];
                    for probe in [
                        f64::from(centre) / 2.0,
                        f64::from(centre),
                        1.5 * f64::from(centre),
                    ] {
                        let actual = gain_db::<ConsoleEq>(rate, &params, probe);
                        let expected = eq_band_db(rate, 0.0, centre, gain, q, probe);
                        assert!(
                            (actual - expected).abs() < 0.02,
                            "{rate:?} {centre} Hz {gain} dB q{high_q} at {probe}: {actual} vs {expected}"
                        );
                    }
                    let at_centre = gain_db::<ConsoleEq>(rate, &params, f64::from(centre));
                    assert!((at_centre - f64::from(gain)).abs() < 0.05, "{at_centre}");
                }
            }
        }
    }

    /// Both shelves are RBJ shelves with Q = 0.7 + 0.3 |G| / 16. The low
    /// shelf follows its frequency choice and Off; the high shelf is at 12 kHz.
    #[test]
    fn shelves_follow_their_q_law_and_frequency() {
        for rate in SampleRate::ALL {
            for (choice, hz) in [(1.0_f32, 35.0_f32), (3.0, 110.0), (4.0, 220.0)] {
                for gain in [16.0_f32, -8.0] {
                    let q = 0.7 + 0.3 * f64::from(gain.abs()) / 16.0;
                    let params = [(2, choice), (3, gain)];
                    for probe in [20.0, f64::from(hz), 2.0 * f64::from(hz), 1000.0] {
                        let actual = gain_db::<ConsoleEq>(rate, &params, probe);
                        let expected = eq_band_db(rate, 1.0, hz, gain, q, probe);
                        assert!(
                            (actual - expected).abs() < 0.02,
                            "{rate:?} {hz} {gain} {probe}"
                        );
                    }
                }
            }
            let off = gain_db::<ConsoleEq>(rate, &[(2, 0.0), (3, 16.0)], 60.0);
            assert!(off.abs() < 1e-6, "{off}");
            for gain in [16.0_f32, -16.0] {
                let q = 0.7 + 0.3 * f64::from(gain.abs()) / 16.0;
                for probe in [1000.0, 6000.0, 12_000.0, 18_000.0] {
                    let actual = gain_db::<ConsoleEq>(rate, &[(7, gain)], probe);
                    let expected = eq_band_db(rate, 2.0, HIGH_HZ, gain, q, probe);
                    assert!((actual - expected).abs() < 0.02, "{rate:?} {gain} {probe}");
                }
            }
        }
    }

    /// The high-pass is third-order Butterworth: -3.01 dB at the corner and
    /// `-10 log10(1 + r^-6)` with the warped ratio r elsewhere.
    #[test]
    fn high_pass_is_third_order_butterworth() {
        for rate in SampleRate::ALL {
            let fs = f64::from(rate.hz());
            for (choice, hz) in [(1.0_f32, 50.0_f64), (2.0, 80.0), (3.0, 160.0), (4.0, 300.0)] {
                for probe in [hz / 2.0, hz, 2.0 * hz, 1000.0] {
                    let r = (PI * probe / fs).tan() / (PI * hz / fs).tan();
                    let expected = -10.0 * (1.0 + r.powi(-6)).log10();
                    let actual = gain_db::<ConsoleEq>(rate, &[(1, choice)], probe);
                    assert!(
                        (actual - expected).abs() < 0.02,
                        "{rate:?} {hz} at {probe}: {actual}"
                    );
                }
            }
        }
    }

    /// Drive keeps unity small-signal gain, adds odd harmonics that rise
    /// with drive, and never changes the latency.
    #[test]
    fn drive_is_level_compensated_and_keeps_the_latency() {
        for rate in SampleRate::ALL {
            for drive in [0.0, 12.0, 24.0] {
                let quiet = gain_db_at::<ConsoleEq>(rate, &[(8, drive)], 1000.0, 1e-3);
                assert!(quiet.abs() < 0.01, "{rate:?} {drive}: {quiet}");
                let mut eq = kernel::<ConsoleEq>(rate, Width::Mono, &[(8, drive)]);
                let mut impulse = [0.0_f32; 128];
                impulse[0] = 1e-4;
                eq.process(&mut [&mut impulse]);
                let peak = (0..128)
                    .max_by(|&a, &b| impulse[a].abs().total_cmp(&impulse[b].abs()))
                    .unwrap_or(0);
                assert_eq!(peak, LATENCY, "{rate:?} {drive}");
            }
            let mut previous = 0.0;
            for drive in [6.0, 12.0, 24.0] {
                let mut eq = kernel::<ConsoleEq>(rate, Width::Mono, &[(8, drive)]);
                let window = rate.hz() as usize / 10;
                let mut signal = sine(rate, 1000.0, 0.25, 4096 + window);
                run_mono(&mut eq, &mut signal);
                let tail = &signal[4096..];
                let amplitude = |frequency: f64| {
                    let (mut re, mut im) = (0.0, 0.0);
                    for (n, &x) in tail.iter().enumerate() {
                        let angle = 2.0 * PI * frequency * n as f64 / f64::from(rate.hz());
                        re += f64::from(x) * angle.cos();
                        im += f64::from(x) * angle.sin();
                    }
                    2.0 * re.hypot(im) / tail.len() as f64
                };
                let third = amplitude(3000.0) / amplitude(1000.0);
                let second = amplitude(2000.0) / amplitude(1000.0);
                assert!(third > 2.0 * previous, "{rate:?} {drive}: {third}");
                assert!(second < 1e-4, "{rate:?} {drive}: even harmonic {second}");
                previous = third;
            }
        }
    }

    /// Live changes of every control do not depend on block size. Mono
    /// equals stereo left, a silent right stays silent, and a band ramped
    /// back to flat leaves the exact delayed dry path.
    #[test]
    fn automation_is_block_invariant_and_returns_to_exact_dry() {
        for rate in SampleRate::ALL {
            let frames = rate.hz() as usize / 5;
            let input = sine(rate, 1730.0, 0.4, frames);
            let change_at = frames / 4;
            let flat_at = frames / 2;
            let changes = [
                (1, 3.0),
                (2, 1.0),
                (3, 12.0),
                (4, 5.0),
                (5, -12.0),
                (6, 1.0),
                (7, 8.0),
                (8, 18.0),
                (9, -6.0),
            ];
            let flat = [(1, 0.0), (3, 0.0), (5, 0.0), (7, 0.0), (8, 0.0), (9, 0.0)];
            let run = |block: usize, width: Width| {
                let mut eq = kernel::<ConsoleEq>(rate, width, &[]);
                let mut left = input.clone();
                let mut right = vec![0.0; frames];
                let mut first = 0;
                while first < frames {
                    let events: &[(u16, f32)] = match first {
                        n if n == change_at => &changes,
                        n if n == flat_at => &flat,
                        _ => &[],
                    };
                    for &(id, value) in events {
                        eq.set_param(ParamId(id), value);
                    }
                    let next = [change_at, flat_at, frames]
                        .into_iter()
                        .find(|&edge| edge > first)
                        .unwrap_or(frames);
                    let end = (first + block).min(next);
                    let mut both = [&mut left[first..end], &mut right[first..end]];
                    eq.process(&mut both[..width.channels()]);
                    first = end;
                }
                (left, right)
            };
            let (reference, right) = run(MAX_BLOCK_FRAMES, Width::Stereo);
            assert!(right.iter().all(|&x| x == 0.0));
            assert!(reference.iter().all(|x| x.is_finite()));
            for block in [1, 19, 127] {
                assert_eq!(
                    run(block, Width::Stereo).0,
                    reference,
                    "{rate:?} block {block}"
                );
            }
            assert_eq!(run(MAX_BLOCK_FRAMES, Width::Mono).0, reference);
            // After the 20 ms ramps and the 32-frame tail, the output is dry.
            let dry_from = flat_at + rate.hz() as usize / 50 + LATENCY;
            assert_eq!(
                &reference[dry_from..],
                &input[dry_from - LATENCY..frames - LATENCY]
            );
        }
    }

    #[test]
    fn extremes_stay_finite_with_loud_noise() {
        for rate in SampleRate::ALL {
            for (gain, high_q) in [(1.0_f32, 1.0_f32), (-1.0, 0.0)] {
                let params = [
                    (1, 4.0),
                    (2, 1.0),
                    (3, 16.0 * gain),
                    (4, 5.0),
                    (5, 18.0 * gain),
                    (6, high_q),
                    (7, 16.0 * gain),
                    (8, 24.0),
                    (9, 12.0),
                ];
                let mut eq = kernel::<ConsoleEq>(rate, Width::Stereo, &params);
                let mut seed = 0x9e37_79b9_u32;
                for _ in 0..(3 * rate.hz() as usize / MAX_BLOCK_FRAMES) {
                    let mut left = [0.0_f32; MAX_BLOCK_FRAMES];
                    let mut right = [0.0_f32; MAX_BLOCK_FRAMES];
                    for (l, r) in left.iter_mut().zip(&mut right) {
                        seed ^= seed << 13;
                        seed ^= seed >> 17;
                        seed ^= seed << 5;
                        *l = (seed as f32 / u32::MAX as f32) * 2.0 - 1.0;
                        *r = -*l;
                    }
                    eq.process(&mut [&mut left, &mut right]);
                    // The transformer caps the wet path at 1/c, times the trim.
                    assert!(
                        left.iter()
                            .chain(&right)
                            .all(|x| x.is_finite() && x.abs() < 4.0)
                    );
                }
            }
        }
    }

    #[test]
    fn reset_clears_state_and_settles_targets() {
        for rate in SampleRate::ALL {
            let params = [
                (1, 2.0),
                (3, 6.0),
                (5, -6.0),
                (7, 3.0),
                (8, 12.0),
                (9, -3.0),
            ];
            let mut used = kernel::<ConsoleEq>(rate, Width::Mono, &[]);
            let mut history = sine(rate, 440.0, 0.5, 3000);
            for &(id, value) in &params {
                used.set_param(ParamId(id), value);
            }
            run_mono(&mut used, &mut history);
            used.reset();
            let mut fresh = kernel::<ConsoleEq>(rate, Width::Mono, &params);
            let mut a = sine(rate, 1000.0, 0.3, 2048);
            let mut b = a.clone();
            run_mono(&mut used, &mut a);
            run_mono(&mut fresh, &mut b);
            assert_eq!(a, b);
            used.reset();
            let mut silence = [0.0_f32; 256];
            used.process(&mut [&mut silence]);
            assert!(silence.iter().all(|&x| x == 0.0));
        }
    }
}
