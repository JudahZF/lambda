//! The dynamic EQ and multiband compressor kernels. See `spec/dsp/multiband.md`.

use std::f64::consts::SQRT_2;

use super::Memo;
use super::dynamics::{CurveMode, GainComputer, KeyFrame, LEVEL_FLOOR, time_step, write_listen};
use super::eq::{Coefficients, Design, Shape, flush_state, tangent};
use crate::curve::{Band as ResponseBand, Biquad, Response};
use crate::math::{fast_db_to_gain, fast_gain_to_db};
use crate::{
    Kernel, KernelConfig, MeterDesc, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother,
    db_to_gain, flush_subnormal, gain_to_db,
};

/// The number of bands in each kind.
pub(crate) const BANDS: usize = 4;
/// The descriptors per dynamic EQ band.
const DYNAMIC_EQ_BAND_PARAMS: usize = 10;
/// The shared descriptors of the multiband compressor, before the bands.
const MULTIBAND_SHARED_PARAMS: usize = 5;
/// The descriptors per multiband compressor band.
const MULTIBAND_BAND_PARAMS: usize = 6;

/// The frames of the dynamic EQ control grid: a band redesigns its EQ
/// filter on frames `0, 8, 16, …` after `new` or `reset`, at most.
const EQ_CONTROL_FRAMES: u8 = 8;

/// The frames whose crossover bands [`Multiband`] computes ahead at a
/// time.
const CHUNK_FRAMES: usize = 64;

/// Splits a band ID `band * 16 + n` into a band index and `n`.
fn band_id(id: ParamId) -> Option<(usize, u16)> {
    let number = usize::from(id.0 / 16);
    (1..=BANDS)
        .contains(&number)
        .then(|| (number - 1, id.0 % 16))
}

/// The realised coefficients of `N` SVF sections, one per lane, as
/// [`Coefficients`] holds them for one section.
#[derive(Clone, Copy, Debug)]
struct LaneCoefficients<const N: usize> {
    a1: [f64; N],
    a2: [f64; N],
    a3: [f64; N],
    mix: [[f64; N]; 3],
}

impl<const N: usize> LaneCoefficients<N> {
    fn new(designs: [Design; N]) -> Self {
        let mut lanes = Self {
            a1: [0.0; N],
            a2: [0.0; N],
            a3: [0.0; N],
            mix: [[0.0; N]; 3],
        };
        for (lane, design) in designs.into_iter().enumerate() {
            lanes.set(lane, design);
        }
        lanes
    }

    /// Realises one lane with the operations of `Coefficients::from`.
    fn set(&mut self, lane: usize, design: Design) {
        let a1 = 1.0 / (1.0 + design.g * (design.g + design.k));
        let a2 = design.g * a1;
        self.a1[lane] = a1;
        self.a2[lane] = a2;
        self.a3[lane] = design.g * a2;
        for (mix, value) in self.mix.iter_mut().zip(design.mix) {
            mix[lane] = value;
        }
    }
}

/// The states of `N` independent SVF sections. A tick is
/// [`FilterState::tick`] on each lane, with the same operations in the
/// same order, so the lanes run as vectors.
#[derive(Clone, Copy, Debug)]
struct LaneStates<const N: usize> {
    ic1: [f64; N],
    ic2: [f64; N],
}

impl<const N: usize> Default for LaneStates<N> {
    fn default() -> Self {
        Self {
            ic1: [0.0; N],
            ic2: [0.0; N],
        }
    }
}

impl<const N: usize> LaneStates<N> {
    #[inline]
    fn tick(&mut self, input: [f64; N], c: &LaneCoefficients<N>) -> [f64; N] {
        std::array::from_fn(|lane| {
            let (ic1, ic2) = (self.ic1[lane], self.ic2[lane]);
            let v3 = input[lane] - ic2;
            let v1 = c.a1[lane] * ic1 + c.a2[lane] * v3;
            let v2 = ic2 + c.a2[lane] * ic1 + c.a3[lane] * v3;
            self.ic1[lane] = flush_state(2.0 * v1 - ic1);
            self.ic2[lane] = flush_state(2.0 * v2 - ic2);
            c.mix[0][lane] * input[lane] + c.mix[1][lane] * v1 + c.mix[2][lane] * v2
        })
    }
}

/// `N` independent decoupled peak detectors. A tick is
/// [`PeakDetector::tick`] on each lane, with the same operations in the
/// same order, so the lanes run as vectors.
#[derive(Clone, Copy, Debug)]
struct Detectors<const N: usize> {
    rate: SampleRate,
    /// The `f32` attack and release steps, widened as the tick widens them.
    attack_step: [f64; N],
    release_step: [f64; N],
    peak: [f64; N],
    envelope: [f64; N],
}

impl<const N: usize> Detectors<N> {
    /// Detectors with the attack and the release of each lane, in ms.
    fn new(rate: SampleRate, attack_ms: [f32; N], release_ms: [f32; N]) -> Self {
        let step = |milliseconds| f64::from(time_step(milliseconds, rate));
        Self {
            rate,
            attack_step: attack_ms.map(step),
            release_step: release_ms.map(step),
            peak: [0.0; N],
            envelope: [0.0; N],
        }
    }

    fn set_attack(&mut self, lane: usize, milliseconds: f32) {
        self.attack_step[lane] = f64::from(time_step(milliseconds, self.rate));
    }

    fn set_release(&mut self, lane: usize, milliseconds: f32) {
        self.release_step[lane] = f64::from(time_step(milliseconds, self.rate));
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the envelope is a bounded dB control value"
    )]
    #[inline]
    fn tick(&mut self, targets: [f32; N], ceilings: [f64; N]) -> [f32; N] {
        let flush = |value: f64| {
            if value.abs() < f64::from(LEVEL_FLOOR) {
                0.0
            } else {
                value
            }
        };
        std::array::from_fn(|lane| {
            let target = f64::from(targets[lane]);
            let peak = self.peak[lane];
            let peak = (peak + self.release_step[lane] * (target - peak)).max(target);
            let envelope = self.envelope[lane];
            let envelope = envelope + self.attack_step[lane] * (peak - envelope);
            self.peak[lane] = flush(peak.min(ceilings[lane]));
            self.envelope[lane] = flush(envelope.min(ceilings[lane]));
            self.envelope[lane] as f32
        })
    }

    fn reset(&mut self) {
        self.peak = [0.0; N];
        self.envelope = [0.0; N];
    }
}

/// The coefficients of `fast_log2` in `math.rs`.
const LOG2: [f32; 5] = [
    1.441_917,
    -0.709_096_46,
    0.415_606_1,
    -0.193_575_74,
    0.045_149_06,
];
/// `DB_PER_OCTAVE` of `math.rs`.
const DB_PER_OCTAVE: f32 = 6.020_6;

/// [`fast_gain_to_db`] of each lane. When every magnitude is normal and
/// finite, the common case of `fast_log2`, the lanes take that case's
/// operations without a branch, so they run as vectors. Else each lane
/// calls [`fast_gain_to_db`].
#[allow(
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    reason = "the operations of fast_log2 on a normal magnitude"
)]
fn gain_to_db_lanes<const N: usize>(gains: [f32; N]) -> [f32; N] {
    let magnitudes = gains.map(f32::abs);
    if !magnitudes
        .iter()
        .all(|x| (f32::MIN_POSITIVE..f32::INFINITY).contains(x))
    {
        return gains.map(fast_gain_to_db);
    }
    let [d1, d2, d3, d4, d5] = LOG2;
    magnitudes.map(|x| {
        let bits = x.to_bits();
        let exponent = (bits >> 23) as i32 - 127;
        let t = f32::from_bits((bits & 0x007F_FFFF) | 0x3F80_0000) - 1.0;
        let p = t * (d1 + t * (d2 + t * (d3 + t * (d4 + t * d5))));
        // `fast_log2` adds an offset of 0 to the exponent here. An integer
        // in f32 is never -0, so that sum has the bits of the integer.
        DB_PER_OCTAVE * (exponent as f32 + p)
    })
}

/// One dynamic EQ band: a static EQ band whose gain also follows a detector.
#[derive(Debug)]
struct DynamicBand {
    rate_hz: f64,
    shape_mix: [Smoother; 3],
    frequency: Smoother,
    gain: Smoother,
    q: Smoother,
    enabled: Smoother,
    threshold: Smoother,
    ratio: Smoother,
    range: Smoother,
    tangent: f64,
    weights: [f64; 3],
    /// The total gain in dB that `eq` was designed for.
    applied_db: f32,
    eq: Design,
    /// `eq` on both channel lanes.
    eq_lanes: LaneCoefficients<2>,
    /// The design of the key filter. It runs as a lane of
    /// [`DynamicEq::key`].
    key: Design,
    /// The EQ states of the channels. Mono leaves lane 1 at zero.
    eq_state: LaneStates<2>,
    /// The signed dynamic gain of the last frame, `E * Delta`, in dB.
    change_db: f32,
    /// True when the shape, frequency or Q moved since the last EQ design.
    filter_stale: bool,
}

impl DynamicBand {
    fn new(rate: SampleRate, params: &[ParamDesc]) -> Self {
        let shape = Shape::from_param(params[0].default);
        let smoother = |value| Smoother::new(value, rate, PARAM_RAMP_MS);
        let unset = Design {
            g: 0.0,
            k: 0.0,
            mix: [0.0; 3],
        };
        let mut band = Self {
            rate_hz: f64::from(rate.hz()),
            shape_mix: Shape::ALL.map(|candidate| smoother(f32::from(candidate == shape))),
            frequency: smoother(params[1].default),
            gain: smoother(params[2].default),
            q: smoother(params[3].default),
            enabled: smoother(params[4].default),
            threshold: smoother(params[5].default),
            ratio: smoother(params[6].default),
            range: smoother(params[7].default),
            tangent: 0.0,
            weights: [0.0; 3],
            applied_db: 0.0,
            eq: unset,
            eq_lanes: LaneCoefficients::new([unset; 2]),
            key: unset,
            eq_state: LaneStates::default(),
            change_db: 0.0,
            filter_stale: false,
        };
        band.update_filter();
        band.update_eq(band.gain.value());
        band
    }

    fn set_param(&mut self, id: u16, value: f32) {
        match id {
            1 => {
                let shape = Shape::from_param(value);
                for (mix, candidate) in self.shape_mix.iter_mut().zip(Shape::ALL) {
                    mix.set_target(f32::from(shape == candidate));
                }
            }
            2 => self.frequency.set_target(value),
            3 => self.gain.set_target(value),
            4 => self.q.set_target(value),
            5 => self.enabled.set_target(value),
            6 => self.threshold.set_target(value),
            7 => self.ratio.set_target(value),
            8 => self.range.set_target(value),
            _ => {}
        }
    }

    /// Updates the shape weights, the tangent and the key filter.
    fn update_filter(&mut self) {
        let weights = self
            .shape_mix
            .map(|mix| f64::from(mix.value().clamp(0.0, 1.0)));
        let total: f64 = weights.iter().sum();
        self.weights = weights.map(|weight| weight / total);
        self.tangent = tangent(self.frequency.value(), self.rate_hz);
        let k = 1.0 / f64::from(self.q.value());
        let [bell, low, high] = self.weights;
        // Band-pass (unity peak), low-pass and high-pass outputs of one SVF.
        self.key = Design {
            g: self.tangent,
            k,
            mix: [high, k * (bell - high), low - high],
        };
    }

    /// Designs the EQ filter for a total band gain, as `Eq4` blends shapes.
    fn update_eq(&mut self, gain_db: f32) {
        let a = 10.0_f64.powf(f64::from(gain_db) / 40.0);
        let sqrt_a = a.sqrt();
        let q = f64::from(self.q.value());
        let mut design = Design {
            g: 0.0,
            k: 0.0,
            mix: [0.0; 3],
        };
        for (shape, weight) in Shape::ALL.into_iter().zip(self.weights) {
            if weight <= 0.0 {
                continue;
            }
            let component = Design::band(shape, self.tangent, a, sqrt_a, q);
            design.g += weight * component.g;
            design.k += weight * component.k;
            for (sum, value) in design.mix.iter_mut().zip(component.mix) {
                *sum += weight * value;
            }
        }
        if gain_db == 0.0 {
            design.mix = [1.0, 0.0, 0.0];
        }
        self.applied_db = gain_db;
        self.eq = design;
        self.eq_lanes = LaneCoefficients::new([design; 2]);
    }

    /// True when no smoother of the band moves. Every frame of a block
    /// then reads the same values.
    fn is_settled(&self) -> bool {
        self.shape_mix.iter().all(Smoother::is_settled)
            && [
                &self.frequency,
                &self.gain,
                &self.q,
                &self.enabled,
                &self.threshold,
                &self.ratio,
                &self.range,
            ]
            .iter()
            .all(|smoother| smoother.is_settled())
    }

    /// Advances the ramps by one frame. Returns true when the frequency,
    /// the Q or a shape weight moved: the key filter then has a new design,
    /// and the EQ design is stale.
    fn advance(&mut self) -> bool {
        let filter_moving = !self.frequency.is_settled()
            || !self.q.is_settled()
            || self.shape_mix.iter().any(|mix| !mix.is_settled());
        for smoother in self.shape_mix.iter_mut().chain([
            &mut self.frequency,
            &mut self.gain,
            &mut self.q,
            &mut self.enabled,
            &mut self.threshold,
            &mut self.ratio,
            &mut self.range,
        ]) {
            smoother.tick();
        }
        if filter_moving {
            self.update_filter();
            self.filter_stale = true;
        }
        filter_moving
    }

    /// The smoothed static gain, enabled weight (clamped), threshold, ratio
    /// and range of the frame.
    fn controls(&self) -> [f32; 5] {
        [
            self.gain.value(),
            self.enabled.value().clamp(0.0, 1.0),
            self.threshold.value(),
            self.ratio.value(),
            self.range.value(),
        ]
    }

    /// Runs the EQ over `frames` in place, both channels as lanes, with
    /// the enabled weight of each frame.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; recursive state stays f64"
    )]
    fn equalize(&mut self, frames: &mut [[f32; 2]], enabled: &[f32]) {
        let applied_db = self.applied_db;
        for (samples, &enabled) in frames.iter_mut().zip(enabled) {
            let dry = samples.map(f64::from);
            let wet = self.eq_state.tick(dry, &self.eq_lanes);
            // A band that is off or designed for 0 dB keeps the input bits.
            if enabled != 0.0 && applied_db != 0.0 {
                *samples = std::array::from_fn(|lane| {
                    flush_subnormal(
                        (dry[lane] + f64::from(enabled) * (wet[lane] - dry[lane])) as f32,
                    )
                });
            }
        }
    }

    fn reset(&mut self) {
        for smoother in self.shape_mix.iter_mut().chain([
            &mut self.frequency,
            &mut self.gain,
            &mut self.q,
            &mut self.enabled,
            &mut self.threshold,
            &mut self.ratio,
            &mut self.range,
        ]) {
            smoother.jump(smoother.target());
        }
        self.eq_state = LaneStates::default();
        self.change_db = 0.0;
        self.filter_stale = false;
        self.update_filter();
        self.update_eq(self.gain.value());
    }
}

/// Four bands of dynamic EQ in series. Each band detects its own region of
/// the kernel input (or of an external key) and moves its gain by up to its
/// signed range.
///
/// The detector paths of the four bands read the same input and nothing of
/// each other, so their key filters and detectors run as the lanes of one
/// filter and one detector, band `n` in lane `n - 1`.
#[derive(Debug)]
pub struct DynamicEq {
    bands: [DynamicBand; BANDS],
    key: LaneCoefficients<BANDS>,
    /// The key filter states of each key channel.
    key_states: [LaneStates<BANDS>; 2],
    detectors: Detectors<BANDS>,
    /// The frame of the EQ control grid, the same for every band: 0 on a
    /// grid frame.
    control_phase: u8,
    reduction: f32,
}

impl DynamicEq {
    /// Adds every band to a settled response: at its static gain, or with
    /// `full_range` at its static gain plus its dynamic range, the total
    /// that `DynamicBand::tick` reaches at the full move.
    pub(crate) fn add_response(&mut self, response: &mut Response, full_range: bool) {
        for band in &mut self.bands {
            if full_range {
                band.update_eq(band.gain.value() + band.range.value());
            }
            let enabled = f64::from(band.enabled.value().clamp(0.0, 1.0));
            response.push(ResponseBand {
                freq_hz: band.frequency.value(),
                sections: [
                    Biquad::from(Coefficients::from(band.eq)).wet(enabled),
                    Biquad::UNITY,
                ],
            });
        }
    }
}

impl Kernel for DynamicEq {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::multiband::DYNAMIC_EQ_PARAMS;
    const METERS: &'static [MeterDesc] = lambda_catalogue::fx::multiband::DYNAMIC_EQ_METERS;

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let params = |index: usize| {
            let first = index * DYNAMIC_EQ_BAND_PARAMS;
            &Self::PARAMS[first..first + DYNAMIC_EQ_BAND_PARAMS]
        };
        let bands: [DynamicBand; BANDS] =
            std::array::from_fn(|index| DynamicBand::new(config.rate(), params(index)));
        Self {
            key: LaneCoefficients::new(bands.each_ref().map(|band| band.key)),
            bands,
            key_states: [LaneStates::default(); 2],
            detectors: Detectors::new(
                config.rate(),
                std::array::from_fn(|index| params(index)[8].default),
                std::array::from_fn(|index| params(index)[9].default),
            ),
            control_phase: 0,
            reduction: 0.0,
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match band_id(id) {
            Some((index, 9)) => self.detectors.set_attack(index, value),
            Some((index, 10)) => self.detectors.set_release(index, value),
            Some((index, local)) => self.bands[index].set_param(local, value),
            None => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        self.process_keyed(channels, None, None);
    }

    /// Every band's key filter reads the key in place of the input. The
    /// listen output is the key itself: each band filters it on its own.
    ///
    /// The block runs in steps that end on the EQ control grid. A step runs
    /// the detector paths of every band over its frames, then the EQ of
    /// band 1 over its frames, then of band 2, and so on. No detector path
    /// reads the EQ, and the EQ of band `n` still gets the output of band
    /// `n - 1` at each frame, so every state sees its frames in order, with
    /// the operations of one pass per frame.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; recursive state stays f64"
    )]
    fn process_keyed(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut listen: Option<&mut [&mut [f32]]>,
    ) {
        const STEP: usize = EQ_CONTROL_FRAMES as usize;
        self.reduction = 0.0;
        let length = channels[0].len();
        let mut start = 0;
        while start < length {
            let end = length.min(start + STEP - usize::from(self.control_phase));
            let mut settled = self.bands.each_ref().map(DynamicBand::is_settled);
            let mut controls = self.bands.each_ref().map(DynamicBand::controls);
            // The enabled weight of each band at each frame of the step.
            let mut enabled = [[0.0_f32; STEP]; BANDS];
            for (offset, frame) in (start..end).enumerate() {
                for (lane, band) in self.bands.iter_mut().enumerate() {
                    if !settled[lane] {
                        if band.advance() {
                            self.key.set(lane, band.key);
                        }
                        controls[lane] = band.controls();
                        settled[lane] = band.is_settled();
                    }
                }
                let input = KeyFrame::read(channels, key, frame);
                write_listen(&mut listen, frame, input.samples());
                // The linked key level of each band, folded over the
                // channels in order.
                let mut peaks = [0.0_f32; BANDS];
                for (sample, state) in input.samples().iter().zip(&mut self.key_states) {
                    let filtered = state.tick([f64::from(*sample); BANDS], &self.key);
                    for (peak, filtered) in peaks.iter_mut().zip(filtered) {
                        *peak = peak.max((filtered as f32).abs());
                    }
                }
                let depths = controls.map(|[.., range]| range.abs());
                let levels = gain_to_db_lanes(peaks.map(|peak| peak.max(LEVEL_FLOOR)));
                let targets = std::array::from_fn(|lane| {
                    let [_, _, threshold, ratio, _] = controls[lane];
                    let curve = GainComputer {
                        threshold,
                        ratio,
                        knee: 0.0,
                        mode: CurveMode::Compress,
                    };
                    curve.reduction_db(levels[lane]).min(depths[lane])
                });
                let amounts = self.detectors.tick(targets, depths.map(f64::from));
                for (lane, band) in self.bands.iter_mut().enumerate() {
                    let [gain, weight, .., range] = controls[lane];
                    let dynamic = if range < 0.0 {
                        -amounts[lane]
                    } else {
                        amounts[lane]
                    };
                    // On a grid frame, a moved filter or any change of the
                    // total gain needs a new design; equal values do not.
                    // The grid counts frames, not blocks, so every block
                    // split gives the same designs.
                    let total = gain + dynamic;
                    if self.control_phase == 0
                        && offset == 0
                        && (band.filter_stale || total.to_bits() != band.applied_db.to_bits())
                    {
                        band.update_eq(total);
                        band.filter_stale = false;
                    }
                    // Adding 0 turns a -0 into 0, so no change reads 0.
                    band.change_db = weight * dynamic + 0.0;
                    self.reduction = self.reduction.max(weight * (-dynamic).max(0.0));
                    enabled[lane][offset] = weight;
                }
            }
            // The frames of the step, the channels as lanes.
            let mut frames = [[0.0_f32; 2]; STEP];
            for (lane, samples) in channels.iter().enumerate() {
                for (frame, sample) in frames.iter_mut().zip(&samples[start..end]) {
                    frame[lane] = *sample;
                }
            }
            for (band, enabled) in self.bands.iter_mut().zip(&enabled) {
                band.equalize(&mut frames[..end - start], enabled);
            }
            for (lane, samples) in channels.iter_mut().enumerate() {
                for (frame, sample) in frames.iter().zip(&mut samples[start..end]) {
                    *sample = frame[lane];
                }
            }
            self.control_phase = ((usize::from(self.control_phase) + end - start) % STEP) as u8;
            start = end;
        }
    }

    fn reset(&mut self) {
        for band in &mut self.bands {
            band.reset();
        }
        self.key = LaneCoefficients::new(self.bands.each_ref().map(|band| band.key));
        self.key_states = [LaneStates::default(); 2];
        self.detectors.reset();
        self.control_phase = 0;
        self.reduction = 0.0;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.reduction
    }

    fn meters(&self, values: &mut [f32]) {
        for (value, band) in values.iter_mut().zip(&self.bands) {
            *value = band.change_db;
        }
    }
}

/// The designs of one Linkwitz-Riley crossover point.
#[derive(Clone, Copy, Debug)]
struct SplitDesigns {
    low: Design,
    high: Design,
    all: Design,
}

impl SplitDesigns {
    fn new(freq_hz: f32, rate_hz: f64) -> Self {
        let g = tangent(freq_hz, rate_hz);
        Self {
            low: Design::hp_lp(g, SQRT_2, 1.0),
            high: Design::hp_lp(g, SQRT_2, 0.0),
            // LP4 + HP4 of this split: a second-order all-pass.
            all: Design {
                g,
                k: SQRT_2,
                mix: [1.0, -2.0 * SQRT_2, 0.0],
            },
        }
    }
}

/// The crossover filters, as the lanes of each stage of a [`ChannelSplit`].
#[derive(Clone, Copy, Debug)]
struct SplitCoefficients {
    /// The low and the high pass of split 2.
    middle: LaneCoefficients<2>,
    /// The all-pass of split 3 for the low half, of split 1 for the high
    /// half.
    all_pass: LaneCoefficients<2>,
    /// The low and the high pass of split 1, then of split 3.
    outer: LaneCoefficients<BANDS>,
}

impl SplitCoefficients {
    fn new(crossovers_hz: [f32; 3], rate_hz: f64) -> Self {
        let [first, middle, last] =
            crossovers_hz.map(|freq_hz| SplitDesigns::new(freq_hz, rate_hz));
        Self {
            middle: LaneCoefficients::new([middle.low, middle.high]),
            all_pass: LaneCoefficients::new([last.all, first.all]),
            outer: LaneCoefficients::new([first.low, first.high, last.low, last.high]),
        }
    }
}

/// The band-split tree of one channel. Split 2 divides the signal, splits 1
/// and 3 divide each half, and each half passes the all-pass of the other
/// half's split, so the bands sum to an all-pass. A 4th-order split is two
/// SVF sections in series per output. The sections of one stage of the
/// tree are independent, so each stage ticks as lanes.
#[derive(Clone, Copy, Debug, Default)]
struct ChannelSplit {
    middle: [LaneStates<2>; 2],
    all_pass: LaneStates<2>,
    outer: [LaneStates<BANDS>; 2],
}

impl ChannelSplit {
    #[inline]
    fn bands(&mut self, input: f64, splits: &SplitCoefficients) -> [f64; BANDS] {
        let halves = self.middle[0].tick([input; 2], &splits.middle);
        let halves = self.middle[1].tick(halves, &splits.middle);
        let [low, high] = self.all_pass.tick(halves, &splits.all_pass);
        let quarters = self.outer[0].tick([low, low, high, high], &splits.outer);
        self.outer[1].tick(quarters, &splits.outer)
    }

    /// [`ChannelSplit::bands`] of each input frame, to `bands`, at fixed
    /// splits. The five stages run skewed: in step `n`, stage `k` takes
    /// frame `n - k`, so no stage waits for another in the same step. Each
    /// stage still ticks once per frame, in frame order, with the same
    /// operations.
    fn bands_skewed(
        &mut self,
        input: &[f32],
        splits: &SplitCoefficients,
        bands: &mut [[f64; BANDS]],
    ) {
        const STAGES: usize = 5;
        let length = input.len();
        let (mut first, mut second, mut all_pass, mut quarters) =
            ([0.0; 2], [0.0; 2], [0.0; 2], [0.0; BANDS]);
        // The stages run from the last, so each reads the output of the
        // stage before it from the step before.
        for step in 0..length + STAGES - 1 {
            let active = |stage: usize| (stage..length + stage).contains(&step);
            if active(4) {
                bands[step - 4] = self.outer[1].tick(quarters, &splits.outer);
            }
            if active(3) {
                let [low, high] = all_pass;
                quarters = self.outer[0].tick([low, low, high, high], &splits.outer);
            }
            if active(2) {
                all_pass = self.all_pass.tick(second, &splits.all_pass);
            }
            if active(1) {
                second = self.middle[1].tick(first, &splits.middle);
            }
            if active(0) {
                first = self.middle[0].tick([f64::from(input[step]); 2], &splits.middle);
            }
        }
    }
}

/// The controls of one multiband band. Its detector is a lane of
/// [`Multiband::detectors`].
#[derive(Debug)]
struct CompressorBand {
    threshold: Smoother,
    ratio: Smoother,
    gain: Smoother,
    bypass: Smoother,
    /// The gain change of the last frame, `-(1 - beta) * B`, in dB.
    change_db: f32,
    /// `fast_db_to_gain` of the wet band level: it holds while the
    /// reduction and the band gain hold.
    wet_gain: Memo,
}

impl CompressorBand {
    fn new(rate: SampleRate, params: &[ParamDesc]) -> Self {
        Self {
            threshold: Smoother::new(params[0].default, rate, PARAM_RAMP_MS),
            ratio: Smoother::new(params[1].default, rate, PARAM_RAMP_MS),
            gain: Smoother::new(params[4].default, rate, PARAM_RAMP_MS),
            bypass: Smoother::new(params[5].default, rate, PARAM_RAMP_MS),
            change_db: 0.0,
            wet_gain: Memo::new(0.0, fast_db_to_gain),
        }
    }

    fn set_param(&mut self, id: u16, value: f32) {
        match id {
            1 => self.threshold.set_target(value),
            2 => self.ratio.set_target(value),
            5 => self.gain.set_target(value),
            6 => self.bypass.set_target(value),
            _ => {}
        }
    }

    fn smoothers(&mut self) -> [&mut Smoother; 4] {
        [
            &mut self.threshold,
            &mut self.ratio,
            &mut self.gain,
            &mut self.bypass,
        ]
    }

    /// The threshold, ratio, band gain and bypass weight (clamped) of the
    /// frame.
    fn controls(&self) -> [f32; 4] {
        [
            self.threshold.value(),
            self.ratio.value(),
            self.gain.value(),
            self.bypass.value().clamp(0.0, 1.0),
        ]
    }

    /// Returns the linear band gain and the reduction for the meter.
    fn gain(&mut self, reduction: f32, controls: [f32; 4]) -> (f32, f32) {
        let [_, _, gain, bypass] = controls;
        let meter = (1.0 - bypass) * reduction;
        self.change_db = 0.0 - meter;
        let wet = self.wet_gain.get(gain - reduction, fast_db_to_gain);
        (bypass + (1.0 - bypass) * wet, meter)
    }

    /// The settled static law of the band, for a knee of `knee` dB.
    fn law(&self, knee: f32) -> BandLaw {
        BandLaw {
            computer: GainComputer {
                threshold: self.threshold.value(),
                ratio: self.ratio.value(),
                knee,
                mode: CurveMode::Compress,
            },
            gain_db: self.gain.value(),
            bypass: self.bypass.value().clamp(0.0, 1.0),
        }
    }

    fn reset(&mut self) {
        for smoother in self.smoothers() {
            smoother.jump(smoother.target());
        }
        self.change_db = 0.0;
    }
}

/// The linear gain of a multiband band: the band gain less the reduction,
/// mixed with unity by the bypass weight. [`CompressorBand::gain`] has the
/// same law with a cached `fast_db_to_gain`.
fn band_gain(gain_db: f32, reduction_db: f32, bypass: f32) -> f32 {
    let wet = db_to_gain(gain_db - reduction_db);
    bypass + (1.0 - bypass) * wet
}

/// The settled static law of one multiband band.
#[derive(Clone, Copy, Debug)]
struct BandLaw {
    computer: GainComputer,
    gain_db: f32,
    bypass: f32,
}

/// The settled static curves of the multiband compressor.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MultibandCurve {
    bands: [BandLaw; BANDS],
    output: f32,
    pub(crate) crossovers_hz: [f32; 3],
}

impl MultibandCurve {
    /// The output level of `band` for a band level of `input_db`, both in
    /// dBFS, with the output trim.
    pub(crate) fn output_db(&self, band: usize, input_db: f32) -> Option<f32> {
        let law = self.bands.get(band)?;
        let reduction = law.computer.reduction_db(input_db);
        let gain = band_gain(law.gain_db, reduction, law.bypass) * self.output;
        Some(input_db + gain_to_db(gain))
    }
}

/// A four-band compressor on three Linkwitz-Riley crossovers. The bands sum
/// to an all-pass, so unity bands give a flat magnitude. With an external
/// key, a second split tree divides the key for the band detectors. The
/// four band detectors are independent, so they run as the lanes of one
/// detector, band `n` in lane `n - 1`.
#[derive(Debug)]
pub struct Multiband {
    rate_hz: f64,
    crossovers: [Smoother; 3],
    knee: Smoother,
    output: Smoother,
    splits: SplitCoefficients,
    channels: [ChannelSplit; 2],
    /// The split trees of the key channels. They run only with a key.
    key_channels: [ChannelSplit; 2],
    bands: [CompressorBand; BANDS],
    detectors: Detectors<BANDS>,
    reduction: f32,
    /// `fast_db_to_gain` of the output trim: it holds while the trim is
    /// settled.
    output_gain: Memo,
}

impl Multiband {
    /// The settled static curves of every band.
    pub(crate) fn transfer(&self) -> MultibandCurve {
        let knee = self.knee.value();
        MultibandCurve {
            bands: self.bands.each_ref().map(|band| band.law(knee)),
            output: db_to_gain(self.output.value()),
            crossovers_hz: self.crossovers.each_ref().map(Smoother::value),
        }
    }

    fn update_splits(&mut self) {
        self.splits = SplitCoefficients::new(
            self.crossovers.each_ref().map(Smoother::value),
            self.rate_hz,
        );
    }

    /// True when no smoother moves. Every frame then reads the same
    /// controls and splits.
    fn is_settled(&self) -> bool {
        self.crossovers
            .iter()
            .chain([&self.knee, &self.output])
            .chain(
                self.bands
                    .iter()
                    .flat_map(|band| [&band.threshold, &band.ratio, &band.gain, &band.bypass]),
            )
            .all(Smoother::is_settled)
    }

    /// Advances every ramp by one frame and designs the splits again if a
    /// crossover moved. Returns the knee and the linear output gain.
    fn advance(&mut self) -> (f32, f64) {
        let moving = self
            .crossovers
            .iter()
            .any(|crossover| !crossover.is_settled());
        for crossover in &mut self.crossovers {
            crossover.tick();
        }
        if moving {
            self.update_splits();
        }
        for band in &mut self.bands {
            for smoother in band.smoothers() {
                smoother.tick();
            }
        }
        let knee = self.knee.tick();
        let output = self.output_gain.get(self.output.tick(), fast_db_to_gain);
        (knee, f64::from(output))
    }
}

impl Kernel for Multiband {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::multiband::MULTIBAND_PARAMS;
    const METERS: &'static [MeterDesc] = lambda_catalogue::fx::multiband::MULTIBAND_METERS;

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let rate_hz = f64::from(rate.hz());
        let params = Self::PARAMS;
        let crossovers: [Smoother; 3] =
            std::array::from_fn(|index| Smoother::new(params[index].default, rate, PARAM_RAMP_MS));
        let band_params = |index: usize| {
            let first = MULTIBAND_SHARED_PARAMS + index * MULTIBAND_BAND_PARAMS;
            &params[first..first + MULTIBAND_BAND_PARAMS]
        };
        Self {
            rate_hz,
            splits: SplitCoefficients::new(crossovers.each_ref().map(Smoother::value), rate_hz),
            crossovers,
            knee: Smoother::new(params[3].default, rate, PARAM_RAMP_MS),
            output: Smoother::new(params[4].default, rate, PARAM_RAMP_MS),
            channels: [ChannelSplit::default(); 2],
            key_channels: [ChannelSplit::default(); 2],
            bands: std::array::from_fn(|index| CompressorBand::new(rate, band_params(index))),
            detectors: Detectors::new(
                rate,
                std::array::from_fn(|index| band_params(index)[2].default),
                std::array::from_fn(|index| band_params(index)[3].default),
            ),
            reduction: 0.0,
            output_gain: Memo::new(params[4].default, fast_db_to_gain),
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1..=3 => self.crossovers[usize::from(id.0 - 1)].set_target(value),
            4 => self.knee.set_target(value),
            5 => self.output.set_target(value),
            _ => match band_id(id) {
                Some((index, 3)) => self.detectors.set_attack(index, value),
                Some((index, 4)) => self.detectors.set_release(index, value),
                Some((index, local)) => self.bands[index].set_param(local, value),
                None => {}
            },
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        self.process_keyed(channels, None, None);
    }

    /// The band detectors read the bands of the key, from the key split
    /// trees, in place of the bands of the input. The listen output is the
    /// key before the split.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; recursive state stays f64"
    )]
    fn process_keyed(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut listen: Option<&mut [&mut [f32]]>,
    ) {
        self.reduction = 0.0;
        let mut signals = [[0.0_f64; BANDS]; 2];
        let mut key_signals = [[0.0_f64; BANDS]; 2];
        let width = channels.len();
        // Settled crossovers keep the splits for the block: the trees then
        // run ahead over each chunk, skewed.
        let skewed = self.crossovers.iter().all(Smoother::is_settled);
        let mut split = [[[0.0_f64; BANDS]; CHUNK_FRAMES]; 2];
        let mut key_split = [[[0.0_f64; BANDS]; CHUNK_FRAMES]; 2];
        let mut settled = self.is_settled();
        let mut knee = self.knee.value();
        let mut output = f64::from(self.output_gain.get(self.output.value(), fast_db_to_gain));
        let mut controls = self.bands.each_ref().map(CompressorBand::controls);
        for frame in 0..channels[0].len() {
            let offset = frame % CHUNK_FRAMES;
            if skewed && offset == 0 {
                let frames = frame..channels[0].len().min(frame + CHUNK_FRAMES);
                for ((bands, state), samples) in split
                    .iter_mut()
                    .zip(&mut self.channels)
                    .zip(channels.iter())
                {
                    state.bands_skewed(&samples[frames.clone()], &self.splits, bands);
                }
                for ((bands, state), samples) in key_split
                    .iter_mut()
                    .zip(&mut self.key_channels)
                    .zip(key.unwrap_or_default())
                {
                    state.bands_skewed(&samples[frames.clone()], &self.splits, bands);
                }
            }
            if !settled {
                (knee, output) = self.advance();
                controls = self.bands.each_ref().map(CompressorBand::controls);
                settled = self.is_settled();
            }
            for (((bands, state), samples), split) in signals
                .iter_mut()
                .zip(&mut self.channels)
                .zip(channels.iter())
                .zip(&split)
            {
                *bands = if skewed {
                    split[offset]
                } else {
                    state.bands(f64::from(samples[frame]), &self.splits)
                };
            }
            let input = KeyFrame::read(channels, key, frame);
            write_listen(&mut listen, frame, input.samples());
            let detected = if key.is_some() {
                for (((bands, state), sample), split) in key_signals
                    .iter_mut()
                    .zip(&mut self.key_channels)
                    .zip(input.samples())
                    .zip(&key_split)
                {
                    *bands = if skewed {
                        split[offset]
                    } else {
                        state.bands(f64::from(*sample), &self.splits)
                    };
                }
                &key_signals[..input.len]
            } else {
                &signals[..width]
            };
            // The linked level of each band, folded over the channels in
            // order.
            let mut peaks = [0.0_f32; BANDS];
            for bands in detected {
                for (peak, band) in peaks.iter_mut().zip(bands) {
                    *peak = peak.max((*band as f32).abs());
                }
            }
            let levels = gain_to_db_lanes(peaks.map(|peak| peak.max(LEVEL_FLOOR)));
            let targets = std::array::from_fn(|lane| {
                let [threshold, ratio, ..] = controls[lane];
                let curve = GainComputer {
                    threshold,
                    ratio,
                    knee,
                    mode: CurveMode::Compress,
                };
                curve.reduction_db(levels[lane])
            });
            let reductions = self.detectors.tick(targets, [f64::INFINITY; BANDS]);
            let mut gains = [0.0_f64; BANDS];
            for (lane, (band, gain)) in self.bands.iter_mut().zip(&mut gains).enumerate() {
                let (linear, meter) = band.gain(reductions[lane], controls[lane]);
                *gain = f64::from(linear);
                self.reduction = self.reduction.max(meter);
            }
            for (samples, bands) in channels.iter_mut().zip(&signals) {
                let sum: f64 = bands
                    .iter()
                    .zip(gains)
                    .map(|(band, gain)| band * gain)
                    .sum();
                samples[frame] = flush_subnormal((sum * output) as f32);
            }
        }
    }

    fn reset(&mut self) {
        for smoother in self
            .crossovers
            .iter_mut()
            .chain([&mut self.knee, &mut self.output])
        {
            smoother.jump(smoother.target());
        }
        self.update_splits();
        self.channels = [ChannelSplit::default(); 2];
        self.key_channels = [ChannelSplit::default(); 2];
        for band in &mut self.bands {
            band.reset();
        }
        self.detectors.reset();
        self.reduction = 0.0;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.reduction
    }

    fn meters(&self, values: &mut [f32]) {
        for (value, band) in values.iter_mut().zip(&self.bands) {
            *value = band.change_db;
        }
    }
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
    use std::f64::consts::PI;

    use super::*;
    use crate::fx::eq::{Eq4, EqBand};
    use crate::kernel::testing::assert_passes_through;
    use crate::{MAX_BLOCK_FRAMES, Width};

    fn config(rate: SampleRate, width: Width) -> KernelConfig {
        KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid block size")
    }

    fn make<K: Kernel>(rate: SampleRate, width: Width, values: &[(u16, f32)]) -> K {
        let mut kernel = K::new(&config(rate, width));
        for &(id, value) in values {
            kernel.set_param(ParamId(id), value);
        }
        kernel.reset();
        kernel
    }

    fn render<K: Kernel>(kernel: &mut K, input: &[f32], block: usize) -> Vec<f32> {
        let mut output = input.to_vec();
        for chunk in output.chunks_mut(block) {
            kernel.process(&mut [chunk]);
        }
        output
    }

    fn sine(rate: SampleRate, frequency: f64, amplitude: f64, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|n| {
                (amplitude * (2.0 * PI * frequency * n as f64 / f64::from(rate.hz())).sin()) as f32
            })
            .collect()
    }

    /// The output/input power ratio in dB over the last half of the signal.
    fn gain_db(input: &[f32], output: &[f32]) -> f64 {
        let power = |samples: &[f32]| samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>();
        let half = input.len() / 2;
        10.0 * (power(&output[half..]) / power(&input[half..])).log10()
    }

    /// The settled gain of a sine through `kernel`, after 1 s of warm-up.
    fn sine_gain_db<K: Kernel>(
        kernel: &mut K,
        rate: SampleRate,
        frequency: f64,
        amplitude: f64,
    ) -> f64 {
        let input = sine(rate, frequency, amplitude, 2 * rate.hz() as usize);
        let output = render(kernel, &input, MAX_BLOCK_FRAMES);
        gain_db(&input, &output)
    }

    fn noise(frames: usize, amplitude: f32) -> Vec<f32> {
        let mut seed = 0x1234_5678_u32;
        (0..frames)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                amplitude * (seed as f32 / u32::MAX as f32 * 2.0 - 1.0)
            })
            .collect()
    }

    // Dynamic EQ band 1 IDs.
    const SHAPE: u16 = 17;
    const FREQ: u16 = 18;
    const GAIN: u16 = 19;
    const Q: u16 = 20;
    const ENABLED: u16 = 21;
    const THRESHOLD: u16 = 22;
    const RATIO: u16 = 23;
    const RANGE: u16 = 24;
    const ATTACK: u16 = 25;
    const RELEASE: u16 = 26;

    #[test]
    fn dynamic_eq_off_or_flat_bands_keep_the_input_bits() {
        assert_passes_through::<DynamicEq>();
        let original = [0.9_f32, -0.0, 1e-25, -f32::MIN_POSITIVE, 0.0, -0.7];
        for rate in SampleRate::ALL {
            let mut off = Vec::new();
            for band in 1..=4_u16 {
                let base = band * 16;
                off.extend([
                    (base + 3, 12.0),
                    (base + 5, 0.0),
                    (base + 6, -60.0),
                    (base + 8, -18.0),
                ]);
            }
            let mut disabled = make::<DynamicEq>(rate, Width::Mono, &off);
            let mut flat = make::<DynamicEq>(rate, Width::Mono, &[(THRESHOLD, -60.0)]);
            for _ in 0..1_000 {
                for kernel in [&mut disabled, &mut flat] {
                    let mut block = original;
                    kernel.process(&mut [&mut block]);
                    assert_eq!(block.map(f32::to_bits), original.map(f32::to_bits));
                }
            }
            assert_eq!(disabled.gain_reduction_db(), 0.0);
        }
    }

    #[test]
    fn dynamic_eq_static_gain_matches_eq4() {
        for rate in SampleRate::ALL {
            let mut values = Vec::new();
            for band in 1..=4_u16 {
                let base = band * 16;
                values.extend([
                    (base + 1, f32::from((band - 1) % 3)),
                    (base + 2, 60.0 * 4.0_f32.powi(i32::from(band))),
                    (base + 3, if band % 2 == 0 { 6.0 } else { -9.0 }),
                    (base + 4, 1.5),
                ]);
            }
            let input = noise(4096, 0.5);
            let mut eq4 = make::<Eq4>(rate, Width::Mono, &values);
            let mut dynamic = make::<DynamicEq>(rate, Width::Mono, &values);
            assert_eq!(
                render(&mut dynamic, &input, 333),
                render(&mut eq4, &input, 333)
            );
        }
    }

    /// Compares the settled gain of a sine with an `EqBand` at the expected
    /// total gain, and returns the meter.
    fn assert_dynamic_gain(
        rate: SampleRate,
        values: &[(u16, f32)],
        frequency: f64,
        expected_db: f32,
    ) -> f32 {
        let mut dynamic = make::<DynamicEq>(rate, Width::Mono, values);
        let measured = sine_gain_db(&mut dynamic, rate, frequency, 0.5);
        let reference: Vec<(u16, f32)> = values
            .iter()
            .filter(|(id, _)| (SHAPE..=Q).contains(id) && *id != GAIN)
            .map(|&(id, value)| (id - 16, value))
            .chain([(3, expected_db)])
            .collect();
        let mut eq = make::<EqBand>(rate, Width::Mono, &reference);
        let expected = sine_gain_db(&mut eq, rate, frequency, 0.5);
        assert!(
            (measured - expected).abs() < 0.1,
            "{rate:?} {values:?} at {frequency} Hz: {measured} dB, expected {expected} dB"
        );
        dynamic.gain_reduction_db()
    }

    #[test]
    fn dynamic_eq_moves_the_band_by_its_signed_range_above_threshold() {
        for rate in SampleRate::ALL {
            let bell = |range: f32, gain: f32| {
                vec![
                    (FREQ, 1_000.0),
                    (Q, 2.0),
                    (GAIN, gain),
                    (THRESHOLD, -20.0),
                    (RATIO, 20.0),
                    (RANGE, range),
                    (ATTACK, 1.0),
                    (RELEASE, 2_000.0),
                ]
            };
            // A -6 dBFS sine at the centre is 14 dB over: the range limits the move.
            let meter = assert_dynamic_gain(rate, &bell(-12.0, 0.0), 1_000.0, -12.0);
            assert!((meter - 12.0).abs() < 0.05, "{meter}");
            let meter = assert_dynamic_gain(rate, &bell(6.0, 3.0), 1_000.0, 9.0);
            assert_eq!(meter, 0.0, "a boost is not metered as reduction");
            // Out of the band-pass region the detector stays below threshold.
            let meter = assert_dynamic_gain(rate, &bell(-12.0, 0.0), 100.0, 0.0);
            assert_eq!(meter, 0.0);
            // Ratio 2 and 4 dB over give a 2 dB cut, inside the range.
            let mut values = bell(-12.0, 0.0);
            values.extend([(THRESHOLD, -10.0), (RATIO, 2.0)]);
            assert_dynamic_gain(rate, &values, 1_000.0, -2.0);
        }
    }

    #[test]
    fn dynamic_eq_shelf_detectors_listen_to_the_shelf_region() {
        for rate in SampleRate::ALL {
            for (shape, corner, inside, outside) in
                [(1.0, 200.0, 50.0, 5_000.0), (2.0, 5_000.0, 15_000.0, 200.0)]
            {
                let values = [
                    (SHAPE, shape),
                    (FREQ, corner),
                    (THRESHOLD, -30.0),
                    (RATIO, 20.0),
                    (RANGE, -9.0),
                    (ATTACK, 1.0),
                    (RELEASE, 2_000.0),
                ];
                let meter = assert_dynamic_gain(rate, &values, inside, -9.0);
                assert!((meter - 9.0).abs() < 0.05, "{meter}");
                let meter = assert_dynamic_gain(rate, &values, outside, 0.0);
                assert!(meter < 0.01, "{meter}");
            }
        }
    }

    fn reduction_step<K: Kernel>(kernel: &mut K, input: f32, boundary: f32, rising: bool) -> usize {
        for elapsed in 1..=96_000 {
            kernel.process(&mut [&mut [input]]);
            let reduction = kernel.gain_reduction_db();
            if (rising && reduction >= boundary) || (!rising && reduction <= boundary) {
                return elapsed;
            }
        }
        panic!("the reduction did not reach {boundary} dB");
    }

    fn assert_time_constants<K: Kernel>(rate: SampleRate, values: &[(u16, f32)]) {
        // Level steps -40 -> -10 -> -40 dBFS on a curve of T=-20, r=4: 7.5 dB.
        let mut kernel = make::<K>(rate, Width::Mono, values);
        let frames_per_ms = rate.hz() as f32 / 1_000.0;
        let e = (-1.0_f32).exp();
        render(
            &mut kernel,
            &vec![db_to_gain(-40.0); rate.hz() as usize / 10],
            1_000,
        );
        let attack = reduction_step(&mut kernel, db_to_gain(-10.0), 7.5 * (1.0 - e), true);
        render(
            &mut kernel,
            &vec![db_to_gain(-10.0); rate.hz() as usize],
            1_000,
        );
        let release = reduction_step(&mut kernel, db_to_gain(-40.0), 7.5 * e, false);
        for (measured, expected) in [
            (attack, 2.0 * frames_per_ms),
            (release, 100.0 * frames_per_ms),
        ] {
            assert!(
                (measured as f32 / expected - 1.0).abs() < 0.1,
                "{rate:?}: {measured} frames, expected {expected}"
            );
        }
    }

    #[test]
    fn attack_and_release_follow_the_shared_detector() {
        for rate in SampleRate::ALL {
            // A fast, well-damped low-shelf key passes the constant level.
            assert_time_constants::<DynamicEq>(
                rate,
                &[
                    (SHAPE, 1.0),
                    (FREQ, 5_000.0),
                    (Q, 0.5),
                    (THRESHOLD, -20.0),
                    (RATIO, 4.0),
                    (RANGE, -18.0),
                    (ATTACK, 2.0),
                    (RELEASE, 100.0),
                ],
            );
            // A constant level is all in band 1 of the multiband.
            assert_time_constants::<Multiband>(
                rate,
                &[
                    (1, 4_000.0),
                    (2, 8_000.0),
                    (3, 16_000.0),
                    (4, 0.0),
                    (17, -20.0),
                    (18, 4.0),
                    (19, 2.0),
                    (20, 100.0),
                    (34, 1.0),
                    (50, 1.0),
                    (66, 1.0),
                ],
            );
        }
    }

    fn assert_linked<K: Kernel>(rate: SampleRate, values: &[(u16, f32)]) {
        let mut stereo = make::<K>(rate, Width::Stereo, values);
        let mut mono = make::<K>(rate, Width::Mono, values);
        let loud = sine(rate, 1_000.0, 0.5, 8_192);
        let quiet: Vec<f32> = loud.iter().map(|sample| sample * 0.125).collect();
        let mut expected = loud.clone();
        let mut left = quiet.clone();
        let mut right = loud;
        for ((l, r), m) in left
            .chunks_mut(256)
            .zip(right.chunks_mut(256))
            .zip(expected.chunks_mut(256))
        {
            stereo.process(&mut [l, r]);
            mono.process(&mut [m]);
            assert_eq!(stereo.gain_reduction_db(), mono.gain_reduction_db());
        }
        assert!(stereo.gain_reduction_db() > 1.0);
        assert_eq!(right, expected, "the louder channel sets the detector");
        for (quiet, loud) in left.iter().zip(&right) {
            assert!(
                (quiet - loud * 0.125).abs() < 1e-6,
                "both channels get equal gain"
            );
        }
    }

    #[test]
    fn stereo_detection_is_linked_by_the_louder_channel() {
        for rate in SampleRate::ALL {
            assert_linked::<DynamicEq>(
                rate,
                &[
                    (FREQ, 1_000.0),
                    (THRESHOLD, -30.0),
                    (RANGE, -12.0),
                    (ATTACK, 0.1),
                ],
            );
            assert_linked::<Multiband>(rate, &[(49, -40.0), (50, 8.0), (51, 0.1)]);
        }
    }

    /// Renders with live changes, so ramps and detectors cross blocks. Then
    /// checks that reset gives the output of a new kernel at the same targets.
    fn replay<K: Kernel>(rate: SampleRate, values: &[(u16, f32)], live: &[(u16, f32)]) {
        let input: Vec<f32> = noise(4_000, 0.5)
            .into_iter()
            .chain(sine(rate, 3_000.0, 0.7, 4_192))
            .collect();
        let run = |block: usize| {
            let mut kernel = make::<K>(rate, Width::Mono, values);
            for &(id, value) in live {
                kernel.set_param(ParamId(id), value);
            }
            kernel.set_param(ParamId(u16::MAX), 1.0);
            let output = render(&mut kernel, &input, block);
            (kernel, output)
        };
        let (mut kernel, reference) = run(MAX_BLOCK_FRAMES);
        assert!(reference.iter().all(|sample| sample.is_finite()));
        for block in [1, 17, 512] {
            assert_eq!(run(block).1, reference, "{rate:?} block {block}");
        }
        kernel.reset();
        assert_eq!(kernel.gain_reduction_db(), 0.0);
        let mut fresh = make::<K>(rate, Width::Mono, &[values, live].concat());
        assert_eq!(
            render(&mut kernel, &input, 100),
            render(&mut fresh, &input, 100)
        );
    }

    #[test]
    fn output_does_not_depend_on_block_size_or_history_after_reset() {
        for rate in SampleRate::ALL {
            replay::<DynamicEq>(
                rate,
                &[
                    (THRESHOLD, -40.0),
                    (RANGE, -12.0),
                    (FREQ, 3_000.0),
                    (50, 6.0),
                ],
                &[
                    (SHAPE, 2.0),
                    (FREQ, 500.0),
                    (RANGE, 9.0),
                    (ENABLED, 0.0),
                    (41, 1.0),
                ],
            );
            replay::<Multiband>(
                rate,
                &[(17, -40.0), (33, -40.0), (49, -40.0), (65, -40.0)],
                &[
                    (1, 400.0),
                    (2, 300.0),
                    (4, 12.0),
                    (5, -6.0),
                    (54, 1.0),
                    (21, 6.0),
                ],
            );
        }
    }

    #[test]
    fn extreme_settings_and_loud_noise_stay_finite() {
        let input = noise(2 * 96_000, 4.0);
        let bounded = |output: &[f32]| {
            output
                .iter()
                .all(|sample| sample.is_finite() && sample.abs() < 1e5)
        };
        for rate in SampleRate::ALL {
            let input = &input[..2 * rate.hz() as usize];
            for freq in [20.0, 20_000.0] {
                // One band at a time: bands in series would multiply their boosts.
                for shape in 0..3_u8 {
                    let mut values = vec![
                        (SHAPE, f32::from(shape)),
                        (FREQ, freq),
                        (GAIN, 18.0),
                        (Q, 10.0),
                        (THRESHOLD, -60.0),
                        (RATIO, 20.0),
                        (RANGE, 18.0),
                        (ATTACK, 0.1),
                        (RELEASE, 10.0),
                    ];
                    values.extend((2..=4_u16).map(|band| (band * 16 + 5, 0.0)));
                    let mut dynamic = make::<DynamicEq>(rate, Width::Mono, &values);
                    assert!(bounded(&render(&mut dynamic, input, 256)), "{freq} {shape}");
                }
                let mut values = vec![(1, freq), (2, freq), (3, freq), (4, 24.0), (5, 24.0)];
                for band in 1..=4_u16 {
                    values.extend([(band * 16 + 2, 1.0), (band * 16 + 5, 18.0)]);
                }
                let mut multiband = make::<Multiband>(rate, Width::Mono, &values);
                assert!(bounded(&render(&mut multiband, input, 256)), "{freq}");
            }
        }
    }

    /// The magnitude of the impulse response at `frequency`, in dB.
    fn response_db(impulse: &[f32], rate: SampleRate, frequency: f64) -> f64 {
        let omega = 2.0 * PI * frequency / f64::from(rate.hz());
        let (re, im) = impulse
            .iter()
            .enumerate()
            .fold((0.0, 0.0), |(re, im), (n, h)| {
                let phase = omega * n as f64;
                (
                    re + f64::from(*h) * phase.cos(),
                    im - f64::from(*h) * phase.sin(),
                )
            });
        10.0 * (re * re + im * im).log10()
    }

    #[test]
    fn multiband_unity_bands_sum_to_a_flat_magnitude() {
        let frequencies: Vec<f64> = (0..=30)
            .map(|i| 20.0 * 1_000.0_f64.powf(f64::from(i) / 30.0))
            .collect();
        for rate in SampleRate::ALL {
            for crossovers in [
                [120.0, 1_000.0, 6_000.0],
                [20.0, 1_000.0, 20_000.0],
                [5_000.0, 200.0, 1_000.0],
            ] {
                for unity in [(2, 1.0), (6, 1.0)] {
                    let mut values =
                        vec![(1, crossovers[0]), (2, crossovers[1]), (3, crossovers[2])];
                    for band in 1..=4_u16 {
                        values.extend([(band * 16 + 1, -60.0), (band * 16 + unity.0, unity.1)]);
                    }
                    let mut kernel = make::<Multiband>(rate, Width::Mono, &values);
                    let mut impulse = vec![0.0; rate.hz() as usize];
                    impulse[0] = 1.0;
                    let impulse = render(&mut kernel, &impulse, MAX_BLOCK_FRAMES);
                    for &frequency in &frequencies {
                        let magnitude = response_db(&impulse, rate, frequency);
                        assert!(
                            magnitude.abs() < 0.001,
                            "{rate:?} {crossovers:?} {unity:?} at {frequency} Hz: {magnitude} dB"
                        );
                    }
                    assert_eq!(kernel.gain_reduction_db(), 0.0);
                }
            }
        }
    }

    #[test]
    fn multiband_bands_select_their_frequency_region() {
        for rate in SampleRate::ALL {
            for (band, frequency) in [(1_u16, 40.0), (2, 350.0), (3, 2_500.0), (4, 14_000.0)] {
                let mut values = Vec::new();
                for other in 1..=4_u16 {
                    values.extend([
                        (other * 16 + 2, 1.0),
                        (other * 16 + 5, if other == band { 6.0 } else { -18.0 }),
                    ]);
                }
                let mut kernel = make::<Multiband>(rate, Width::Mono, &values);
                let measured = sine_gain_db(&mut kernel, rate, frequency, 0.25);
                assert!(
                    (5.5..6.2).contains(&measured),
                    "{rate:?} band {band}: {measured} dB"
                );
            }
        }
    }

    #[test]
    fn multiband_static_curves_on_the_outer_bands() {
        for rate in SampleRate::ALL {
            for (knee, level, expected) in [
                (0.0, -30.0, 0.0),
                (0.0, -10.0, 7.5),
                (6.0, -20.0, 0.5625),
                (6.0, -17.0, 2.25),
            ] {
                // A constant input is all in band 1; alternating samples
                // (half the sample rate) are all in band 4.
                for (band, alternating) in [(1_u16, false), (4, true)] {
                    let base = band * 16;
                    let mut values = vec![
                        (4, knee),
                        (base + 1, -20.0),
                        (base + 2, 4.0),
                        (base + 3, 1.0),
                        (base + 4, 10.0),
                    ];
                    // The other bands stay at unity, so the meter shows this band.
                    values.extend(
                        (1..=4_u16)
                            .filter(|other| *other != band)
                            .map(|other| (other * 16 + 2, 1.0)),
                    );
                    let mut kernel = make::<Multiband>(rate, Width::Mono, &values);
                    let amplitude = db_to_gain(level);
                    let input: Vec<f32> = (0..rate.hz() as usize / 2)
                        .map(|n| {
                            if alternating && n % 2 == 1 {
                                -amplitude
                            } else {
                                amplitude
                            }
                        })
                        .collect();
                    let output = render(&mut kernel, &input, MAX_BLOCK_FRAMES);
                    let measured = gain_to_db(input[input.len() - 1] / output[output.len() - 1]);
                    assert!(
                        (measured - expected).abs() < 0.02,
                        "{rate:?} band {band} knee {knee} level {level}: {measured}"
                    );
                    assert!((kernel.gain_reduction_db() - expected).abs() < 0.02);
                }
            }
        }
    }

    #[test]
    fn multiband_bypass_and_gain_shape_the_band_output() {
        for rate in SampleRate::ALL {
            let input = vec![db_to_gain(-10.0); rate.hz() as usize / 2];
            let run = |values: &[(u16, f32)]| {
                let mut kernel = make::<Multiband>(rate, Width::Mono, values);
                let output = render(&mut kernel, &input, MAX_BLOCK_FRAMES);
                (
                    gain_to_db(output[output.len() - 1] / input[0]),
                    kernel.gain_reduction_db(),
                )
            };
            let compressed = [
                (4, 0.0),
                (17, -20.0),
                (18, 4.0),
                (21, 6.0),
                (34, 1.0),
                (50, 1.0),
                (66, 1.0),
            ];
            let (gain, meter) = run(&compressed);
            assert!((gain - (6.0 - 7.5)).abs() < 0.02, "{gain}");
            assert!((meter - 7.5).abs() < 0.02);
            let (gain, meter) = run(&[compressed.as_slice(), &[(22, 1.0), (5, -3.0)]].concat());
            assert!(
                (gain + 3.0).abs() < 1e-3,
                "a bypassed band is unity: {gain}"
            );
            assert_eq!(meter, 0.0, "a bypassed band is not metered");
        }
    }

    /// Spec "Meters": each band reads its own signed dynamic gain. A dynamic
    /// EQ boost reads positive and a cut negative; a multiband band that
    /// compresses reads minus its reduction; the other bands read 0.
    #[test]
    fn band_meters_show_each_band_signed_dynamic_gain() {
        for rate in SampleRate::ALL {
            for range in [6.0, -12.0] {
                let values = [
                    (FREQ, 1_000.0),
                    (Q, 2.0),
                    (THRESHOLD, -20.0),
                    (RATIO, 20.0),
                    (RANGE, range),
                    (ATTACK, 1.0),
                ];
                let mut dynamic = make::<DynamicEq>(rate, Width::Mono, &values);
                render(
                    &mut dynamic,
                    &sine(rate, 1_000.0, 0.5, rate.hz() as usize),
                    256,
                );
                let mut meters = [f32::NAN; 4];
                dynamic.meters(&mut meters);
                assert!(
                    (meters[0] - range).abs() < 0.05,
                    "{rate:?} range {range}: {meters:?}"
                );
                assert_eq!(meters[1..], [0.0; 3], "{rate:?}: the other bands");
            }

            // Band 1 compresses a 50 Hz sine; bands 2 to 4 have their
            // thresholds at 0 dBFS.
            let mut multiband = make::<Multiband>(
                rate,
                Width::Mono,
                &[(17, -40.0), (18, 4.0), (33, 0.0), (49, 0.0), (65, 0.0)],
            );
            render(
                &mut multiband,
                &sine(rate, 50.0, 0.5, rate.hz() as usize),
                256,
            );
            let mut meters = [f32::NAN; 4];
            multiband.meters(&mut meters);
            let reduction = multiband.gain_reduction_db();
            assert!(reduction > 20.0, "{rate:?}: {reduction} dB");
            assert!(
                (meters[0] + reduction).abs() < 0.05,
                "{rate:?}: {meters:?}, reduction {reduction} dB"
            );
            assert_eq!(meters[1..], [0.0; 3], "{rate:?}: the other bands");
            multiband.reset();
            multiband.meters(&mut meters);
            assert_eq!(meters, [0.0; 4]);
        }
    }
}
