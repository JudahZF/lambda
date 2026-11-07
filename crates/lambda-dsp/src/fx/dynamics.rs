//! Linked, feed-forward dynamics. The contract is `spec/dsp/dynamics.md`.

use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, Unit,
    db_to_gain, flush_subnormal, gain_to_db,
};

pub(crate) const LEVEL_FLOOR: f32 = 1e-20;

/// A log-domain compressor with a soft knee and an optional key high-pass.
#[derive(Debug)]
pub struct Compressor {
    threshold: Smoother,
    ratio: Smoother,
    knee: Smoother,
    makeup: Smoother,
    mix: Smoother,
    detector: PeakDetector,
    key: KeyHighPass,
    reduction: f32,
}

impl Kernel for Compressor {
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::linear(1, "threshold_db", "Threshold", Unit::Db, -60.0, 0.0, -18.0),
        ParamDesc::log(2, "ratio", "Ratio", Unit::Ratio, 1.0, 20.0, 4.0),
        ParamDesc::log(3, "attack_ms", "Attack", Unit::Ms, 0.1, 100.0, 10.0),
        ParamDesc::log(4, "release_ms", "Release", Unit::Ms, 10.0, 2_000.0, 140.0),
        ParamDesc::linear(5, "knee_db", "Knee", Unit::Db, 0.0, 24.0, 3.0),
        ParamDesc::linear(6, "makeup_db", "Make-up gain", Unit::Db, 0.0, 24.0, 0.0),
        ParamDesc::linear(7, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
        ParamDesc::toggle(8, "key_hp_enabled", "Key high-pass", false),
        ParamDesc::log(
            9,
            "key_hp_freq_hz",
            "Key high-pass frequency",
            Unit::Hz,
            20.0,
            2_000.0,
            80.0,
        ),
    ];

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let params = Self::PARAMS;
        Self {
            threshold: Smoother::new(params[0].default, rate, PARAM_RAMP_MS),
            ratio: Smoother::new(params[1].default, rate, PARAM_RAMP_MS),
            knee: Smoother::new(params[4].default, rate, PARAM_RAMP_MS),
            makeup: Smoother::new(params[5].default, rate, PARAM_RAMP_MS),
            mix: Smoother::new(params[6].default, rate, PARAM_RAMP_MS),
            detector: PeakDetector::new(rate, params[2].default, params[3].default),
            key: KeyHighPass::new(rate, params[8].default),
            reduction: 0.0,
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.threshold.set_target(value),
            2 => self.ratio.set_target(value),
            3 => self.detector.set_attack(value),
            4 => self.detector.set_release(value),
            5 => self.knee.set_target(value),
            6 => self.makeup.set_target(value),
            7 => self.mix.set_target(value),
            8 => self.key.enabled.set_target(value),
            9 => self.key.set_frequency(value),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        self.reduction = 0.0;
        for frame in 0..channels[0].len() {
            let level = self.key.level_db(channels, frame);
            let curve = GainComputer {
                threshold: self.threshold.tick(),
                ratio: self.ratio.tick(),
                knee: self.knee.tick(),
                mode: CurveMode::Compress,
            };
            let reduction = self.detector.tick(curve.reduction_db(level), f64::INFINITY);
            self.reduction = self.reduction.max(reduction);
            let wet_gain = db_to_gain(self.makeup.tick() - reduction);
            let mix = self.mix.tick() * 0.01;
            // Keep a fully dry path bit-identical, including very small samples.
            if mix > 0.0 {
                let gain = (1.0 - mix) + mix * wet_gain;
                for channel in channels.iter_mut() {
                    channel[frame] = flush_subnormal(channel[frame] * gain);
                }
            }
        }
    }

    fn reset(&mut self) {
        for smoother in [
            &mut self.threshold,
            &mut self.ratio,
            &mut self.knee,
            &mut self.makeup,
            &mut self.mix,
        ] {
            smoother.jump(smoother.target());
        }
        self.detector.reset();
        self.key.reset();
        self.reduction = 0.0;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.reduction
    }
}

/// A linked gate with hysteresis, an exact hold timer and a finite range.
#[derive(Debug)]
pub struct Gate {
    rate: SampleRate,
    threshold: Smoother,
    range: Smoother,
    hold: Smoother,
    hysteresis: Smoother,
    detector: PeakDetector,
    open: bool,
    hold_remaining: u32,
    reduction: f32,
}

impl Kernel for Gate {
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::linear(1, "threshold_db", "Threshold", Unit::Db, -80.0, 0.0, -36.0),
        ParamDesc::linear(2, "range_db", "Range", Unit::Db, 0.0, 80.0, 18.0),
        ParamDesc::log(3, "attack_ms", "Attack", Unit::Ms, 0.05, 50.0, 4.0),
        ParamDesc::linear(4, "hold_ms", "Hold", Unit::Ms, 0.0, 2_000.0, 60.0),
        ParamDesc::log(5, "release_ms", "Release", Unit::Ms, 5.0, 4_000.0, 120.0),
        ParamDesc::linear(6, "hysteresis_db", "Hysteresis", Unit::Db, 0.0, 24.0, 3.0),
    ];

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let params = Self::PARAMS;
        Self {
            rate,
            threshold: Smoother::new(params[0].default, rate, PARAM_RAMP_MS),
            range: Smoother::new(params[1].default, rate, PARAM_RAMP_MS),
            hold: Smoother::new(params[3].default, rate, PARAM_RAMP_MS),
            hysteresis: Smoother::new(params[5].default, rate, PARAM_RAMP_MS),
            detector: PeakDetector::new(rate, params[2].default, params[4].default),
            open: false,
            hold_remaining: 0,
            reduction: 0.0,
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.threshold.set_target(value),
            2 => self.range.set_target(value),
            3 => self.detector.set_attack(value),
            4 => self.hold.set_target(value),
            5 => self.detector.set_release(value),
            6 => self.hysteresis.set_target(value),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        self.reduction = 0.0;
        for frame in 0..channels[0].len() {
            let level = linked_level_db(channels, frame);
            let threshold = self.threshold.tick();
            let range = self.range.tick();
            let hold = self.hold.tick();
            let hysteresis = self.hysteresis.tick();
            if level >= threshold || (self.open && level >= threshold - hysteresis) {
                self.open = true;
                self.hold_remaining = hold_frames(hold, self.rate);
            } else if self.open {
                if self.hold_remaining == 0 {
                    self.open = false;
                } else {
                    self.hold_remaining -= 1;
                }
            }
            // A rising lift opens the gate with attack; falling lift closes it
            // with release. All three kernels share the same peak detector.
            let lift = self
                .detector
                .tick(if self.open { range } else { 0.0 }, f64::from(range));
            let reduction = (range - lift).max(0.0);
            self.reduction = self.reduction.max(reduction);
            let gain = db_to_gain(-reduction);
            for channel in channels.iter_mut() {
                channel[frame] = flush_subnormal(channel[frame] * gain);
            }
        }
    }

    fn reset(&mut self) {
        for smoother in [
            &mut self.threshold,
            &mut self.range,
            &mut self.hold,
            &mut self.hysteresis,
        ] {
            smoother.jump(smoother.target());
        }
        self.detector.reset();
        self.open = false;
        self.hold_remaining = 0;
        self.reduction = 0.0;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.reduction
    }
}

/// A linked downward expander with a finite attenuation range.
#[derive(Debug)]
pub struct Expander {
    threshold: Smoother,
    ratio: Smoother,
    range: Smoother,
    detector: PeakDetector,
    reduction: f32,
}

impl Kernel for Expander {
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::linear(1, "threshold_db", "Threshold", Unit::Db, -80.0, 0.0, -40.0),
        ParamDesc::log(2, "ratio", "Ratio", Unit::Ratio, 1.0, 8.0, 2.0),
        ParamDesc::linear(3, "range_db", "Range", Unit::Db, 0.0, 60.0, 20.0),
        ParamDesc::log(4, "attack_ms", "Attack", Unit::Ms, 0.05, 50.0, 2.0),
        ParamDesc::log(5, "release_ms", "Release", Unit::Ms, 5.0, 4_000.0, 150.0),
    ];

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let params = Self::PARAMS;
        Self {
            threshold: Smoother::new(params[0].default, rate, PARAM_RAMP_MS),
            ratio: Smoother::new(params[1].default, rate, PARAM_RAMP_MS),
            range: Smoother::new(params[2].default, rate, PARAM_RAMP_MS),
            detector: PeakDetector::new(rate, params[3].default, params[4].default),
            reduction: 0.0,
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.threshold.set_target(value),
            2 => self.ratio.set_target(value),
            3 => self.range.set_target(value),
            4 => self.detector.set_attack(value),
            5 => self.detector.set_release(value),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        self.reduction = 0.0;
        for frame in 0..channels[0].len() {
            let level = linked_level_db(channels, frame);
            let range = self.range.tick();
            let curve = GainComputer {
                threshold: self.threshold.tick(),
                ratio: self.ratio.tick(),
                knee: 0.0,
                mode: CurveMode::Expand,
            };
            let target = curve.reduction_db(level).min(range);
            let lift = self.detector.tick(range - target, f64::from(range));
            let reduction = (range - lift).max(0.0);
            self.reduction = self.reduction.max(reduction);
            let gain = db_to_gain(-reduction);
            for channel in channels.iter_mut() {
                channel[frame] = flush_subnormal(channel[frame] * gain);
            }
        }
    }

    fn reset(&mut self) {
        for smoother in [&mut self.threshold, &mut self.ratio, &mut self.range] {
            smoother.jump(smoother.target());
        }
        self.detector.reset();
        self.reduction = 0.0;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.reduction
    }
}

/// A dual-threshold downward expander. Stub: it passes audio through until the kernel lands.
#[derive(Debug)]
pub struct DualExpander;

impl Kernel for DualExpander {
    const PARAMS: &'static [ParamDesc] = &[ParamDesc::linear(
        1,
        "mix_percent",
        "Mix",
        Unit::Percent,
        0.0,
        100.0,
        100.0,
    )];

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(_config: &KernelConfig) -> Self {
        Self
    }

    fn set_param(&mut self, _id: ParamId, _value: f32) {}

    fn process(&mut self, _channels: &mut [&mut [f32]]) {}

    fn reset(&mut self) {}
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum CurveMode {
    Compress,
    Expand,
}

#[derive(Debug)]
pub(crate) struct GainComputer {
    pub(crate) threshold: f32,
    pub(crate) ratio: f32,
    pub(crate) knee: f32,
    pub(crate) mode: CurveMode,
}

impl GainComputer {
    pub(crate) fn reduction_db(&self, level: f32) -> f32 {
        let (distance, slope) = match self.mode {
            CurveMode::Compress => (level - self.threshold, 1.0 - self.ratio.recip()),
            CurveMode::Expand => (self.threshold - level, self.ratio - 1.0),
        };
        let excess = if self.knee == 0.0 || distance >= self.knee * 0.5 {
            distance.max(0.0)
        } else if distance <= -self.knee * 0.5 {
            0.0
        } else {
            (distance + self.knee * 0.5).powi(2) / (2.0 * self.knee)
        };
        slope * excess
    }
}

// Decoupled log-domain peak detector. Its input is nonnegative reduction for
// compression, or lift above the attenuation floor for expansion and gating.
#[derive(Debug)]
pub(crate) struct PeakDetector {
    rate: SampleRate,
    attack_step: f32,
    release_step: f32,
    peak: f64,
    envelope: f64,
}

impl PeakDetector {
    pub(crate) fn new(rate: SampleRate, attack_ms: f32, release_ms: f32) -> Self {
        Self {
            rate,
            attack_step: time_step(attack_ms, rate),
            release_step: time_step(release_ms, rate),
            peak: 0.0,
            envelope: 0.0,
        }
    }

    pub(crate) fn set_attack(&mut self, milliseconds: f32) {
        self.attack_step = time_step(milliseconds, self.rate);
    }

    pub(crate) fn set_release(&mut self, milliseconds: f32) {
        self.release_step = time_step(milliseconds, self.rate);
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the envelope is a bounded dB control value"
    )]
    pub(crate) fn tick(&mut self, target: f32, ceiling: f64) -> f32 {
        let target = f64::from(target);
        self.peak = (self.peak + f64::from(self.release_step) * (target - self.peak)).max(target);
        self.envelope += f64::from(self.attack_step) * (self.peak - self.envelope);
        // A smaller range must not leave stored lift above that range.
        self.peak = self.peak.min(ceiling);
        self.envelope = self.envelope.min(ceiling);
        // f64 state avoids a large steady-state error at very long time constants.
        if self.peak.abs() < f64::from(LEVEL_FLOOR) {
            self.peak = 0.0;
        }
        if self.envelope.abs() < f64::from(LEVEL_FLOOR) {
            self.envelope = 0.0;
        }
        self.envelope as f32
    }

    pub(crate) fn reset(&mut self) {
        self.peak = 0.0;
        self.envelope = 0.0;
    }
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "coefficients are computed in f64 and stored in f32"
)]
fn time_step(milliseconds: f32, rate: SampleRate) -> f32 {
    let exponent = -1_000.0 / (f64::from(milliseconds) * f64::from(rate.hz()));
    -exponent.exp_m1() as f32
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "hold is in 0..=2000 ms, at most 192000 frames"
)]
fn hold_frames(milliseconds: f32, rate: SampleRate) -> u32 {
    (f64::from(milliseconds) * f64::from(rate.hz()) / 1_000.0).round() as u32
}

fn linked_level_db(channels: &[&mut [f32]], frame: usize) -> f32 {
    let peak = channels
        .iter()
        .fold(0.0_f32, |peak, channel| peak.max(channel[frame].abs()));
    gain_to_db(peak.max(LEVEL_FLOOR))
}

#[derive(Clone, Copy, Debug, Default)]
struct KeyState {
    input: f32,
    output: f32,
}

#[derive(Debug)]
struct KeyHighPass {
    rate: SampleRate,
    coefficient: Smoother,
    enabled: Smoother,
    state: [KeyState; 2],
}

impl KeyHighPass {
    fn new(rate: SampleRate, frequency: f32) -> Self {
        Self {
            rate,
            coefficient: Smoother::new(high_pass_coefficient(frequency, rate), rate, PARAM_RAMP_MS),
            enabled: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            state: [KeyState::default(); 2],
        }
    }

    fn set_frequency(&mut self, frequency: f32) {
        let coefficient = high_pass_coefficient(frequency, self.rate);
        self.coefficient.set_target(coefficient);
    }

    fn level_db(&mut self, channels: &[&mut [f32]], frame: usize) -> f32 {
        let coefficient = self.coefficient.tick();
        let enabled = self.enabled.tick();
        let mut peak = 0.0_f32;
        for (channel, state) in channels.iter().zip(self.state.iter_mut()) {
            let input = channel[frame];
            let filtered =
                coefficient * (input - state.input) + (2.0 * coefficient - 1.0) * state.output;
            state.input = flush_subnormal(input);
            state.output = flush_subnormal(filtered);
            let key = if enabled == 0.0 {
                input
            } else {
                (1.0 - enabled) * input + enabled * state.output
            };
            peak = peak.max(key.abs());
        }
        gain_to_db(peak.max(LEVEL_FLOOR))
    }

    fn reset(&mut self) {
        self.coefficient.jump(self.coefficient.target());
        self.enabled.jump(self.enabled.target());
        self.state = [KeyState::default(); 2];
    }
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "coefficients are computed in f64 and stored in f32"
)]
fn high_pass_coefficient(frequency: f32, rate: SampleRate) -> f32 {
    let warped = (std::f64::consts::PI * f64::from(frequency) / f64::from(rate.hz())).tan();
    (1.0 / (1.0 + warped)) as f32
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    reason = "tests use bounded frame counts and check exact replay and dry samples"
)]
mod tests {
    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width};

    fn config(rate: SampleRate, width: Width) -> KernelConfig {
        KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid block size")
    }

    fn set<K: Kernel>(kernel: &mut K, values: &[(u16, f32)]) {
        for &(id, value) in values {
            kernel.set_param(ParamId(id), value);
        }
        kernel.reset();
    }

    fn constant<K: Kernel>(kernel: &mut K, input: f32, frames: usize) -> f32 {
        let mut block = [input; MAX_BLOCK_FRAMES];
        let mut remaining = frames;
        let mut last = input;
        while remaining > 0 {
            let count = remaining.min(MAX_BLOCK_FRAMES);
            block[..count].fill(input);
            kernel.process(&mut [&mut block[..count]]);
            last = block[count - 1];
            remaining -= count;
        }
        last
    }

    fn frame<K: Kernel>(kernel: &mut K, input: f32) -> f32 {
        let mut sample = [input];
        kernel.process(&mut [&mut sample]);
        kernel.gain_reduction_db()
    }

    #[test]
    fn compressor_static_curve_and_soft_knee() {
        for rate in SampleRate::ALL {
            let mut kernel = Compressor::new(&config(rate, Width::Mono));
            for &(knee, level, expected) in &[
                (0.0, -30.0, 0.0),
                (0.0, -20.0, 0.0),
                (0.0, -10.0, 7.5),
                (6.0, -23.0, 0.0),
                (6.0, -20.0, 0.5625),
                (6.0, -17.0, 2.25),
                (6.0, -10.0, 7.5),
            ] {
                set(
                    &mut kernel,
                    &[(1, -20.0), (2, 4.0), (3, 1.0), (4, 10.0), (5, knee)],
                );
                let input = db_to_gain(level);
                let output = constant(&mut kernel, input, rate.hz() as usize / 5);
                let measured = gain_to_db(input / output);
                assert!(
                    (measured - expected).abs() < 0.02,
                    "{rate:?}: knee {knee}, level {level}: {measured}"
                );
                assert!((kernel.gain_reduction_db() - expected).abs() < 0.02);
            }
        }
    }

    #[test]
    fn compressor_makeup_and_mix_follow_the_linear_gain_law() {
        for rate in SampleRate::ALL {
            let mut kernel = Compressor::new(&config(rate, Width::Mono));
            for makeup in [0.0, 6.0, 24.0] {
                for mix in [0.0, 25.0, 50.0, 100.0] {
                    set(
                        &mut kernel,
                        &[
                            (1, -20.0),
                            (2, 4.0),
                            (3, 1.0),
                            (4, 10.0),
                            (5, 0.0),
                            (6, makeup),
                            (7, mix),
                        ],
                    );
                    let input = db_to_gain(-10.0);
                    let output = constant(&mut kernel, input, rate.hz() as usize / 5);
                    let blend = mix * 0.01;
                    let expected = (1.0 - blend) + blend * db_to_gain(makeup - 7.5);
                    assert!((output / input / expected - 1.0).abs() < 1e-6);
                    assert!((kernel.gain_reduction_db() - 7.5).abs() < 0.02);
                }
            }
            set(&mut kernel, &[(2, 1.0), (6, 0.0), (7, 100.0)]);
            assert_eq!(constant(&mut kernel, 0.5, MAX_BLOCK_FRAMES), 0.5);
        }
    }

    #[test]
    fn expander_curve_is_bounded_by_range() {
        for rate in SampleRate::ALL {
            let mut kernel = Expander::new(&config(rate, Width::Mono));
            for &(ratio, range, level, expected) in &[
                (2.0, 20.0, -30.0, 0.0),
                (2.0, 20.0, -40.0, 0.0),
                (2.0, 20.0, -50.0, 10.0),
                (4.0, 20.0, -50.0, 20.0),
                (1.0, 20.0, -80.0, 0.0),
                (4.0, 0.0, -80.0, 0.0),
            ] {
                set(
                    &mut kernel,
                    &[(1, -40.0), (2, ratio), (3, range), (4, 1.0), (5, 10.0)],
                );
                let input = db_to_gain(level);
                let output = constant(&mut kernel, input, rate.hz() as usize / 5);
                let measured = gain_to_db(input / output);
                assert!(
                    (measured - expected).abs() < 0.02,
                    "{rate:?}: {level}: {measured}"
                );
            }
        }
    }

    fn measure_step<K: Kernel>(
        kernel: &mut K,
        input: f32,
        boundary: f32,
        rising: bool,
        limit: usize,
    ) -> usize {
        for elapsed in 1..=limit {
            let reduction = frame(kernel, input);
            if (rising && reduction >= boundary) || (!rising && reduction <= boundary) {
                return elapsed;
            }
        }
        panic!("step did not reach {boundary} dB");
    }

    fn near_time(measured: usize, expected: f32) {
        assert!(
            (measured as f32 / expected - 1.0).abs() < 0.1,
            "{measured} frames, expected {expected}"
        );
    }

    #[test]
    fn attack_and_release_time_constants_on_level_steps() {
        for rate in SampleRate::ALL {
            let frames_per_ms = rate.hz() as f32 / 1_000.0;
            let attack = 2.0;
            let release = 100.0;
            let e = (-1.0_f32).exp();
            let limit = rate.hz() as usize;
            let mut compressor = Compressor::new(&config(rate, Width::Mono));
            set(
                &mut compressor,
                &[(1, -20.0), (2, 4.0), (3, attack), (4, release), (5, 0.0)],
            );
            let elapsed = measure_step(
                &mut compressor,
                db_to_gain(-10.0),
                7.5 * (1.0 - e),
                true,
                limit,
            );
            near_time(elapsed, attack * frames_per_ms);
            constant(&mut compressor, db_to_gain(-10.0), limit);
            let elapsed = measure_step(&mut compressor, db_to_gain(-40.0), 7.5 * e, false, limit);
            near_time(elapsed, release * frames_per_ms);

            let mut expander = Expander::new(&config(rate, Width::Mono));
            set(
                &mut expander,
                &[(1, -40.0), (2, 2.0), (3, 20.0), (4, attack), (5, release)],
            );
            let elapsed = measure_step(&mut expander, db_to_gain(-20.0), 20.0 * e, false, limit);
            near_time(elapsed, attack * frames_per_ms);
            constant(&mut expander, db_to_gain(-20.0), limit);
            let elapsed = measure_step(
                &mut expander,
                db_to_gain(-80.0),
                20.0 * (1.0 - e),
                true,
                limit,
            );
            near_time(elapsed, release * frames_per_ms);

            let mut gate = Gate::new(&config(rate, Width::Mono));
            set(
                &mut gate,
                &[
                    (1, -30.0),
                    (2, 20.0),
                    (3, attack),
                    (4, 0.0),
                    (5, release),
                    (6, 0.0),
                ],
            );
            let elapsed = measure_step(&mut gate, db_to_gain(-20.0), 20.0 * e, false, limit);
            near_time(elapsed, attack * frames_per_ms);
            constant(&mut gate, db_to_gain(-20.0), limit);
            let elapsed = measure_step(&mut gate, db_to_gain(-80.0), 20.0 * (1.0 - e), true, limit);
            near_time(elapsed, release * frames_per_ms);
        }
    }

    fn close_after_range_decrease<K: Kernel>(kernel: &mut K, range_id: u16, rate: SampleRate) {
        let open_input = db_to_gain(-20.0);
        constant(kernel, open_input, rate.hz() as usize / 10);
        assert!(kernel.gain_reduction_db() < 1e-4);
        kernel.set_param(ParamId(range_id), 10.0);
        // Finish the specified 20 ms range ramp without resetting detector state.
        constant(kernel, open_input, rate.hz() as usize / 50);
        assert!(kernel.gain_reduction_db() < 1e-4);

        let input = db_to_gain(-80.0);
        let output = constant(kernel, input, rate.hz() as usize * 4);
        let reduction = gain_to_db(input / output);
        let expected = 10.0 * (1.0 - (-1.0_f32).exp());
        assert!(
            (reduction / expected - 1.0).abs() < 0.1,
            "{rate:?}: {}: {reduction} dB after 4 s, expected {expected}",
            std::any::type_name::<K>()
        );
    }

    #[test]
    fn range_decrease_preserves_gate_and_expander_release_time() {
        for rate in SampleRate::ALL {
            let mut gate = Gate::new(&config(rate, Width::Mono));
            set(
                &mut gate,
                &[
                    (1, -30.0),
                    (2, 80.0),
                    (3, 2.0),
                    (4, 0.0),
                    (5, 4_000.0),
                    (6, 6.0),
                ],
            );
            close_after_range_decrease(&mut gate, 2, rate);

            let mut expander = Expander::new(&config(rate, Width::Mono));
            set(
                &mut expander,
                &[(1, -40.0), (2, 2.0), (3, 60.0), (4, 2.0), (5, 4_000.0)],
            );
            close_after_range_decrease(&mut expander, 3, rate);
        }
    }

    #[test]
    fn gate_holds_exactly_then_closes_to_range() {
        for rate in SampleRate::ALL {
            let mut kernel = Gate::new(&config(rate, Width::Mono));
            set(
                &mut kernel,
                &[
                    (1, -30.0),
                    (2, 48.0),
                    (3, 0.05),
                    (4, 5.0),
                    (5, 5.0),
                    (6, 6.0),
                ],
            );
            constant(&mut kernel, db_to_gain(-20.0), rate.hz() as usize / 10);
            // round(0.005 * fs): 240 frames at 48 kHz, 480 at 96 kHz.
            let hold = rate.hz() as usize / 200;
            constant(&mut kernel, db_to_gain(-60.0), hold);
            assert!(kernel.open);
            assert_eq!(kernel.hold_remaining, 0);
            assert!(kernel.gain_reduction_db() < 1e-4);
            assert!(frame(&mut kernel, db_to_gain(-60.0)) > 0.0);
            assert!(!kernel.open);
            let input = db_to_gain(-60.0);
            let output = constant(&mut kernel, input, rate.hz() as usize / 5);
            assert!((gain_to_db(input / output) - 48.0).abs() < 0.02);
        }
    }

    #[test]
    fn gate_hysteresis_uses_distinct_open_and_close_thresholds() {
        let rate = SampleRate::Hz48000;
        let mut kernel = Gate::new(&config(rate, Width::Mono));
        set(&mut kernel, &[(1, -30.0), (4, 0.0), (6, 6.0)]);
        frame(&mut kernel, db_to_gain(-33.0));
        assert!(
            !kernel.open,
            "a closed gate must not open in the hysteresis band"
        );
        frame(&mut kernel, db_to_gain(-29.0));
        assert!(kernel.open);
        constant(&mut kernel, db_to_gain(-33.0), rate.hz() as usize);
        assert!(
            kernel.open,
            "an open gate must stay open in the hysteresis band"
        );
        frame(&mut kernel, db_to_gain(-37.0));
        assert!(!kernel.open);
    }

    fn linked<K: Kernel>(rate: SampleRate, parameters: &[(u16, f32)]) {
        let mut stereo = K::new(&config(rate, Width::Stereo));
        let mut mono = K::new(&config(rate, Width::Mono));
        set(&mut stereo, parameters);
        set(&mut mono, parameters);
        for loud_on_left in [true, false] {
            stereo.reset();
            mono.reset();
            for index in 0..4_096 {
                let loud = if index % 512 < 256 { 0.25 } else { -0.001 };
                let quiet = loud * 0.125;
                let mut loud_mono = [loud];
                let mut left = [if loud_on_left { loud } else { quiet }];
                let mut right = [if loud_on_left { quiet } else { loud }];
                mono.process(&mut [&mut loud_mono]);
                stereo.process(&mut [&mut left, &mut right]);
                let (loud_output, quiet_output) = if loud_on_left {
                    (left[0], right[0])
                } else {
                    (right[0], left[0])
                };
                assert_eq!(
                    loud_output, loud_mono[0],
                    "stereo detector must use the maximum, not the sum"
                );
                assert!((quiet_output / quiet - loud_output / loud).abs() < 1e-6);
                assert_eq!(stereo.gain_reduction_db(), mono.gain_reduction_db());
            }
        }
    }

    #[test]
    fn stereo_link_uses_maximum_and_equal_gain() {
        for rate in SampleRate::ALL {
            linked::<Compressor>(rate, &[(1, -20.0), (8, 1.0), (9, 120.0)]);
            linked::<Gate>(rate, &[(1, -30.0), (4, 1.0)]);
            linked::<Expander>(rate, &[(1, -30.0)]);
        }
    }

    #[test]
    fn compressor_zero_mix_is_bit_exact_dry() {
        for rate in SampleRate::ALL {
            let mut kernel = Compressor::new(&config(rate, Width::Mono));
            set(&mut kernel, &[(1, -60.0), (6, 24.0), (7, 0.0), (8, 1.0)]);
            let original = [0.9, -0.7, 1e-25, -f32::MIN_POSITIVE, 0.0];
            for _ in 0..1_000 {
                let mut block = original;
                kernel.process(&mut [&mut block]);
                assert_eq!(block.map(f32::to_bits), original.map(f32::to_bits));
            }
            assert!(
                kernel.gain_reduction_db() > 0.0,
                "the detector keeps running on the dry path"
            );
        }
    }

    #[test]
    fn key_high_pass_removes_dc_from_detector_not_audio() {
        for rate in SampleRate::ALL {
            let mut filtered = Compressor::new(&config(rate, Width::Mono));
            set(
                &mut filtered,
                &[
                    (1, -30.0),
                    (3, 1.0),
                    (4, 10.0),
                    (5, 0.0),
                    (8, 1.0),
                    (9, 200.0),
                ],
            );
            let output = constant(&mut filtered, 0.5, rate.hz() as usize);
            assert!((output - 0.5).abs() < 1e-5);
            assert!(filtered.gain_reduction_db() < 1e-4);
            let mut unfiltered = Compressor::new(&config(rate, Width::Mono));
            set(
                &mut unfiltered,
                &[(1, -30.0), (3, 1.0), (4, 10.0), (5, 0.0)],
            );
            constant(&mut unfiltered, 0.5, rate.hz() as usize);
            assert!(unfiltered.gain_reduction_db() > 15.0);
        }
    }

    fn render<K: Kernel>(kernel: &mut K, input: &[f32], block_size: usize) -> Vec<f32> {
        let mut output = input.to_vec();
        for block in output.chunks_mut(block_size) {
            kernel.process(&mut [block]);
        }
        output
    }

    fn replay<K: Kernel>(rate: SampleRate, parameters: &[(u16, f32)]) {
        let input: Vec<f32> = (0..8_192)
            .map(|frame| if frame % 2_000 < 1_000 { 0.4 } else { -0.0001 })
            .collect();
        let mut whole = K::new(&config(rate, Width::Mono));
        let mut split = K::new(&config(rate, Width::Mono));
        // Leave the ramps running to check parameter smoothing across blocks.
        for &(id, value) in parameters {
            whole.set_param(ParamId(id), value);
            split.set_param(ParamId(id), value);
        }
        let reference = render(&mut whole, &input, MAX_BLOCK_FRAMES);
        assert_eq!(render(&mut split, &input, 17), reference);
        split.reset();
        whole.reset();
        let reset_reference = render(&mut whole, &input, 512);
        split.set_param(ParamId(u16::MAX), 1.0);
        assert_eq!(split.gain_reduction_db(), 0.0);
        assert_eq!(render(&mut split, &input, 1), reset_reference);
        // The meter is a block maximum, so compare matching one-frame blocks.
        assert_eq!(frame(&mut split, 0.1), frame(&mut whole, 0.1));
    }

    #[test]
    fn block_partition_and_reset_preserve_signal_contract() {
        for rate in SampleRate::ALL {
            replay::<Compressor>(
                rate,
                &[
                    (1, -30.0),
                    (2, 8.0),
                    (6, 6.0),
                    (7, 40.0),
                    (8, 1.0),
                    (9, 300.0),
                ],
            );
            replay::<Gate>(rate, &[(1, -40.0), (2, 60.0), (4, 5.0), (6, 6.0)]);
            replay::<Expander>(rate, &[(1, -30.0), (2, 4.0), (3, 40.0)]);
        }
    }

    #[test]
    fn key_high_pass_is_minus_three_db_at_cutoff() {
        for rate in SampleRate::ALL {
            for cutoff in [20.0, 80.0, 2_000.0] {
                let mut key = KeyHighPass::new(rate, cutoff);
                key.enabled.jump(1.0);
                let frames = rate.hz() as usize;
                let phase_step =
                    2.0 * std::f64::consts::PI * f64::from(cutoff) / f64::from(rate.hz());
                let mut input_energy = 0.0;
                let mut output_energy = 0.0;
                for index in 0..frames {
                    let mut input = [(0.5 * (index as f64 * phase_step).sin()) as f32];
                    key.level_db(&[&mut input], 0);
                    if index >= frames / 2 {
                        input_energy += f64::from(input[0]).powi(2);
                        output_energy += f64::from(key.state[0].output).powi(2);
                    }
                }
                let response = 10.0 * (output_energy / input_energy).log10();
                assert!((response + 10.0 * 2.0_f64.log10()).abs() < 0.02);
            }
        }
    }

    fn meter_peak<K: Kernel>(rate: SampleRate, parameters: &[(u16, f32)]) {
        let mut blockwise = K::new(&config(rate, Width::Mono));
        let mut samplewise = K::new(&config(rate, Width::Mono));
        set(&mut blockwise, parameters);
        set(&mut samplewise, parameters);
        for input in [0.5, 0.0001, 0.25, 0.0] {
            let mut block = [input; MAX_BLOCK_FRAMES];
            blockwise.process(&mut [&mut block]);
            let peak = (0..MAX_BLOCK_FRAMES)
                .map(|_| frame(&mut samplewise, input))
                .fold(0.0_f32, f32::max);
            assert_eq!(blockwise.gain_reduction_db(), peak);
        }
    }

    #[test]
    fn meters_report_the_last_block_maximum() {
        for rate in SampleRate::ALL {
            meter_peak::<Compressor>(rate, &[(3, 1.0), (4, 10.0)]);
            meter_peak::<Gate>(rate, &[(3, 1.0), (4, 0.0), (5, 5.0)]);
            meter_peak::<Expander>(rate, &[(4, 1.0), (5, 5.0)]);
        }
    }

    #[test]
    fn detector_flushes_state_and_long_times_reach_the_curve() {
        for rate in SampleRate::ALL {
            let mut detector = PeakDetector::new(rate, 0.05, 5.0);
            detector.tick(80.0, f64::INFINITY);
            for _ in 0..rate.hz() {
                detector.tick(0.0, f64::INFINITY);
            }
            assert_eq!(detector.peak, 0.0);
            assert_eq!(detector.envelope, 0.0);

            let mut kernel = Expander::new(&config(rate, Width::Mono));
            set(
                &mut kernel,
                &[(1, -40.0), (2, 2.0), (3, 60.0), (4, 50.0), (5, 4_000.0)],
            );
            constant(&mut kernel, 0.1, rate.hz() as usize);
            let input = db_to_gain(-50.0);
            let output = constant(&mut kernel, input, rate.hz() as usize * 40);
            assert!((gain_to_db(input / output) - 10.0).abs() < 0.02);
            let output = constant(&mut kernel, 0.0, MAX_BLOCK_FRAMES);
            assert_eq!(output, 0.0);
            assert!(kernel.gain_reduction_db().is_finite());
        }
    }
}
