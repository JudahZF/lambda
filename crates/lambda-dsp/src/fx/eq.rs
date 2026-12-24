//! TPT state-variable EQ kernels. See `spec/dsp/eq.md` for the contract.

mod batch;

use std::f64::consts::{PI, SQRT_2};
use std::ops::Range;

use crate::curve::{Band as ResponseBand, Biquad, Response};
use crate::fx::batch::{Batch, Signals};
use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SUBNORMAL_FLOOR, SampleRate, Smoother,
    flush_subnormal,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    Bell,
    LowShelf,
    HighShelf,
    /// A second-order high-pass with the band's Q. It ignores the gain.
    HighPass,
    /// A second-order low-pass with the band's Q. It ignores the gain.
    LowPass,
}

impl Shape {
    /// The band shapes, in choice order.
    pub(crate) const ALL: [Self; 3] = [Self::Bell, Self::LowShelf, Self::HighShelf];
    /// The band shapes and the cuts, in `Eq12` choice order.
    const WITH_CUTS: [Self; 5] = [
        Self::Bell,
        Self::LowShelf,
        Self::HighShelf,
        Self::HighPass,
        Self::LowPass,
    ];

    const fn is_cut(self) -> bool {
        matches!(self, Self::HighPass | Self::LowPass)
    }

    pub(crate) fn from_param(value: f32) -> Self {
        match value {
            1.0 => Self::LowShelf,
            2.0 => Self::HighShelf,
            _ => Self::Bell,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Design {
    pub(crate) g: f64,
    pub(crate) k: f64,
    pub(crate) mix: [f64; 3],
}

impl Design {
    pub(crate) fn band(shape: Shape, tangent: f64, a: f64, sqrt_a: f64, q: f64) -> Self {
        match shape {
            Shape::Bell => {
                let k = 1.0 / (q * a);
                Self {
                    g: tangent,
                    k,
                    mix: [1.0, k * (a * a - 1.0), 0.0],
                }
            }
            Shape::LowShelf => {
                let k = 1.0 / q;
                Self {
                    g: tangent / sqrt_a,
                    k,
                    mix: [1.0, k * (a - 1.0), a * a - 1.0],
                }
            }
            Shape::HighShelf => {
                let k = 1.0 / q;
                Self {
                    g: tangent * sqrt_a,
                    k,
                    mix: [a * a, k * (1.0 - a) * a, 1.0 - a * a],
                }
            }
            Shape::HighPass => Self::hp_lp(tangent, 1.0 / q, 0.0),
            Shape::LowPass => Self::hp_lp(tangent, 1.0 / q, 1.0),
        }
    }

    pub(crate) fn hp_lp(tangent: f64, k: f64, low_pass_mix: f64) -> Self {
        let high_pass_mix = 1.0 - low_pass_mix;
        Self {
            g: tangent,
            k,
            mix: [high_pass_mix, -high_pass_mix * k, 2.0 * low_pass_mix - 1.0],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Coefficients {
    a1: f64,
    a2: f64,
    a3: f64,
    mix: [f64; 3],
}

impl From<Design> for Coefficients {
    fn from(design: Design) -> Self {
        let a1 = 1.0 / (1.0 + design.g * (design.g + design.k));
        let a2 = design.g * a1;
        Self {
            a1,
            a2,
            a3: design.g * a2,
            mix: design.mix,
        }
    }
}

/// The exact transfer function of the realised `a1`, `a2`, `a3` and output
/// mix: the state-space form of [`FilterState::tick`].
impl From<Coefficients> for Biquad {
    fn from(c: Coefficients) -> Self {
        let m11 = 2.0 * c.a1 - 1.0;
        let m12 = -2.0 * c.a2;
        let m21 = 2.0 * c.a2;
        let m22 = 1.0 - 2.0 * c.a3;
        let b1 = 2.0 * c.a2;
        let b2 = 2.0 * c.a3;
        let c1 = c.mix[1] * c.a1 + c.mix[2] * c.a2;
        let c2 = -c.mix[1] * c.a2 + c.mix[2] * (1.0 - c.a3);
        let d = c.mix[0] + c.mix[1] * c.a2 + c.mix[2] * c.a3;
        let trace = m11 + m22;
        let determinant = m11 * m22 - m12 * m21;
        Self {
            b: [
                d,
                -d * trace + c1 * b1 + c2 * b2,
                d * determinant + c1 * (m12 * b2 - m22 * b1) + c2 * (m21 * b1 - m11 * b2),
            ],
            a: [1.0, -trace, determinant],
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FilterState {
    ic1: f64,
    ic2: f64,
}

impl Coefficients {
    /// One step of the section from the state `[ic1, ic2]`: the new state
    /// before its flush, and the output. These are the operations of
    /// [`FilterState::tick`], in its order; `tick` keeps its own copy, as
    /// its callers compile best with it.
    #[inline]
    fn step(&self, [ic1, ic2]: [f64; 2], input: f64) -> ([f64; 2], f64) {
        let v3 = input - ic2;
        let v1 = self.a1 * ic1 + self.a2 * v3;
        let v2 = ic2 + self.a2 * ic1 + self.a3 * v3;
        let state = [2.0 * v1 - ic1, 2.0 * v2 - ic2];
        (
            state,
            self.mix[0] * input + self.mix[1] * v1 + self.mix[2] * v2,
        )
    }
}

impl FilterState {
    pub(crate) fn tick(&mut self, input: f64, coefficients: Coefficients) -> f64 {
        let v3 = input - self.ic2;
        let v1 = coefficients.a1 * self.ic1 + coefficients.a2 * v3;
        let v2 = self.ic2 + coefficients.a2 * self.ic1 + coefficients.a3 * v3;
        self.ic1 = flush_state(2.0 * v1 - self.ic1);
        self.ic2 = flush_state(2.0 * v2 - self.ic2);
        coefficients.mix[0] * input + coefficients.mix[1] * v1 + coefficients.mix[2] * v2
    }

    /// [`Self::tick`] with the state flush as a branch, taken only when it
    /// changes a state. Its compare stays off the state recurrence, so a
    /// lone filter, whose recurrence sets the pace, runs faster; where many
    /// filters run side by side, the select of `tick` costs less.
    #[inline]
    pub(crate) fn tick_lone(&mut self, input: f64, coefficients: Coefficients) -> f64 {
        let (mut state, output) = coefficients.step([self.ic1, self.ic2], input);
        if flush_changes(state[0]) | flush_changes(state[1]) {
            state = flush_states(state);
        }
        [self.ic1, self.ic2] = state;
        output
    }
}

/// True when [`flush_state`] changes the bits of `value`: a magnitude
/// below the floor, other than `+0.0`. With the sign bit rotated to the
/// bottom, `+0.0` is 0, `-0.0` is 1, and a magnitude orders as its bits.
#[inline]
fn flush_changes(value: f64) -> bool {
    let floor = f64::from(SUBNORMAL_FLOOR).to_bits() << 1;
    value.to_bits().rotate_left(1).wrapping_sub(1) < floor - 1
}

/// [`flush_state`] of each value: the cold path of a state flush. It takes
/// and returns values, so the hot path keeps its state in registers.
#[cold]
#[inline(never)]
fn flush_states(values: [f64; 2]) -> [f64; 2] {
    values.map(flush_state)
}

pub(crate) fn flush_state(value: f64) -> f64 {
    if value.abs() < f64::from(SUBNORMAL_FLOOR) {
        0.0
    } else {
        value
    }
}

/// `K` filters side by side as a structure of arrays, so that they share SIMD
/// registers. Each step ticks every lane once, on an input of its own. In a
/// plain series each filter waits for the one before it. Here the caller
/// feeds a lane with the output that the lane before it gave in the last
/// step: then no lane waits, and lane `k` of a series runs `k` frames late.
///
/// A lane also runs in the steps before its first frame and after its last
/// one. So the caller sets the state of a lane right before its first frame
/// and takes it right after its last. In between, the lane does the
/// operations of [`FilterState::tick`], with the same bits.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FilterLanes<const K: usize> {
    a1: [f64; K],
    a2: [f64; K],
    a3: [f64; K],
    mix: [[f64; K]; 3],
    ic1: [f64; K],
    ic2: [f64; K],
}

impl<const K: usize> FilterLanes<K> {
    pub(crate) fn new(coefficients: [Coefficients; K]) -> Self {
        Self {
            a1: coefficients.map(|c| c.a1),
            a2: coefficients.map(|c| c.a2),
            a3: coefficients.map(|c| c.a3),
            mix: std::array::from_fn(|m| coefficients.map(|c| c.mix[m])),
            ic1: [0.0; K],
            ic2: [0.0; K],
        }
    }

    pub(crate) fn set_state(&mut self, lane: usize, state: FilterState) {
        self.ic1[lane] = state.ic1;
        self.ic2[lane] = state.ic2;
    }

    pub(crate) fn state(&self, lane: usize) -> FilterState {
        FilterState {
            ic1: self.ic1[lane],
            ic2: self.ic2[lane],
        }
    }

    /// Ticks every lane and returns the outputs.
    #[inline]
    pub(crate) fn tick(&mut self, input: &[f64; K]) -> [f64; K] {
        // One operation of all lanes after the other, as a SIMD unit runs
        // them.
        let (ic1, ic2) = (self.ic1, self.ic2);
        let v3 = std::array::from_fn::<f64, K, _>(|k| input[k] - ic2[k]);
        let v1 = std::array::from_fn::<f64, K, _>(|k| self.a1[k] * ic1[k] + self.a2[k] * v3[k]);
        let v2 =
            std::array::from_fn::<f64, K, _>(|k| ic2[k] + self.a2[k] * ic1[k] + self.a3[k] * v3[k]);
        let [m0, m1, m2] = &self.mix;
        let output =
            std::array::from_fn::<f64, K, _>(|k| m0[k] * input[k] + m1[k] * v1[k] + m2[k] * v2[k]);
        self.ic1 = std::array::from_fn::<f64, K, _>(|k| flush_state(2.0 * v1[k] - ic1[k]));
        self.ic2 = std::array::from_fn::<f64, K, _>(|k| flush_state(2.0 * v2[k] - ic2[k]));
        output
    }
}

/// One section of [`run_series`]: a TPT SVF, its state per channel, and
/// the weight that the output stage takes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SeriesSection {
    pub(crate) coefficients: Coefficients,
    pub(crate) weight: f64,
    pub(crate) state: [FilterState; 2],
}

impl SeriesSection {
    /// A section with zero coefficients and state.
    pub(crate) const IDLE: Self = Self {
        coefficients: Coefficients {
            a1: 0.0,
            a2: 0.0,
            a3: 0.0,
            mix: [0.0; 3],
        },
        weight: 0.0,
        state: [FilterState { ic1: 0.0, ic2: 0.0 }; 2],
    };
}

/// Runs `sections` (at most `N`, in series order) over a mono or stereo
/// block, in place. A section maps its input `x` to `stage(x, wet,
/// weight)` of its filter output `wet`, rounded to binary32 and flushed;
/// the next section takes that sample. Each section holds its state in and
/// out.
///
/// Step `n` runs section `k` on frame `n - SKEW * k`, so no section waits
/// for another: the sections overlap their recurrences instead of running
/// one after the other, and their lanes share SIMD registers. The skew
/// gives a section output `SKEW` steps to reach the next section. Each
/// frame still passes the sections in order, and each section takes its
/// frames in order with the operations of [`FilterState::tick`], so each
/// sample has the bits of the plain series. In the lanes the state flush
/// is a select: a branch would serve two lanes. One section runs alone,
/// with [`FilterState::tick_lone`].
#[allow(
    clippy::cast_possible_truncation,
    reason = "audio is f32; recursive state stays f64"
)]
pub(crate) fn run_series<const N: usize>(
    sections: &mut [SeriesSection],
    channels: &mut [&mut [f32]],
    stage: impl Fn(f64, f64, f64) -> f64,
) {
    if let [section] = sections {
        // One section has no series to overlap. A plain loop keeps its
        // state in registers, and its recurrence sets the pace.
        let sample = |state: &mut FilterState, input: &mut f32| {
            let x = f64::from(*input);
            let wet = state.tick_lone(x, section.coefficients);
            *input = flush_subnormal(stage(x, wet, section.weight) as f32);
        };
        let [mut left_state, mut right_state] = section.state;
        match channels {
            [left, right] => {
                for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                    sample(&mut left_state, l);
                    sample(&mut right_state, r);
                }
            }
            [mono, ..] => mono.iter_mut().for_each(|x| sample(&mut left_state, x)),
            [] => {}
        }
        section.state = [left_state, right_state];
        return;
    }
    match channels {
        [left, right] => series_lanes::<N, 2>(sections, [left, right], stage, |_, _| {}),
        [mono, ..] => series_lanes::<N, 1>(sections, [mono], stage, |_, _| {}),
        [] => {}
    }
}

/// [`run_series`] of `sections` whose coefficients move: `design(k, frame)`
/// gives the coefficients of section `k` from that frame of the block on, or
/// `None` where they stay.
pub(crate) fn run_series_moving<const N: usize>(
    sections: &mut [SeriesSection],
    channels: &mut [&mut [f32]],
    stage: impl Fn(f64, f64, f64) -> f64,
    design: impl Fn(usize, usize) -> Option<Coefficients>,
) {
    let count = sections.len().min(N);
    let frames = channels.iter().map(|channel| channel.len()).min();
    let frames = frames.unwrap_or(0);
    // The sections that run in `step`, each with its frame.
    let running = |step: usize| {
        let first = (step + 1).saturating_sub(frames).div_ceil(SKEW);
        (first..count.min(step / SKEW + 1)).map(move |k| (k, step - SKEW * k))
    };
    match channels {
        [left, right] => series_lanes::<N, 2>(sections, [left, right], stage, |step, lanes| {
            for (k, frame) in running(step) {
                if let Some(coefficients) = design(k, frame) {
                    lanes.set_coefficients::<2>(k, 0, coefficients);
                    lanes.set_coefficients::<2>(k, 1, coefficients);
                }
            }
        }),
        [mono, ..] => series_lanes::<N, 1>(sections, [mono], stage, |step, lanes| {
            for (k, frame) in running(step) {
                if let Some(coefficients) = design(k, frame) {
                    lanes.set_coefficients::<1>(k, 0, coefficients);
                }
            }
        }),
        [] => {}
    }
}

/// A coefficient change of one section of [`series_lanes`]: the section
/// has `coefficients` from frame `frame` of its block on.
#[derive(Clone, Copy, Debug)]
struct Change {
    frame: usize,
    coefficients: Coefficients,
}

impl Change {
    const NONE: Self = Self {
        frame: 0,
        coefficients: SeriesSection::IDLE.coefficients,
    };
}

/// The coefficient changes of the sections of [`series_lanes`], in frame
/// order per section, and the next change of each. Change `i` of section
/// `k` runs in step `frame + SKEW * k`, before the section runs that frame.
struct Changes<const N: usize> {
    lists: [[Change; MAX_CHANGES]; N],
    counts: [usize; N],
    next: [usize; N],
    /// The step of the next change of any section: most steps have none,
    /// and the lanes loop tests only this.
    step: Option<usize>,
}

impl<const N: usize> Changes<N> {
    const NONE: Self = Self {
        lists: [[Change::NONE; MAX_CHANGES]; N],
        counts: [0; N],
        next: [0; N],
        step: None,
    };

    /// Adds a change of section `k`, after its others. Returns false
    /// when the list of the section is full.
    fn push(&mut self, k: usize, change: Change) -> bool {
        let Some(slot) = self.lists[k].get_mut(self.counts[k]) else {
            return false;
        };
        *slot = change;
        self.counts[k] += 1;
        // A later change of a section comes after its next one.
        let step = change.frame + SKEW * k;
        self.step = Some(self.step.map_or(step, |next| next.min(step)));
        true
    }

    /// The next change of section `k`.
    fn next_of(&self, k: usize) -> Option<&Change> {
        self.lists[k][..self.counts[k]].get(self.next[k])
    }

    fn next_step(&self) -> Option<usize> {
        (0..N)
            .filter_map(|k| Some(self.next_of(k)?.frame + SKEW * k))
            .min()
    }

    /// Applies the changes of step `step` to `lanes`.
    fn apply<const C: usize>(&mut self, step: usize, lanes: &mut Lanes<N>) {
        if self.step != Some(step) {
            return;
        }
        for k in 0..N {
            if let Some(&change) = self.next_of(k)
                && change.frame + SKEW * k == step
            {
                for c in 0..C {
                    lanes.set_coefficients::<C>(k, c, change.coefficients);
                }
                self.next[k] += 1;
            }
        }
        self.step = self.next_step();
    }
}

/// The skew of [`run_series`]: section `k` runs frame `n - SKEW * k` in
/// step `n`. [`Lanes::outputs`] holds `SKEW + 1` steps.
const SKEW: usize = 2;

/// Two lanes of [`Lanes`], aligned so that one load fills one SIMD
/// register.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct Pair([f64; 2]);

/// The lanes of [`run_series`] as a structure of arrays: pair `p` of each
/// field fills one SIMD register. A lane is one channel of one section:
/// stereo pairs the two channels of section `p`, mono pairs sections `2 p`
/// and `2 p + 1`.
struct Lanes<const N: usize> {
    a1: [Pair; N],
    a2: [Pair; N],
    a3: [Pair; N],
    mix: [[Pair; N]; 3],
    weight: [Pair; N],
    ic1: [Pair; N],
    ic2: [Pair; N],
    /// The lane outputs of the last steps: step `n` writes `n % (SKEW + 1)`.
    outputs: [[Pair; N]; SKEW + 1],
}

impl<const N: usize> Lanes<N> {
    const IDLE: Self = Self {
        a1: [Pair([0.0; 2]); N],
        a2: [Pair([0.0; 2]); N],
        a3: [Pair([0.0; 2]); N],
        mix: [[Pair([0.0; 2]); N]; 3],
        weight: [Pair([0.0; 2]); N],
        ic1: [Pair([0.0; 2]); N],
        ic2: [Pair([0.0; 2]); N],
        outputs: [[Pair([0.0; 2]); N]; SKEW + 1],
    };

    /// The pair and lane of channel `c` of section `k`.
    const fn lane<const C: usize>(k: usize, c: usize) -> (usize, usize) {
        if C == 2 { (k, c) } else { (k / 2, k % 2) }
    }

    /// Sets channel `c` of section `k` to `section`.
    fn set<const C: usize>(&mut self, k: usize, c: usize, section: &SeriesSection) {
        let (p, h) = Self::lane::<C>(k, c);
        self.set_coefficients::<C>(k, c, section.coefficients);
        self.weight[p].0[h] = section.weight;
        self.ic1[p].0[h] = section.state[c].ic1;
        self.ic2[p].0[h] = section.state[c].ic2;
    }

    /// Sets the coefficients of channel `c` of section `k`.
    fn set_coefficients<const C: usize>(&mut self, k: usize, c: usize, coefficients: Coefficients) {
        let (p, h) = Self::lane::<C>(k, c);
        self.a1[p].0[h] = coefficients.a1;
        self.a2[p].0[h] = coefficients.a2;
        self.a3[p].0[h] = coefficients.a3;
        for (mix, value) in self.mix.iter_mut().zip(coefficients.mix) {
            mix[p].0[h] = value;
        }
    }

    /// The state of channel `c` of section `k`.
    fn state<const C: usize>(&self, k: usize, c: usize) -> FilterState {
        let (p, h) = Self::lane::<C>(k, c);
        FilterState {
            ic1: self.ic1[p].0[h],
            ic2: self.ic2[p].0[h],
        }
    }

    /// Step `step` of `pairs`. The first section takes `input`; any other
    /// takes the output of the section before it from step `step - SKEW`.
    /// The two lanes of a pair do the same operations, so they share SIMD
    /// registers.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; recursive state stays f64"
    )]
    #[allow(
        clippy::inline_always,
        reason = "two loops call it, the settled and the moving one; out of line, the settled one slows down by 4 %"
    )]
    #[inline(always)]
    fn run<const C: usize>(
        &mut self,
        pairs: Range<usize>,
        step: usize,
        input: [f64; 2],
        stage: &impl Fn(f64, f64, f64) -> f64,
    ) {
        let Self {
            a1,
            a2,
            a3,
            mix: [m0, m1, m2],
            weight,
            ic1,
            ic2,
            outputs: [b0, b1, b2],
        } = self;
        let (earlier, outputs) = match step % (SKEW + 1) {
            0 => (&*b1, b0),
            1 => (&*b2, b1),
            _ => (&*b0, b2),
        };
        // `Coefficients::step`, then the stage, for both lanes at once, one
        // operation at a time: as two calls, one per lane, it is slower.
        let mut run_pair = |p: usize, x: [f64; 2]| {
            let ([a1, a2, a3], [m0, m1, m2]) =
                ([a1[p].0, a2[p].0, a3[p].0], [m0[p].0, m1[p].0, m2[p].0]);
            let (weight, [s1, s2]) = (weight[p].0, [ic1[p].0, ic2[p].0]);
            let v3 = [x[0] - s2[0], x[1] - s2[1]];
            let v1 = [a1[0] * s1[0] + a2[0] * v3[0], a1[1] * s1[1] + a2[1] * v3[1]];
            let v2 = [
                s2[0] + a2[0] * s1[0] + a3[0] * v3[0],
                s2[1] + a2[1] * s1[1] + a3[1] * v3[1],
            ];
            let wet = [
                m0[0] * x[0] + m1[0] * v1[0] + m2[0] * v2[0],
                m0[1] * x[1] + m1[1] * v1[1] + m2[1] * v2[1],
            ];
            let y = [
                flush_subnormal(stage(x[0], wet[0], weight[0]) as f32),
                flush_subnormal(stage(x[1], wet[1], weight[1]) as f32),
            ];
            ic1[p] = Pair([
                flush_state(2.0 * v1[0] - s1[0]),
                flush_state(2.0 * v1[1] - s1[1]),
            ]);
            ic2[p] = Pair([
                flush_state(2.0 * v2[0] - s2[0]),
                flush_state(2.0 * v2[1] - s2[1]),
            ]);
            outputs[p] = Pair(y.map(f64::from));
        };
        if pairs.start == 0 {
            let x = if C == 2 {
                input
            } else {
                [input[0], earlier[0].0[0]]
            };
            run_pair(0, x);
        }
        for p in pairs.start.max(1)..pairs.end {
            let x = if C == 2 {
                earlier[p - 1].0
            } else {
                [earlier[p - 1].0[1], earlier[p].0[0]]
            };
            run_pair(p, x);
        }
    }
}

/// The lanes of [`run_series`]. `changes` runs at the start of each step,
/// after the newest section is set and before the lanes run: it may
/// change the coefficients of a section from the frame that the section
/// runs in that step.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a lane output is a binary32 value"
)]
fn series_lanes<const N: usize, const C: usize>(
    sections: &mut [SeriesSection],
    channels: [&mut [f32]; C],
    stage: impl Fn(f64, f64, f64) -> f64,
    mut changes: impl FnMut(usize, &mut Lanes<N>),
) {
    let frames = channels
        .iter()
        .map(|channel| channel.len())
        .min()
        .unwrap_or(0);
    let mut channels = channels.map(|channel| &mut channel[..frames]);
    let count = sections.len().min(N);
    let Some(last) = count.checked_sub(1).filter(|_| frames > 0) else {
        return;
    };
    let sections = &mut sections[..count];
    let pair = |k: usize| Lanes::<N>::lane::<C>(k, 0).0;
    // A lane past the last section keeps zero coefficients and is never
    // read.
    let mut lanes = Lanes::<N>::IDLE;
    let (last_pair, last_lane) = Lanes::<N>::lane::<C>(last, 0);
    // The steps in which every section runs, none starts and none ends.
    let steady = SKEW * last + 1..frames - 1;
    for step in 0..frames + SKEW * last {
        if steady.contains(&step) {
            changes(step, &mut lanes);
            let mut input = [0.0; 2];
            for (value, channel) in input.iter_mut().zip(&channels) {
                *value = f64::from(channel[step]);
            }
            lanes.run::<C>(0..last_pair + 1, step, input, &stage);
            let output = lanes.outputs[step % (SKEW + 1)][last_pair].0;
            for (c, channel) in channels.iter_mut().enumerate() {
                channel[step - SKEW * last] = output[last_lane + c] as f32;
            }
            continue;
        }
        // Section `k` runs frame 0 in step `SKEW * k` and its last frame
        // `frames - 1` steps later. A pair runs while one of its sections
        // runs, so a lane can run outside the steps of its section, on any
        // input: its state is set before its first frame and saved after
        // its last.
        let first = (step + 1).saturating_sub(frames).div_ceil(SKEW);
        let newest = step / SKEW;
        if step % SKEW == 0
            && let Some(section) = sections.get(newest)
        {
            for c in 0..C {
                lanes.set::<C>(newest, c, section);
            }
        }
        changes(step, &mut lanes);
        let mut input = [0.0; 2];
        for (value, channel) in input.iter_mut().zip(&channels) {
            *value = channel.get(step).map_or(0.0, |&sample| f64::from(sample));
        }
        lanes.run::<C>(pair(first)..pair(newest.min(last)) + 1, step, input, &stage);
        if let Some(done) = (step + 1).checked_sub(frames).filter(|d| d % SKEW == 0)
            && let Some(section) = sections.get_mut(done / SKEW)
        {
            for (c, state) in section.state.iter_mut().enumerate().take(C) {
                *state = lanes.state::<C>(done / SKEW, c);
            }
        }
        if let Some(frame) = step.checked_sub(SKEW * last) {
            let output = lanes.outputs[step % (SKEW + 1)][last_pair].0;
            for (c, channel) in channels.iter_mut().enumerate() {
                channel[frame] = output[last_lane + c] as f32;
            }
        }
    }
}

/// The last result of a pure function of one `f32`. A call with the same
/// input bits returns it, which has the bits of a new call. An instance
/// caches one function only.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cached<T> {
    input: u32,
    output: T,
}

impl<T: Copy> Cached<T> {
    pub(crate) fn new(input: f32, f: impl FnOnce(f32) -> T) -> Self {
        Self {
            input: input.to_bits(),
            output: f(input),
        }
    }

    /// `f(input)`.
    #[inline]
    pub(crate) fn get(&mut self, input: f32, f: impl FnOnce(f32) -> T) -> T {
        if input.to_bits() != self.input {
            *self = Self::new(input, f);
        }
        self.output
    }
}

/// The amplitude `A` of a band gain, and its square root.
fn amplitude(gain_db: f32) -> [f64; 2] {
    let a = 10.0_f64.powf(f64::from(gain_db) / 40.0);
    [a, a.sqrt()]
}

pub(crate) fn tangent(freq_hz: f32, rate_hz: f64) -> f64 {
    let frequency = f64::from(freq_hz).min(0.49 * rate_hz);
    (PI * frequency / rate_hz).tan()
}

/// The coefficient design interval of a moving design ramp, in frames.
const CONTROL_FRAMES: u32 = 16;

/// Steps a design countdown for a frame. `moving` is true when a design
/// smoother moved at the start of the frame; `settled` is true when all
/// design smoothers have settled after the frame's tick. Returns true when
/// the frame designs new coefficients: on a countdown of zero (the first
/// frame of a ramp, then every 16th frame) and on the final ramp frame.
fn control_tick(countdown: &mut u32, moving: bool, settled: bool) -> bool {
    if !moving {
        return false;
    }
    if *countdown == 0 || settled {
        *countdown = CONTROL_FRAMES - 1;
        true
    } else {
        *countdown -= 1;
        false
    }
}

/// The frames of a moving block that [`Band::run_joint`] runs at once.
const SEGMENT: usize = 64;

/// The most designs of one band in a segment: one every
/// [`CONTROL_FRAMES`], and the last frame of a ramp.
const MAX_CHANGES: usize = SEGMENT / CONTROL_FRAMES as usize + 1;

/// One parametric band with `S` shapes: the first `S` of
/// [`Shape::WITH_CUTS`].
#[derive(Clone, Debug)]
struct Band<const S: usize> {
    rate_hz: f64,
    frequency: Smoother,
    gain: Smoother,
    q: Smoother,
    shape_mix: [Smoother; S],
    enabled: Smoother,
    coefficients: Coefficients,
    /// Frames to the next coefficient design while a design ramp runs.
    control_countdown: u32,
    /// The design inputs that a ramp of one parameter leaves unchanged.
    cached_tangent: Cached<f64>,
    cached_amplitude: Cached<[f64; 2]>,
    state: [FilterState; 2],
}

impl<const S: usize> Band<S> {
    const SHAPES: [Shape; S] = {
        let mut shapes = [Shape::Bell; S];
        let mut index = 0;
        while index < S {
            shapes[index] = Shape::WITH_CUTS[index];
            index += 1;
        }
        shapes
    };

    /// The shape of choice `value`; Bell for a value that names none.
    #[allow(clippy::float_cmp, reason = "a choice value is a whole number")]
    fn shape(value: f32) -> Shape {
        Self::SHAPES
            .into_iter()
            .zip(0_u8..)
            .find_map(|(shape, index)| (f32::from(index) == value).then_some(shape))
            .unwrap_or(Shape::Bell)
    }

    fn new(rate: SampleRate, params: &[ParamDesc]) -> Self {
        let rate_hz = f64::from(rate.hz());
        let shape = Self::shape(params[0].default);
        let frequency = params[1].default;
        let gain = params[2].default;
        let q = params[3].default;
        let cached_tangent = Cached::new(frequency, |frequency| tangent(frequency, rate_hz));
        let cached_amplitude = Cached::new(gain, amplitude);
        let [a, sqrt_a] = cached_amplitude.output;
        Self {
            rate_hz,
            frequency: Smoother::new(frequency, rate, PARAM_RAMP_MS),
            gain: Smoother::new(gain, rate, PARAM_RAMP_MS),
            q: Smoother::new(q, rate, PARAM_RAMP_MS),
            shape_mix: Self::SHAPES.map(|candidate| {
                Smoother::new(
                    if candidate == shape { 1.0 } else { 0.0 },
                    rate,
                    PARAM_RAMP_MS,
                )
            }),
            enabled: Smoother::new(params[4].default, rate, PARAM_RAMP_MS),
            coefficients: Design::band(shape, cached_tangent.output, a, sqrt_a, f64::from(q))
                .into(),
            control_countdown: 0,
            cached_tangent,
            cached_amplitude,
            state: [FilterState::default(); 2],
        }
    }

    fn set_param(&mut self, id: u16, value: f32) {
        match id {
            1 => {
                let shape = Self::shape(value);
                for (mix, candidate) in self.shape_mix.iter_mut().zip(Self::SHAPES) {
                    mix.set_target(if shape == candidate { 1.0 } else { 0.0 });
                }
            }
            2 => self.frequency.set_target(value),
            3 => self.gain.set_target(value),
            4 => self.q.set_target(value),
            5 => {
                self.enabled.set_target(value);
                return;
            }
            _ => return,
        }
        // A design ramp starts or restarts: its first frame designs.
        self.control_countdown = 0;
    }

    fn update_coefficients(&mut self) {
        let weights = self
            .shape_mix
            .map(|mix| f64::from(mix.value().clamp(0.0, 1.0)));
        let total: f64 = weights.iter().sum();
        let rate_hz = self.rate_hz;
        let tangent = self
            .cached_tangent
            .get(self.frequency.value(), |f| tangent(f, rate_hz));
        let [a, sqrt_a] = self.cached_amplitude.get(self.gain.value(), amplitude);
        let q = f64::from(self.q.value());
        let mut design = Design {
            g: 0.0,
            k: 0.0,
            mix: [0.0; 3],
        };
        let mut cuts = false;
        for (shape, weight) in Self::SHAPES.into_iter().zip(weights) {
            if weight <= 0.0 {
                continue;
            }
            cuts |= shape.is_cut();
            let weight = weight / total;
            let component = Design::band(shape, tangent, a, sqrt_a, q);
            design.g += weight * component.g;
            design.k += weight * component.k;
            for (sum, value) in design.mix.iter_mut().zip(component.mix) {
                *sum += weight * value;
            }
        }
        // A zero-gain band is exactly dry, including during a shape change
        // between band shapes. A cut is not dry at 0 dB.
        if self.gain.value() == 0.0 && !cuts {
            design.mix = [1.0, 0.0, 0.0];
        }
        self.coefficients = design.into();
    }

    /// Ticks every smoother for the first frame of a run. Returns true
    /// when the frame designs on the control grid of [`control_tick`]:
    /// the caller then runs [`Self::update_coefficients`], before
    /// [`Self::run_plain`].
    fn first_frame(&mut self) -> bool {
        let moving = !self.design_is_settled();
        self.frequency.tick();
        self.gain.tick();
        self.q.tick();
        for mix in &mut self.shape_mix {
            mix.tick();
        }
        self.enabled.tick();
        let settled = self.design_is_settled();
        control_tick(&mut self.control_countdown, moving, settled)
    }

    /// Advances the band over the rest of a run of at most `weights.len()`
    /// frames, after [`Self::first_frame`]. Returns the length of the run,
    /// with the enable weight of each frame in `weights`. The other frames
    /// of the run are those before the next design frame on the countdown
    /// and before the next frame that settles a smoother. They only tick
    /// the smoothers, so the coefficients and [`Self::is_dry`] hold for the
    /// whole run: `is_dry` reads values only of settled smoothers.
    fn run_plain(&mut self, weights: &mut [f64]) -> usize {
        let settled = self.design_is_settled();
        let mut plain = weights.len() - 1;
        if !settled {
            plain = plain.min(self.control_countdown as usize);
        }
        // The plain frames tick copies of the smoothers, which keep each
        // ramp in registers, out of memory. A tick leaves a settled
        // smoother unchanged, so only the others tick: each its own
        // frames, in order. The copies are scalars, not arrays: a wide
        // copy of fields that `first_frame` has just stored would wait for
        // those stores.
        let mut settles = false;
        let mut tick = |ramp: &Smoother| {
            let mut ramp = *ramp;
            if !ramp.is_settled() {
                for _ in 0..plain {
                    ramp.tick();
                }
                settles |= ramp.is_settled();
            }
            ramp
        };
        let frequency = tick(&self.frequency);
        let gain = tick(&self.gain);
        let q = tick(&self.q);
        // The shapes move only after a shape change.
        let shapes_move = !self.shape_mix.iter().all(Smoother::is_settled);
        let shapes = shapes_move.then(|| self.shape_mix.each_ref().map(&mut tick));
        let mut enabled = self.enabled;
        weights[0] = f64::from(enabled.value().clamp(0.0, 1.0));
        if enabled.is_settled() {
            let weight = weights[0];
            weights[1..=plain].fill(weight);
        } else {
            for weight in &mut weights[1..=plain] {
                *weight = f64::from(enabled.tick().clamp(0.0, 1.0));
            }
            settles |= enabled.is_settled();
        }
        if settles {
            return self.run_to_ramp_end(weights);
        }
        (self.frequency, self.gain, self.q, self.enabled) = (frequency, gain, q, enabled);
        if let Some(shapes) = shapes {
            self.shape_mix = shapes;
        }
        if !settled {
            // `plain` is at most the countdown: no frame of the run designs.
            self.control_countdown -= u32::try_from(plain).unwrap_or(0);
        }
        plain + 1
    }

    /// [`Self::run_plain`] of a run in which a smoother settles: the run ends
    /// before that frame, which then starts the next one. Out of line, once
    /// per ramp end, so that the other runs do not pay for the search.
    #[cold]
    #[inline(never)]
    fn run_to_ramp_end(&mut self, weights: &mut [f64]) -> usize {
        let ramps = [&self.frequency, &self.gain, &self.q, &self.enabled];
        let before = (ramps.into_iter().chain(&self.shape_mix))
            .filter_map(Smoother::frames_before_settling)
            .min()
            .unwrap_or(0);
        self.run_plain(&mut weights[..=before as usize])
    }

    /// True when no design smoother (shape, frequency, gain, Q) moves.
    fn design_is_settled(&self) -> bool {
        self.frequency.is_settled()
            && self.gain.is_settled()
            && self.q.is_settled()
            && self.shape_mix.iter().all(Smoother::is_settled)
    }

    /// True when no smoother of the band moves. A frame then changes
    /// neither the smoothed values nor the coefficients.
    fn is_settled(&self) -> bool {
        self.design_is_settled() && self.enabled.is_settled()
    }

    /// True when any cut shape (high-pass or low-pass) is active or moving.
    /// A cut is not dry at 0 dB.
    fn has_cut(&self) -> bool {
        Self::SHAPES
            .into_iter()
            .zip(&self.shape_mix)
            .any(|(shape, mix)| shape.is_cut() && (mix.value() > 0.0 || !mix.is_settled()))
    }

    /// True when the band output is exactly its flushed input: the enable
    /// weight is settled at zero, or the gain is settled at zero with no
    /// cut shape active or moving. The recurrence then does not run and the
    /// state stays zero.
    fn is_dry(&self) -> bool {
        (self.enabled.is_settled() && self.enabled.value() <= 0.0)
            || (self.gain.is_settled() && self.gain.value() == 0.0 && !self.has_cut())
    }

    /// Runs settled `bands` in series over one block with [`run_series`].
    /// A dry band passes its flushed input and keeps a zero state. Every
    /// other band output is flushed already, so a dry band changes samples
    /// only before the first band that is not dry.
    fn run_settled<const N: usize>(bands: &mut [Self; N], channels: &mut [&mut [f32]]) {
        if bands.first().is_some_and(Self::is_dry) {
            for sample in channels.iter_mut().flat_map(|channel| channel.iter_mut()) {
                *sample = flush_subnormal(*sample);
            }
        }
        let mut sections = [SeriesSection::IDLE; N];
        let mut count = 0;
        for (section, band) in sections
            .iter_mut()
            .zip(bands.iter().filter(|b| !b.is_dry()))
        {
            *section = SeriesSection {
                coefficients: band.coefficients,
                weight: f64::from(band.enabled.value().clamp(0.0, 1.0)),
                state: band.state,
            };
            count += 1;
        }
        run_series::<N>(&mut sections[..count], channels, band_mix);
        for (band, section) in bands.iter_mut().filter(|b| !b.is_dry()).zip(sections) {
            band.state = section.state;
        }
    }

    /// Runs moving `bands` in series over one block, in segments of
    /// [`SEGMENT`] frames: jointly where [`Self::run_joint`] can, else band
    /// after band. Bands are independent, so either order gives each band
    /// its input samples in frame order.
    fn run_moving<const N: usize>(bands: &mut [Self; N], channels: &mut [&mut [f32]]) {
        let frames = channels.iter().map(|channel| channel.len()).min();
        for start in (0..frames.unwrap_or(0)).step_by(SEGMENT) {
            let mut segment = |channels: &mut [&mut [f32]]| {
                // One band has no series to overlap.
                if N == 1 || !Self::run_joint(bands, channels) {
                    for band in bands.iter_mut() {
                        band.run_alone(channels);
                    }
                }
            };
            let frames = start..frames.unwrap_or(0).min(start + SEGMENT);
            match channels {
                [left, right] => segment(&mut [&mut left[frames.clone()], &mut right[frames]]),
                [mono, ..] => segment(&mut [&mut mono[frames]]),
                [] => {}
            }
        }
    }

    /// Runs `bands` over one segment of at most [`SEGMENT`] frames as the
    /// sections of [`series_lanes`], each of which changes its coefficients
    /// on the design frames of its band. That needs, for every band, a
    /// settled enable weight and an [`Self::is_dry`] that holds for the
    /// segment. Within a block a band can turn dry, never back, so
    /// `is_dry` before and after the segment tells. Returns false, with
    /// the bands as they were, when that fails or, which the design grid
    /// prevents, a band designs more than [`MAX_CHANGES`] times.
    fn run_joint<const N: usize>(bands: &mut [Self; N], channels: &mut [&mut [f32]]) -> bool {
        if !bands.iter().all(|band| band.enabled.is_settled()) {
            return false;
        }
        let dry = bands.each_ref().map(Self::is_dry);
        let before = bands.clone();
        // The section of each band that is not dry.
        let mut section_of = [None; N];
        let mut count = 0;
        for (section, dry) in section_of.iter_mut().zip(dry) {
            if !dry {
                *section = Some(count);
                count += 1;
            }
        }
        let initial = bands.each_ref().map(|band| band.coefficients);
        let frames = channels
            .iter()
            .map(|channel| channel.len())
            .min()
            .unwrap_or(0);
        let mut changes = Changes::<N>::NONE;
        let fits = Self::advance(bands, &mut changes, section_of, frames);
        if !fits
            || bands
                .iter()
                .zip(dry)
                .any(|(band, dry)| band.is_dry() != dry)
        {
            *bands = before;
            return false;
        }
        if dry.first() == Some(&true) {
            for sample in channels.iter_mut().flat_map(|channel| channel.iter_mut()) {
                *sample = flush_subnormal(*sample);
            }
        }
        let mut sections = [SeriesSection::IDLE; N];
        for ((band, section), coefficients) in bands.iter_mut().zip(section_of).zip(initial) {
            match section {
                Some(k) => {
                    sections[k] = SeriesSection {
                        coefficients,
                        weight: f64::from(band.enabled.value().clamp(0.0, 1.0)),
                        state: band.state,
                    };
                }
                // A dry frame clears the state of its band.
                None => band.state = [FilterState::default(); 2],
            }
        }
        let sections = &mut sections[..count];
        match channels {
            [left, right] => {
                series_lanes::<N, 2>(sections, [left, right], band_mix, |step, lanes| {
                    changes.apply::<2>(step, lanes);
                });
            }
            [mono, ..] => series_lanes::<N, 1>(sections, [mono], band_mix, |step, lanes| {
                changes.apply::<1>(step, lanes);
            }),
            [] => {}
        }
        for (band, section) in bands.iter_mut().zip(section_of) {
            if let Some(k) = section {
                band.state = sections[k].state;
            }
        }
        true
    }

    /// Advances every band over `frames` frames, and adds the designs of
    /// each band with a section to `changes`. Returns false when a list of
    /// changes is full. One run of each band per round: the designs of a
    /// round run back to back, and they are independent, so their
    /// latencies overlap.
    fn advance<const N: usize>(
        bands: &mut [Self; N],
        changes: &mut Changes<N>,
        section_of: [Option<usize>; N],
        frames: usize,
    ) -> bool {
        let mut fits = true;
        let mut starts = [0; N];
        let mut weights = [0.0; CONTROL_FRAMES as usize];
        while starts.iter().any(|&start| start < frames) {
            let mut designs = [false; N];
            for ((band, start), designs) in bands.iter_mut().zip(starts).zip(&mut designs) {
                *designs = start < frames && band.first_frame();
            }
            for (band, designs) in bands.iter_mut().zip(designs) {
                if designs {
                    band.update_coefficients();
                }
            }
            let bands = bands.iter_mut().zip(&mut starts).zip(designs);
            for (((band, start), designs), section) in bands.zip(section_of) {
                if *start == frames {
                    continue;
                }
                if designs && let Some(k) = section {
                    let coefficients = band.coefficients;
                    let frame = *start;
                    fits &= changes.push(
                        k,
                        Change {
                            frame,
                            coefficients,
                        },
                    );
                }
                let limit = (frames - *start).min(weights.len());
                *start += band.run_plain(&mut weights[..limit]);
            }
        }
        fits
    }

    /// Runs the band alone over `channels`, run after run.
    fn run_alone(&mut self, channels: &mut [&mut [f32]]) {
        // The filter state stays in a local, out of memory, for the block.
        let mut states = self.state;
        let mut weights = [0.0; CONTROL_FRAMES as usize];
        let end = channels.iter().map(|channel| channel.len()).min();
        let end = end.unwrap_or(0);
        let mut start = 0;
        while start < end {
            let limit = (end - start).min(weights.len());
            if self.first_frame() {
                self.update_coefficients();
            }
            let run = self.run_plain(&mut weights[..limit]);
            let (frames, weights) = (start..start + run, &weights[..run]);
            start += run;
            if self.is_dry() {
                // The frame that makes the band dry clears its state.
                states = [FilterState::default(); 2];
                for channel in channels.iter_mut() {
                    let samples = channel[frames.clone()].iter_mut();
                    samples.for_each(|x| *x = flush_subnormal(*x));
                }
                continue;
            }
            let coefficients = self.coefficients;
            let [left_state, right_state] = &mut states;
            match channels {
                [left, right] => {
                    let samples = left[frames.clone()].iter_mut().zip(&mut right[frames]);
                    for ((l, r), &weight) in samples.zip(weights) {
                        *l = band_sample(left_state, coefficients, weight, *l);
                        *r = band_sample(right_state, coefficients, weight, *r);
                    }
                }
                [mono, ..] => {
                    for (x, &weight) in mono[frames].iter_mut().zip(weights) {
                        *x = band_sample(left_state, coefficients, weight, *x);
                    }
                }
                [] => {}
            }
        }
        self.state = states;
    }

    /// The settled response: the section mixed with the dry input by the
    /// enable weight, as in [`band_sample`].
    fn response(&self) -> ResponseBand {
        let enabled = f64::from(self.enabled.value().clamp(0.0, 1.0));
        ResponseBand {
            freq_hz: self.frequency.value(),
            sections: [Biquad::from(self.coefficients).wet(enabled), Biquad::UNITY],
        }
    }

    fn reset(&mut self) {
        self.state.fill(FilterState::default());
        self.control_countdown = 0;
        self.frequency.jump(self.frequency.target());
        self.gain.jump(self.gain.target());
        self.q.jump(self.q.target());
        self.enabled.jump(self.enabled.target());
        for mix in &mut self.shape_mix {
            mix.jump(mix.target());
        }
        self.update_coefficients();
    }
}

/// One band sample: the section output mixed with the dry input by the
/// enable weight, rounded to binary32 and flushed.
#[allow(
    clippy::cast_possible_truncation,
    reason = "audio is f32; recursive state stays f64"
)]
fn band_sample(
    state: &mut FilterState,
    coefficients: Coefficients,
    enabled: f64,
    input: f32,
) -> f32 {
    let dry = f64::from(input);
    let wet = state.tick_lone(dry, coefficients);
    flush_subnormal(band_mix(dry, wet, enabled) as f32)
}

/// The section output `wet` mixed with the dry input by the enable weight.
fn band_mix(dry: f64, wet: f64, enabled: f64) -> f64 {
    dry + enabled * (wet - dry)
}

// Concrete types keep the closed catalogue small. All band counts share the
// same sample order and the same parameter handling.
macro_rules! equalizer {
    ($name:ident, $doc:literal, $count:literal, $shapes:literal, $params:expr, $numbered:literal) => {
        #[doc = $doc]
        #[derive(Debug)]
        pub struct $name {
            bands: [Band<$shapes>; $count],
        }

        impl $name {
            /// Adds every band, in series order, to a settled response.
            pub(crate) fn add_response(&self, response: &mut Response) {
                for band in &self.bands {
                    response.push(band.response());
                }
            }
        }

        impl Kernel for $name {
            const PARAMS: &'static [ParamDesc] = $params;

            fn latency(_rate: SampleRate) -> u32 {
                0
            }

            fn new(config: &KernelConfig) -> Self {
                Self {
                    bands: std::array::from_fn(|index| {
                        Band::new(config.rate(), &Self::PARAMS[index * 5..(index + 1) * 5])
                    }),
                }
            }

            fn set_param(&mut self, id: ParamId, value: f32) {
                let (index, local_id) = if $numbered {
                    let number = usize::from(id.0 / 16);
                    if number == 0 {
                        return;
                    }
                    (number - 1, id.0 % 16)
                } else {
                    (0, id.0)
                };
                if let Some(band) = self.bands.get_mut(index) {
                    band.set_param(local_id, value);
                }
            }

            fn process(&mut self, channels: &mut [&mut [f32]]) {
                if self.bands.iter().all(Band::is_settled) {
                    Band::run_settled(&mut self.bands, channels);
                } else {
                    Band::run_moving(&mut self.bands, channels);
                }
            }

            fn reset(&mut self) {
                for band in &mut self.bands {
                    band.reset();
                }
            }
        }

        impl Batch for $name {
            fn is_ready(&mut self) -> bool {
                batch::is_ready(&self.bands)
            }

            fn run<const L: usize, const W: usize>(
                kernels: &mut [Option<&mut Self>],
                signals: &mut Signals<'_>,
            ) {
                batch::run_bands::<Self, $shapes, $count, L, W>(kernels, signals, |kernel| {
                    &mut kernel.bands
                });
            }
        }
    };
}

equalizer!(
    EqBand,
    "One bell, low-shelf or high-shelf EQ band.",
    1,
    3,
    lambda_catalogue::fx::eq::EQ_BAND_PARAMS,
    false
);

equalizer!(
    Eq4,
    "Four independent EQ bands in series, in band-number order.",
    4,
    3,
    lambda_catalogue::fx::eq::EQ4_PARAMS,
    true
);

equalizer!(
    Eq8,
    "Eight independent EQ bands in series, in band-number order.",
    8,
    3,
    lambda_catalogue::fx::eq::EQ8_PARAMS,
    true
);

equalizer!(
    Eq12,
    "Twelve independent EQ bands in series, in band-number order. Each band \
     is a bell, a shelf, or a 12 dB/oct high-pass or low-pass.",
    12,
    5,
    lambda_catalogue::fx::eq::EQ12_PARAMS,
    true
);

/// A Butterworth high-pass or low-pass filter, with 12 or 24 dB/octave slope.
#[derive(Debug)]
pub struct HpLp {
    rate_hz: f64,
    frequency: Smoother,
    low_pass_mix: Smoother,
    fourth_order_mix: Smoother,
    coefficients: [Coefficients; 2],
    /// Frames to the next coefficient design while a ramp runs.
    control_countdown: u32,
    state: [[FilterState; 2]; 2],
}

impl HpLp {
    /// Adds the settled response: the first section, then the second mixed
    /// in by the order weight, as in `process`.
    pub(crate) fn add_response(&self, response: &mut Response) {
        let fourth_order = f64::from(self.fourth_order_mix.value().clamp(0.0, 1.0));
        response.push(ResponseBand {
            freq_hz: self.frequency.value(),
            sections: [
                Biquad::from(self.coefficients[0]),
                Biquad::from(self.coefficients[1]).wet(fourth_order),
            ],
        });
    }

    fn update_coefficients(&mut self) {
        let g = tangent(self.frequency.value(), self.rate_hz);
        let low_pass = f64::from(self.low_pass_mix.value().clamp(0.0, 1.0));
        let fourth_order = f64::from(self.fourth_order_mix.value().clamp(0.0, 1.0));
        let first_k = SQRT_2 + fourth_order * (2.0 * (PI / 8.0).cos() - SQRT_2);
        self.coefficients = [
            Design::hp_lp(g, first_k, low_pass).into(),
            Design::hp_lp(g, 2.0 * (3.0 * PI / 8.0).cos(), low_pass).into(),
        ];
    }

    /// True when no smoother moves. Every `HpLp` smoother is a design smoother.
    fn is_settled(&self) -> bool {
        self.frequency.is_settled()
            && self.low_pass_mix.is_settled()
            && self.fourth_order_mix.is_settled()
    }

    /// True when the order weight is settled at zero (12 dB/oct). The
    /// second section is then silent: it does not run and its state stays
    /// zero, so a later order ramp starts it from zero.
    fn second_is_off(&self) -> bool {
        self.fourth_order_mix.is_settled() && self.fourth_order_mix.value() <= 0.0
    }

    /// Advances the filter over one run of at most `weights.len()` frames
    /// and returns its length, with the order weight of each frame in
    /// `weights`. As in `Band::run_plain`, the first frame may design and
    /// the others, before the next design frame and the next frame that
    /// settles a smoother, only tick. So the coefficients and
    /// [`Self::second_is_off`] hold for the whole run.
    fn run(&mut self, weights: &mut [f64]) -> usize {
        let moving = !self.is_settled();
        self.frequency.tick();
        self.low_pass_mix.tick();
        weights[0] = f64::from(self.fourth_order_mix.tick().clamp(0.0, 1.0));
        let settled = self.is_settled();
        if control_tick(&mut self.control_countdown, moving, settled) {
            self.update_coefficients();
        }
        if self.is_settled() {
            // No smoother moves: every other frame of the run is the same.
            let weight = weights[0];
            weights.fill(weight);
            return weights.len();
        }
        let plain = (weights.len() - 1).min(self.control_countdown as usize);
        // Copies keep the ramps in registers, out of memory.
        let mut ramps = [self.frequency, self.low_pass_mix, self.fourth_order_mix];
        let settled = ramps.map(|ramp| ramp.is_settled());
        for weight in &mut weights[1..=plain] {
            let [frequency, low_pass, fourth_order] = &mut ramps;
            frequency.tick();
            low_pass.tick();
            *weight = f64::from(fourth_order.tick().clamp(0.0, 1.0));
        }
        if ramps.map(|ramp| ramp.is_settled()) != settled {
            // A smoother settles in the run: back to a run of one frame.
            return 1;
        }
        [self.frequency, self.low_pass_mix, self.fourth_order_mix] = ramps;
        // `plain` is at most the countdown: no frame of the run designs.
        self.control_countdown -= u32::try_from(plain).unwrap_or(0);
        plain + 1
    }
}

impl Kernel for HpLp {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::eq::HP_LP_PARAMS;

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let rate_hz = f64::from(rate.hz());
        let low_pass = Self::PARAMS[0].default;
        let fourth_order = Self::PARAMS[1].default;
        let frequency = Self::PARAMS[2].default;
        let g = tangent(frequency, rate_hz);
        let first_k = SQRT_2 + f64::from(fourth_order) * (2.0 * (PI / 8.0).cos() - SQRT_2);
        Self {
            rate_hz,
            frequency: Smoother::new(frequency, rate, PARAM_RAMP_MS),
            low_pass_mix: Smoother::new(low_pass, rate, PARAM_RAMP_MS),
            fourth_order_mix: Smoother::new(fourth_order, rate, PARAM_RAMP_MS),
            coefficients: [
                Design::hp_lp(g, first_k, f64::from(low_pass)).into(),
                Design::hp_lp(g, 2.0 * (3.0 * PI / 8.0).cos(), f64::from(low_pass)).into(),
            ],
            control_countdown: 0,
            state: [[FilterState::default(); 2]; 2],
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.low_pass_mix.set_target(value),
            2 => self.fourth_order_mix.set_target(value),
            3 => self.frequency.set_target(value),
            _ => return,
        }
        // A ramp starts or restarts: its first frame designs.
        self.control_countdown = 0;
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; recursive state stays f64"
    )]
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        if self.is_settled() {
            // No frame of this block moves a smoother or the coefficients.
            let [first_c, second_c] = self.coefficients;
            if self.second_is_off() {
                // 12 dB/oct: only the first section runs. The second
                // section's state is already zero.
                let mut first = [SeriesSection {
                    coefficients: first_c,
                    weight: 0.0,
                    state: self.state[0],
                }];
                run_series::<1>(&mut first, channels, |_, wet, _| wet);
                self.state[0] = first[0].state;
                return;
            }
            let fourth_order = f64::from(self.fourth_order_mix.value().clamp(0.0, 1.0));
            let sample = |state: &mut [FilterState; 2], input: f32| {
                let first = state[0].tick_lone(f64::from(input), first_c);
                let second = state[1].tick_lone(first, second_c);
                flush_subnormal((first + fourth_order * (second - first)) as f32)
            };
            match channels {
                [left, right] => {
                    let [mut l_state, mut r_state] = [
                        [self.state[0][0], self.state[1][0]],
                        [self.state[0][1], self.state[1][1]],
                    ];
                    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                        *l = sample(&mut l_state, *l);
                        *r = sample(&mut r_state, *r);
                    }
                    self.state = [[l_state[0], r_state[0]], [l_state[1], r_state[1]]];
                }
                _ => {
                    for (index, channel) in channels.iter_mut().enumerate() {
                        let mut local = [self.state[0][index], self.state[1][index]];
                        for value in channel.iter_mut() {
                            *value = sample(&mut local, *value);
                        }
                        [self.state[0][index], self.state[1][index]] = local;
                    }
                }
            }
            return;
        }
        // The filter states stay in locals, out of memory, for the block:
        // the two sections of each channel.
        let mut states = [0, 1].map(|channel| [self.state[0][channel], self.state[1][channel]]);
        let mut weights = [0.0; CONTROL_FRAMES as usize];
        let frames = channels[0].len();
        let mut start = 0;
        while start < frames {
            let limit = (frames - start).min(weights.len());
            let length = self.run(&mut weights[..limit]);
            let (run, weights) = (start..start + length, &weights[..length]);
            start += length;
            let second_off = self.second_is_off();
            if second_off {
                // The frame that settles the order at 12 dB/oct clears the
                // second section.
                for state in &mut states {
                    state[1] = FilterState::default();
                }
            }
            let [first_c, second_c] = self.coefficients;
            let sample = |state: &mut [FilterState; 2], input: f32, fourth_order: f64| {
                let first = state[0].tick_lone(f64::from(input), first_c);
                let output = if second_off {
                    first
                } else {
                    let second = state[1].tick_lone(first, second_c);
                    first + fourth_order * (second - first)
                };
                flush_subnormal(output as f32)
            };
            let [left_state, right_state] = &mut states;
            match channels {
                [left, right] => {
                    let samples = left[run.clone()].iter_mut().zip(&mut right[run]);
                    for ((l, r), &weight) in samples.zip(weights) {
                        *l = sample(left_state, *l, weight);
                        *r = sample(right_state, *r, weight);
                    }
                }
                [mono, ..] => {
                    for (x, &weight) in mono[run].iter_mut().zip(weights) {
                        *x = sample(left_state, *x, weight);
                    }
                }
                [] => {}
            }
        }
        self.state = [0, 1].map(|section| states.map(|state| state[section]));
    }

    fn reset(&mut self) {
        self.state.fill([FilterState::default(); 2]);
        self.control_countdown = 0;
        self.frequency.jump(self.frequency.target());
        self.low_pass_mix.jump(self.low_pass_mix.target());
        self.fourth_order_mix.jump(self.fourth_order_mix.target());
        self.update_coefficients();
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
    use lambda_catalogue::fx::eq::DEFAULT_Q;

    use super::*;
    use crate::{FxKind, MAX_BLOCK_FRAMES, Width, kernel::testing::assert_passes_through};

    fn config(rate: SampleRate, width: Width) -> KernelConfig {
        KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid test config")
    }

    /// The settled response of `kind` at `frequency`, from the realised
    /// coefficients, in dB.
    fn response_db(kind: FxKind, params: &[(u16, f32)], rate: SampleRate, frequency: f64) -> f64 {
        let response = Response::new(kind, params.iter().map(|&(id, v)| (ParamId(id), v)), rate)
            .expect("a filter kind");
        f64::from(response.db(frequency as f32))
    }

    fn polynomial_response_db(
        numerator: [f64; 3],
        denominator: [f64; 3],
        rate: SampleRate,
        frequency: f64,
    ) -> f64 {
        let omega = 2.0 * PI * frequency / f64::from(rate.hz());
        let magnitude = |coefficients: [f64; 3]| {
            let real = coefficients[0]
                + coefficients[1] * omega.cos()
                + coefficients[2] * (2.0 * omega).cos();
            let imaginary = -coefficients[1] * omega.sin() - coefficients[2] * (2.0 * omega).sin();
            real.hypot(imaginary)
        };
        20.0 * (magnitude(numerator) / magnitude(denominator)).log10()
    }

    // Independent RBJ Cookbook formulas, with alpha = sin(omega)/(2 Q).
    fn rbj_response_db(
        shape: Shape,
        rate: SampleRate,
        center: f64,
        gain: f64,
        q: f64,
        frequency: f64,
    ) -> f64 {
        let omega = 2.0 * PI * center / f64::from(rate.hz());
        let a = 10.0_f64.powf(gain / 40.0);
        let cosine = omega.cos();
        let alpha = omega.sin() / (2.0 * q);
        let beta = 2.0 * a.sqrt() * alpha;
        let (b, denominator) = match shape {
            Shape::Bell => (
                [1.0 + alpha * a, -2.0 * cosine, 1.0 - alpha * a],
                [1.0 + alpha / a, -2.0 * cosine, 1.0 - alpha / a],
            ),
            Shape::LowShelf => (
                [
                    a * ((a + 1.0) - (a - 1.0) * cosine + beta),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cosine),
                    a * ((a + 1.0) - (a - 1.0) * cosine - beta),
                ],
                [
                    (a + 1.0) + (a - 1.0) * cosine + beta,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cosine),
                    (a + 1.0) + (a - 1.0) * cosine - beta,
                ],
            ),
            Shape::HighShelf => (
                [
                    a * ((a + 1.0) + (a - 1.0) * cosine + beta),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cosine),
                    a * ((a + 1.0) + (a - 1.0) * cosine - beta),
                ],
                [
                    (a + 1.0) - (a - 1.0) * cosine + beta,
                    2.0 * ((a - 1.0) - (a + 1.0) * cosine),
                    (a + 1.0) - (a - 1.0) * cosine - beta,
                ],
            ),
            Shape::HighPass | Shape::LowPass => unreachable!("the RBJ cases are the band shapes"),
        };
        polynomial_response_db(b, denominator, rate, frequency)
    }

    /// The branch of `tick_lone` flushes exactly the states that
    /// `flush_state` changes, so it keeps the bits of the select.
    #[test]
    fn eq_flush_branch_matches_flush_state() {
        let floor = f64::from(SUBNORMAL_FLOOR);
        for value in [
            0.0,
            -0.0,
            floor,
            -floor,
            floor.next_down(),
            -floor.next_down(),
            f64::MIN_POSITIVE / 2.0,
            1.0,
            -1.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            -f64::NAN,
        ] {
            assert_eq!(
                flush_changes(value),
                flush_state(value).to_bits() != value.to_bits(),
                "{value:e}"
            );
        }
    }

    #[test]
    fn eq_band_matches_rbj_at_named_frequencies() {
        for rate in SampleRate::ALL {
            for (shape_index, shape) in Shape::ALL.into_iter().enumerate() {
                for center in [20.0_f32, 60.0, 1_000.0, 16_000.0, 20_000.0] {
                    for gain in [-18.0_f32, -6.0, 6.0, 18.0] {
                        for q in [0.1_f32, DEFAULT_Q, 10.0] {
                            let params = [(1, shape_index as f32), (2, center), (3, gain), (4, q)];
                            for frequency in [
                                10.0,
                                20.0,
                                40.0,
                                100.0,
                                500.0,
                                1_000.0,
                                4_000.0,
                                10_000.0,
                                20_000.0,
                                f64::from(center),
                            ] {
                                let realised =
                                    response_db(FxKind::EqBand, &params, rate, frequency);
                                let target = rbj_response_db(
                                    shape,
                                    rate,
                                    f64::from(center),
                                    f64::from(gain),
                                    f64::from(q),
                                    frequency,
                                );
                                assert!(
                                    (realised - target).abs() < 0.05,
                                    "{rate:?} {shape:?} fc={center} gain={gain} Q={q} f={frequency}: {realised} vs {target}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    fn sine_gain_db<K: Kernel>(
        kernel: &mut K,
        rate: SampleRate,
        frequency: f64,
        warm_seconds: usize,
    ) -> f64 {
        let frames = rate.hz() as usize;
        let input: Vec<f32> = (0..frames * (warm_seconds + 1))
            .map(|frame| {
                (0.1 * (2.0 * PI * frequency * frame as f64 / f64::from(rate.hz())).sin()) as f32
            })
            .collect();
        let mut output = input.clone();
        for block in output.chunks_mut(MAX_BLOCK_FRAMES) {
            kernel.process(&mut [block]);
        }
        let power = |samples: &[f32]| {
            samples
                .iter()
                .map(|sample| f64::from(*sample).powi(2))
                .sum::<f64>()
        };
        10.0 * (power(&output[frames * warm_seconds..]) / power(&input[frames * warm_seconds..]))
            .log10()
    }

    #[test]
    fn eq_band_rendered_sines_match_rbj_including_low_frequency_high_q() {
        for rate in SampleRate::ALL {
            for (shape, center, gain, q, warm) in [
                (0.0, 20.0, 18.0, 10.0, 8),
                (0.0, 1_000.0, 12.0, DEFAULT_Q, 1),
                (1.0, 1_000.0, 12.0, DEFAULT_Q, 1),
                (2.0, 1_000.0, -12.0, DEFAULT_Q, 1),
            ] {
                let mut eq = EqBand::new(&config(rate, Width::Mono));
                eq.set_param(ParamId(1), shape);
                eq.set_param(ParamId(2), center);
                eq.set_param(ParamId(3), gain);
                eq.set_param(ParamId(4), q);
                eq.reset();
                let measured = sine_gain_db(&mut eq, rate, f64::from(center), warm);
                let expected = if shape == 0.0 { gain } else { gain / 2.0 };
                assert!(
                    (measured - f64::from(expected)).abs() < 0.05,
                    "{rate:?} shape={shape} fc={center}: {measured} vs {expected}"
                );
            }
        }
    }

    #[test]
    fn eq_hp_lp_butterworth_corner_and_stopband_octave() {
        for rate in SampleRate::ALL {
            for mode in [0.0, 1.0] {
                for slope in [0.0, 1.0] {
                    for center in [10.0_f32, 100.0, 1_000.0, 20_000.0] {
                        let params = [(1, mode), (2, slope), (3, center)];
                        let realised =
                            |frequency| response_db(FxKind::HpLp, &params, rate, frequency);
                        assert!(
                            (realised(f64::from(center)) + 10.0 * 2.0_f64.log10()).abs() < 0.05
                        );
                        let stopband = if mode == 0.0 {
                            f64::from(center) / 2.0
                        } else {
                            (2.0 * f64::from(center)).min(0.45 * f64::from(rate.hz()))
                        };
                        let ratio = (PI * stopband / f64::from(rate.hz())).tan()
                            / (PI * f64::from(center) / f64::from(rate.hz())).tan();
                        let ratio = if mode == 0.0 { 1.0 / ratio } else { ratio };
                        let order = if slope == 0.0 { 4 } else { 8 };
                        let target = -10.0 * (1.0 + ratio.powi(order)).log10();
                        assert!(
                            (realised(stopband) - target).abs() < 0.05,
                            "{rate:?} mode={mode} slope={slope} fc={center}"
                        );
                    }
                    let mut filter = HpLp::new(&config(rate, Width::Mono));
                    filter.set_param(ParamId(1), mode);
                    filter.set_param(ParamId(2), slope);
                    filter.set_param(ParamId(3), 1_000.0);
                    filter.reset();
                    assert!(
                        (sine_gain_db(&mut filter, rate, 1_000.0, 1) + 10.0 * 2.0_f64.log10())
                            .abs()
                            < 0.05
                    );
                }
            }
        }
    }

    fn assert_descriptor_defaults<K: Kernel>() {
        for rate in SampleRate::ALL {
            let cfg = config(rate, Width::Mono);
            let mut fresh = K::new(&cfg);
            let mut explicit = K::new(&cfg);
            for param in K::PARAMS {
                explicit.set_param(param.id, param.default);
            }
            explicit.reset();
            for probe_gain in [false, true] {
                if probe_gain {
                    // Nonzero gains expose the default frequency, Q and shape
                    // of bands that were initially flat.
                    for param in K::PARAMS
                        .iter()
                        .filter(|param| param.key.ends_with("gain_db"))
                    {
                        let gain = (param.default + 6.0).min(param.max);
                        fresh.set_param(param.id, gain);
                        explicit.set_param(param.id, gain);
                    }
                }
                let mut input: [f32; 1024] = std::array::from_fn(|n| 0.2 * (n as f32 * 0.07).sin());
                let mut expected = input;
                fresh.process(&mut [&mut input]);
                explicit.process(&mut [&mut expected]);
                assert_eq!(input, expected);
            }
        }
    }

    #[test]
    fn eq_creation_matches_descriptor_defaults_and_reset() {
        assert_descriptor_defaults::<EqBand>();
        assert_descriptor_defaults::<Eq4>();
        assert_descriptor_defaults::<Eq8>();
        assert_descriptor_defaults::<Eq12>();
        assert_descriptor_defaults::<HpLp>();
    }

    #[test]
    fn eq_flat_bands_are_transparent_at_both_rates_and_widths() {
        assert_passes_through::<EqBand>();
        assert_passes_through::<Eq4>();
        assert_passes_through::<Eq8>();
        assert_passes_through::<Eq12>();
        for rate in SampleRate::ALL {
            let mut eq = Eq4::new(&config(rate, Width::Mono));
            for number in 1..=4 {
                eq.set_param(
                    ParamId(number * 16 + 1),
                    if number % 2 == 0 { 1.0 } else { 2.0 },
                );
                eq.set_param(ParamId(number * 16 + 2), 20.0);
                eq.set_param(ParamId(number * 16 + 4), 10.0);
            }
            let input: Vec<f32> = (0..4096).map(|n| (n as f32 * 0.1).sin()).collect();
            let mut output = input.clone();
            for block in output.chunks_mut(173) {
                eq.process(&mut [block]);
            }
            assert_eq!(output, input);
        }
    }

    #[test]
    fn eq_numbered_bands_match_a_series_of_single_bands() {
        for rate in SampleRate::ALL {
            let cfg = config(rate, Width::Mono);
            let mut eq4 = Eq4::new(&cfg);
            let mut eq8 = Eq8::new(&cfg);
            let mut singles: [EqBand; 8] = std::array::from_fn(|_| EqBand::new(&cfg));
            for (index, band) in singles.iter_mut().enumerate() {
                let number = u16::try_from(index + 1).expect("eight bands");
                for (local_id, value) in [
                    (1, (index % 3) as f32),
                    (
                        2,
                        60.0 * 2.0_f32.powi(i32::try_from(index).expect("eight bands")),
                    ),
                    (3, if index % 2 == 0 { 6.0 } else { -6.0 }),
                    (4, 1.5),
                ] {
                    band.set_param(ParamId(local_id), value);
                    eq8.set_param(ParamId(number * 16 + local_id), value);
                    if index < 4 {
                        eq4.set_param(ParamId(number * 16 + local_id), value);
                    }
                }
                band.reset();
            }
            eq4.reset();
            eq8.reset();
            let input: Vec<f32> = (0..512).map(|n| if n == 0 { 0.5 } else { 0.0 }).collect();
            let mut expected = input.clone();
            let mut actual4 = input.clone();
            let mut actual8 = input.clone();
            for (index, band) in singles.iter_mut().enumerate() {
                band.process(&mut [&mut expected]);
                if index == 3 {
                    eq4.process(&mut [&mut actual4]);
                    assert_eq!(actual4, expected);
                }
            }
            eq8.process(&mut [&mut actual8]);
            assert_eq!(actual8, expected);
        }
    }

    /// The bell and shelf bands of `Eq12` are the bands of `EqBand`, and
    /// its numbering follows `Eq4` and `Eq8`: twelve bands in series give
    /// the samples of twelve single bands in series.
    #[test]
    fn eq12_bands_match_a_series_of_single_bands() {
        for rate in SampleRate::ALL {
            let cfg = config(rate, Width::Mono);
            let mut eq12 = Eq12::new(&cfg);
            let mut singles: [EqBand; 12] = std::array::from_fn(|_| EqBand::new(&cfg));
            for (number, band) in (1_u16..).zip(&mut singles) {
                let index = f32::from(number - 1);
                for (local_id, value) in [
                    (1, index % 3.0),
                    (2, 40.0 * 2.0_f32.powf(0.75 * index)),
                    (3, if number % 2 == 0 { -6.0 } else { 6.0 }),
                    (4, 1.5),
                ] {
                    band.set_param(ParamId(local_id), value);
                    eq12.set_param(ParamId(number * 16 + local_id), value);
                }
                band.reset();
            }
            eq12.reset();
            let input: Vec<f32> = (0..512).map(|n| if n == 0 { 0.5 } else { 0.0 }).collect();
            let mut expected = input.clone();
            for band in &mut singles {
                band.process(&mut [&mut expected]);
            }
            let mut actual = input;
            eq12.process(&mut [&mut actual]);
            assert_eq!(actual, expected, "{rate:?}");
        }
    }

    /// The cut shapes of `Eq12`: a second-order high-pass or low-pass at
    /// the band frequency with gain `Q` at the corner (-3 dB at Q
    /// 1/sqrt 2, the `HpLp` Butterworth), 12 dB per octave beyond it. They
    /// ignore the gain and cut at 0 dB.
    #[test]
    fn eq12_cuts_are_second_order_filters_with_the_band_q() {
        let butterworth = std::f32::consts::FRAC_1_SQRT_2;
        for rate in SampleRate::ALL {
            for (shape, mode) in [(3.0, 0.0), (4.0, 1.0)] {
                for gain in [0.0, 12.0] {
                    let cut = [(17, shape), (18, 1_000.0), (19, gain), (20, butterworth)];
                    let reference = [(1, mode), (2, 0.0), (3, 1_000.0)];
                    for frequency in [250.0, 1_000.0, 4_000.0] {
                        let ours = response_db(FxKind::Eq12, &cut, rate, frequency);
                        let theirs = response_db(FxKind::HpLp, &reference, rate, frequency);
                        assert!((ours - theirs).abs() < 1e-3, "{rate:?} {shape} {frequency}");
                    }
                    let corner = response_db(FxKind::Eq12, &cut, rate, 1_000.0);
                    assert!((corner + 3.0103).abs() < 0.01, "{rate:?} {corner}");
                }
                let resonant = [(17, shape), (18, 1_000.0), (20, 2.0)];
                let peak = response_db(FxKind::Eq12, &resonant, rate, 1_000.0);
                assert!((peak - 6.0206).abs() < 0.01, "{rate:?} {peak}");
                let stop = if shape == 3.0 { 125.0 } else { 8_000.0 };
                let octaves = response_db(FxKind::Eq12, &resonant, rate, stop);
                assert!(
                    octaves < -30.0,
                    "{rate:?} {shape}: {octaves} dB three octaves out"
                );
            }
        }
    }

    fn partitioned_render<K: Kernel>(
        rate: SampleRate,
        numbered: bool,
        block_size: usize,
    ) -> Vec<f32> {
        let mut kernel = K::new(&config(rate, Width::Stereo));
        let mut mono_kernel = K::new(&config(rate, Width::Mono));
        let input: Vec<f32> = (0..4096).map(|n| 0.2 * (n as f32 * 0.07).sin()).collect();
        let mut mono = input.clone();
        let mut left = input.clone();
        let mut right = vec![0.0; input.len()];
        let changes = if numbered {
            [(17, 2.0), (18, 60.0), (19, 12.0), (20, 3.0), (21, 0.0)]
        } else {
            [(1, 2.0), (2, 60.0), (3, 12.0), (4, 3.0), (5, 0.0)]
        };
        for (id, value) in changes {
            kernel.set_param(ParamId(id), value);
            mono_kernel.set_param(ParamId(id), value);
        }
        kernel.set_param(ParamId(u16::MAX), 0.0);
        mono_kernel.set_param(ParamId(u16::MAX), 0.0);
        for ((l, r), m) in left
            .chunks_mut(block_size)
            .zip(right.chunks_mut(block_size))
            .zip(mono.chunks_mut(block_size))
        {
            kernel.process(&mut [l, r]);
            mono_kernel.process(&mut [m]);
        }
        assert_eq!(mono, left);
        assert!(right.iter().all(|sample| *sample == 0.0));
        assert!(
            left.iter()
                .all(|sample| sample.is_finite() && sample.abs() < 128.0)
        );
        let ramp_frames = rate.hz() as usize / 50;
        assert_eq!(&left[ramp_frames..], &input[ramp_frames..]);
        left
    }

    #[test]
    fn eq_parameter_morph_and_enable_are_block_independent_and_stereo_independent() {
        for rate in SampleRate::ALL {
            for size in [19, 127, MAX_BLOCK_FRAMES] {
                assert_eq!(
                    partitioned_render::<EqBand>(rate, false, 1),
                    partitioned_render::<EqBand>(rate, false, size)
                );
                assert_eq!(
                    partitioned_render::<Eq4>(rate, true, 1),
                    partitioned_render::<Eq4>(rate, true, size)
                );
                assert_eq!(
                    partitioned_render::<Eq8>(rate, true, 1),
                    partitioned_render::<Eq8>(rate, true, size)
                );
                assert_eq!(
                    partitioned_render::<Eq12>(rate, true, 1),
                    partitioned_render::<Eq12>(rate, true, size)
                );
            }
        }
    }

    #[test]
    fn eq_hp_lp_morph_is_block_independent_and_reset_keeps_targets() {
        for rate in SampleRate::ALL {
            let cfg = config(rate, Width::Stereo);
            let render = |size| {
                let mut filter = HpLp::new(&cfg);
                let mut mono_filter = HpLp::new(&config(rate, Width::Mono));
                for (id, value) in [(1, 1.0), (2, 1.0), (3, 10.0)] {
                    filter.set_param(ParamId(id), value);
                    mono_filter.set_param(ParamId(id), value);
                }
                let mut left: Vec<f32> = (0..4096).map(|n| 0.2 * (n as f32 * 0.07).sin()).collect();
                let mut mono = left.clone();
                let mut right = vec![0.0; left.len()];
                for ((l, r), m) in left
                    .chunks_mut(size)
                    .zip(right.chunks_mut(size))
                    .zip(mono.chunks_mut(size))
                {
                    filter.process(&mut [l, r]);
                    mono_filter.process(&mut [m]);
                }
                assert_eq!(mono, left);
                assert!(right.iter().all(|sample| *sample == 0.0));
                assert!(
                    left.iter()
                        .all(|sample| sample.is_finite() && sample.abs() < 4.0)
                );
                assert!(
                    filter
                        .state
                        .iter()
                        .flatten()
                        .all(|state| state.ic1.is_finite() && state.ic2.is_finite())
                );
                filter.reset();
                assert!(filter.frequency.is_settled());
                assert_eq!(filter.frequency.value(), 10.0);
                assert_eq!(filter.low_pass_mix.value(), 1.0);
                assert_eq!(filter.fourth_order_mix.value(), 1.0);
                assert!(
                    filter
                        .state
                        .iter()
                        .flatten()
                        .all(|state| state.ic1 == 0.0 && state.ic2 == 0.0)
                );
                left
            };
            for size in [19, 127, MAX_BLOCK_FRAMES] {
                assert_eq!(render(1), render(size));
            }
        }
    }

    /// Renders a stereo kernel with parameter events at exact frame
    /// offsets. Blocks are at most `block` frames and also end at events.
    fn render_events<K: Kernel>(
        rate: SampleRate,
        events: &[(usize, u16, f32)],
        frames: usize,
        block: usize,
    ) -> (K, [Vec<f32>; 2]) {
        let mut kernel = K::new(&config(rate, Width::Stereo));
        let mut left: Vec<f32> = (0..frames).map(|n| 0.2 * (n as f32 * 0.07).sin()).collect();
        let mut right: Vec<f32> = (0..frames)
            .map(|n| 0.3 * (n as f32 * 0.031).cos())
            .collect();
        let mut pending = events.iter().peekable();
        let mut start = 0;
        while start < frames {
            while let Some(&&(_, id, value)) = pending.peek().filter(|event| event.0 == start) {
                kernel.set_param(ParamId(id), value);
                pending.next();
            }
            let next_event = pending.peek().map_or(frames, |event| event.0);
            let end = (start + block).min(next_event);
            kernel.process(&mut [&mut left[start..end], &mut right[start..end]]);
            start = end;
        }
        (kernel, [left, right])
    }

    /// Ramps design coefficients on the 16-frame grid, the dry-band state
    /// clear and the 12 dB/oct second-section clear all happen at frame
    /// offsets, not at block edges.
    #[test]
    fn eq_events_at_any_frame_offset_are_block_independent() {
        for rate in SampleRate::ALL {
            let n = rate.hz() as usize / 50;
            // Gain up, disable, enable after the band is dry, a frequency
            // retarget mid-ramp, gain to 0 dB, then back up.
            let band = [
                (0, 3, 12.0),
                (5, 2, 3_000.0),
                (n / 3, 5, 0.0),
                (n / 3 + n + 37, 5, 1.0),
                (n / 3 + n + 101, 2, 200.0),
                (3 * n, 3, 0.0),
                (4 * n + 11, 3, -9.0),
            ];
            let numbered = band.map(|(frame, id, value)| (frame, 32 + id, value));
            // 24 dB/oct, back to 12 dB/oct, then 24 dB/oct after it settles.
            let filter = [
                (0, 2, 1.0),
                (3, 3, 400.0),
                (n / 2, 2, 0.0),
                (n / 2 + n + 29, 2, 1.0),
                (3 * n + 5, 1, 1.0),
            ];
            let frames = 6 * n;
            let reference_band = render_events::<EqBand>(rate, &band, frames, 1).1;
            let reference_eq8 = render_events::<Eq8>(rate, &numbered, frames, 1).1;
            let reference_filter = render_events::<HpLp>(rate, &filter, frames, 1).1;
            for block in [7, 16, 19, 127, MAX_BLOCK_FRAMES] {
                assert_eq!(
                    render_events::<EqBand>(rate, &band, frames, block).1,
                    reference_band
                );
                assert_eq!(
                    render_events::<Eq8>(rate, &numbered, frames, block).1,
                    reference_eq8
                );
                assert_eq!(
                    render_events::<HpLp>(rate, &filter, frames, block).1,
                    reference_filter
                );
            }
        }
    }

    /// While a design ramp runs, coefficients change on its first frame,
    /// every 16th frame after it and its final frame, which lands exactly
    /// on the settled design.
    #[test]
    fn eq_ramp_coefficients_follow_the_control_grid() {
        for rate in SampleRate::ALL {
            let n = rate.hz() as usize / 50;
            let retarget = 37;
            let expected: Vec<usize> = (0..retarget)
                .step_by(16)
                .chain((retarget..retarget + n).step_by(16))
                .chain([retarget + n - 1])
                .collect();
            let cfg = config(rate, Width::Mono);
            let mut eq = EqBand::new(&cfg);
            let mut filter = HpLp::new(&cfg);
            eq.set_param(ParamId(3), 6.0);
            filter.set_param(ParamId(3), 1_000.0);
            let mut band_changes = Vec::new();
            let mut filter_changes = Vec::new();
            for frame in 0..retarget + n + 64 {
                if frame == retarget {
                    eq.set_param(ParamId(2), 5_000.0);
                    filter.set_param(ParamId(3), 200.0);
                }
                let band_before = eq.bands[0].coefficients.a1;
                let filter_before = filter.coefficients[0].a1;
                eq.process(&mut [&mut [0.1]]);
                filter.process(&mut [&mut [0.1]]);
                if eq.bands[0].coefficients.a1 != band_before {
                    band_changes.push(frame);
                }
                if filter.coefficients[0].a1 != filter_before {
                    filter_changes.push(frame);
                }
            }
            assert_eq!(band_changes, expected, "{rate:?} band");
            assert_eq!(filter_changes, expected, "{rate:?} HpLp");
            let mut settled_eq = EqBand::new(&cfg);
            settled_eq.set_param(ParamId(2), 5_000.0);
            settled_eq.set_param(ParamId(3), 6.0);
            settled_eq.reset();
            let mut settled_filter = HpLp::new(&cfg);
            settled_filter.set_param(ParamId(3), 200.0);
            settled_filter.reset();
            let bits = |c: Coefficients| [c.a1, c.a2, c.a3, c.mix[0], c.mix[1], c.mix[2]];
            assert_eq!(
                bits(eq.bands[0].coefficients),
                bits(settled_eq.bands[0].coefficients)
            );
            for (moved, settled) in filter.coefficients.iter().zip(settled_filter.coefficients) {
                assert_eq!(bits(*moved), bits(settled));
            }
        }
    }

    /// A band that becomes dry clears its state, so a later enable or gain
    /// ramp starts exactly like a band that was dry since reset.
    #[test]
    fn eq_dry_bands_clear_state_and_restart_cold() {
        for rate in SampleRate::ALL {
            let n = rate.hz() as usize / 50;
            let cfg = config(rate, Width::Mono);
            let input: Vec<f32> = (0..4 * n).map(|k| 0.3 * (k as f32 * 0.05).sin()).collect();
            for (dry_id, dry_value, wet_value) in [(5, 0.0, 1.0), (3, 0.0, 12.0)] {
                let mut warm = EqBand::new(&cfg);
                warm.set_param(ParamId(2), 300.0);
                warm.set_param(ParamId(3), 12.0);
                warm.reset();
                let mut audio = input.clone();
                warm.process(&mut [&mut audio]);
                warm.set_param(ParamId(dry_id), dry_value);
                let mut audio = input.clone();
                warm.process(&mut [&mut audio]);
                assert_eq!(&audio[n..], &input[n..], "dry after the ramp");
                assert!(
                    warm.bands[0]
                        .state
                        .iter()
                        .all(|state| state.ic1 == 0.0 && state.ic2 == 0.0)
                );

                let mut cold = EqBand::new(&cfg);
                cold.set_param(ParamId(2), 300.0);
                cold.set_param(ParamId(3), 12.0);
                cold.set_param(ParamId(dry_id), dry_value);
                cold.reset();
                warm.set_param(ParamId(dry_id), wet_value);
                cold.set_param(ParamId(dry_id), wet_value);
                let mut expected = input.clone();
                let mut actual = input.clone();
                cold.process(&mut [&mut expected]);
                warm.process(&mut [&mut actual]);
                assert_eq!(actual, expected, "{rate:?} id {dry_id}");
            }
        }
    }

    /// At a settled 12 dB/oct order the second section's state is zero, so
    /// an order ramp to 24 dB/oct starts it from zero.
    #[test]
    fn eq_hp_lp_second_section_is_cleared_at_twelve_db() {
        for rate in SampleRate::ALL {
            let n = rate.hz() as usize / 50;
            let events = [(0, 2, 1.0), (n + 3, 2, 0.0)];
            let (filter, _) = render_events::<HpLp>(rate, &events, 3 * n, 1);
            assert!(filter.second_is_off());
            assert!(
                filter.state[0]
                    .iter()
                    .any(|state| state.ic1 != 0.0 && state.ic2 != 0.0)
            );
            assert!(
                filter.state[1]
                    .iter()
                    .all(|state| state.ic1 == 0.0 && state.ic2 == 0.0)
            );
        }
    }

    #[test]
    fn eq_fast_frequency_and_shape_sweeps_stay_finite_and_bounded() {
        for rate in SampleRate::ALL {
            let cfg = config(rate, Width::Mono);
            let mut eq = EqBand::new(&cfg);
            let mut hp_lp = HpLp::new(&cfg);
            eq.set_param(ParamId(3), 18.0);
            eq.set_param(ParamId(4), 10.0);
            eq.reset();
            for block_index in 0..4096 {
                // First stress rapid retargeting, then complete full-range
                // 20 ms sweeps before the next frequency target arrives.
                let period = if block_index < 2048 { 1 } else { 64 };
                let frequency = if (block_index / period) % 2 == 0 {
                    20.0
                } else {
                    20_000.0
                };
                if block_index % period == 0 {
                    eq.set_param(ParamId(2), frequency);
                    hp_lp.set_param(ParamId(3), if frequency == 20.0 { 10.0 } else { frequency });
                }
                eq.set_param(ParamId(1), (block_index % 3) as f32);
                hp_lp.set_param(ParamId(1), (block_index % 2) as f32);
                hp_lp.set_param(ParamId(2), (block_index % 2) as f32);
                let mut band_input: [f32; 32] =
                    std::array::from_fn(|n| 0.25 * ((block_index * 32 + n) as f32 * 0.11).sin());
                let mut hp_input = band_input;
                eq.process(&mut [&mut band_input]);
                hp_lp.process(&mut [&mut hp_input]);
                assert!(
                    eq.bands
                        .iter()
                        .flat_map(|band| &band.state)
                        .chain(hp_lp.state.iter().flatten())
                        .all(|state| state.ic1.is_finite() && state.ic2.is_finite())
                );
                assert!(
                    band_input
                        .iter()
                        .all(|sample| sample.is_finite() && sample.abs() < 128.0)
                );
                assert!(
                    hp_input
                        .iter()
                        .all(|sample| sample.is_finite() && sample.abs() < 4.0)
                );
            }
        }
    }

    #[test]
    fn eq_reset_clears_history_keeps_targets_and_flushes_small_state() {
        let cfg = config(SampleRate::Hz96000, Width::Mono);
        let mut eq = EqBand::new(&cfg);
        eq.set_param(ParamId(1), 1.0);
        eq.set_param(ParamId(2), 20.0);
        eq.set_param(ParamId(3), 18.0);
        eq.set_param(ParamId(4), 10.0);
        eq.set_param(ParamId(5), 0.0);
        eq.process(&mut [&mut [0.5; 64]]);
        eq.reset();
        let band = &eq.bands[0];
        assert!(
            band.frequency.is_settled()
                && band.gain.is_settled()
                && band.q.is_settled()
                && band.enabled.is_settled()
        );
        assert_eq!(
            (
                band.frequency.value(),
                band.gain.value(),
                band.q.value(),
                band.enabled.value()
            ),
            (20.0, 18.0, 10.0, 0.0)
        );
        assert_eq!(band.shape_mix.map(|mix| mix.value()), [0.0, 1.0, 0.0]);
        assert!(
            band.state
                .iter()
                .all(|state| state.ic1 == 0.0 && state.ic2 == 0.0)
        );
        let mut state = FilterState {
            ic1: 1e-25,
            ic2: -1e-25,
        };
        state.tick(1e-25, band.coefficients);
        assert_eq!((state.ic1, state.ic2), (0.0, 0.0));
    }
}
