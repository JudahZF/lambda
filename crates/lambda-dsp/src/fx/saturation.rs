//! Tone shelves and a 2x oversampled saturation preamp with an optional
//! second, asymmetric valve-like stage. See `spec/dsp/saturation.md`.

use std::f64::consts::PI;

use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SUBNORMAL_FLOOR, SampleRate, Smoother,
    db_to_gain, flush_subnormal,
};

pub(crate) const PHASE_TAPS: usize = 32;
pub(crate) const LATENCY_FRAMES: usize = 32;
/// The toned input frames that a [`ChannelState`] keeps: enough to rebuild
/// both phase histories (the 32 odd phases use 63 toned frames).
const TONED_FRAMES: usize = 2 * PHASE_TAPS;
/// The corner of both stage-two coupling high-passes, in Hz.
const COUPLING_HZ: f64 = 10.0;
/// The bias of the stage-two curve. It moves the operating point off the
/// centre of `tanh`, so the curve is asymmetric and adds even harmonics.
const STAGE_TWO_BIAS: f64 = 0.25;

// The odd taps of a 65-tap Blackman half-band FIR. The centre tap is 0.5;
// all other even taps are zero. See the coefficient recipe in the spec.
pub(crate) const HALF_BAND_ODD: [f32; PHASE_TAPS] = [
    -8.937_776e-6,
    8.832_842e-5,
    -2.768_658_2e-4,
    6.251_755_4e-4,
    -1.206_735_7e-3,
    2.119_847_6e-3,
    -3.490_294_3e-3,
    5.477_246e-3,
    -8.287_499e-3,
    1.220_880_9e-2,
    -1.768_768_2e-2,
    2.552_057_4e-2,
    -3.738_315_8e-2,
    5.763_898e-2,
    -1.023_866_5e-1,
    3.170_488_8e-1,
    3.170_488_8e-1,
    -1.023_866_5e-1,
    5.763_898e-2,
    -3.738_315_8e-2,
    2.552_057_4e-2,
    -1.768_768_2e-2,
    1.220_880_9e-2,
    -8.287_499e-3,
    5.477_246e-3,
    -3.490_294_3e-3,
    2.119_847_6e-3,
    -1.206_735_7e-3,
    6.251_755_4e-4,
    -2.768_658_2e-4,
    8.832_842e-5,
    -8.937_776e-6,
];

/// The folded sums use 4 lanes over the 16 symmetric pairs.
const FOLD_LANES: usize = 4;

// The fold below needs `q[j] == q[31-j]` bit for bit and whole lane groups.
const _: () = {
    assert!(PHASE_TAPS.is_multiple_of(2 * FOLD_LANES));
    let mut j = 0;
    while j < PHASE_TAPS / 2 {
        assert!(HALF_BAND_ODD[j].to_bits() == HALF_BAND_ODD[PHASE_TAPS - 1 - j].to_bits());
        j += 1;
    }
};

/// The odd-phase sum `sum(q[j] * x[j], j=0..31)` of a 32-sample `window`,
/// in the folded order of `spec/dsp/saturation.md`: pair `j` is
/// `x[j] + x[31-j]`, lane `j % 4` accumulates pairs in increasing `j`, and
/// the lanes combine as `(a0 + a1) + (a2 + a3)`. The pairs are symmetric,
/// so the window may run oldest-first or newest-first.
pub(crate) fn half_band_odd_sum(window: &[f32]) -> f32 {
    debug_assert_eq!(window.len(), PHASE_TAPS);
    let (low, high) = window.split_at(PHASE_TAPS / 2);
    let mut lanes = [0.0_f32; FOLD_LANES];
    for ((low, high), coefficients) in low
        .chunks_exact(FOLD_LANES)
        .zip(high.rchunks_exact(FOLD_LANES))
        .zip(HALF_BAND_ODD.chunks_exact(FOLD_LANES))
    {
        for lane in 0..FOLD_LANES {
            lanes[lane] += (low[lane] + high[FOLD_LANES - 1 - lane]) * coefficients[lane];
        }
    }
    (lanes[0] + lanes[1]) + (lanes[2] + lanes[3])
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ShelfKind {
    Low,
    High,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ShelfCoefficients {
    b0: f32,
    b1: f32,
    a1: f32,
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "filter coefficients are designed in f64 and stored in f32"
)]
pub(crate) fn shelf_coefficients(kind: ShelfKind, gain_db: f32, k: f64) -> ShelfCoefficients {
    let gain = 10.0_f64.powf(f64::from(gain_db) / 20.0);
    let root = gain.sqrt();
    let (b0, b1, a1, a0) = match kind {
        ShelfKind::Low => (
            1.0 + root * k,
            -1.0 + root * k,
            -1.0 + k / root,
            1.0 + k / root,
        ),
        ShelfKind::High => (
            gain + root * k,
            -gain + root * k,
            -1.0 + root * k,
            1.0 + root * k,
        ),
    };
    ShelfCoefficients {
        b0: (b0 / a0) as f32,
        b1: (b1 / a0) as f32,
        a1: (a1 / a0) as f32,
    }
}

/// [`flush_subnormal`] as a branch, which the predictor learns: a select
/// would put its compare on the dependency chain of a recursion. The test
/// is on the bits: below the floor in magnitude (NaN is not), and not
/// `+0.0`, which the flush keeps. So silence does not take the cold path.
#[inline]
pub(crate) fn flush_branch(x: f32) -> f32 {
    let bits = x.to_bits();
    if bits & 0x7fff_ffff < SUBNORMAL_FLOOR.to_bits() && bits != 0 {
        zero()
    } else {
        x
    }
}

#[cold]
#[inline(never)]
fn zero() -> f32 {
    0.0
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ShelfState {
    memory: f32,
}

impl ShelfState {
    pub(crate) fn process(&mut self, input: f32, coefficients: ShelfCoefficients) -> f32 {
        let output = flush_branch(coefficients.b0 * input + self.memory);
        self.memory = flush_branch(coefficients.b1 * input - coefficients.a1 * output);
        output
    }
}

/// The fixed constants of stage two, at the oversampled rate.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StageTwoCurve {
    /// The coupling high-pass: `b1 = -b0`.
    b0: f32,
    a1: f32,
    bias: f32,
    offset: f32,
    scale: f32,
}

impl StageTwoCurve {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "constants are designed in f64 and stored in f32"
    )]
    pub(crate) fn new(rate: SampleRate) -> Self {
        let k = (PI * COUPLING_HZ / (2.0 * f64::from(rate.hz()))).tan();
        let bias = STAGE_TWO_BIAS as f32;
        // The binary32 tanh of the bias, so that a zero input gives exactly 0.
        let offset = bias.tanh();
        Self {
            b0: (1.0 / (1.0 + k)) as f32,
            a1: ((k - 1.0) / (k + 1.0)) as f32,
            bias,
            offset,
            scale: (1.0 / (1.0 - f64::from(offset).powi(2))) as f32,
        }
    }

    fn high_pass(self, memory: &mut f32, input: f32) -> f32 {
        let output = flush_branch(self.b0 * input + *memory);
        *memory = flush_branch(-self.b0 * input - self.a1 * output);
        output
    }
}

/// The signal state of stage two: the interstage and output coupling
/// high-passes.
#[derive(Clone, Copy, Debug, Default)]
struct StageTwoState {
    interstage: f32,
    output: f32,
}

impl StageTwoState {
    /// Runs one oversampled sample `v` (the stage-one output) through stage
    /// two and blends the result with `v`.
    fn process(&mut self, v: f32, controls: &FrameControls) -> f32 {
        let curve = controls.stage_two_curve;
        let coupled = curve.high_pass(&mut self.interstage, v);
        let driven = controls.stage_two_gain * coupled;
        let shaped = ((driven + curve.bias).tanh() - curve.offset) * curve.scale;
        let output = curve.high_pass(&mut self.output, shaped);
        v + controls.stage_two_blend * (output - v)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameControls {
    pub(crate) drive_gain: f32,
    pub(crate) bass: ShelfCoefficients,
    pub(crate) treble: ShelfCoefficients,
    pub(crate) output_gain: f32,
    pub(crate) mix: f32,
    pub(crate) stage_two_gain: f32,
    pub(crate) stage_two_blend: f32,
    pub(crate) stage_two_curve: StageTwoCurve,
}

/// A block runs in chunks of at most this many frames.
pub(crate) const CHUNK: usize = 64;
/// The frames that a FIR loop computes at once.
pub(crate) const LANES: usize = 8;
/// The history at the head of each line of a [`ChannelState`]. A rebuild
/// reads the toned input 63 frames back; the wet path reads the odd phase
/// 32 frames back and the even phase 16 frames back.
const TONED_HISTORY: usize = TONED_FRAMES;
const EVEN_HISTORY: usize = PHASE_TAPS / 2;
const ODD_HISTORY: usize = PHASE_TAPS;
const DRY_HISTORY: usize = LATENCY_FRAMES;
const _: () = assert!(CHUNK.is_multiple_of(LANES));

/// Adds the FIR `taps` of each frame `f` to `sums[f]`: `taps[t] *
/// line[f + T - 1 - t]` for t = 0 to T - 1, newest frame first, in this
/// order, as one frame at a time adds them. [`LANES`] frames run at once as
/// lanes that each do the operations of their frame alone, so every sum
/// keeps its bits. `sums` holds whole groups of [`LANES`] frames.
pub(crate) fn add_fir<const T: usize>(taps: &[f32; T], line: &[f32], sums: &mut [f32]) {
    for (window, sums) in line
        .windows(T - 1 + LANES)
        .step_by(LANES)
        .zip(sums.chunks_exact_mut(LANES))
    {
        let mut lanes = [0.0; LANES];
        lanes.copy_from_slice(sums);
        for (t, &tap) in taps.iter().enumerate() {
            for (sum, &x) in lanes.iter_mut().zip(&window[T - 1 - t..]) {
                *sum += tap * x;
            }
        }
        sums.copy_from_slice(&lanes);
    }
}

/// `sums[f] = half_band_odd_sum(&line[f..f + PHASE_TAPS])` for each frame
/// `f`, [`LANES`] frames at a time. Each lane adds in the order of
/// [`half_band_odd_sum`], so every sum has its bits. `sums` holds whole
/// groups of [`LANES`] frames.
pub(crate) fn half_band_odd_sums(line: &[f32], sums: &mut [f32]) {
    /// Adds pair `j` of the frames of `window` to `fold`.
    fn add_pair(fold: &mut [f32; LANES], window: &[f32], j: usize) {
        let low = &window[j..];
        let high = &window[PHASE_TAPS - 1 - j..];
        for ((sum, &low), &high) in fold.iter_mut().zip(low).zip(high) {
            *sum += (low + high) * HALF_BAND_ODD[j];
        }
    }
    for (window, sums) in line
        .windows(PHASE_TAPS - 1 + LANES)
        .step_by(LANES)
        .zip(sums.chunks_exact_mut(LANES))
    {
        // Fold lane `k` takes pairs j = k, k + 4, k + 8, k + 12.
        let mut folds = [[0.0_f32; LANES]; FOLD_LANES];
        for base in (0..PHASE_TAPS / 2).step_by(FOLD_LANES) {
            let [a0, a1, a2, a3] = &mut folds;
            add_pair(a0, window, base);
            add_pair(a1, window, base + 1);
            add_pair(a2, window, base + 2);
            add_pair(a3, window, base + 3);
        }
        let [a0, a1, a2, a3] = folds;
        for (lane, sum) in sums.iter_mut().enumerate() {
            *sum = (a0[lane] + a1[lane]) + (a2[lane] + a3[lane]);
        }
    }
}

/// The signal state of one channel: the tone shelves, the 2x oversampler
/// and the dry delay.
///
/// A chunk runs in stages, each over all its frames: the shelves, the
/// upsampler FIR, the saturation, then the downsampler FIR and the mix.
/// Each line holds its history (frame `-h` at index 0 for a history of `h`
/// frames), then the frames of the chunk, so each FIR window is one slice,
/// in tap order.
#[derive(Clone, Debug)]
pub(crate) struct ChannelState {
    bass: ShelfState,
    treble: ShelfState,
    /// The toned stage-one input.
    toned: [f32; TONED_HISTORY + CHUNK],
    /// The saturated even phase.
    even: [f32; EVEN_HISTORY + CHUNK],
    /// The saturated odd phase.
    odd: [f32; ODD_HISTORY + CHUNK],
    /// The flushed input.
    dry: [f32; DRY_HISTORY + CHUNK],
    /// Per chunk frame: the odd phase before `tanh`, then the odd-phase sum
    /// of the downsampler.
    work: [f32; CHUNK],
    /// Per chunk frame: false when the output is the dry sample.
    wet: [bool; CHUNK],
    /// The newest frames, at most 32, whose phase histories are not yet
    /// written. A dry frame defers them; the next wet frame writes them.
    stale: usize,
    /// The newest frames, at most 64, with a finite toned input and finite
    /// phases.
    finite: usize,
    stage_two: StageTwoState,
}

impl Default for ChannelState {
    fn default() -> Self {
        Self {
            bass: ShelfState::default(),
            treble: ShelfState::default(),
            toned: [0.0; TONED_HISTORY + CHUNK],
            even: [0.0; EVEN_HISTORY + CHUNK],
            odd: [0.0; ODD_HISTORY + CHUNK],
            dry: [0.0; DRY_HISTORY + CHUNK],
            work: [0.0; CHUNK],
            wet: [true; CHUNK],
            stale: 0,
            finite: TONED_FRAMES,
            stage_two: StageTwoState::default(),
        }
    }
}

impl ChannelState {
    /// Writes the phase histories of the stale frames before chunk frame
    /// `frame`, as a wet frame with stage two off writes them. An even phase
    /// more than 16 frames old is not stored: no frame reads it again.
    fn rebuild(&mut self, frame: usize) {
        for age in 1..=self.stale {
            let newest = TONED_HISTORY + frame - age;
            let odd = half_band_odd_sum(&self.toned[newest + 1 - PHASE_TAPS..=newest]);
            if let Some(index) = (EVEN_HISTORY + frame).checked_sub(age) {
                self.even[index] = flush_subnormal(self.toned[newest - PHASE_TAPS / 2].tanh());
            }
            self.odd[ODD_HISTORY + frame - age] = flush_subnormal((2.0 * odd).tanh());
        }
        self.stale = 0;
    }

    /// Saturates both phases of chunk frame `frame`. Needs the toned input
    /// of the frame and its odd phase in `work`.
    fn saturate(&mut self, frame: usize, controls: &FrameControls) {
        let toned = TONED_HISTORY + frame;
        self.finite = if self.toned[toned].is_finite() {
            (self.finite + 1).min(TONED_FRAMES)
        } else {
            0
        };

        // At mix 0 with stage two off the output is `dry` exactly: every
        // toned input and phase of the last 64 frames is finite, so the wet
        // term is a signed zero. The phase histories wait for a wet frame,
        // which rebuilds them from the toned inputs.
        if controls.mix == 0.0 && controls.stage_two_blend <= 0.0 && self.finite == TONED_FRAMES {
            self.stage_two = StageTwoState::default();
            self.stale = (self.stale + 1).min(PHASE_TAPS);
            self.wet[frame] = false;
            return;
        }
        self.rebuild(frame);

        // At high-rate frame 2n, only the centre tap meets a nonzero input.
        let mut even = flush_subnormal(self.toned[toned - PHASE_TAPS / 2].tanh());
        let mut odd = flush_subnormal((2.0 * self.work[frame]).tanh());
        if controls.stage_two_blend > 0.0 {
            // High-rate order: the even phase comes first.
            even = flush_subnormal(self.stage_two.process(even, controls));
            odd = flush_subnormal(self.stage_two.process(odd, controls));
        } else {
            self.stage_two = StageTwoState::default();
        }
        self.even[EVEN_HISTORY + frame] = even;
        self.odd[ODD_HISTORY + frame] = odd;
        // Stage-two state can hold a NaN after the toned input is finite
        // again. A phase that is not finite keeps the next frames wet.
        if !(even.is_finite() && odd.is_finite()) {
            self.finite = 0;
        }
        self.wet[frame] = true;
    }

    /// Downsamples and mixes the saturated chunk into `samples`, then
    /// moves the newest frames of each line to its history.
    fn finish(&mut self, samples: &mut [f32], controls: impl Fn(usize) -> FrameControls) {
        let frames = samples.len();
        // Keep high-rate frame 2n: the even phase of frame n - 16 and the
        // odd phases of frames n - 32 to n - 1. A dry frame's sum is unused.
        let groups = frames.div_ceil(LANES) * LANES;
        half_band_odd_sums(&self.odd, &mut self.work[..groups]);
        for (frame, (((sample, &sum), &even), &dry)) in samples
            .iter_mut()
            .zip(&self.work)
            .zip(&self.even)
            .zip(&self.dry)
            .enumerate()
        {
            *sample = if self.wet[frame] {
                let controls = controls(frame);
                let wet = 0.5 * even + sum;
                flush_subnormal(
                    (1.0 - controls.mix) * dry + controls.mix * controls.output_gain * wet,
                )
            } else {
                dry
            };
        }
        self.toned.copy_within(frames..frames + TONED_HISTORY, 0);
        self.even.copy_within(frames..frames + EVEN_HISTORY, 0);
        self.odd.copy_within(frames..frames + ODD_HISTORY, 0);
        self.dry.copy_within(frames..frames + DRY_HISTORY, 0);
    }
}

/// Runs one chunk of at most [`CHUNK`] frames through `N` channels, with
/// the controls of each chunk frame. The channels are lanes of each loop,
/// so their recursions overlap; each lane does the operations of its
/// channel alone, in the same order.
fn process_chunk<const N: usize>(
    mut states: [&mut ChannelState; N],
    mut samples: [&mut [f32]; N],
    controls: impl Fn(usize) -> FrameControls + Copy,
) {
    let frames = samples[0].len();
    let mut shelves = states.each_ref().map(|state| (state.bass, state.treble));
    for frame in 0..frames {
        let controls = controls(frame);
        for ((bass, treble), (state, samples)) in
            shelves.iter_mut().zip(states.iter_mut().zip(&samples))
        {
            let driven = samples[frame] * controls.drive_gain;
            let toned = treble.process(bass.process(driven, controls.bass), controls.treble);
            state.toned[TONED_HISTORY + frame] = toned;
        }
    }
    let groups = frames.div_ceil(LANES) * LANES;
    for ((state, (bass, treble)), samples) in states.iter_mut().zip(shelves).zip(&samples) {
        state.bass = bass;
        state.treble = treble;
        for (dry, &input) in state.dry[DRY_HISTORY..].iter_mut().zip(samples.iter()) {
            *dry = flush_subnormal(input);
        }
        // The upsampler's odd phase of frame n: toned frames n - 31 to n.
        half_band_odd_sums(
            &state.toned[TONED_HISTORY + 1 - PHASE_TAPS..],
            &mut state.work[..groups],
        );
    }
    for frame in 0..frames {
        let controls = controls(frame);
        for state in &mut states {
            state.saturate(frame, &controls);
        }
    }
    for (state, samples) in states.into_iter().zip(&mut samples) {
        state.finish(samples, controls);
    }
}

/// Runs the frames `range`, at most [`CHUNK`], of the first one or two
/// `channels` through `states`. `controls(f)` gives the controls of frame
/// `f` of the range.
pub(crate) fn process_channels(
    states: &mut [ChannelState; 2],
    channels: &mut [&mut [f32]],
    range: std::ops::Range<usize>,
    controls: impl Fn(usize) -> FrameControls + Copy,
) {
    let [left, right] = states;
    match channels {
        [] => {}
        [mono] => process_chunk([left], [&mut mono[range]], controls),
        [one, two, ..] => process_chunk(
            [left, right],
            [&mut one[range.clone()], &mut two[range]],
            controls,
        ),
    }
}

/// Two tone shelves and a symmetric, 2x oversampled tanh preamp. A
/// second, asymmetric stage with coupling high-passes is optional
/// ("Dual Stage"). It runs in the same oversampled domain.
///
/// Both the wet and dry paths have a fixed delay of 32 base-rate frames.
#[derive(Debug)]
pub struct ToneSaturation {
    channels: [ChannelState; 2],
    channel_count: usize,
    bass_k: f64,
    treble_k: f64,
    drive: Smoother,
    bass: Smoother,
    treble: Smoother,
    output: Smoother,
    mix: Smoother,
    /// The stage-two blend, 0 (Single) to 1 (Dual).
    stages: Smoother,
    stage_two_drive: Smoother,
    controls: FrameControls,
    /// True when `controls.stage_two_gain` is not yet the gain of the
    /// stage-two drive.
    stage_two_stale: bool,
    /// The controls of each frame of a chunk while a ramp runs.
    ramp: [FrameControls; CHUNK],
}

impl ToneSaturation {
    fn is_settled(&self) -> bool {
        [
            &self.drive,
            &self.bass,
            &self.treble,
            &self.output,
            &self.mix,
            &self.stages,
            &self.stage_two_drive,
        ]
        .iter()
        .all(|smoother| smoother.is_settled())
    }

    fn next_controls(&mut self) -> FrameControls {
        if !self.drive.is_settled() {
            self.controls.drive_gain = db_to_gain(self.drive.tick());
        }
        if !self.bass.is_settled() {
            self.controls.bass = shelf_coefficients(ShelfKind::Low, self.bass.tick(), self.bass_k);
        }
        if !self.treble.is_settled() {
            self.controls.treble =
                shelf_coefficients(ShelfKind::High, self.treble.tick(), self.treble_k);
        }
        if !self.output.is_settled() {
            self.controls.output_gain = db_to_gain(self.output.tick());
        }
        self.controls.mix = self.mix.tick() / 100.0;
        if !self.stage_two_drive.is_settled() {
            self.stage_two_drive.tick();
            self.stage_two_stale = true;
        }
        self.controls.stage_two_blend = self.stages.tick();
        // Stage two reads its gain only while its blend is above 0.
        if self.stage_two_stale && self.controls.stage_two_blend > 0.0 {
            self.controls.stage_two_gain = db_to_gain(self.stage_two_drive.value());
            self.stage_two_stale = false;
        }
        self.controls
    }

    fn settled_controls(&self) -> FrameControls {
        FrameControls {
            drive_gain: db_to_gain(self.drive.value()),
            bass: shelf_coefficients(ShelfKind::Low, self.bass.value(), self.bass_k),
            treble: shelf_coefficients(ShelfKind::High, self.treble.value(), self.treble_k),
            output_gain: db_to_gain(self.output.value()),
            mix: self.mix.value() / 100.0,
            stage_two_gain: db_to_gain(self.stage_two_drive.value()),
            stage_two_blend: self.stages.value(),
            stage_two_curve: self.controls.stage_two_curve,
        }
    }
}

impl Kernel for ToneSaturation {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::saturation::TONE_SATURATION_PARAMS;

    fn latency(_rate: SampleRate) -> u32 {
        32
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let bass_k = (PI * 200.0 / f64::from(rate.hz())).tan();
        let treble_k = (PI * 4000.0 / f64::from(rate.hz())).tan();
        let controls = FrameControls {
            drive_gain: 1.0,
            bass: shelf_coefficients(ShelfKind::Low, 0.0, bass_k),
            treble: shelf_coefficients(ShelfKind::High, 0.0, treble_k),
            output_gain: 1.0,
            mix: 1.0,
            stage_two_gain: db_to_gain(6.0),
            stage_two_blend: 0.0,
            stage_two_curve: StageTwoCurve::new(rate),
        };
        Self {
            channels: std::array::from_fn(|_| ChannelState::default()),
            channel_count: config.width().channels(),
            bass_k,
            treble_k,
            drive: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            bass: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            treble: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            output: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            mix: Smoother::new(100.0, rate, PARAM_RAMP_MS),
            stages: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            stage_two_drive: Smoother::new(6.0, rate, PARAM_RAMP_MS),
            controls,
            stage_two_stale: false,
            ramp: [controls; CHUNK],
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id {
            ParamId(1) => self.drive.set_target(value),
            ParamId(2) => self.bass.set_target(value),
            ParamId(3) => self.treble.set_target(value),
            ParamId(4) => self.output.set_target(value),
            ParamId(5) => self.mix.set_target(value),
            ParamId(6) => self.stages.set_target(if value >= 1.0 { 1.0 } else { 0.0 }),
            ParamId(7) => self.stage_two_drive.set_target(value),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let count = channels.len().min(self.channel_count);
        let channels = &mut channels[..count];
        let frames = channels.first().map_or(0, |channel| channel.len());
        for start in (0..frames).step_by(CHUNK) {
            let range = start..frames.min(start + CHUNK);
            if self.is_settled() {
                // A settled frame changes nothing, so one serves the chunk.
                let controls = self.next_controls();
                process_channels(&mut self.channels, channels, range, |_| controls);
            } else {
                for frame in 0..range.len() {
                    self.ramp[frame] = self.next_controls();
                }
                let ramp = &self.ramp;
                process_channels(&mut self.channels, channels, range, |frame| ramp[frame]);
            }
        }
    }

    fn reset(&mut self) {
        for channel in &mut self.channels {
            *channel = ChannelState::default();
        }
        self.drive.jump(self.drive.target());
        self.bass.jump(self.bass.target());
        self.treble.jump(self.treble.target());
        self.output.jump(self.output.target());
        self.mix.jump(self.mix.target());
        self.stages.jump(self.stages.target());
        self.stage_two_drive.jump(self.stage_two_drive.target());
        self.controls = self.settled_controls();
        self.stage_two_stale = false;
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
    use super::*;
    use crate::{MAX_BLOCK_FRAMES, SUBNORMAL_FLOOR, Width};

    fn kernel(rate: SampleRate, width: Width, params: &[(u16, f32)]) -> ToneSaturation {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).unwrap();
        let mut kernel = ToneSaturation::new(&config);
        for &(id, value) in params {
            kernel.set_param(ParamId(id), value);
        }
        kernel.reset();
        kernel
    }

    fn process_mono(kernel: &mut ToneSaturation, signal: &mut [f32]) {
        for block in signal.chunks_mut(MAX_BLOCK_FRAMES) {
            kernel.process(&mut [block]);
        }
    }

    fn sine(rate: SampleRate, frequency: f64, amplitude: f64, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|frame| {
                (amplitude * (2.0 * PI * frequency * frame as f64 / f64::from(rate.hz())).sin())
                    as f32
            })
            .collect()
    }

    fn amplitude(signal: &[f32], rate: SampleRate, frequency: f64) -> f64 {
        let mut real = 0.0;
        let mut imaginary = 0.0;
        for (frame, &value) in signal.iter().enumerate() {
            let angle = 2.0 * PI * frequency * frame as f64 / f64::from(rate.hz());
            real += f64::from(value) * angle.cos();
            imaginary += f64::from(value) * angle.sin();
        }
        2.0 * real.hypot(imaginary) / signal.len() as f64
    }

    fn response(rate: SampleRate, frequency: f64, level: f64, params: &[(u16, f32)]) -> Vec<f32> {
        let mut kernel = kernel(rate, Width::Mono, params);
        let measured_frames = rate.hz() as usize / 10;
        let mut signal = sine(rate, frequency, level, 4096 + measured_frames);
        process_mono(&mut kernel, &mut signal);
        signal.split_off(4096)
    }

    #[test]
    fn reported_latency_matches_low_level_impulse_and_dry_delay() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                for (mix, stages) in [(0.0, 0.0), (100.0, 0.0), (0.0, 1.0), (100.0, 1.0)] {
                    let mut kernel = kernel(rate, width, &[(5, mix), (6, stages)]);
                    let mut left = [0.0; 128];
                    let mut right = [0.0; 128];
                    left[0] = 1e-4;
                    right[0] = 1e-4;
                    let mut channels = [left.as_mut_slice(), right.as_mut_slice()];
                    kernel.process(&mut channels[..width.channels()]);
                    for channel in &channels[..width.channels()] {
                        let peak = channel
                            .iter()
                            .enumerate()
                            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                            .unwrap()
                            .0;
                        assert_eq!(peak, ToneSaturation::latency(rate) as usize);
                        if mix == 0.0 {
                            assert_eq!(channel[peak], 1e-4);
                            assert_eq!(channel.iter().filter(|&&value| value != 0.0).count(), 1);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn small_signal_is_within_point_one_db_in_the_passband() {
        for rate in SampleRate::ALL {
            let scale = f64::from(rate.hz()) / 48_000.0;
            for frequency in [50.0, 200.0, 1000.0, 4000.0, 10_000.0, 18_000.0, 20_000.0] {
                let frequency = frequency * scale;
                let signal = response(rate, frequency, 1e-4, &[]);
                let gain_db = 20.0 * (amplitude(&signal, rate, frequency) / 1e-4).log10();
                assert!(
                    gain_db.abs() < 0.1,
                    "{rate:?}, {frequency} Hz: {gain_db} dB"
                );
            }
        }
    }

    #[test]
    fn tone_shelves_follow_the_bilinear_gain_law() {
        for rate in SampleRate::ALL {
            for (bass_db, treble_db) in [(12.0, -12.0), (-12.0, 12.0)] {
                for frequency in [50.0, 200.0, 1000.0, 4000.0, 16_000.0] {
                    let bass = 10.0_f64.powf(f64::from(bass_db) / 20.0);
                    let treble = 10.0_f64.powf(f64::from(treble_db) / 20.0);
                    let k = (PI * frequency / f64::from(rate.hz())).tan();
                    let bass_u = k / (PI * 200.0 / f64::from(rate.hz())).tan();
                    let treble_u = k / (PI * 4000.0 / f64::from(rate.hz())).tan();
                    let expected = ((bass_u * bass_u + bass) / (bass_u * bass_u + 1.0 / bass)
                        * (treble * treble * treble_u * treble_u + treble)
                        / (treble_u * treble_u + treble))
                        .sqrt();
                    let signal = response(rate, frequency, 1e-4, &[(2, bass_db), (3, treble_db)]);
                    let error_db =
                        20.0 * (amplitude(&signal, rate, frequency) / (1e-4 * expected)).log10();
                    assert!(
                        error_db.abs() < 0.03,
                        "{rate:?}, {frequency} Hz: {error_db} dB"
                    );
                }
            }
        }
    }

    #[test]
    fn harmonic_distortion_rises_with_drive() {
        for rate in SampleRate::ALL {
            let mut previous_thd = 0.0;
            for drive in [0.0, 12.0, 24.0] {
                let signal = response(rate, 1000.0, 0.125, &[(1, drive)]);
                let fundamental = amplitude(&signal, rate, 1000.0);
                let distortion = [3000.0, 5000.0, 7000.0]
                    .map(|frequency| amplitude(&signal, rate, frequency).powi(2))
                    .iter()
                    .sum::<f64>()
                    .sqrt();
                let thd = distortion / fundamental;
                assert!(thd > previous_thd * 2.0, "{rate:?}, {drive} dB: THD {thd}");
                previous_thd = thd;
            }
            assert!(previous_thd > 0.1);
        }
    }

    #[test]
    fn heavy_drive_18khz_alias_is_below_minus_24_dbc() {
        let rate = SampleRate::Hz48000;
        let signal = response(rate, 18_000.0, 0.125, &[(1, 24.0)]);
        let alias_db =
            20.0 * (amplitude(&signal, rate, 6000.0) / amplitude(&signal, rate, 18_000.0)).log10();
        assert!(alias_db < -24.0, "6 kHz alias: {alias_db} dBc");
    }

    #[test]
    fn settled_dc_matches_tanh_output_gain_and_linear_mix() {
        for rate in SampleRate::ALL {
            for drive_db in [0.0, 24.0] {
                for mix_percent in [0.0, 37.0, 100.0] {
                    for input in [-1.0_f32, -0.5, -0.125, 0.0, 0.125, 0.5, 1.0] {
                        let mut kernel = kernel(
                            rate,
                            Width::Mono,
                            &[(1, drive_db), (4, 12.0), (5, mix_percent)],
                        );
                        let mut signal = [input; 128];
                        kernel.process(&mut [&mut signal]);
                        let mix = mix_percent / 100.0;
                        let expected = (1.0 - mix) * input
                            + mix * db_to_gain(12.0) * (input * db_to_gain(drive_db)).tanh();
                        assert!(
                            (signal[127] - expected).abs() < 2e-6,
                            "{rate:?}, input {input}, drive {drive_db}, mix {mix_percent}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn automation_is_frame_exact_block_invariant_and_stereo_matches_mono() {
        for rate in SampleRate::ALL {
            let config = KernelConfig::new(rate, Width::Stereo, MAX_BLOCK_FRAMES).unwrap();
            let mono_config = KernelConfig::new(rate, Width::Mono, MAX_BLOCK_FRAMES).unwrap();
            let mut whole = ToneSaturation::new(&config);
            let mut split = ToneSaturation::new(&config);
            let mut mono = ToneSaturation::new(&mono_config);
            let mut ramping = ToneSaturation::new(&config);
            let params = [
                (1, 24.0),
                (2, 12.0),
                (3, -12.0),
                (4, -6.0),
                (5, 37.0),
                (6, 1.0),
                (7, 24.0),
            ];
            for instance in [&mut whole, &mut split, &mut mono, &mut ramping] {
                for &(id, value) in &params {
                    instance.set_param(ParamId(id), value);
                }
            }
            let mut whole_left = sine(rate, 1730.0, 0.5, 4096);
            let mut split_left = whole_left.clone();
            let mut mono_left = whole_left.clone();
            let mut whole_right = vec![0.0; 4096];
            let mut split_right = whole_right.clone();
            for (left, right) in whole_left
                .chunks_mut(MAX_BLOCK_FRAMES)
                .zip(whole_right.chunks_mut(MAX_BLOCK_FRAMES))
            {
                whole.process(&mut [left, right]);
            }
            for (left, right) in split_left.chunks_mut(7).zip(split_right.chunks_mut(7)) {
                split.process(&mut [left, right]);
            }
            process_mono(&mut mono, &mut mono_left);
            assert_eq!(whole_left, split_left);
            assert_eq!(whole_right, split_right);
            for (frame, (&stereo, &mono)) in whole_left.iter().zip(&mono_left).enumerate() {
                assert_eq!(stereo.to_bits(), mono.to_bits(), "{rate:?}, frame {frame}");
            }
            assert!(whole_right.iter().all(|&sample| sample == 0.0));
            assert!(whole_left.iter().all(|sample| sample.is_finite()));

            let ramp_frames = rate.hz() as usize / 50;
            let mut ramp_left = vec![0.0; ramp_frames - 1];
            let mut ramp_right = ramp_left.clone();
            for (left, right) in ramp_left
                .chunks_mut(MAX_BLOCK_FRAMES)
                .zip(ramp_right.chunks_mut(MAX_BLOCK_FRAMES))
            {
                ramping.process(&mut [left, right]);
            }
            for smoother in [
                &ramping.drive,
                &ramping.bass,
                &ramping.treble,
                &ramping.output,
                &ramping.mix,
                &ramping.stages,
                &ramping.stage_two_drive,
            ] {
                assert!(
                    !smoother.is_settled(),
                    "{rate:?}: ramp ended before frame R"
                );
            }
            ramping.process(&mut [&mut [0.0], &mut [0.0]]);
            for (smoother, (id, target)) in [
                &ramping.drive,
                &ramping.bass,
                &ramping.treble,
                &ramping.output,
                &ramping.mix,
                &ramping.stages,
                &ramping.stage_two_drive,
            ]
            .into_iter()
            .zip(params)
            {
                assert!(smoother.is_settled(), "{rate:?}, parameter {id}");
                assert_eq!(smoother.value(), target, "{rate:?}, parameter {id}");
            }
        }
    }

    /// Single stage ignores the stage-two drive, so old shows keep their
    /// exact output.
    #[test]
    fn single_stage_is_bit_identical_at_any_stage_two_drive() {
        for rate in SampleRate::ALL {
            let mut plain = kernel(rate, Width::Mono, &[(1, 12.0)]);
            let mut set = kernel(rate, Width::Mono, &[(1, 12.0), (6, 0.0), (7, 24.0)]);
            let mut plain_signal = sine(rate, 1000.0, 0.5, 4096);
            let mut set_signal = plain_signal.clone();
            process_mono(&mut plain, &mut plain_signal);
            process_mono(&mut set, &mut set_signal);
            assert!(
                plain_signal
                    .iter()
                    .zip(&set_signal)
                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                "{rate:?}"
            );
        }
    }

    /// The asymmetric second stage adds even harmonics; the single stage
    /// has none.
    #[test]
    fn dual_stage_adds_even_harmonics() {
        for rate in SampleRate::ALL {
            let ratio = |params: &[(u16, f32)]| {
                let signal = response(rate, 1000.0, 0.25, params);
                amplitude(&signal, rate, 2000.0) / amplitude(&signal, rate, 1000.0)
            };
            let single = ratio(&[(1, 12.0)]);
            let dual = ratio(&[(1, 12.0), (6, 1.0), (7, 12.0)]);
            assert!(single < 1e-4, "{rate:?}: single H2/H1 {single}");
            assert!(dual > 0.03, "{rate:?}: dual H2/H1 {dual}");
        }
    }

    /// The coupling high-passes block DC in the dual stage; small signals
    /// keep unity gain at 0 dB stage-two drive.
    #[test]
    fn dual_stage_blocks_dc_and_is_unity_for_small_signals() {
        for rate in SampleRate::ALL {
            let mut kernel = kernel(rate, Width::Mono, &[(6, 1.0), (7, 24.0)]);
            let mut signal = vec![0.5; rate.hz() as usize];
            process_mono(&mut kernel, &mut signal);
            assert!(signal[signal.len() - 1].abs() < 1e-5, "{rate:?}: DC");

            let signal = response(rate, 1000.0, 1e-4, &[(6, 1.0), (7, 0.0)]);
            let gain_db = 20.0 * (amplitude(&signal, rate, 1000.0) / 1e-4).log10();
            assert!(gain_db.abs() < 0.01, "{rate:?}: {gain_db} dB");
        }
    }

    #[test]
    fn impulse_tail_flushes_small_outputs_and_signal_state() {
        for rate in SampleRate::ALL {
            let mut kernel = kernel(
                rate,
                Width::Mono,
                &[(1, 24.0), (2, 12.0), (3, 12.0), (6, 1.0)],
            );
            let mut block = [0.0; MAX_BLOCK_FRAMES];
            // The 10 Hz coupling high-passes need about 70 blocks at 96 kHz.
            for block_index in 0..80 {
                block.fill(0.0);
                if block_index == 0 {
                    block[0] = 1.0;
                }
                for (frame, sample) in block.iter_mut().enumerate() {
                    kernel.process(&mut [std::slice::from_mut(sample)]);
                    assert!(
                        *sample == 0.0 || sample.abs() >= SUBNORMAL_FLOOR,
                        "{rate:?}, block {block_index}, frame {frame}: small output was not flushed"
                    );
                    let state = &kernel.channels[0];
                    assert!(
                        state
                            .toned
                            .iter()
                            .chain(&state.even)
                            .chain(&state.odd)
                            .chain(&state.dry)
                            .chain([
                                &state.bass.memory,
                                &state.treble.memory,
                                &state.stage_two.interstage,
                                &state.stage_two.output,
                            ])
                            .all(|&sample| sample == 0.0 || sample.abs() >= SUBNORMAL_FLOOR),
                        "{rate:?}, block {block_index}, frame {frame}: small signal state was not flushed"
                    );
                }
            }
            assert!(block.iter().all(|&sample| sample == 0.0), "{rate:?}");
        }
    }

    #[test]
    fn reset_clears_signal_state_and_keeps_parameter_targets() {
        for rate in SampleRate::ALL {
            let params = [(1, 24.0), (2, -12.0), (3, 12.0), (4, -3.0), (5, 50.0)];
            let mut used = kernel(rate, Width::Mono, &[]);
            let mut history = sine(rate, 440.0, 0.5, 173);
            process_mono(&mut used, &mut history);
            for &(id, value) in &params {
                used.set_param(ParamId(id), value);
            }
            process_mono(&mut used, &mut history);
            used.reset();
            let mut fresh = kernel(rate, Width::Mono, &params);
            let mut used_signal = sine(rate, 1000.0, 0.1, 2048);
            let mut fresh_signal = used_signal.clone();
            process_mono(&mut used, &mut used_signal);
            process_mono(&mut fresh, &mut fresh_signal);
            assert_eq!(used_signal, fresh_signal);
            assert!(used.drive.is_settled());
            assert_eq!(used.drive.value(), 24.0);
        }
    }
}
