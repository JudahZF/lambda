//! Gates and compressors side by side, one signal per lane
//! ([`crate::fx::batch`]).
//!
//! A chunk runs in the stages of the kernels, one loop per stage. Every
//! choice is a select, so that a stage has no branch. The two lanes of a
//! stereo instance hold the same key level, so they do the same gain control.

#![allow(
    clippy::needless_range_loop,
    reason = "a loop over the lanes reads and writes many arrays"
)]
#![allow(
    clippy::needless_bitwise_bool,
    reason = "a lazy operator is a branch, which keeps a loop out of SIMD lanes"
)]
#![allow(clippy::float_cmp, reason = "a detector at rest keeps its exact state")]
#![allow(
    clippy::inline_always,
    reason = "a stage that is a call keeps its state in memory"
)]

use std::hint::cold_path;

use super::{
    Compressor, CompressorType, Gate, GateState, KeyFilter, KeyState, LOG_MARGIN_DB, PeakDetector,
    SVF_BAND_DAMPING, SVF_BUTTERWORTH_DAMPING, SvfCoefficients, hold_frames,
};
use crate::fx::batch::{Batch, Block, Frame, Signals};
use crate::math::{fast_db_to_gain, fast_db_to_gain_inside, fast_level_db};
use crate::{SUBNORMAL_FLOOR, Smoother, flush_subnormal};

/// `a.max(b)` for a `b` that is a number: one SIMD instruction.
#[inline]
fn larger(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}

/// The level of each key sample: its magnitude, or in a stereo instance the
/// larger magnitude of its two lanes.
#[inline]
fn link<const L: usize, const W: usize>(keys: &Frame<L>) -> Frame<L> {
    let mut level = keys.map(f32::abs);
    if W == 2 {
        for l in 0..L / 2 {
            // A NaN on one side leaves the other side.
            let left = larger(level[2 * l], 0.0);
            let peak = larger(level[2 * l + 1], left);
            level[2 * l] = peak;
            level[2 * l + 1] = peak;
        }
    }
    level
}

/// [`PeakDetector`] in every lane.
#[derive(Clone, Copy)]
#[repr(align(64))]
struct Detectors<const L: usize> {
    attack: [f64; L],
    release: [f64; L],
    ceiling: [f64; L],
    peak: [f64; L],
    envelope: [f64; L],
}

impl<const L: usize> Detectors<L> {
    const IDLE: Self = Self {
        attack: [0.0; L],
        release: [0.0; L],
        ceiling: [0.0; L],
        peak: [0.0; L],
        envelope: [0.0; L],
    };

    fn set(&mut self, l: usize, detector: &PeakDetector, ceiling: f64) {
        self.attack[l] = f64::from(detector.attack_step);
        self.release[l] = f64::from(detector.release_step);
        self.ceiling[l] = ceiling;
        self.peak[l] = detector.peak;
        self.envelope[l] = detector.envelope;
    }

    fn store(&self, l: usize, detector: &mut PeakDetector) {
        detector.peak = self.peak[l];
        detector.envelope = self.envelope[l];
    }

    /// [`PeakDetector::tick`] with its branches as selects.
    #[inline(always)]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the envelope is a bounded dB control value"
    )]
    fn tick(&mut self, target: &Frame<L>) -> Frame<L> {
        let least = |a: f64, b: f64| if a < b { a } else { b };
        let flush = |x: f64| {
            if x.abs() < f64::from(SUBNORMAL_FLOOR) {
                0.0
            } else {
                x
            }
        };
        let mut output = [0.0; L];
        for l in 0..L {
            let target = f64::from(target[l]);
            let released = self.peak[l] + self.release[l] * (target - self.peak[l]);
            let peak = if released > target { released } else { target };
            let envelope = self.envelope[l] + self.attack[l] * (peak - self.envelope[l]);
            self.peak[l] = flush(least(peak, self.ceiling[l]));
            self.envelope[l] = flush(least(envelope, self.ceiling[l]));
            output[l] = self.envelope[l] as f32;
        }
        output
    }

    /// The output of the next frame for `target`, if that frame leaves every
    /// detector as it is. Every later frame with that target then does too.
    fn rest(&self, target: &Frame<L>) -> Option<Frame<L>> {
        let mut next = *self;
        let output = next.tick(target);
        (next.peak == self.peak && next.envelope == self.envelope).then_some(output)
    }
}

/// The largest level of each lane in dB, from its largest magnitude `peak`:
/// [`crate::math::loudest_db`] in every lane.
fn loudest<const L: usize>(magnitudes: &[Frame<L>], peak: &Frame<L>) -> Frame<L> {
    let db = peak.map(fast_level_db);
    let beside = peak.map(|peak| fast_level_db(peak.next_down()));
    // A lane at one of the values where the logarithm falls: a frame just
    // below the peak can read louder.
    if db.iter().zip(&beside).any(|(db, beside)| beside > db) {
        cold_path();
        return magnitudes.iter().fold(db, |mut db, magnitudes| {
            for l in 0..L {
                db[l] = larger(fast_level_db(magnitudes[l]), db[l]);
            }
            db
        });
    }
    db
}

/// From dB to a gain, in place. `reduction` is the largest reduction of each
/// lane: with a makeup of a few dB, the usual values have no edge case.
fn to_gains<const L: usize>(control: &mut [Frame<L>], reduction: &Frame<L>) {
    let control = control.as_flattened_mut();
    if reduction.iter().all(|&reduction| reduction <= 700.0) {
        for gain in control {
            *gain = fast_db_to_gain_inside(*gain);
        }
    } else {
        for gain in control {
            *gain = fast_db_to_gain(*gain);
        }
    }
}

/// Multiplies every frame by the gain of its lane.
fn apply_gain<const L: usize>(audio: &mut [Frame<L>], gain: &Frame<L>) {
    for samples in audio {
        for l in 0..L {
            samples[l] = flush_subnormal(samples[l] * gain[l]);
        }
    }
}

/// True if no smoother moves.
fn settled<const N: usize>(smoothers: [&Smoother; N]) -> bool {
    smoothers.iter().all(|smoother| smoother.is_settled())
}

impl Batch for Gate {
    /// The lanes compare magnitudes, as the kernel does while it can.
    fn is_ready(&mut self) -> bool {
        self.magnitudes().is_some()
            && settled([
                &self.threshold,
                &self.range,
                &self.hold,
                &self.hysteresis,
                &self.key.warp,
            ])
    }

    fn run<const L: usize, const W: usize>(
        kernels: &mut [Option<&mut Self>],
        signals: &mut Signals<'_>,
    ) {
        let mut gates = Gates::<L>::IDLE;
        for (k, gate) in kernels.iter().flatten().enumerate() {
            for c in 0..W {
                gates.set(k * W + c, gate, c);
            }
        }
        signals.chunks::<L>(|audio| gates = gates.process::<W>(audio));
        for (k, gate) in kernels.iter_mut().flatten().enumerate() {
            for (c, state) in gate.key.state.iter_mut().enumerate().take(W) {
                *state = [gates.ic1[k * W + c], gates.ic2[k * W + c]];
            }
            let l = k * W;
            gate.state = GateState {
                open: gates.open[l] > 0,
                hold_remaining: u32::try_from(gates.open[l] - 1).unwrap_or(0),
            };
            gates.detectors.store(l, &mut gate.detector);
            gate.detector_db = gates.detector_db[l];
            gate.reduction = gates.largest[l];
        }
    }
}

/// [`Gate`] in every lane, settled.
#[derive(Clone, Copy)]
#[repr(align(64))]
struct Gates<const L: usize> {
    modes: [KeyFilter; L],
    damping: Frame<L>,
    a1: Frame<L>,
    a2: Frame<L>,
    a3: Frame<L>,
    ic1: Frame<L>,
    ic2: Frame<L>,
    /// The magnitude that opens a closed gate, and the one that keeps an open
    /// gate open.
    opening: Frame<L>,
    holding: Frame<L>,
    range: Frame<L>,
    hold: [i32; L],
    /// 0 for a closed gate, and `n + 1` for an open one with `n` frames of
    /// hold left.
    open: [i32; L],
    detectors: Detectors<L>,
    detector_db: Frame<L>,
    /// The largest reduction of the block.
    largest: Frame<L>,
}

impl<const L: usize> Gates<L> {
    const IDLE: Self = Self {
        modes: [KeyFilter::Off; L],
        damping: [0.0; L],
        a1: [0.0; L],
        a2: [0.0; L],
        a3: [0.0; L],
        ic1: [0.0; L],
        ic2: [0.0; L],
        opening: [0.0; L],
        holding: [0.0; L],
        range: [0.0; L],
        hold: [0; L],
        open: [0; L],
        detectors: Detectors::IDLE,
        detector_db: [f32::NEG_INFINITY; L],
        largest: [0.0; L],
    };

    /// Puts channel `c` of `gate` in lane `l`.
    fn set(&mut self, l: usize, gate: &Gate, c: usize) {
        let damping = if gate.key_mode == KeyFilter::BandPass {
            SVF_BAND_DAMPING
        } else {
            SVF_BUTTERWORTH_DAMPING
        };
        let coefficients = SvfCoefficients::new(gate.key.warp.value(), damping);
        self.modes[l] = gate.key_mode;
        self.damping[l] = damping;
        self.a1[l] = coefficients.a1;
        self.a2[l] = coefficients.a2;
        self.a3[l] = coefficients.a3;
        [self.ic1[l], self.ic2[l]] = gate.key.state[c];
        [self.opening[l], self.holding[l]] = gate.magnitudes.1.unwrap_or_default();
        self.range[l] = gate.range.value();
        self.hold[l] = held(hold_frames(gate.hold.value(), gate.rate));
        self.open[l] = if gate.state.open {
            held(gate.state.hold_remaining)
        } else {
            0
        };
        (self.detectors).set(l, &gate.detector, f64::from(gate.range.value()));
    }

    /// Runs a chunk of `W` lanes per gate and returns the state after it.
    /// The state is a value, so that each stage keeps it in registers.
    #[inline]
    fn process<const W: usize>(mut self, audio: &mut [Frame<L>]) -> Self {
        let mut control = Block::<L>::SILENT;
        let control = control.frames_mut(audio.len());
        let filters = self.modes.iter().any(|&mode| mode != KeyFilter::Off);
        let mut keys = Block::<L>::SILENT;
        let keys = keys.frames_mut(audio.len());
        let mut peak = [0.0; L];
        // The key filter, which runs in every mode, and the gate state: from
        // the audio to the lift that the state asks for.
        for ((lift, key), input) in control.iter_mut().zip(keys.iter_mut()).zip(&*audio) {
            let [mut low, mut band] = [[0.0_f32; L]; 2];
            for l in 0..L {
                let v3 = input[l] - self.ic2[l];
                let v1 = self.a1[l] * self.ic1[l] + self.a2[l] * v3;
                let v2 = self.ic2[l] + self.a2[l] * self.ic1[l] + self.a3[l] * v3;
                self.ic1[l] = flush_subnormal(2.0 * v1 - self.ic1[l]);
                self.ic2[l] = flush_subnormal(2.0 * v2 - self.ic2[l]);
                low[l] = v2;
                band[l] = self.damping[l] * v1;
            }
            *key = *input;
            if filters {
                for l in 0..L {
                    key[l] = match self.modes[l] {
                        KeyFilter::Off => input[l],
                        KeyFilter::HighPass => input[l] - band[l] - low[l],
                        KeyFilter::LowPass => low[l],
                        KeyFilter::BandPass => band[l],
                    };
                }
            }
            *key = link::<L, W>(key);
            for l in 0..L {
                peak[l] = larger(key[l], peak[l]);
                let was_open = self.open[l] > 0;
                let holds = was_open & (key[l] >= self.holding[l]);
                let less = self.open[l] - i32::from(was_open);
                self.open[l] = if (key[l] >= self.opening[l]) | holds {
                    self.hold[l]
                } else {
                    less
                };
                lift[l] = if self.open[l] > 0 { self.range[l] } else { 0.0 };
            }
        }
        let loudest = loudest(keys, &peak);
        for l in 0..L {
            self.detector_db[l] = larger(loudest[l], self.detector_db[l]);
        }
        // Gates that stay open or closed, with their detectors at rest, have
        // one gain each.
        if let Some(target) = control.first()
            && let Some(lift) = self.detectors.rest(target)
            && control.iter().all(|other| other == target)
        {
            let mut gain = [0.0; L];
            for l in 0..L {
                let reduction = larger(self.range[l] - lift[l], 0.0);
                self.largest[l] = larger(reduction, self.largest[l]);
                gain[l] = fast_db_to_gain(-reduction);
            }
            apply_gain(audio, &gain);
            return self;
        }
        for control in control.iter_mut() {
            let lift = self.detectors.tick(control);
            for l in 0..L {
                let reduction = larger(self.range[l] - lift[l], 0.0);
                self.largest[l] = larger(reduction, self.largest[l]);
                control[l] = -reduction;
            }
        }
        to_gains(control, &self.largest);
        let samples = audio.as_flattened_mut().iter_mut();
        for (sample, gain) in samples.zip(control.as_flattened()) {
            *sample = flush_subnormal(*sample * gain);
        }
        self
    }
}

/// An open gate with `frames` of hold left: at most 192 000 frames.
fn held(frames: u32) -> i32 {
    i32::try_from(frames).map_or(i32::MAX, |frames| frames.saturating_add(1))
}

impl Batch for Compressor {
    /// The two types with one release stage run in lanes.
    fn is_ready(&mut self) -> bool {
        matches!(self.kind, CompressorType::Peak | CompressorType::Rms)
            && settled([
                &self.threshold,
                &self.ratio,
                &self.knee,
                &self.makeup,
                &self.mix,
                &self.key.coefficient,
                &self.key.enabled,
            ])
    }

    fn run<const L: usize, const W: usize>(
        kernels: &mut [Option<&mut Self>],
        signals: &mut Signals<'_>,
    ) {
        let mut compressors = Compressors::<L>::IDLE;
        for (k, kernel) in kernels.iter().flatten().enumerate() {
            for c in 0..W {
                compressors.set(k * W + c, kernel, c);
            }
        }
        signals.chunks::<L>(|audio| compressors = compressors.process::<W>(audio));
        for (k, kernel) in kernels.iter_mut().flatten().enumerate() {
            for c in 0..W {
                let l = k * W + c;
                kernel.key.state[c] = KeyState {
                    input: compressors.input[l],
                    output: compressors.output[l],
                };
                kernel.mean_square.state[c] = compressors.power[l];
            }
            let l = k * W;
            compressors.detectors.store(l, &mut kernel.detector);
            kernel.memory.follow(compressors.reduction[l]);
            kernel.detector_db = compressors.detector_db[l];
            kernel.reduction = compressors.largest[l];
        }
    }
}

/// [`Compressor`] of type Peak or RMS in every lane, settled.
#[derive(Clone, Copy)]
#[repr(align(64))]
struct Compressors<const L: usize> {
    /// The coefficients of the key high-pass.
    feed: Frame<L>,
    feedback: Frame<L>,
    enabled: Frame<L>,
    input: Frame<L>,
    output: Frame<L>,
    step: Frame<L>,
    power: Frame<L>,
    /// True for type RMS.
    mean_square: [bool; L],
    scale: Frame<L>,
    threshold: Frame<L>,
    slope: Frame<L>,
    half_knee: Frame<L>,
    two_knees: Frame<L>,
    /// The curve is straight from this distance: everywhere for a hard
    /// knee.
    straight: Frame<L>,
    makeup: Frame<L>,
    mix: Frame<L>,
    detectors: Detectors<L>,
    detector_db: Frame<L>,
    /// The largest reduction of the block, and the last one.
    largest: Frame<L>,
    reduction: Frame<L>,
}

impl<const L: usize> Compressors<L> {
    const IDLE: Self = Self {
        feed: [0.0; L],
        feedback: [0.0; L],
        enabled: [0.0; L],
        input: [0.0; L],
        output: [0.0; L],
        step: [0.0; L],
        power: [0.0; L],
        mean_square: [false; L],
        scale: [0.0; L],
        threshold: [0.0; L],
        slope: [0.0; L],
        half_knee: [0.0; L],
        two_knees: [0.0; L],
        straight: [0.0; L],
        makeup: [0.0; L],
        mix: [0.0; L],
        detectors: Detectors::IDLE,
        detector_db: [f32::NEG_INFINITY; L],
        largest: [0.0; L],
        reduction: [0.0; L],
    };

    /// Puts channel `c` of `kernel` in lane `l`.
    fn set(&mut self, l: usize, kernel: &Compressor, c: usize) {
        let knee = kernel.knee.value();
        let coefficient = kernel.key.coefficient.value();
        self.feed[l] = coefficient;
        self.feedback[l] = 2.0 * coefficient - 1.0;
        self.enabled[l] = kernel.key.enabled.value();
        self.input[l] = kernel.key.state[c].input;
        self.output[l] = kernel.key.state[c].output;
        self.step[l] = kernel.mean_square.step;
        self.power[l] = kernel.mean_square.state[c];
        self.mean_square[l] = kernel.kind == CompressorType::Rms;
        self.scale[l] = if self.mean_square[l] { 0.5 } else { 1.0 };
        self.threshold[l] = kernel.threshold.value();
        self.slope[l] = 1.0 - kernel.ratio.value().recip();
        self.half_knee[l] = knee * 0.5;
        self.two_knees[l] = 2.0 * knee;
        self.straight[l] = if knee == 0.0 {
            f32::NEG_INFINITY
        } else {
            knee * 0.5
        };
        self.makeup[l] = kernel.makeup.value();
        self.mix[l] = kernel.mix.value() * 0.01;
        self.detectors.set(l, &kernel.detector, f64::INFINITY);
    }

    /// Runs a chunk of `W` lanes per compressor and returns the state after
    /// it, as [`Gates::process`].
    #[inline]
    fn process<const W: usize>(mut self, audio: &mut [Frame<L>]) -> Self {
        let mut control = Block::<L>::SILENT;
        let control = control.frames_mut(audio.len());
        let filters = self.enabled.iter().any(|&enabled| enabled != 0.0);
        let mut peak = [0.0; L];
        // The key high-pass and the mean square both always run.
        for (level, samples) in control.iter_mut().zip(&*audio) {
            for l in 0..L {
                let sample = samples[l];
                let filtered =
                    self.feed[l] * (sample - self.input[l]) + self.feedback[l] * self.output[l];
                self.input[l] = flush_subnormal(sample);
                self.output[l] = flush_subnormal(filtered);
                let enabled = self.enabled[l];
                let blended = (1.0 - enabled) * sample + enabled * self.output[l];
                let key = if filters && enabled != 0.0 {
                    blended
                } else {
                    sample
                };
                let power = self.power[l] + self.step[l] * (key * key - self.power[l]);
                self.power[l] = flush_subnormal(power);
                level[l] = if self.mean_square[l] {
                    self.power[l]
                } else {
                    key
                };
            }
            *level = link::<L, W>(level);
            for l in 0..L {
                peak[l] = larger(level[l], peak[l]);
            }
        }
        if self.is_at_rest(&loudest(control, &peak)) {
            self.reduction = [0.0; L];
            control.fill(self.makeup.map(fast_db_to_gain));
        } else {
            self.reduce(control);
        }
        for (samples, wet) in audio.iter_mut().zip(&*control) {
            for l in 0..L {
                let gain = (1.0 - self.mix[l]) + self.mix[l] * wet[l];
                let output = flush_subnormal(samples[l] * gain);
                // A fully dry path keeps its bits.
                samples[l] = if self.mix[l] > 0.0 {
                    output
                } else {
                    samples[l]
                };
            }
        }
        self
    }

    /// Meters the largest level of a chunk. True if no lane reduces it: every
    /// level is below the curve, and the detectors are at rest.
    fn is_at_rest(&mut self, loudest: &Frame<L>) -> bool {
        let mut above = [0.0; L];
        for l in 0..L {
            let level = self.scale[l] * loudest[l];
            self.detector_db[l] = larger(level, self.detector_db[l]);
            above[l] = level + LOG_MARGIN_DB;
        }
        self.curve(&above) == [0.0; L] && self.detectors.rest(&[0.0; L]) == Some([0.0; L])
    }

    /// The reduction that the curve asks for at a level in dB.
    #[inline(always)]
    fn curve(&self, level: &Frame<L>) -> Frame<L> {
        let mut target = [0.0; L];
        for l in 0..L {
            let distance = level[l] - self.threshold[l];
            let bent = distance + self.half_knee[l];
            let bent = (bent * bent) / self.two_knees[l];
            let below = if distance <= -self.half_knee[l] {
                0.0
            } else {
                bent
            };
            let excess = if distance >= self.straight[l] {
                larger(distance, 0.0)
            } else {
                below
            };
            target[l] = self.slope[l] * excess;
        }
        target
    }

    /// From the magnitude of each frame to its wet gain: the level, the
    /// curve, the detector and the makeup.
    #[inline(always)]
    fn reduce(&mut self, control: &mut [Frame<L>]) {
        for level in control.as_flattened_mut() {
            *level = fast_level_db(*level);
        }
        for control in control.iter_mut() {
            for l in 0..L {
                control[l] *= self.scale[l];
            }
            *control = self.curve(control);
        }
        for control in control.iter_mut() {
            self.reduction = self.detectors.tick(control);
            for l in 0..L {
                self.largest[l] = larger(self.reduction[l], self.largest[l]);
                control[l] = self.makeup[l] - self.reduction[l];
            }
        }
        to_gains(control, &self.largest);
    }
}
