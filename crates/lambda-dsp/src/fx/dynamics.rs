//! Linked, feed-forward dynamics. The contract is `spec/dsp/dynamics.md`.

use super::Memo;
use crate::{
    Kernel, KernelConfig, MeterDesc, MeterId, MeterRead, PARAM_RAMP_MS, ParamDesc, ParamId,
    SampleRate, Smoother, Unit, db_to_gain, flush_subnormal, gain_to_db,
};

pub(crate) const LEVEL_FLOOR: f32 = 1e-20;

/// A log-domain compressor with a soft knee, an optional key high-pass and
/// four detector types.
#[derive(Debug)]
pub struct Compressor {
    threshold: Smoother,
    ratio: Smoother,
    knee: Smoother,
    makeup: Smoother,
    mix: Smoother,
    detector: PeakDetector,
    key: KeyHighPass,
    rate: SampleRate,
    kind: CompressorType,
    release_ms: f32,
    mean_square: MeanSquare,
    memory: ReleaseMemory,
    reduction: f32,
    /// The largest detector level of the last block, in dB.
    detector_db: f32,
    /// `gain_to_db` of the peak key level.
    peak_db: Memo,
    /// The level in dB of the mean-square key.
    mean_square_db: Memo,
    /// `db_to_gain` of the wet path level.
    wet_gain: Memo,
}

/// The detector type of a [`Compressor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompressorType {
    /// Peak key and one release stage: the original behaviour.
    Peak,
    /// Mean-square key and one release stage.
    Rms,
    /// Mean-square key, a knee of at least 12 dB and a two-stage release.
    SlowOpto,
    /// Peak key and an auto release that is fast after short peaks.
    Punch,
}

impl CompressorType {
    fn from_param(value: f32) -> Self {
        match value {
            1.0 => Self::Rms,
            2.0 => Self::SlowOpto,
            3.0 => Self::Punch,
            _ => Self::Peak,
        }
    }

    /// The fast-stage release time for a release parameter of `release_ms`.
    fn fast_release_ms(self, release_ms: f32) -> f32 {
        match self {
            Self::Punch => release_ms * 0.25,
            Self::Peak | Self::Rms | Self::SlowOpto => release_ms,
        }
    }

    /// The gain computer of this type. Slow opto widens the knee to at
    /// least [`OPTO_MIN_KNEE_DB`].
    fn computer(self, threshold: f32, ratio: f32, knee: f32) -> GainComputer {
        GainComputer {
            threshold,
            ratio,
            knee: if self == Self::SlowOpto {
                knee.max(OPTO_MIN_KNEE_DB)
            } else {
                knee
            },
            mode: CurveMode::Compress,
        }
    }

    /// The charge and discharge times of the release memory.
    fn memory_ms(self, release_ms: f32) -> (f32, f32) {
        match self {
            Self::SlowOpto => (release_ms * 4.0, release_ms * 10.0),
            Self::Peak | Self::Rms | Self::Punch => (release_ms, release_ms),
        }
    }
}

/// The smallest knee of the slow opto type, in dB.
const OPTO_MIN_KNEE_DB: f32 = 12.0;
/// The share of the release memory that holds the slow opto reduction.
const OPTO_MEMORY_WEIGHT: f32 = 0.5;
/// The time constant of the mean-square key, in ms.
const MEAN_SQUARE_MS: f32 = 10.0;

impl Compressor {
    fn retime(&mut self) {
        self.detector
            .set_release(self.kind.fast_release_ms(self.release_ms));
        let (charge, discharge) = self.kind.memory_ms(self.release_ms);
        self.memory.set_times(charge, discharge, self.rate);
    }

    /// One block, keyed from `key` or from the audio. See
    /// [`Kernel::process_keyed`].
    fn run(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut listen: Option<&mut [&mut [f32]]>,
    ) {
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
        for frame in 0..channels[0].len() {
            let input = KeyFrame::read(channels, key, frame);
            let peak = self.key.filter(input.samples());
            let keys = &self.key.keys[..input.len];
            write_listen(&mut listen, frame, keys);
            let mean_square = self.mean_square.tick(keys);
            // Only the level of the detector type is converted to dB.
            let level = match self.kind {
                CompressorType::Peak | CompressorType::Punch => {
                    self.peak_db.get(peak.max(LEVEL_FLOOR), gain_to_db)
                }
                CompressorType::Rms | CompressorType::SlowOpto => self
                    .mean_square_db
                    .get(mean_square.max(LEVEL_FLOOR), |power| 10.0 * power.log10()),
            };
            self.detector_db = self.detector_db.max(level);
            let threshold = self.threshold.tick();
            let ratio = self.ratio.tick();
            let knee = self.knee.tick();
            let curve = self.kind.computer(threshold, ratio, knee);
            let target = curve.reduction_db(level);
            let fast = self.detector.tick(target, f64::INFINITY);
            let reduction = match self.kind {
                CompressorType::Peak | CompressorType::Rms => {
                    self.memory.follow(fast);
                    fast
                }
                CompressorType::SlowOpto => fast.max(OPTO_MEMORY_WEIGHT * self.memory.tick(target)),
                CompressorType::Punch => fast.max(self.memory.tick(target)),
            };
            self.reduction = self.reduction.max(reduction);
            let wet_gain = self
                .wet_gain
                .get(self.makeup.tick() - reduction, db_to_gain);
            let mix = self.mix.tick() * 0.01;
            // Keep a fully dry path bit-identical, including very small samples.
            if mix > 0.0 {
                let gain = parallel_gain(mix, wet_gain);
                for channel in channels.iter_mut() {
                    channel[frame] = flush_subnormal(channel[frame] * gain);
                }
            }
        }
    }

    /// The settled static curve.
    pub(crate) fn transfer(&self) -> CompressorCurve {
        CompressorCurve {
            computer: self.kind.computer(
                self.threshold.value(),
                self.ratio.value(),
                self.knee.value(),
            ),
            makeup_db: self.makeup.value(),
            mix: self.mix.value() * 0.01,
        }
    }
}

/// The linear gain of a parallel mix: the dry path, mixed with a wet path
/// of linear gain `wet_gain` by the wet fraction `mix` (0 to 1).
pub(crate) fn parallel_gain(mix: f32, wet_gain: f32) -> f32 {
    (1.0 - mix) + mix * wet_gain
}

/// The settled static curve of a [`Compressor`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct CompressorCurve {
    computer: GainComputer,
    makeup_db: f32,
    mix: f32,
}

impl CompressorCurve {
    /// The output level for a key level of `input_db`, both in dBFS. At a
    /// settled level every type's reduction is the gain-computer target.
    pub(crate) fn output_db(&self, input_db: f32) -> f32 {
        let wet = db_to_gain(self.makeup_db - self.computer.reduction_db(input_db));
        input_db + gain_to_db(parallel_gain(self.mix, wet))
    }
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
        ParamDesc::toggle(8, "key_hp_enabled", "Key high-pass", false).in_group("Key filter", 1),
        ParamDesc::log(
            9,
            "key_hp_freq_hz",
            "Key high-pass frequency",
            Unit::Hz,
            20.0,
            2_000.0,
            80.0,
        )
        .in_group("Key filter", 1),
        ParamDesc::choice(
            10,
            "type",
            "Type",
            &["Peak", "RMS", "Slow opto", "Punch"],
            0,
        ),
    ];

    const METERS: &'static [MeterDesc] = &[MeterDesc::DETECTOR];

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let params = Self::PARAMS;
        let release_ms = params[3].default;
        let kind = CompressorType::from_param(params[9].default);
        let mut kernel = Self {
            threshold: Smoother::new(params[0].default, rate, PARAM_RAMP_MS),
            ratio: Smoother::new(params[1].default, rate, PARAM_RAMP_MS),
            knee: Smoother::new(params[4].default, rate, PARAM_RAMP_MS),
            makeup: Smoother::new(params[5].default, rate, PARAM_RAMP_MS),
            mix: Smoother::new(params[6].default, rate, PARAM_RAMP_MS),
            detector: PeakDetector::new(rate, params[2].default, release_ms),
            key: KeyHighPass::new(rate, params[8].default),
            rate,
            kind,
            release_ms,
            mean_square: MeanSquare::new(rate),
            memory: ReleaseMemory::default(),
            reduction: 0.0,
            detector_db: f32::NEG_INFINITY,
            peak_db: Memo::new(LEVEL_FLOOR, gain_to_db),
            mean_square_db: Memo::new(LEVEL_FLOOR, |power| 10.0 * power.log10()),
            wet_gain: Memo::new(0.0, db_to_gain),
        };
        kernel.retime();
        kernel
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.threshold.set_target(value),
            2 => self.ratio.set_target(value),
            3 => self.detector.set_attack(value),
            4 => {
                self.release_ms = value;
                self.retime();
            }
            5 => self.knee.set_target(value),
            6 => self.makeup.set_target(value),
            7 => self.mix.set_target(value),
            8 => self.key.enabled.set_target(value),
            9 => self.key.set_frequency(value),
            10 => {
                self.kind = CompressorType::from_param(value);
                self.retime();
            }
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
        self.mean_square.reset();
        self.memory.reset();
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.reduction
    }

    fn meters(&self, values: &mut [f32]) {
        if let Some(value) = values.first_mut() {
            *value = self.detector_db;
        }
    }
}

/// A linked gate with hysteresis, an exact hold timer, a finite range and a
/// key filter.
#[derive(Debug)]
pub struct Gate {
    rate: SampleRate,
    threshold: Smoother,
    range: Smoother,
    hold: Smoother,
    hysteresis: Smoother,
    detector: PeakDetector,
    key_mode: KeyFilter,
    key: KeySvf,
    open: bool,
    hold_remaining: u32,
    reduction: f32,
    /// The largest key level of the last block, in dB.
    detector_db: f32,
    /// `gain_to_db` of the key peak.
    level_db: Memo,
    /// `db_to_gain` of the negated reduction.
    gain: Memo,
}

/// The key filter of a [`Gate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyFilter {
    Off,
    HighPass,
    LowPass,
    BandPass,
}

impl KeyFilter {
    fn from_param(value: f32) -> Self {
        match value {
            1.0 => Self::HighPass,
            2.0 => Self::LowPass,
            3.0 => Self::BandPass,
            _ => Self::Off,
        }
    }
}

/// The meter of a [`Gate`]'s state: 1 while open (also during hold), 0
/// while closed, at the last frame of the block.
const GATE_OPEN: MeterDesc = MeterDesc {
    id: MeterId(2),
    key: "open",
    name: "Open",
    unit: Unit::None,
    read: MeterRead::Last,
    group: None,
};

impl Gate {
    /// One block, keyed from `key` or from the audio. See
    /// [`Kernel::process_keyed`].
    fn run(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut listen: Option<&mut [&mut [f32]]>,
    ) {
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
        let damping = if self.key_mode == KeyFilter::BandPass {
            SVF_BAND_DAMPING
        } else {
            SVF_BUTTERWORTH_DAMPING
        };
        // A settled frequency gives the same coefficients on every frame.
        let settled = self
            .key
            .warp
            .is_settled()
            .then(|| self.key.coefficients(damping));
        for frame in 0..channels[0].len() {
            // The filter runs in every mode, so a mode change starts from warm state.
            let coefficients = settled.unwrap_or_else(|| self.key.coefficients(damping));
            let input = KeyFrame::read(channels, key, frame);
            let mut keys = [0.0_f32; 2];
            let mut peak = 0.0_f32;
            for (index, (sample, out)) in input.samples().iter().zip(&mut keys).enumerate() {
                let output = self.key.tick(index, *sample, &coefficients);
                *out = match self.key_mode {
                    KeyFilter::Off => *sample,
                    KeyFilter::HighPass => output.high,
                    KeyFilter::LowPass => output.low,
                    KeyFilter::BandPass => output.band,
                };
                peak = peak.max(out.abs());
            }
            write_listen(&mut listen, frame, &keys[..input.len]);
            let level = self.level_db.get(peak.max(LEVEL_FLOOR), gain_to_db);
            self.detector_db = self.detector_db.max(level);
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
            let gain = self.gain.get(-reduction, db_to_gain);
            for channel in channels.iter_mut() {
                channel[frame] = flush_subnormal(channel[frame] * gain);
            }
        }
    }

    /// The settled static curve of a closed gate.
    pub(crate) fn transfer(&self) -> GateCurve {
        GateCurve {
            threshold: self.threshold.value(),
            range: self.range.value(),
        }
    }
}

/// The settled static curve of a closed [`Gate`]: it opens at the threshold
/// and attenuates by the range below it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GateCurve {
    threshold: f32,
    range: f32,
}

impl GateCurve {
    /// The output level for a key level of `input_db`, both in dBFS.
    pub(crate) fn output_db(self, input_db: f32) -> f32 {
        if input_db >= self.threshold {
            input_db
        } else {
            input_db - self.range
        }
    }
}

impl Kernel for Gate {
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::linear(1, "threshold_db", "Threshold", Unit::Db, -80.0, 0.0, -36.0),
        ParamDesc::linear(2, "range_db", "Range", Unit::Db, 0.0, 80.0, 18.0),
        ParamDesc::log(3, "attack_ms", "Attack", Unit::Ms, 0.05, 50.0, 4.0),
        ParamDesc::linear(4, "hold_ms", "Hold", Unit::Ms, 0.0, 2_000.0, 60.0),
        ParamDesc::log(5, "release_ms", "Release", Unit::Ms, 5.0, 4_000.0, 120.0),
        ParamDesc::linear(6, "hysteresis_db", "Hysteresis", Unit::Db, 0.0, 24.0, 3.0),
        ParamDesc::choice(
            7,
            "key_filter",
            "Key filter",
            &["Off", "High-pass", "Low-pass", "Band-pass"],
            0,
        )
        .in_group("Key filter", 1),
        ParamDesc::log(
            8,
            "key_freq_hz",
            "Key filter frequency",
            Unit::Hz,
            20.0,
            20_000.0,
            1_000.0,
        )
        .in_group("Key filter", 1),
    ];

    const METERS: &'static [MeterDesc] = &[MeterDesc::DETECTOR, GATE_OPEN];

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
            key_mode: KeyFilter::from_param(params[6].default),
            key: KeySvf::new(rate, params[7].default),
            open: false,
            hold_remaining: 0,
            reduction: 0.0,
            detector_db: f32::NEG_INFINITY,
            level_db: Memo::new(LEVEL_FLOOR, gain_to_db),
            gain: Memo::new(0.0, db_to_gain),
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
            7 => self.key_mode = KeyFilter::from_param(value),
            8 => self.key.set_frequency(value),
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
        for smoother in [
            &mut self.threshold,
            &mut self.range,
            &mut self.hold,
            &mut self.hysteresis,
        ] {
            smoother.jump(smoother.target());
        }
        self.detector.reset();
        self.key.reset();
        self.open = false;
        self.hold_remaining = 0;
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.reduction
    }

    fn meters(&self, values: &mut [f32]) {
        let open = if self.open { 1.0 } else { 0.0 };
        for (value, meter) in values.iter_mut().zip([self.detector_db, open]) {
            *value = meter;
        }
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
    /// The largest input level of the last block, in dB.
    detector_db: f32,
    /// `gain_to_db` of the linked peak.
    level_db: Memo,
    /// `db_to_gain` of the negated reduction.
    gain: Memo,
}

impl Expander {
    /// One block, keyed from `key` or from the audio. See
    /// [`Kernel::process_keyed`].
    fn run(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut listen: Option<&mut [&mut [f32]]>,
    ) {
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
        for frame in 0..channels[0].len() {
            let input = KeyFrame::read(channels, key, frame);
            write_listen(&mut listen, frame, input.samples());
            let peak = input
                .samples()
                .iter()
                .fold(0.0_f32, |peak, key| peak.max(key.abs()));
            let level = self.level_db.get(peak.max(LEVEL_FLOOR), gain_to_db);
            self.detector_db = self.detector_db.max(level);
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
            let gain = self.gain.get(-reduction, db_to_gain);
            for channel in channels.iter_mut() {
                channel[frame] = flush_subnormal(channel[frame] * gain);
            }
        }
    }

    /// The settled static curve.
    pub(crate) fn transfer(&self) -> ExpanderCurve {
        ExpanderCurve {
            computer: GainComputer {
                threshold: self.threshold.value(),
                ratio: self.ratio.value(),
                knee: 0.0,
                mode: CurveMode::Expand,
            },
            range: self.range.value(),
        }
    }
}

/// The settled static curve of an [`Expander`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct ExpanderCurve {
    computer: GainComputer,
    range: f32,
}

impl ExpanderCurve {
    /// The output level for an input level of `input_db`, both in dBFS.
    pub(crate) fn output_db(&self, input_db: f32) -> f32 {
        input_db - self.computer.reduction_db(input_db).min(self.range)
    }
}

impl Kernel for Expander {
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::linear(1, "threshold_db", "Threshold", Unit::Db, -80.0, 0.0, -40.0),
        ParamDesc::log(2, "ratio", "Ratio", Unit::Ratio, 1.0, 8.0, 2.0),
        ParamDesc::linear(3, "range_db", "Range", Unit::Db, 0.0, 60.0, 20.0),
        ParamDesc::log(4, "attack_ms", "Attack", Unit::Ms, 0.05, 50.0, 2.0),
        ParamDesc::log(5, "release_ms", "Release", Unit::Ms, 5.0, 4_000.0, 150.0),
    ];

    const METERS: &'static [MeterDesc] = &[MeterDesc::DETECTOR];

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
            detector_db: f32::NEG_INFINITY,
            level_db: Memo::new(LEVEL_FLOOR, gain_to_db),
            gain: Memo::new(0.0, db_to_gain),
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
        for smoother in [&mut self.threshold, &mut self.ratio, &mut self.range] {
            smoother.jump(smoother.target());
        }
        self.detector.reset();
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.reduction
    }

    fn meters(&self, values: &mut [f32]) {
        if let Some(value) = values.first_mut() {
            *value = self.detector_db;
        }
    }
}

/// A linked dual-threshold downward expander for spill control. A gentle
/// slope works between the two thresholds and a steep slope below the lower
/// one. The key has an optional high-pass and low-pass.
#[derive(Debug)]
pub struct DualExpander {
    rate: SampleRate,
    upper_threshold: Smoother,
    upper_ratio: Smoother,
    lower_threshold: Smoother,
    lower_ratio: Smoother,
    range: Smoother,
    hold: Smoother,
    detector: PeakDetector,
    key_high_pass: KeySvf,
    key_low_pass: KeySvf,
    high_pass_on: bool,
    low_pass_on: bool,
    open: bool,
    hold_remaining: u32,
    reduction: f32,
    /// The largest key level of the last block, in dB.
    detector_db: f32,
    /// `gain_to_db` of the key peak.
    level_db: Memo,
    /// `db_to_gain` of the negated reduction.
    gain: Memo,
}

impl DualExpander {
    /// One block, keyed from `key` or from the audio. See
    /// [`Kernel::process_keyed`].
    fn run(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut listen: Option<&mut [&mut [f32]]>,
    ) {
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
        // A settled frequency gives the same coefficients on every frame.
        let settled = |svf: &mut KeySvf| {
            svf.warp
                .is_settled()
                .then(|| svf.coefficients(SVF_BUTTERWORTH_DAMPING))
        };
        let settled_high_pass = settled(&mut self.key_high_pass);
        let settled_low_pass = settled(&mut self.key_low_pass);
        for frame in 0..channels[0].len() {
            // Both filters run while off, so switching one on starts from warm state.
            let high_pass = settled_high_pass
                .unwrap_or_else(|| self.key_high_pass.coefficients(SVF_BUTTERWORTH_DAMPING));
            let low_pass = settled_low_pass
                .unwrap_or_else(|| self.key_low_pass.coefficients(SVF_BUTTERWORTH_DAMPING));
            let input = KeyFrame::read(channels, key, frame);
            let mut keys = [0.0_f32; 2];
            let mut peak = 0.0_f32;
            for (index, (sample, out)) in input.samples().iter().zip(&mut keys).enumerate() {
                let filtered = self.key_high_pass.tick(index, *sample, &high_pass).high;
                let stage = if self.high_pass_on { filtered } else { *sample };
                let filtered = self.key_low_pass.tick(index, stage, &low_pass).low;
                *out = if self.low_pass_on { filtered } else { stage };
                peak = peak.max(out.abs());
            }
            write_listen(&mut listen, frame, &keys[..input.len]);
            let level = self.level_db.get(peak.max(LEVEL_FLOOR), gain_to_db);
            self.detector_db = self.detector_db.max(level);
            let curve = DualCurve::new(
                self.upper_threshold.tick(),
                self.upper_ratio.tick(),
                self.lower_threshold.tick(),
                self.lower_ratio.tick(),
                self.range.tick(),
            );
            let range = curve.range;
            let hold = self.hold.tick();
            if level >= curve.upper {
                self.open = true;
                self.hold_remaining = hold_frames(hold, self.rate);
            } else if self.open {
                if self.hold_remaining == 0 {
                    self.open = false;
                } else {
                    self.hold_remaining -= 1;
                }
            }
            let target = if self.open {
                0.0
            } else {
                curve.closed_db(level)
            };
            let lift = self.detector.tick(range - target, f64::from(range));
            let reduction = (range - lift).max(0.0);
            self.reduction = self.reduction.max(reduction);
            let gain = self.gain.get(-reduction, db_to_gain);
            for channel in channels.iter_mut() {
                channel[frame] = flush_subnormal(channel[frame] * gain);
            }
        }
    }

    /// The settled static curve.
    pub(crate) fn transfer(&self) -> DualCurve {
        DualCurve::new(
            self.upper_threshold.value(),
            self.upper_ratio.value(),
            self.lower_threshold.value(),
            self.lower_ratio.value(),
            self.range.value(),
        )
    }
}

/// The static law of a [`DualExpander`]: a gentle slope between the two
/// thresholds and a steep slope below the lower one, limited to the range.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DualCurve {
    upper: f32,
    upper_ratio: f32,
    /// The lower threshold, at most the upper one.
    lower: f32,
    lower_ratio: f32,
    range: f32,
}

impl DualCurve {
    fn new(upper: f32, upper_ratio: f32, lower: f32, lower_ratio: f32, range: f32) -> Self {
        Self {
            upper,
            upper_ratio,
            lower: lower.min(upper),
            lower_ratio,
            range,
        }
    }

    /// The reduction target of a closed expander at a key level of `level`
    /// dB, in dB.
    fn closed_db(&self, level: f32) -> f32 {
        let gentle = GainComputer {
            threshold: self.upper,
            ratio: self.upper_ratio,
            knee: 0.0,
            mode: CurveMode::Expand,
        };
        let steep = GainComputer {
            threshold: self.lower,
            ratio: self.lower_ratio,
            knee: 0.0,
            mode: CurveMode::Expand,
        };
        (gentle.reduction_db(level.max(self.lower)) + steep.reduction_db(level)).min(self.range)
    }

    /// The settled output level for a key level of `input_db`, both in
    /// dBFS. Below the upper threshold the expander closes after its hold.
    pub(crate) fn output_db(&self, input_db: f32) -> f32 {
        if input_db >= self.upper {
            input_db
        } else {
            input_db - self.closed_db(input_db)
        }
    }
}

impl Kernel for DualExpander {
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::linear(
            1,
            "upper_threshold_db",
            "Upper threshold",
            Unit::Db,
            -80.0,
            0.0,
            -30.0,
        ),
        ParamDesc::log(2, "upper_ratio", "Upper ratio", Unit::Ratio, 1.0, 4.0, 1.5),
        ParamDesc::linear(
            3,
            "lower_threshold_db",
            "Lower threshold",
            Unit::Db,
            -80.0,
            0.0,
            -50.0,
        ),
        ParamDesc::log(4, "lower_ratio", "Lower ratio", Unit::Ratio, 1.0, 10.0, 4.0),
        ParamDesc::linear(5, "range_db", "Range", Unit::Db, 0.0, 80.0, 40.0),
        ParamDesc::log(6, "attack_ms", "Attack", Unit::Ms, 0.05, 50.0, 1.0),
        ParamDesc::linear(7, "hold_ms", "Hold", Unit::Ms, 0.0, 2_000.0, 50.0),
        ParamDesc::log(8, "release_ms", "Release", Unit::Ms, 5.0, 4_000.0, 200.0),
        ParamDesc::toggle(9, "key_hp_enabled", "Key high-pass", false).in_group("Key filter", 1),
        ParamDesc::log(
            10,
            "key_hp_freq_hz",
            "Key high-pass frequency",
            Unit::Hz,
            20.0,
            4_000.0,
            100.0,
        )
        .in_group("Key filter", 1),
        ParamDesc::toggle(11, "key_lp_enabled", "Key low-pass", false).in_group("Key filter", 1),
        ParamDesc::log(
            12,
            "key_lp_freq_hz",
            "Key low-pass frequency",
            Unit::Hz,
            200.0,
            20_000.0,
            8_000.0,
        )
        .in_group("Key filter", 1),
    ];

    const METERS: &'static [MeterDesc] = &[MeterDesc::DETECTOR];

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let params = Self::PARAMS;
        let smoother = |index: usize| Smoother::new(params[index].default, rate, PARAM_RAMP_MS);
        Self {
            rate,
            upper_threshold: smoother(0),
            upper_ratio: smoother(1),
            lower_threshold: smoother(2),
            lower_ratio: smoother(3),
            range: smoother(4),
            hold: smoother(6),
            detector: PeakDetector::new(rate, params[5].default, params[7].default),
            key_high_pass: KeySvf::new(rate, params[9].default),
            key_low_pass: KeySvf::new(rate, params[11].default),
            high_pass_on: params[8].default != 0.0,
            low_pass_on: params[10].default != 0.0,
            open: false,
            hold_remaining: 0,
            reduction: 0.0,
            detector_db: f32::NEG_INFINITY,
            level_db: Memo::new(LEVEL_FLOOR, gain_to_db),
            gain: Memo::new(0.0, db_to_gain),
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.upper_threshold.set_target(value),
            2 => self.upper_ratio.set_target(value),
            3 => self.lower_threshold.set_target(value),
            4 => self.lower_ratio.set_target(value),
            5 => self.range.set_target(value),
            6 => self.detector.set_attack(value),
            7 => self.hold.set_target(value),
            8 => self.detector.set_release(value),
            9 => self.high_pass_on = value != 0.0,
            10 => self.key_high_pass.set_frequency(value),
            11 => self.low_pass_on = value != 0.0,
            12 => self.key_low_pass.set_frequency(value),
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
        for smoother in [
            &mut self.upper_threshold,
            &mut self.upper_ratio,
            &mut self.lower_threshold,
            &mut self.lower_ratio,
            &mut self.range,
            &mut self.hold,
        ] {
            smoother.jump(smoother.target());
        }
        self.detector.reset();
        self.key_high_pass.reset();
        self.key_low_pass.reset();
        self.open = false;
        self.hold_remaining = 0;
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.reduction
    }

    fn meters(&self, values: &mut [f32]) {
        if let Some(value) = values.first_mut() {
            *value = self.detector_db;
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum CurveMode {
    Compress,
    Expand,
}

#[derive(Clone, Copy, Debug)]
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
pub(crate) fn time_step(milliseconds: f32, rate: SampleRate) -> f32 {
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

/// The detector input of one frame: the side-chain key channels, or the
/// audio channels when there is no key. At most two channels.
#[derive(Clone, Copy, Debug)]
pub(crate) struct KeyFrame {
    samples: [f32; 2],
    /// The key channel count: 1 or 2.
    pub(crate) len: usize,
}

impl KeyFrame {
    pub(crate) fn read(audio: &[&mut [f32]], key: Option<&[&[f32]]>, frame: usize) -> Self {
        let mut samples = [0.0; 2];
        let len = if let Some(key) = key {
            for (sample, channel) in samples.iter_mut().zip(key) {
                *sample = channel[frame];
            }
            key.len()
        } else {
            for (sample, channel) in samples.iter_mut().zip(audio) {
                *sample = channel[frame];
            }
            audio.len()
        };
        Self {
            samples,
            len: len.min(2),
        }
    }

    pub(crate) fn samples(&self) -> &[f32] {
        &self.samples[..self.len]
    }
}

/// Writes the filtered key of `frame` to the listen output, one channel per
/// key channel.
pub(crate) fn write_listen(listen: &mut Option<&mut [&mut [f32]]>, frame: usize, keys: &[f32]) {
    if let Some(listen) = listen {
        for (channel, key) in listen.iter_mut().zip(keys) {
            channel[frame] = *key;
        }
    }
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
    /// The key samples of the last frame, one per channel.
    keys: [f32; 2],
}

impl KeyHighPass {
    fn new(rate: SampleRate, frequency: f32) -> Self {
        Self {
            rate,
            coefficient: Smoother::new(high_pass_coefficient(frequency, rate), rate, PARAM_RAMP_MS),
            enabled: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            state: [KeyState::default(); 2],
            keys: [0.0; 2],
        }
    }

    fn set_frequency(&mut self, frequency: f32) {
        let coefficient = high_pass_coefficient(frequency, self.rate);
        self.coefficient.set_target(coefficient);
    }

    /// Filters and blends one frame of key samples into `keys` and returns
    /// their linked peak magnitude.
    fn filter(&mut self, samples: &[f32]) -> f32 {
        let coefficient = self.coefficient.tick();
        let enabled = self.enabled.tick();
        let mut peak = 0.0_f32;
        for ((&input, state), last) in samples
            .iter()
            .zip(self.state.iter_mut())
            .zip(self.keys.iter_mut())
        {
            let filtered =
                coefficient * (input - state.input) + (2.0 * coefficient - 1.0) * state.output;
            state.input = flush_subnormal(input);
            state.output = flush_subnormal(filtered);
            let key = if enabled == 0.0 {
                input
            } else {
                (1.0 - enabled) * input + enabled * state.output
            };
            *last = key;
            peak = peak.max(key.abs());
        }
        peak
    }

    fn reset(&mut self) {
        self.coefficient.jump(self.coefficient.target());
        self.enabled.jump(self.enabled.target());
        self.state = [KeyState::default(); 2];
        self.keys = [0.0; 2];
    }
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "coefficients are computed in f64 and stored in f32"
)]
pub(crate) fn high_pass_coefficient(frequency: f32, rate: SampleRate) -> f32 {
    let warped = (std::f64::consts::PI * f64::from(frequency) / f64::from(rate.hz())).tan();
    (1.0 / (1.0 + warped)) as f32
}

/// A one-pole mean-square follower of the key, one state per channel.
#[derive(Debug)]
struct MeanSquare {
    step: f32,
    state: [f32; 2],
}

impl MeanSquare {
    fn new(rate: SampleRate) -> Self {
        Self {
            step: time_step(MEAN_SQUARE_MS, rate),
            state: [0.0; 2],
        }
    }

    /// Advances each channel and returns the largest mean square.
    fn tick(&mut self, keys: &[f32]) -> f32 {
        let mut largest = 0.0_f32;
        for (key, state) in keys.iter().zip(self.state.iter_mut()) {
            *state = flush_subnormal(*state + self.step * (key * key - *state));
            largest = largest.max(*state);
        }
        largest
    }

    fn reset(&mut self) {
        self.state = [0.0; 2];
    }
}

/// The slow stage of a two-stage release: a one-pole on the desired reduction
/// that charges at one rate and discharges at another.
#[derive(Debug, Default)]
struct ReleaseMemory {
    charge_step: f32,
    discharge_step: f32,
    value: f64,
}

impl ReleaseMemory {
    fn set_times(&mut self, charge_ms: f32, discharge_ms: f32, rate: SampleRate) {
        self.charge_step = time_step(charge_ms, rate);
        self.discharge_step = time_step(discharge_ms, rate);
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the memory is a bounded dB control value"
    )]
    fn tick(&mut self, input: f32) -> f32 {
        let input = f64::from(input);
        let step = if input > self.value {
            self.charge_step
        } else {
            self.discharge_step
        };
        self.value += f64::from(step) * (input - self.value);
        if self.value.abs() < f64::from(LEVEL_FLOOR) {
            self.value = 0.0;
        }
        self.value as f32
    }

    /// Copies the fast detector output, so a later type change starts without
    /// a step.
    fn follow(&mut self, input: f32) {
        self.value = f64::from(input);
    }

    fn reset(&mut self) {
        self.value = 0.0;
    }
}

/// The damping `k = 1/Q` of a Butterworth (Q = 0.7071) key filter.
const SVF_BUTTERWORTH_DAMPING: f32 = std::f32::consts::SQRT_2;
/// The damping of the one-octave (Q = 1.4142) key band-pass.
const SVF_BAND_DAMPING: f32 = std::f32::consts::FRAC_1_SQRT_2;

#[derive(Clone, Copy, Debug)]
struct SvfCoefficients {
    damping: f32,
    a1: f32,
    a2: f32,
    a3: f32,
}

#[derive(Clone, Copy, Debug)]
struct SvfOutput {
    low: f32,
    /// The band output scaled by the damping: unity gain at the centre.
    band: f32,
    high: f32,
}

/// A topology-preserving-transform state-variable filter for a key signal,
/// with one state per channel and a ramped warped frequency.
#[derive(Debug)]
struct KeySvf {
    rate: SampleRate,
    warp: Smoother,
    state: [[f32; 2]; 2],
}

impl KeySvf {
    fn new(rate: SampleRate, frequency: f32) -> Self {
        Self {
            rate,
            warp: Smoother::new(svf_warp(frequency, rate), rate, PARAM_RAMP_MS),
            state: [[0.0; 2]; 2],
        }
    }

    fn set_frequency(&mut self, frequency: f32) {
        self.warp.set_target(svf_warp(frequency, self.rate));
    }

    /// Advances the frequency ramp one frame and returns the coefficients.
    fn coefficients(&mut self, damping: f32) -> SvfCoefficients {
        let g = self.warp.tick();
        let a1 = 1.0 / (1.0 + g * (g + damping));
        let a2 = g * a1;
        SvfCoefficients {
            damping,
            a1,
            a2,
            a3: g * a2,
        }
    }

    fn tick(&mut self, channel: usize, input: f32, c: &SvfCoefficients) -> SvfOutput {
        let [ic1, ic2] = &mut self.state[channel];
        let v3 = input - *ic2;
        let v1 = c.a1 * *ic1 + c.a2 * v3;
        let v2 = *ic2 + c.a2 * *ic1 + c.a3 * v3;
        *ic1 = flush_subnormal(2.0 * v1 - *ic1);
        *ic2 = flush_subnormal(2.0 * v2 - *ic2);
        SvfOutput {
            low: v2,
            band: c.damping * v1,
            high: input - c.damping * v1 - v2,
        }
    }

    fn reset(&mut self) {
        self.warp.jump(self.warp.target());
        self.state = [[0.0; 2]; 2];
    }
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "coefficients are computed in f64 and stored in f32"
)]
fn svf_warp(frequency: f32, rate: SampleRate) -> f32 {
    (std::f64::consts::PI * f64::from(frequency) / f64::from(rate.hz())).tan() as f32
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
    use crate::{MAX_BLOCK_FRAMES, MAX_METERS, Width};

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

    /// Runs `input` through `kernel` in blocks of 256 frames and returns
    /// the meter values of the last block.
    fn block_meters<K: Kernel>(kernel: &mut K, input: &[f32]) -> [f32; MAX_METERS] {
        let mut audio = input.to_vec();
        for block in audio.chunks_mut(256) {
            kernel.process(&mut [block]);
        }
        let mut values = [f32::NAN; MAX_METERS];
        kernel.meters(&mut values);
        values
    }

    /// Spec "Meters": a 1 kHz sine at -10 dBFS peak, over every threshold,
    /// reads its peak level as the detector level of each kind (the RMS
    /// compressor type 3.01 dB lower). The gate reads open while the sine
    /// plays and closed after its hold, and silence reads the level floor.
    #[test]
    fn detector_meters_read_the_key_level_and_the_gate_state() {
        for rate in SampleRate::ALL {
            let config = config(rate, Width::Mono);
            let hz = f64::from(rate.hz());
            let sine: Vec<f32> = (0..rate.hz() / 5)
                .map(|n| {
                    (f64::from(db_to_gain(-10.0))
                        * (std::f64::consts::TAU * 1_000.0 * f64::from(n) / hz).sin())
                        as f32
                })
                .collect();
            let near = |value: f32, expected: f32, what: &str| {
                assert!(
                    (value - expected).abs() < 0.05,
                    "{rate:?} {what}: {value} dB, expected {expected} dB"
                );
            };
            let mut peak = Compressor::new(&config);
            set(&mut peak, &[(1, -20.0)]);
            near(block_meters(&mut peak, &sine)[0], -10.0, "compressor");
            let mut rms = Compressor::new(&config);
            set(&mut rms, &[(1, -20.0), (10, 1.0)]);
            near(block_meters(&mut rms, &sine)[0], -13.0103, "RMS compressor");
            let mut expander = Expander::new(&config);
            near(block_meters(&mut expander, &sine)[0], -10.0, "expander");
            let mut dual = DualExpander::new(&config);
            near(block_meters(&mut dual, &sine)[0], -10.0, "dual expander");

            let mut gate = Gate::new(&config);
            let [level, open, ..] = block_meters(&mut gate, &sine);
            near(level, -10.0, "gate");
            assert_eq!(open, 1.0, "{rate:?}: the gate is open");
            let silence = vec![0.0; sine.len()];
            let [level, open, ..] = block_meters(&mut gate, &silence);
            assert_eq!(level, gain_to_db(LEVEL_FLOOR));
            assert_eq!(open, 0.0, "{rate:?}: the gate closed after its hold");
            gate.reset();
            assert_eq!(block_meters(&mut gate, &[])[..2], [f32::NEG_INFINITY, 0.0]);
        }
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
            linked::<Compressor>(rate, &[(1, -20.0), (10, 1.0)]);
            linked::<Compressor>(rate, &[(1, -20.0), (10, 2.0)]);
            linked::<Gate>(rate, &[(1, -30.0), (4, 1.0), (7, 3.0), (8, 500.0)]);
            linked::<DualExpander>(rate, &[(1, -20.0), (7, 1.0), (9, 1.0), (11, 1.0)]);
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
            for kind in [1.0, 2.0, 3.0] {
                replay::<Compressor>(rate, &[(1, -30.0), (4, 20.0), (10, kind)]);
            }
            replay::<Gate>(rate, &[(1, -40.0), (7, 1.0), (8, 300.0)]);
            replay::<DualExpander>(
                rate,
                &[
                    (1, -20.0),
                    (3, -40.0),
                    (7, 5.0),
                    (9, 1.0),
                    (10, 300.0),
                    (11, 1.0),
                ],
            );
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
                    let input = [(0.5 * (index as f64 * phase_step).sin()) as f32];
                    key.filter(&input);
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
            meter_peak::<Compressor>(rate, &[(3, 1.0), (4, 10.0), (10, 2.0)]);
            meter_peak::<DualExpander>(rate, &[(6, 1.0), (7, 0.0), (8, 5.0)]);
        }
    }

    /// Runs a sine through a mono kernel and returns the last output block.
    fn sine<K: Kernel>(
        kernel: &mut K,
        rate: SampleRate,
        frequency: f64,
        peak: f32,
        frames: usize,
    ) -> [f32; MAX_BLOCK_FRAMES] {
        let step = 2.0 * std::f64::consts::PI * frequency / f64::from(rate.hz());
        let mut block = [0.0; MAX_BLOCK_FRAMES];
        let mut index = 0;
        while index < frames {
            let count = (frames - index).min(MAX_BLOCK_FRAMES);
            for (offset, sample) in block[..count].iter_mut().enumerate() {
                *sample = peak * ((index + offset) as f64 * step).sin() as f32;
            }
            kernel.process(&mut [&mut block[..count]]);
            index += count;
        }
        block
    }

    #[test]
    fn compressor_types_keep_the_static_curve_on_constant_levels() {
        for rate in SampleRate::ALL {
            // The slow opto knee is at least 12 dB, so L = T gives 0.75 * 6^2 / 24.
            for &(kind, level, expected) in &[
                (1.0, -10.0, 7.5),
                (1.0, -30.0, 0.0),
                (2.0, -10.0, 7.5),
                (2.0, -20.0, 1.125),
                (2.0, -27.0, 0.0),
                (3.0, -10.0, 7.5),
                (3.0, -20.0, 0.0),
            ] {
                let mut kernel = Compressor::new(&config(rate, Width::Mono));
                set(
                    &mut kernel,
                    &[
                        (1, -20.0),
                        (2, 4.0),
                        (3, 1.0),
                        (4, 10.0),
                        (5, 0.0),
                        (10, kind),
                    ],
                );
                let input = db_to_gain(level);
                let output = constant(&mut kernel, input, rate.hz() as usize);
                let measured = gain_to_db(input / output);
                assert!(
                    (measured - expected).abs() < 0.02,
                    "{rate:?}: type {kind}, level {level}: {measured}"
                );
            }
        }
    }

    #[test]
    fn rms_type_reads_a_sine_three_db_below_its_peak() {
        for rate in SampleRate::ALL {
            for &(kind, expected) in &[(0.0, 7.5), (1.0, 0.75 * (10.0 - 10.0 * 2.0_f32.log10()))] {
                let mut kernel = Compressor::new(&config(rate, Width::Mono));
                set(
                    &mut kernel,
                    &[
                        (1, -20.0),
                        (2, 4.0),
                        (3, 1.0),
                        (4, 1_000.0),
                        (5, 0.0),
                        (10, kind),
                    ],
                );
                sine(
                    &mut kernel,
                    rate,
                    1_000.0,
                    db_to_gain(-10.0),
                    12 * rate.hz() as usize,
                );
                let measured = kernel.gain_reduction_db();
                assert!(
                    (measured - expected).abs() < 0.1,
                    "{rate:?}: type {kind}: {measured}, expected {expected}"
                );
            }
        }
    }

    /// Holds -4 dBFS (12 dB opto reduction) for `burst` frames, then steps to
    /// -60 dBFS. Returns the reduction 300 ms and 800 ms after the step.
    fn opto_release(rate: SampleRate, burst: usize) -> (f32, f32) {
        let mut kernel = Compressor::new(&config(rate, Width::Mono));
        set(
            &mut kernel,
            &[
                (1, -20.0),
                (2, 4.0),
                (3, 1.0),
                (4, 50.0),
                (5, 0.0),
                (10, 2.0),
            ],
        );
        constant(&mut kernel, db_to_gain(-4.0), burst);
        let input = db_to_gain(-60.0);
        let early = gain_to_db(input / constant(&mut kernel, input, rate.hz() as usize * 3 / 10));
        let late = gain_to_db(input / constant(&mut kernel, input, rate.hz() as usize / 2));
        (early, late)
    }

    #[test]
    fn slow_opto_release_has_a_fast_half_and_a_program_dependent_tail() {
        for rate in SampleRate::ALL {
            // After a long burst the memory holds half the reduction. The fast
            // stage is gone by 300 ms; the tail then falls with 10 * release.
            let (early, late) = opto_release(rate, 3 * rate.hz() as usize);
            assert!(
                (late / early - (-1.0_f32).exp()).abs() < 0.005,
                "{rate:?}: {early} -> {late}"
            );
            // The 10 ms mean-square key delays the tail by less than 50 ms.
            let (lowest, highest) = (6.0 * (-0.6_f32).exp(), 6.0 * (-0.5_f32).exp());
            assert!((lowest..highest).contains(&early), "{rate:?}: {early}");
            // A 20 ms burst charges the memory (4 * release) only a little.
            let (short, _) = opto_release(rate, rate.hz() as usize / 50);
            assert!(
                short < 0.15 * early,
                "{rate:?}: {short} after a short burst"
            );
        }
    }

    #[test]
    fn punch_release_is_fast_after_short_peaks_and_slow_after_long_ones() {
        for rate in SampleRate::ALL {
            let frames_per_ms = rate.hz() as f32 / 1_000.0;
            let limit = rate.hz() as usize;
            let e = (-1.0_f32).exp();
            for &(burst_ms, expected_ms) in &[(3_000.0, 200.0), (10.0, 50.0)] {
                let mut kernel = Compressor::new(&config(rate, Width::Mono));
                set(
                    &mut kernel,
                    &[
                        (1, -20.0),
                        (2, 4.0),
                        (3, 1.0),
                        (4, 200.0),
                        (5, 0.0),
                        (10, 3.0),
                    ],
                );
                constant(
                    &mut kernel,
                    db_to_gain(-10.0),
                    (burst_ms * frames_per_ms) as usize,
                );
                assert!((kernel.gain_reduction_db() - 7.5).abs() < 0.02);
                let elapsed = measure_step(&mut kernel, db_to_gain(-40.0), 7.5 * e, false, limit);
                near_time(elapsed, expected_ms * frames_per_ms);
            }
        }
    }

    #[test]
    fn compressor_type_change_keeps_the_gain_continuous() {
        for rate in SampleRate::ALL {
            let mut kernel = Compressor::new(&config(rate, Width::Mono));
            set(
                &mut kernel,
                &[(1, -20.0), (2, 4.0), (3, 1.0), (4, 100.0), (5, 0.0)],
            );
            constant(&mut kernel, db_to_gain(-10.0), rate.hz() as usize);
            for kind in [3.0, 1.0, 2.0, 0.0] {
                kernel.set_param(ParamId(10), kind);
                let reduction = frame(&mut kernel, db_to_gain(-10.0));
                assert!((reduction - 7.5).abs() < 1e-3, "type {kind}: {reduction}");
            }
        }
    }

    /// The level response of a key filter output, in dB, for a sine.
    fn svf_response(rate: SampleRate, mode: KeyFilter, cutoff: f32, frequency: f64) -> f64 {
        let mut filter = KeySvf::new(rate, cutoff);
        let damping = if mode == KeyFilter::BandPass {
            SVF_BAND_DAMPING
        } else {
            SVF_BUTTERWORTH_DAMPING
        };
        let frames = 2 * rate.hz() as usize;
        let step = 2.0 * std::f64::consts::PI * frequency / f64::from(rate.hz());
        let (mut input_energy, mut output_energy) = (0.0, 0.0);
        for index in 0..frames {
            let input = (0.5 * (index as f64 * step).sin()) as f32;
            let coefficients = filter.coefficients(damping);
            let output = filter.tick(0, input, &coefficients);
            let output = match mode {
                KeyFilter::HighPass => output.high,
                KeyFilter::LowPass => output.low,
                KeyFilter::BandPass => output.band,
                KeyFilter::Off => input,
            };
            if index >= frames / 2 {
                input_energy += f64::from(input).powi(2);
                output_energy += f64::from(output).powi(2);
            }
        }
        10.0 * (output_energy / input_energy).log10()
    }

    #[test]
    fn key_filters_meet_their_corner_and_centre_gains() {
        let half_power = -10.0 * 2.0_f64.log10();
        for rate in SampleRate::ALL {
            for cutoff in [100.0_f32, 1_000.0, 10_000.0] {
                let f = f64::from(cutoff);
                for &(mode, frequency, expected) in &[
                    (KeyFilter::HighPass, f, half_power),
                    (KeyFilter::LowPass, f, half_power),
                    (KeyFilter::BandPass, f, 0.0),
                    // The bilinear map keeps the octave edges only well below fs/2.
                    (KeyFilter::BandPass, f / 2.0_f64.sqrt(), half_power),
                    (KeyFilter::BandPass, f * 2.0_f64.sqrt(), half_power),
                ] {
                    if cutoff > 1_000.0 && frequency != f {
                        continue;
                    }
                    let measured = svf_response(rate, mode, cutoff, frequency);
                    assert!(
                        (measured - expected).abs() < 0.02,
                        "{rate:?}: {mode:?} at {cutoff} Hz, {frequency} Hz: {measured}"
                    );
                }
            }
        }
    }

    #[test]
    fn gate_key_filter_selects_the_band_that_opens_it() {
        for rate in SampleRate::ALL {
            for &(mode, key_hz, signal_hz, opens) in &[
                (0.0, 1_000.0, 100.0, true),
                (1.0, 1_000.0, 100.0, false),
                (1.0, 1_000.0, 5_000.0, true),
                (2.0, 200.0, 5_000.0, false),
                (2.0, 200.0, 50.0, true),
                (3.0, 1_000.0, 1_000.0, true),
                (3.0, 1_000.0, 100.0, false),
                (3.0, 1_000.0, 10_000.0, false),
            ] {
                let mut gate = Gate::new(&config(rate, Width::Mono));
                set(
                    &mut gate,
                    &[
                        (1, -30.0),
                        (2, 40.0),
                        (4, 0.0),
                        (6, 0.0),
                        (7, mode),
                        (8, key_hz),
                    ],
                );
                let output = sine(&mut gate, rate, signal_hz, 0.1, rate.hz() as usize / 2);
                let peak = output.iter().fold(0.0_f32, |peak, x| peak.max(x.abs()));
                let reduction = gain_to_db(0.1 / peak);
                let expected = if opens { 0.0 } else { 40.0 };
                assert!(
                    (reduction - expected).abs() < 0.2,
                    "{rate:?}: mode {mode}, {signal_hz} Hz: {reduction} dB"
                );
            }
        }
    }

    #[test]
    fn key_filters_stay_finite_on_loud_noise_at_the_limits() {
        for rate in SampleRate::ALL {
            for &(mode, frequency) in &[(1.0, 20.0), (2.0, 20_000.0), (3.0, 20.0), (3.0, 20_000.0)]
            {
                let mut gate = Gate::new(&config(rate, Width::Mono));
                set(&mut gate, &[(7, mode), (8, frequency)]);
                let mut seed = 0x1234_5678_u32;
                let mut block = [0.0; MAX_BLOCK_FRAMES];
                for _ in 0..(3 * rate.hz() as usize / MAX_BLOCK_FRAMES) {
                    for sample in &mut block {
                        seed ^= seed << 13;
                        seed ^= seed >> 17;
                        seed ^= seed << 5;
                        *sample = 8.0 * (seed as f32 / u32::MAX as f32 - 0.5);
                    }
                    gate.process(&mut [&mut block]);
                    assert!(block.iter().all(|x| x.is_finite()));
                    assert!(gate.key.state.iter().flatten().all(|x| x.is_finite()));
                }
            }
        }
    }

    #[test]
    fn dual_expander_has_two_slopes_and_a_range() {
        for rate in SampleRate::ALL {
            for &(upper, lower, range, level, expected) in &[
                (-30.0, -50.0, 80.0, -20.0, 0.0),
                (-30.0, -50.0, 80.0, -30.0, 0.0),
                (-30.0, -50.0, 80.0, -40.0, 10.0),
                (-30.0, -50.0, 80.0, -50.0, 20.0),
                (-30.0, -50.0, 80.0, -60.0, 50.0),
                (-30.0, -50.0, 40.0, -60.0, 40.0),
                // A lower threshold above the upper one acts at the upper one.
                (-40.0, -30.0, 80.0, -45.0, 15.0),
            ] {
                let mut kernel = DualExpander::new(&config(rate, Width::Mono));
                set(
                    &mut kernel,
                    &[
                        (1, upper),
                        (2, 2.0),
                        (3, lower),
                        (4, 4.0),
                        (5, range),
                        (6, 1.0),
                        (7, 0.0),
                        (8, 10.0),
                    ],
                );
                let input = db_to_gain(level);
                let output = constant(&mut kernel, input, rate.hz() as usize / 5);
                let measured = gain_to_db(input / output);
                assert!(
                    (measured - expected).abs() < 0.02,
                    "{rate:?}: {upper}/{lower}, range {range}, level {level}: {measured}"
                );
                assert!((kernel.gain_reduction_db() - expected).abs() < 0.02);
            }
        }
    }

    #[test]
    fn dual_expander_time_constants_and_exact_hold() {
        for rate in SampleRate::ALL {
            let frames_per_ms = rate.hz() as f32 / 1_000.0;
            let limit = rate.hz() as usize;
            let e = (-1.0_f32).exp();
            let mut kernel = DualExpander::new(&config(rate, Width::Mono));
            set(
                &mut kernel,
                &[
                    (1, -30.0),
                    (3, -50.0),
                    (5, 20.0),
                    (6, 2.0),
                    (7, 0.0),
                    (8, 100.0),
                ],
            );
            let elapsed = measure_step(&mut kernel, db_to_gain(-20.0), 20.0 * e, false, limit);
            near_time(elapsed, 2.0 * frames_per_ms);
            constant(&mut kernel, db_to_gain(-20.0), limit);
            let elapsed = measure_step(
                &mut kernel,
                db_to_gain(-80.0),
                20.0 * (1.0 - e),
                true,
                limit,
            );
            near_time(elapsed, 100.0 * frames_per_ms);

            set(&mut kernel, &[(6, 0.05), (7, 5.0), (8, 5.0)]);
            constant(&mut kernel, db_to_gain(-20.0), limit / 10);
            constant(&mut kernel, db_to_gain(-80.0), rate.hz() as usize / 200);
            assert!(kernel.open);
            assert_eq!(kernel.hold_remaining, 0);
            assert!(kernel.gain_reduction_db() < 1e-4);
            assert!(frame(&mut kernel, db_to_gain(-80.0)) > 0.0);
            assert!(!kernel.open);
        }
    }

    #[test]
    fn dual_expander_key_filters_ignore_out_of_band_spill() {
        for rate in SampleRate::ALL {
            for &(changes, signal_hz, expected) in &[
                (&[][..], 100.0, 0.0),
                (&[(9, 1.0), (10, 1_000.0)][..], 100.0, 40.0),
                (&[(9, 1.0), (10, 1_000.0)][..], 5_000.0, 0.0),
                (&[(11, 1.0), (12, 1_000.0)][..], 10_000.0, 40.0),
                (&[(11, 1.0), (12, 1_000.0)][..], 100.0, 0.0),
            ] {
                let mut kernel = DualExpander::new(&config(rate, Width::Mono));
                let mut values = vec![(1, -30.0), (3, -40.0), (4, 10.0), (5, 40.0), (7, 0.0)];
                values.extend_from_slice(changes);
                set(&mut kernel, &values);
                let output = sine(&mut kernel, rate, signal_hz, 0.1, rate.hz() as usize / 2);
                let peak = output.iter().fold(0.0_f32, |peak, x| peak.max(x.abs()));
                let reduction = gain_to_db(0.1 / peak);
                assert!(
                    (reduction - expected).abs() < 0.2,
                    "{rate:?}: {changes:?}, {signal_hz} Hz: {reduction} dB"
                );
            }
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
