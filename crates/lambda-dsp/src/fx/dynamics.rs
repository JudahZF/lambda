//! Linked, feed-forward dynamics. The contract is `spec/dsp/dynamics.md`.

mod batch;

use crate::math::{fast_db_to_gain, fast_level_db, largest, level_magnitude, loudest_db};
use crate::{
    Kernel, KernelConfig, MeterDesc, PARAM_RAMP_MS, ParamDesc, ParamId, SUBNORMAL_FLOOR,
    SampleRate, Smoother, db_to_gain, flush_subnormal, gain_to_db,
};
use std::hint::cold_path;

pub(crate) const LEVEL_FLOOR: f32 = 1e-20;

/// The frames of one stage of a block. The stages keep their values in
/// arrays of this length on the stack.
pub(crate) const CHUNK: usize = 64;

/// [`flush_subnormal`] as a branch: the predictor learns it, so it leaves
/// the dependency chain of a recurrence. The same bits.
#[inline]
pub(crate) fn flush_predicted(x: f32) -> f32 {
    if x.abs() < SUBNORMAL_FLOOR {
        cold_path();
        0.0
    } else {
        x
    }
}

/// [`flush_predicted`] for `f64` state, with the same floor.
#[inline]
fn flush_predicted_f64(x: f64) -> f64 {
    if x.abs() < f64::from(LEVEL_FLOOR) {
        cold_path();
        0.0
    } else {
        x
    }
}

/// Multiplies the frames from `start` by the gain of `reduction` dB, one
/// value per frame.
pub(crate) fn apply_reduction(channels: &mut [&mut [f32]], start: usize, reduction: &[f32]) {
    let mut gains = [0.0_f32; CHUNK];
    for (gain, reduction) in gains.iter_mut().zip(reduction) {
        *gain = fast_db_to_gain(-reduction);
    }
    for channel in channels.iter_mut() {
        let samples = &mut channel[start..start + reduction.len()];
        for (sample, gain) in samples.iter_mut().zip(&gains) {
            *sample = flush_subnormal(*sample * gain);
        }
    }
}

/// Multiplies `len` frames from `start` by one gain.
fn apply_gain(channels: &mut [&mut [f32]], start: usize, len: usize, gain: f32) {
    for channel in channels.iter_mut() {
        for sample in &mut channel[start..start + len] {
            *sample = flush_subnormal(*sample * gain);
        }
    }
}

/// `value.min(ceiling)`, with the common case as a branch that the
/// predictor learns: a value is rarely above its ceiling. Where
/// `value <= ceiling`, `min` returns `value`.
#[inline]
fn below(value: f64, ceiling: f64) -> f64 {
    if value <= ceiling {
        value
    } else {
        cold_path();
        value.min(ceiling)
    }
}

/// Fills `values` with the next values of `smoother`, one tick per frame.
pub(crate) fn ramp(smoother: &mut Smoother, values: &mut [f32]) {
    if smoother.is_settled() {
        values.fill(smoother.value());
    } else {
        values.fill_with(|| smoother.tick());
    }
}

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
/// More than the logarithm of a level falls below that of a smaller level:
/// at most 0.000 07 dB.
const LOG_MARGIN_DB: f32 = 0.001;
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
    /// [`Kernel::process_keyed`]. Each chunk runs in stages: the key
    /// recurrences, the curve, the detector recurrence and the gain. Only
    /// the recurrences are serial; the other stages have no feedback, so they
    /// can vectorize. While the detector reads the plain key, the key
    /// recurrences run beside it, in one loop.
    fn run(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut listen: Option<&mut [&mut [f32]]>,
    ) {
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
        let kind = self.kind;
        let mean_square_key = matches!(kind, CompressorType::Rms | CompressorType::SlowOpto);
        // A power in dB is half the amplitude dB of the same value; `1.0 * x` is `x`.
        let scale = if mean_square_key { 0.5 } else { 1.0 };
        // The share of the release memory that holds the reduction.
        let weight = if kind == CompressorType::SlowOpto {
            OPTO_MEMORY_WEIGHT
        } else {
            1.0
        };
        let frames = channels[0].len();
        for start in (0..frames).step_by(CHUNK) {
            let len = CHUNK.min(frames - start);
            // Stage 1: the key filter and the mean square, both always run.
            let mut keys = KeyChunk::read(channels, key, start, len);
            let plain_key = !mean_square_key && self.key.is_off();
            let mut level = if plain_key {
                keys.peak()
            } else {
                let mean_square = self.key.filter(&mut keys, &mut self.mean_square);
                if mean_square_key {
                    mean_square
                } else {
                    keys.peak()
                }
            };
            keys.listen(&mut listen, start);
            // Stage 2: the level and the target of the curve, in dB.
            let loudest = scale * loudest_db(&level[..len]);
            self.detector_db = self.detector_db.max(loudest);
            let quiet = self.is_quiet(loudest);
            // Below the threshold with the detector at rest, the gain is that
            // of the makeup and the mix alone.
            if quiet
                && self.memory.value == 0.0
                && self.detector.rest(0.0, f32::INFINITY) == Some(0.0)
                && self.makeup.is_settled()
                && self.mix.is_settled()
            {
                if plain_key {
                    let mut beside = self.key.beside(&keys, &self.mean_square);
                    beside.run();
                    (self.key.state, self.mean_square.state) = (beside.state, beside.power);
                }
                let mix = self.mix.value() * 0.01;
                if mix > 0.0 {
                    let gain = parallel_gain(mix, fast_db_to_gain(self.makeup.value()));
                    apply_gain(channels, start, len, gain);
                }
                continue;
            }
            let mut target = [0.0_f32; CHUNK];
            if !quiet {
                self.targets(&mut level[..len], scale, &mut target[..len]);
            }
            // Stage 3: the detector and the release memory.
            let mut reduction = [0.0_f32; CHUNK];
            let mut held = [0.0_f32; CHUNK];
            let (target, ceiling) = (&target[..len], &[f32::INFINITY; CHUNK][..len]);
            let two_stage = matches!(kind, CompressorType::SlowOpto | CompressorType::Punch);
            let memory = two_stage.then(|| self.memory.beside(target, &mut held));
            if plain_key {
                let beside = (self.key.beside(&keys, &self.mean_square), memory);
                let (key, memory) = self
                    .detector
                    .follow(target, ceiling, &mut reduction, beside);
                (self.key.state, self.mean_square.state) = (key.state, key.power);
                self.memory = memory.map_or(self.memory, |beside| beside.memory);
            } else {
                let memory = self
                    .detector
                    .follow(target, ceiling, &mut reduction, memory);
                self.memory = memory.map_or(self.memory, |beside| beside.memory);
            }
            if two_stage {
                for (reduction, held) in reduction.iter_mut().zip(&held) {
                    *reduction = reduction.max(weight * held);
                }
            } else {
                self.memory.follow(reduction[len - 1]);
            }
            self.reduction = largest(self.reduction, &reduction[..len]);
            // Stage 4: the gain of each frame.
            let [mut makeup, mut mix] = [[0.0_f32; CHUNK]; 2];
            ramp(&mut self.makeup, &mut makeup[..len]);
            ramp(&mut self.mix, &mut mix[..len]);
            let mut gain = [0.0_f32; CHUNK];
            for i in 0..len {
                mix[i] *= 0.01;
                gain[i] = parallel_gain(mix[i], fast_db_to_gain(makeup[i] - reduction[i]));
            }
            for channel in channels.iter_mut() {
                let samples = &mut channel[start..start + len];
                for ((sample, gain), mix) in samples.iter_mut().zip(&gain).zip(&mix) {
                    // Keep a fully dry path bit-identical, including very small samples.
                    let wet = flush_subnormal(*sample * gain);
                    *sample = if *mix > 0.0 { wet } else { *sample };
                }
            }
        }
    }

    /// The curve, while it is settled.
    fn settled_computer(&self) -> Option<GainComputer> {
        let curve = [&self.threshold, &self.ratio, &self.knee];
        curve.iter().all(|smoother| smoother.is_settled()).then(|| {
            let [threshold, ratio, knee] = curve.map(Smoother::value);
            self.kind.computer(threshold, ratio, knee)
        })
    }

    /// True if a settled curve asks for no reduction at a level of `loudest`
    /// dB, so at no smaller level.
    fn is_quiet(&self, loudest: f32) -> bool {
        self.settled_computer()
            .is_some_and(|computer| computer.reduction_db(loudest + LOG_MARGIN_DB) == 0.0)
    }

    /// The reduction that the curve asks for at each magnitude of `level`, in
    /// dB. A level in dB is `scale` times that of its magnitude.
    fn targets(&mut self, level: &mut [f32], scale: f32, target: &mut [f32]) {
        for level in &mut *level {
            *level = scale * fast_level_db(*level);
        }
        if let Some(computer) = self.settled_computer() {
            for (target, level) in target.iter_mut().zip(level) {
                *target = computer.reduction_db(*level);
            }
        } else {
            for (target, level) in target.iter_mut().zip(level) {
                *target = self
                    .kind
                    .computer(self.threshold.tick(), self.ratio.tick(), self.knee.tick())
                    .reduction_db(*level);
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
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::dynamics::COMPRESSOR_PARAMS;

    const METERS: &'static [MeterDesc] = lambda_catalogue::fx::dynamics::COMPRESSOR_METERS;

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
    state: GateState,
    /// The bits of the opening and the holding level in dB, and
    /// [`level_magnitude`] of both.
    magnitudes: ([u32; 2], Option<[f32; 2]>),
    reduction: f32,
    /// The largest key level of the last block, in dB.
    detector_db: f32,
}

/// The open state and the hold timer of a gate.
#[derive(Clone, Copy, Debug, Default)]
struct GateState {
    open: bool,
    hold_remaining: u32,
}

impl GateState {
    /// Advances one frame. `opens` and `stays` tell if the key level opens a
    /// closed gate and if it keeps an open one open; `hold` is the hold time
    /// in frames. Returns the open state of the frame.
    ///
    /// The key is a signal near the threshold, so a branch on it mispredicts:
    /// every step is a select.
    #[allow(clippy::needless_bitwise_bool, reason = "`&&` and `||` branch")]
    #[inline]
    fn tick(&mut self, opens: bool, stays: bool, hold: u32) -> bool {
        let hit = opens | (self.open & stays);
        let waits = self.open & (self.hold_remaining != 0);
        let remaining = self.hold_remaining - u32::from(waits);
        self.hold_remaining = if hit { hold } else { remaining };
        self.open = hit | waits;
        self.open
    }

    /// [`GateState::tick`] on each frame of a chunk, to `open`.
    fn run(&mut self, opens: &[bool], stays: &[bool], hold: &[u32], open: &mut [bool]) {
        let mut state = *self;
        for (((open, opens), stays), hold) in open.iter_mut().zip(opens).zip(stays).zip(hold) {
            *open = state.tick(*opens, *stays, *hold);
        }
        *self = state;
    }

    /// Advances over a chunk that cannot change the open state, and returns
    /// that state: a closed gate that no frame opens, or an open gate whose
    /// hold is longer than the chunk. Else `None`, with nothing advanced.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a chunk has at most 64 frames"
    )]
    fn skip(&mut self, opens: &[bool], stays: &[bool], hold: u32) -> Option<bool> {
        let frames = opens.len() as u32;
        if !self.open {
            let hit = opens.iter().fold(false, |hit, opens| hit | opens);
            return (!hit).then_some(false);
        }
        if self.hold_remaining.min(hold) < frames {
            return None;
        }
        self.hold_remaining = match stays.iter().rposition(|stays| *stays) {
            Some(last) => hold - (frames - 1 - last as u32),
            None => self.hold_remaining - frames,
        };
        Some(true)
    }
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

impl Gate {
    /// One block, keyed from `key` or from the audio. See
    /// [`Kernel::process_keyed`]. Each chunk runs in stages, as in
    /// [`Compressor`]; the gate state and the detector are serial.
    fn run(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut listen: Option<&mut [&mut [f32]]>,
    ) {
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
        let mode = self.key_mode;
        let damping = if mode == KeyFilter::BandPass {
            SVF_BAND_DAMPING
        } else {
            SVF_BUTTERWORTH_DAMPING
        };
        // A settled hold gives the same frame count on every frame.
        let settled_hold = self
            .hold
            .is_settled()
            .then(|| hold_frames(self.hold.value(), self.rate));
        let magnitudes = self.magnitudes();
        let frames = channels[0].len();
        for start in (0..frames).step_by(CHUNK) {
            let len = CHUNK.min(frames - start);
            let mut keys = KeyChunk::read(channels, key, start, len);
            // The filter runs in every mode, so a mode change starts from
            // warm state. While off, it runs beside the detector.
            let plain_key = mode == KeyFilter::Off;
            if !plain_key {
                self.key
                    .filter(&mut keys, damping, |output, sample| match mode {
                        KeyFilter::Off => sample,
                        KeyFilter::HighPass => output.high,
                        KeyFilter::LowPass => output.low,
                        KeyFilter::BandPass => output.band,
                    });
            }
            keys.listen(&mut listen, start);
            let mut level = keys.peak();
            self.detector_db = self.detector_db.max(loudest_db(&level[..len]));
            let [mut opens, mut stays] = [[false; CHUNK]; 2];
            if let Some([open, stay]) = magnitudes {
                for i in 0..len {
                    opens[i] = level[i] >= open;
                    stays[i] = opens[i] || level[i] >= stay;
                }
            } else {
                let [mut threshold, mut hysteresis] = [[0.0_f32; CHUNK]; 2];
                ramp(&mut self.threshold, &mut threshold[..len]);
                ramp(&mut self.hysteresis, &mut hysteresis[..len]);
                for level in &mut level[..len] {
                    *level = fast_level_db(*level);
                }
                for i in 0..len {
                    opens[i] = level[i] >= threshold[i];
                    stays[i] = opens[i] || level[i] >= threshold[i] - hysteresis[i];
                }
            }
            let (opens, stays) = (&opens[..len], &stays[..len]);
            // A rising lift opens the gate with attack; falling lift closes it
            // with release. All three kernels share the same peak detector.
            let lifted = |open: bool, range: f32| if open { range } else { 0.0 };
            // An open or a closed gate with the detector at rest has one gain.
            let steady = settled_hold.and_then(|hold| self.state.skip(opens, stays, hold));
            if let Some(open) = steady
                && self.range.is_settled()
                && let range = self.range.value()
                && let Some(lift) = self.detector.rest(lifted(open, range), range)
            {
                if plain_key {
                    let mut beside = self.key.beside(&keys, damping);
                    beside.run();
                    self.key.resume(&beside);
                }
                let reduction = (range - lift).max(0.0);
                self.reduction = self.reduction.max(reduction);
                apply_gain(channels, start, len, fast_db_to_gain(-reduction));
                continue;
            }
            let [mut range, mut target, mut lift] = [[0.0_f32; CHUNK]; 3];
            ramp(&mut self.range, &mut range[..len]);
            let mut open = [steady.unwrap_or_default(); CHUNK];
            if steady.is_none() {
                let hold = hold_chunk(&mut self.hold, settled_hold, self.rate, len);
                self.state.run(opens, stays, &hold, &mut open);
            }
            for i in 0..len {
                target[i] = lifted(open[i], range[i]);
            }
            let (target, range) = (&target[..len], &range[..len]);
            if plain_key {
                let beside = self.key.beside(&keys, damping);
                let beside = self.detector.follow(target, range, &mut lift, beside);
                self.key.resume(&beside);
            } else {
                self.detector.follow(target, range, &mut lift, ());
            }
            self.reduction = self.reduction.max(attenuate(channels, start, range, &lift));
        }
    }

    /// The magnitudes that open the closed gate and that keep the open gate
    /// open, while both thresholds are settled.
    fn magnitudes(&mut self) -> Option<[f32; 2]> {
        if !self.threshold.is_settled() || !self.hysteresis.is_settled() {
            return None;
        }
        let threshold = self.threshold.value();
        let levels = [threshold, threshold - self.hysteresis.value()];
        let bits = levels.map(f32::to_bits);
        if self.magnitudes.0 != bits {
            let [open, stay] = levels.map(level_magnitude);
            self.magnitudes = (bits, open.zip(stay).map(|(open, stay)| [open, stay]));
        }
        self.magnitudes.1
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
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::dynamics::GATE_PARAMS;

    const METERS: &'static [MeterDesc] = lambda_catalogue::fx::dynamics::GATE_METERS;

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
            state: GateState::default(),
            magnitudes: ([f32::NAN.to_bits(); 2], None),
            reduction: 0.0,
            detector_db: f32::NEG_INFINITY,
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
        self.state = GateState::default();
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.reduction
    }

    fn meters(&self, values: &mut [f32]) {
        let open = if self.state.open { 1.0 } else { 0.0 };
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
}

impl Expander {
    /// One block, keyed from `key` or from the audio. See
    /// [`Kernel::process_keyed`]. Each chunk runs in stages, as in
    /// [`Compressor`].
    fn run(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut listen: Option<&mut [&mut [f32]]>,
    ) {
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
        let frames = channels[0].len();
        for start in (0..frames).step_by(CHUNK) {
            let len = CHUNK.min(frames - start);
            let keys = KeyChunk::read(channels, key, start, len);
            keys.listen(&mut listen, start);
            let mut level = keys.peak();
            let loudest = loudest_db(&level[..len]);
            self.detector_db = self.detector_db.max(loudest);
            // Far below the threshold, with the detector at rest, the gain is
            // that of the range alone.
            if let Some(range) = self.closed_range(loudest)
                && self.detector.rest(0.0, range) == Some(0.0)
            {
                self.reduction = self.reduction.max(range);
                apply_gain(channels, start, len, fast_db_to_gain(-range));
                continue;
            }
            let [mut target, mut range] = [[0.0_f32; CHUNK]; 2];
            ramp(&mut self.range, &mut range[..len]);
            self.targets(&mut level[..len], &range[..len], &mut target[..len]);
            let mut lift = [0.0_f32; CHUNK];
            let (target, range) = (&target[..len], &range[..len]);
            self.detector.follow(target, range, &mut lift, ());
            let deepest = attenuate(channels, start, range, &lift);
            self.reduction = self.reduction.max(deepest);
        }
    }

    /// The settled range, if a settled curve asks for all of it at a level of
    /// `loudest` dB, so at every smaller level.
    fn closed_range(&self, loudest: f32) -> Option<f32> {
        let controls = [&self.threshold, &self.ratio, &self.range];
        let ExpanderCurve { computer, range } = self.transfer();
        (controls.iter().all(|smoother| smoother.is_settled())
            && computer.reduction_db(loudest + LOG_MARGIN_DB) >= range)
            .then_some(range)
    }

    /// The lift above the attenuation floor that the curve asks for at each
    /// magnitude of `level`, in dB.
    fn targets(&mut self, level: &mut [f32], range: &[f32], target: &mut [f32]) {
        for level in &mut *level {
            *level = fast_level_db(*level);
        }
        let computer = |threshold, ratio| GainComputer {
            threshold,
            ratio,
            knee: 0.0,
            mode: CurveMode::Expand,
        };
        let frames = target.iter_mut().zip(level).zip(range);
        if self.threshold.is_settled() && self.ratio.is_settled() {
            let computer = computer(self.threshold.value(), self.ratio.value());
            for ((target, level), range) in frames {
                *target = range - computer.reduction_db(*level).min(*range);
            }
        } else {
            for ((target, level), range) in frames {
                let computer = computer(self.threshold.tick(), self.ratio.tick());
                *target = range - computer.reduction_db(*level).min(*range);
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
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::dynamics::EXPANDER_PARAMS;

    const METERS: &'static [MeterDesc] = lambda_catalogue::fx::dynamics::EXPANDER_METERS;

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
    state: GateState,
    reduction: f32,
    /// The largest key level of the last block, in dB.
    detector_db: f32,
}

impl DualExpander {
    /// One block, keyed from `key` or from the audio. See
    /// [`Kernel::process_keyed`]. Each chunk runs in stages, as in
    /// [`Compressor`]; the hold state and the detector are serial.
    fn run(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut listen: Option<&mut [&mut [f32]]>,
    ) {
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
        let (high_pass_on, low_pass_on) = (self.high_pass_on, self.low_pass_on);
        let settled_hold = self
            .hold
            .is_settled()
            .then(|| hold_frames(self.hold.value(), self.rate));
        let frames = channels[0].len();
        for start in (0..frames).step_by(CHUNK) {
            let len = CHUNK.min(frames - start);
            let mut keys = KeyChunk::read(channels, key, start, len);
            // Both filters run while off, so switching one on starts from warm
            // state. One loop for both, so their recurrences overlap. While
            // both are off, they run beside the detector.
            let plain_key = !high_pass_on && !low_pass_on;
            if !plain_key {
                self.filter_key(&mut keys);
            }
            keys.listen(&mut listen, start);
            let mut values = [[0.0_f32; CHUNK]; 5];
            let smoothers = [
                &mut self.upper_threshold,
                &mut self.upper_ratio,
                &mut self.lower_threshold,
                &mut self.lower_ratio,
                &mut self.range,
            ];
            for (smoother, values) in smoothers.into_iter().zip(&mut values) {
                ramp(smoother, &mut values[..len]);
            }
            let [upper, upper_ratio, lower, lower_ratio, range] = &values;
            let mut level = keys.peak();
            let mut closed = [0.0_f32; CHUNK];
            for i in 0..len {
                level[i] = fast_level_db(level[i]);
                let curve =
                    DualCurve::new(upper[i], upper_ratio[i], lower[i], lower_ratio[i], range[i]);
                closed[i] = curve.closed_db(level[i]);
            }
            self.detector_db = largest(self.detector_db, &level[..len]);
            let mut opens = [false; CHUNK];
            for i in 0..len {
                opens[i] = level[i] >= upper[i];
            }
            let opens = &opens[..len];
            let steady = settled_hold.and_then(|hold| self.state.skip(opens, opens, hold));
            let mut open = [steady.unwrap_or_default(); CHUNK];
            if steady.is_none() {
                let hold = hold_chunk(&mut self.hold, settled_hold, self.rate, len);
                self.state.run(opens, opens, &hold, &mut open);
            }
            let mut target = [0.0_f32; CHUNK];
            for i in 0..len {
                target[i] = range[i] - if open[i] { 0.0 } else { closed[i] };
            }
            let mut lift = [0.0_f32; CHUNK];
            let (target, range) = (&target[..len], &range[..len]);
            if plain_key {
                let beside = (
                    self.key_high_pass.beside(&keys, SVF_BUTTERWORTH_DAMPING),
                    self.key_low_pass.beside(&keys, SVF_BUTTERWORTH_DAMPING),
                );
                let (high, low) = self.detector.follow(target, range, &mut lift, beside);
                self.key_high_pass.resume(&high);
                self.key_low_pass.resume(&low);
            } else {
                self.detector.follow(target, range, &mut lift, ());
            }
            let deepest = attenuate(channels, start, range, &lift);
            self.reduction = self.reduction.max(deepest);
        }
    }

    /// Runs the key filters over the key in place, high-pass first.
    fn filter_key(&mut self, keys: &mut KeyChunk) {
        let (high_pass_on, low_pass_on) = (self.high_pass_on, self.low_pass_on);
        let len = keys.len;
        let high_pass = self
            .key_high_pass
            .coefficients(SVF_BUTTERWORTH_DAMPING, len);
        let low_pass = self.key_low_pass.coefficients(SVF_BUTTERWORTH_DAMPING, len);
        let mut high_states = self.key_high_pass.state;
        let mut low_states = self.key_low_pass.state;
        for i in 0..len {
            let states = high_states.iter_mut().zip(&mut low_states);
            for (samples, (high_state, low_state)) in keys.channels_mut().iter_mut().zip(states) {
                let filtered = high_pass[i].tick(high_state, samples[i]).high;
                let stage = if high_pass_on { filtered } else { samples[i] };
                let filtered = low_pass[i].tick(low_state, stage).low;
                samples[i] = if low_pass_on { filtered } else { stage };
            }
        }
        self.key_high_pass.state = high_states;
        self.key_low_pass.state = low_states;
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
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::dynamics::DUAL_EXPANDER_PARAMS;

    const METERS: &'static [MeterDesc] = lambda_catalogue::fx::dynamics::DUAL_EXPANDER_METERS;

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
            state: GateState::default(),
            reduction: 0.0,
            detector_db: f32::NEG_INFINITY,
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
        self.state = GateState::default();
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
#[derive(Clone, Copy, Debug)]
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
    #[inline]
    pub(crate) fn tick(&mut self, target: f32, ceiling: f64) -> f32 {
        let target = f64::from(target);
        let released = self.peak + f64::from(self.release_step) * (target - self.peak);
        // `released.max(target)`, with the common case as a branch that the
        // predictor learns, off the dependency chain: the peak is rarely
        // below its target. Where `released >= target`, `max` returns
        // `released`; a NaN target makes `released` NaN too.
        let peak = if released >= target {
            released
        } else {
            cold_path();
            released.max(target)
        };
        let envelope = self.envelope + f64::from(self.attack_step) * (peak - self.envelope);
        // A smaller range must not leave stored lift above that range.
        // f64 state avoids a large steady-state error at very long time constants.
        self.peak = flush_predicted_f64(below(peak, ceiling));
        self.envelope = flush_predicted_f64(below(envelope, ceiling));
        self.envelope as f32
    }

    /// The output of every tick with these inputs, if the detector is at rest:
    /// the state stops on a constant target, and a tick that keeps it keeps
    /// it for good.
    pub(crate) fn rest(&self, target: f32, ceiling: f32) -> Option<f32> {
        let mut next = *self;
        let output = next.tick(target, f64::from(ceiling));
        ((next.peak, next.envelope) == (self.peak, self.envelope)).then_some(output)
    }

    /// [`PeakDetector::tick`] on each target of a chunk, to `lift`, with
    /// `beside` in the same loop.
    fn follow<B: Beside>(
        &mut self,
        targets: &[f32],
        ceilings: &[f32],
        lift: &mut [f32; CHUNK],
        beside: B,
    ) -> B {
        // The width is a constant in the loop, so the states of `beside` stay
        // in registers.
        if beside.width() == 1 {
            self.follow_width::<B, 1>(targets, ceilings, lift, beside)
        } else {
            self.follow_width::<B, 2>(targets, ceilings, lift, beside)
        }
    }

    fn follow_width<B: Beside, const WIDTH: usize>(
        &mut self,
        targets: &[f32],
        ceilings: &[f32],
        lift: &mut [f32; CHUNK],
        mut beside: B,
    ) -> B {
        let frames = targets.iter().zip(ceilings).zip(lift);
        for (frame, ((target, ceiling), lift)) in frames.enumerate() {
            *lift = self.tick(*target, f64::from(*ceiling));
            beside.tick::<WIDTH>(frame);
        }
        beside
    }

    pub(crate) fn reset(&mut self) {
        self.peak = 0.0;
        self.envelope = 0.0;
    }
}

/// A recurrence that shares the loop of the detector and depends on nothing
/// of it. The time of a recurrence is the latency of its dependency chain:
/// two chains in one loop overlap, two loops do not.
trait Beside {
    /// The channel count: 1 or 2.
    fn width(&self) -> usize;

    /// Advances the first `WIDTH` channels by the frame `frame` of the chunk.
    fn tick<const WIDTH: usize>(&mut self, frame: usize);
}

/// No recurrence.
impl Beside for () {
    fn width(&self) -> usize {
        1
    }

    fn tick<const WIDTH: usize>(&mut self, _frame: usize) {}
}

/// A recurrence that runs or not.
impl<B: Beside> Beside for Option<B> {
    fn width(&self) -> usize {
        self.as_ref().map_or(1, B::width)
    }

    #[inline]
    fn tick<const WIDTH: usize>(&mut self, frame: usize) {
        if let Some(beside) = self {
            beside.tick::<WIDTH>(frame);
        }
    }
}

impl<A: Beside, B: Beside> Beside for (A, B) {
    fn width(&self) -> usize {
        self.0.width().max(self.1.width())
    }

    #[inline]
    fn tick<const WIDTH: usize>(&mut self, frame: usize) {
        self.0.tick::<WIDTH>(frame);
        self.1.tick::<WIDTH>(frame);
    }
}

/// Attenuates the frames from `start` by the part of the range that the lift
/// does not cover. Returns the largest reduction in dB.
fn attenuate(channels: &mut [&mut [f32]], start: usize, range: &[f32], lift: &[f32]) -> f32 {
    let mut reduction = [0.0_f32; CHUNK];
    for ((reduction, range), lift) in reduction.iter_mut().zip(range).zip(lift) {
        *reduction = (range - lift).max(0.0);
    }
    let reduction = &reduction[..range.len()];
    apply_reduction(channels, start, reduction);
    largest(0.0, reduction)
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "coefficients are computed in f64 and stored in f32"
)]
pub(crate) fn time_step(milliseconds: f32, rate: SampleRate) -> f32 {
    let exponent = -1_000.0 / (f64::from(milliseconds) * f64::from(rate.hz()));
    -exponent.exp_m1() as f32
}

/// The hold time in frames, rounded to nearest, a half up.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "hold is in 0..=2000 ms, at most 192000 frames"
)]
fn hold_frames(milliseconds: f32, rate: SampleRate) -> u32 {
    let frames = f64::from(milliseconds) * f64::from(rate.hz()) / 1_000.0;
    // `round` is a libm call on a baseline x86-64 CPU.
    let whole = frames as u32;
    whole + u32::from(frames - f64::from(whole) >= 0.5)
}

/// The hold times of the next `len` frames: `settled`, or one tick of `hold`
/// per frame.
fn hold_chunk(
    hold: &mut Smoother,
    settled: Option<u32>,
    rate: SampleRate,
    len: usize,
) -> [u32; CHUNK] {
    let mut frames = [settled.unwrap_or_default(); CHUNK];
    if settled.is_none() {
        let mut milliseconds = [0.0_f32; CHUNK];
        ramp(hold, &mut milliseconds[..len]);
        for (frames, milliseconds) in frames.iter_mut().zip(milliseconds) {
            *frames = hold_frames(milliseconds, rate);
        }
    }
    frames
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

/// The detector input of one chunk: the side-chain key channels, or the
/// audio channels when there is no key. At most two channels.
pub(crate) struct KeyChunk {
    samples: [[f32; CHUNK]; 2],
    /// The key channel count: at most 2.
    width: usize,
    /// The frame count: at most [`CHUNK`].
    len: usize,
}

impl KeyChunk {
    /// Reads the frames `start..start + len`.
    pub(crate) fn read(
        audio: &[&mut [f32]],
        key: Option<&[&[f32]]>,
        start: usize,
        len: usize,
    ) -> Self {
        let mut samples = [[0.0; CHUNK]; 2];
        let frames = start..start + len;
        let width = if let Some(key) = key {
            for (samples, channel) in samples.iter_mut().zip(key) {
                samples[..len].copy_from_slice(&channel[frames.clone()]);
            }
            key.len()
        } else {
            for (samples, channel) in samples.iter_mut().zip(audio) {
                samples[..len].copy_from_slice(&channel[frames.clone()]);
            }
            audio.len()
        };
        Self {
            samples,
            width: width.min(2),
            len,
        }
    }

    fn channels(&self) -> &[[f32; CHUNK]] {
        &self.samples[..self.width]
    }

    pub(crate) fn channels_mut(&mut self) -> &mut [[f32; CHUNK]] {
        &mut self.samples[..self.width]
    }

    /// Writes the key to the listen output from frame `start`, one channel
    /// per key channel.
    pub(crate) fn listen(&self, listen: &mut Option<&mut [&mut [f32]]>, start: usize) {
        if let Some(listen) = listen {
            for (channel, samples) in listen.iter_mut().zip(self.channels()) {
                channel[start..start + self.len].copy_from_slice(&samples[..self.len]);
            }
        }
    }

    /// The linked peak magnitude of each frame.
    fn peak(&self) -> [f32; CHUNK] {
        let mut peak = [0.0_f32; CHUNK];
        for samples in self.channels() {
            for (peak, sample) in peak.iter_mut().zip(samples) {
                *peak = peak.max(sample.abs());
            }
        }
        peak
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

    /// True while the filter is off and settled: the detector then reads the
    /// plain key.
    fn is_off(&self) -> bool {
        self.coefficient.is_settled() && self.enabled.is_settled() && self.enabled.value() == 0.0
    }

    /// The settled filter and the mean square over a plain key, for their
    /// states.
    fn beside<'a>(&self, keys: &'a KeyChunk, mean_square: &MeanSquare) -> KeyBeside<'a> {
        KeyBeside {
            keys,
            coefficient: self.coefficient.value(),
            step: mean_square.step,
            state: self.state,
            power: mean_square.state,
        }
    }

    /// Filters the key and blends it in by the enabled share, in place,
    /// and advances `mean_square` on the result. Returns the largest mean
    /// square of each frame. One loop, so the recurrences overlap.
    fn filter(&mut self, keys: &mut KeyChunk, mean_square: &mut MeanSquare) -> [f32; CHUNK] {
        let len = keys.len;
        let [mut coefficient, mut enabled] = [[0.0_f32; CHUNK]; 2];
        ramp(&mut self.coefficient, &mut coefficient[..len]);
        ramp(&mut self.enabled, &mut enabled[..len]);
        let step = mean_square.step;
        let mut largest = [0.0_f32; CHUNK];
        let states = self.state.iter_mut().zip(&mut mean_square.state);
        for (samples, (state, power)) in keys.channels_mut().iter_mut().zip(states) {
            let KeyState {
                mut input,
                mut output,
            } = *state;
            let mut value = *power;
            for i in 0..len {
                let sample = samples[i];
                let filtered =
                    coefficient[i] * (sample - input) + (2.0 * coefficient[i] - 1.0) * output;
                input = flush_predicted(sample);
                output = flush_predicted(filtered);
                let key = if enabled[i] == 0.0 {
                    sample
                } else {
                    (1.0 - enabled[i]) * sample + enabled[i] * output
                };
                samples[i] = key;
                value = flush_predicted(value + step * (key * key - value));
                largest[i] = largest[i].max(value);
            }
            *state = KeyState { input, output };
            *power = value;
        }
        largest
    }

    fn reset(&mut self) {
        self.coefficient.jump(self.coefficient.target());
        self.enabled.jump(self.enabled.target());
        self.state = [KeyState::default(); 2];
    }
}

/// [`KeyHighPass::beside`]: the recurrences of [`KeyHighPass::filter`].
struct KeyBeside<'a> {
    keys: &'a KeyChunk,
    coefficient: f32,
    step: f32,
    state: [KeyState; 2],
    power: [f32; 2],
}

impl KeyBeside<'_> {
    /// Runs over the key alone.
    fn run(&mut self) {
        for frame in 0..self.keys.len {
            if self.keys.width == 1 {
                self.tick::<1>(frame);
            } else {
                self.tick::<2>(frame);
            }
        }
    }
}

impl Beside for KeyBeside<'_> {
    fn width(&self) -> usize {
        self.keys.width
    }

    #[inline]
    fn tick<const WIDTH: usize>(&mut self, frame: usize) {
        let coefficient = self.coefficient;
        for channel in 0..WIDTH {
            let (state, power) = (&mut self.state[channel], &mut self.power[channel]);
            let sample = self.keys.samples[channel][frame];
            let filtered =
                coefficient * (sample - state.input) + (2.0 * coefficient - 1.0) * state.output;
            *state = KeyState {
                input: flush_predicted(sample),
                output: flush_predicted(filtered),
            };
            *power = flush_predicted(*power + self.step * (sample * sample - *power));
        }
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

    fn reset(&mut self) {
        self.state = [0.0; 2];
    }
}

/// The slow stage of a two-stage release: a one-pole on the desired reduction
/// that charges at one rate and discharges at another.
#[derive(Clone, Copy, Debug, Default)]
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

    /// The memory over the targets of a chunk, to `held`.
    fn beside<'a>(&self, targets: &'a [f32], held: &'a mut [f32; CHUNK]) -> MemoryBeside<'a> {
        MemoryBeside {
            memory: *self,
            targets,
            held,
        }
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

/// [`ReleaseMemory::beside`].
struct MemoryBeside<'a> {
    memory: ReleaseMemory,
    targets: &'a [f32],
    held: &'a mut [f32; CHUNK],
}

impl Beside for MemoryBeside<'_> {
    fn width(&self) -> usize {
        1
    }

    #[inline]
    fn tick<const WIDTH: usize>(&mut self, frame: usize) {
        self.held[frame] = self.memory.tick(self.targets[frame]);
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

impl SvfCoefficients {
    fn new(g: f32, damping: f32) -> Self {
        let a1 = 1.0 / (1.0 + g * (g + damping));
        let a2 = g * a1;
        Self {
            damping,
            a1,
            a2,
            a3: g * a2,
        }
    }

    /// One frame of one channel with the state `[ic1, ic2]`.
    #[inline]
    fn tick(self, [ic1, ic2]: &mut [f32; 2], input: f32) -> SvfOutput {
        let v3 = input - *ic2;
        let v1 = self.a1 * *ic1 + self.a2 * v3;
        let v2 = *ic2 + self.a2 * *ic1 + self.a3 * v3;
        *ic1 = flush_predicted(2.0 * v1 - *ic1);
        *ic2 = flush_predicted(2.0 * v2 - *ic2);
        SvfOutput {
            low: v2,
            band: self.damping * v1,
            high: input - self.damping * v1 - v2,
        }
    }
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

    /// The filter over a key that the detector reads plain, for its state.
    fn beside<'a>(&self, keys: &'a KeyChunk, damping: f32) -> SvfBeside<'a> {
        SvfBeside {
            keys,
            warp: self.warp,
            damping,
            coefficients: SvfCoefficients::new(self.warp.value(), damping),
            state: self.state,
        }
    }

    /// Takes the state after the frames of `beside`.
    fn resume(&mut self, beside: &SvfBeside) {
        (self.warp, self.state) = (beside.warp, beside.state);
    }

    /// Runs the filter over the key in place. `pick` chooses the key of a
    /// frame from the filter outputs and the input sample. Frames outside,
    /// channels inside, so the channels' recurrences overlap.
    fn filter(&mut self, keys: &mut KeyChunk, damping: f32, pick: impl Fn(SvfOutput, f32) -> f32) {
        let coefficients = self.coefficients(damping, keys.len);
        let mut states = self.state;
        for (frame, coefficients) in coefficients[..keys.len].iter().enumerate() {
            for (samples, state) in keys.channels_mut().iter_mut().zip(&mut states) {
                let output = coefficients.tick(state, samples[frame]);
                samples[frame] = pick(output, samples[frame]);
            }
        }
        self.state = states;
    }

    /// Advances the frequency ramp over a chunk of `len` frames and returns
    /// the coefficients of each frame.
    fn coefficients(&mut self, damping: f32, len: usize) -> [SvfCoefficients; CHUNK] {
        let mut coefficients = [SvfCoefficients::new(self.warp.value(), damping); CHUNK];
        if !self.warp.is_settled() {
            for coefficients in &mut coefficients[..len] {
                *coefficients = SvfCoefficients::new(self.warp.tick(), damping);
            }
        }
        coefficients
    }

    fn reset(&mut self) {
        self.warp.jump(self.warp.target());
        self.state = [[0.0; 2]; 2];
    }
}

/// [`KeySvf::beside`].
struct SvfBeside<'a> {
    keys: &'a KeyChunk,
    warp: Smoother,
    damping: f32,
    coefficients: SvfCoefficients,
    state: [[f32; 2]; 2],
}

impl SvfBeside<'_> {
    /// Runs over the key alone.
    fn run(&mut self) {
        for frame in 0..self.keys.len {
            if self.keys.width == 1 {
                self.tick::<1>(frame);
            } else {
                self.tick::<2>(frame);
            }
        }
    }
}

impl Beside for SvfBeside<'_> {
    fn width(&self) -> usize {
        self.keys.width
    }

    #[inline]
    fn tick<const WIDTH: usize>(&mut self, frame: usize) {
        if !self.warp.is_settled() {
            self.coefficients = SvfCoefficients::new(self.warp.tick(), self.damping);
        }
        for channel in 0..WIDTH {
            let sample = self.keys.samples[channel][frame];
            self.coefficients.tick(&mut self.state[channel], sample);
        }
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
    use crate::math::fast_gain_to_db;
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
            assert_eq!(level, fast_gain_to_db(LEVEL_FLOOR));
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
                    assert!(
                        (output / input / expected - 1.0).abs() < 2e-5,
                        "makeup {makeup}, mix {mix}: {}",
                        (output / input / expected - 1.0).abs()
                    );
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
            assert!(kernel.state.open);
            assert_eq!(kernel.state.hold_remaining, 0);
            assert!(kernel.gain_reduction_db() < 1e-4);
            assert!(frame(&mut kernel, db_to_gain(-60.0)) > 0.0);
            assert!(!kernel.state.open);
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
            !kernel.state.open,
            "a closed gate must not open in the hysteresis band"
        );
        frame(&mut kernel, db_to_gain(-29.0));
        assert!(kernel.state.open);
        constant(&mut kernel, db_to_gain(-33.0), rate.hz() as usize);
        assert!(
            kernel.state.open,
            "an open gate must stay open in the hysteresis band"
        );
        frame(&mut kernel, db_to_gain(-37.0));
        assert!(!kernel.state.open);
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
                let mut mean_square = MeanSquare::new(rate);
                key.enabled.jump(1.0);
                let frames = rate.hz() as usize;
                let phase_step =
                    2.0 * std::f64::consts::PI * f64::from(cutoff) / f64::from(rate.hz());
                let mut input_energy = 0.0;
                let mut output_energy = 0.0;
                for start in (0..frames).step_by(CHUNK) {
                    let len = CHUNK.min(frames - start);
                    let mut keys = KeyChunk {
                        samples: [[0.0; CHUNK]; 2],
                        width: 1,
                        len,
                    };
                    for (index, sample) in (start..).zip(&mut keys.samples[0][..len]) {
                        *sample = (0.5 * (index as f64 * phase_step).sin()) as f32;
                    }
                    let input = keys.samples[0];
                    // Fully enabled, the key is the filter output.
                    key.filter(&mut keys, &mut mean_square);
                    for (index, (input, output)) in
                        (start..).zip(input.iter().zip(&keys.samples[0]))
                    {
                        if index >= frames / 2 && index < start + len {
                            input_energy += f64::from(*input).powi(2);
                            output_energy += f64::from(*output).powi(2);
                        }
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
            let coefficients = filter.coefficients(damping, 1)[0];
            let output = coefficients.tick(&mut filter.state[0], input);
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
            assert!(kernel.state.open);
            assert_eq!(kernel.state.hold_remaining, 0);
            assert!(kernel.gain_reduction_db() < 1e-4);
            assert!(frame(&mut kernel, db_to_gain(-80.0)) > 0.0);
            assert!(!kernel.state.open);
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
