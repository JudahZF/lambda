//! The filter sections of several EQ instances side by side, one signal per
//! lane ([`crate::fx::batch`]).

#![allow(
    clippy::inline_always,
    reason = "a section that is a call keeps its state in memory"
)]

use std::ops::Range;

use super::{Band, Coefficients, FilterState, HpLp, band_mix, flush_state, flush_subnormal};
use crate::fx::batch::{Batch, Frame, Signals};

/// One value per lane, on its own cache line.
#[derive(Clone, Copy)]
#[repr(align(64))]
struct Lanes<const L: usize>([f64; L]);

impl<const L: usize> Lanes<L> {
    const ZERO: Self = Self([0.0; L]);
}

/// One filter section per lane: [`super::SeriesSection`] as a structure of
/// arrays.
#[derive(Clone, Copy)]
struct Sections<const L: usize> {
    a1: Lanes<L>,
    a2: Lanes<L>,
    a3: Lanes<L>,
    mix: [Lanes<L>; 3],
    /// False for a lane with no section here: it passes its input.
    runs: [bool; L],
    ic1: Lanes<L>,
    ic2: Lanes<L>,
}

impl<const L: usize> Sections<L> {
    /// No lane has a section.
    const PASS: Self = Self {
        a1: Lanes::ZERO,
        a2: Lanes::ZERO,
        a3: Lanes::ZERO,
        mix: [Lanes::ZERO; 3],
        runs: [false; L],
        ic1: Lanes::ZERO,
        ic2: Lanes::ZERO,
    };

    fn set(&mut self, l: usize, coefficients: &Coefficients, state: FilterState) {
        self.a1.0[l] = coefficients.a1;
        self.a2.0[l] = coefficients.a2;
        self.a3.0[l] = coefficients.a3;
        for (mix, value) in self.mix.iter_mut().zip(coefficients.mix) {
            mix.0[l] = value;
        }
        self.runs[l] = true;
        self.ic1.0[l] = state.ic1;
        self.ic2.0[l] = state.ic2;
    }

    fn state(&self, l: usize) -> FilterState {
        FilterState {
            ic1: self.ic1.0[l],
            ic2: self.ic2.0[l],
        }
    }

    /// [`FilterState::tick`] in every lane.
    #[inline(always)]
    fn tick(&mut self, input: &[f64; L]) -> [f64; L] {
        let mut wet = [0.0; L];
        for l in 0..L {
            let coefficients = Coefficients {
                a1: self.a1.0[l],
                a2: self.a2.0[l],
                a3: self.a3.0[l],
                mix: [self.mix[0].0[l], self.mix[1].0[l], self.mix[2].0[l]],
            };
            let ([ic1, ic2], output) = coefficients.step([self.ic1.0[l], self.ic2.0[l]], input[l]);
            self.ic1.0[l] = flush_state(ic1);
            self.ic2.0[l] = flush_state(ic2);
            wet[l] = output;
        }
        wet
    }

    /// One frame of an enabled EQ band in every lane, as
    /// [`super::band_sample`] with an enable weight of 1. With `ALL`, every
    /// lane in use has the section.
    #[inline(always)]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; recursive state stays f64"
    )]
    fn band<const ALL: bool>(&mut self, input: &[f64; L]) -> [f64; L] {
        let wet = self.tick(input);
        let mut output = [0.0; L];
        for l in 0..L {
            let mixed = flush_subnormal(band_mix(input[l], wet[l], 1.0) as f32);
            output[l] = if ALL || self.runs[l] {
                f64::from(mixed)
            } else {
                input[l]
            };
        }
        output
    }
}

/// True if a batch can run `bands`: none moves, each is dry or enabled, and
/// not all of them are dry, which costs next to nothing alone.
pub(super) fn is_ready<const S: usize>(bands: &[Band<S>]) -> bool {
    let mut runs = false;
    bands.iter().all(|band| {
        let is_dry = band.is_dry();
        runs |= !is_dry;
        band.is_settled() && (is_dry || band.enabled.value() >= 1.0)
    }) && runs
}

/// [`Band::run_settled`] for the bands of each kernel, which `bands` gives.
/// A lane runs its bands that are not dry in series, from the first
/// section.
pub(super) fn run_bands<K, const S: usize, const N: usize, const L: usize, const W: usize>(
    kernels: &mut [Option<&mut K>],
    signals: &mut Signals<'_>,
    bands: impl Fn(&mut K) -> &mut [Band<S>; N],
) {
    let mut sections = [Sections::<L>::PASS; N];
    // The most sections of a lane, and the fewest.
    let (mut most, mut fewest) = (0, N);
    // A lane whose first band is dry takes its input flushed, and its first
    // section must see that.
    let mut flushes = [false; L];
    for (k, kernel) in kernels.iter_mut().flatten().enumerate() {
        let bands = bands(kernel);
        let first_is_dry = bands.first().is_some_and(Band::is_dry);
        flushes[k * W..(k + 1) * W].fill(first_is_dry);
        let mut used = 0;
        for (band, section) in bands.iter().filter(|b| !b.is_dry()).zip(&mut sections) {
            for (c, &state) in band.state.iter().enumerate().take(W) {
                section.set(k * W + c, &band.coefficients, state);
            }
            used += 1;
        }
        most = most.max(used);
        fewest = fewest.min(used);
    }
    let any_flushes = flushes.contains(&true);
    signals.chunks::<L>(|block| {
        if any_flushes {
            for frame in block.iter_mut() {
                for (sample, flushes) in frame.iter_mut().zip(flushes) {
                    let output = flush_subnormal(*sample);
                    *sample = if flushes { output } else { *sample };
                }
            }
        }
        if most == fewest {
            run_sections::<L, true>(&mut sections[..most], block);
        } else {
            run_sections::<L, false>(&mut sections[..most], block);
        }
    });
    for (k, kernel) in kernels.iter_mut().flatten().enumerate() {
        let bands = bands(kernel).iter_mut().filter(|band| !band.is_dry());
        for (band, section) in bands.zip(&sections) {
            for (c, state) in band.state.iter_mut().enumerate().take(W) {
                *state = section.state(k * W + c);
            }
        }
    }
}

/// Runs `sections` in series over `block`, in place, up to 4 at a time. With
/// `ALL`, every lane in use has every section.
fn run_sections<const L: usize, const ALL: bool>(
    sections: &mut [Sections<L>],
    block: &mut [Frame<L>],
) {
    for sections in sections.chunks_mut(4) {
        match sections {
            [a, b, c, d] => run_series::<4, L, ALL>([a, b, c, d], block),
            [a, b, c] => run_series::<3, L, ALL>([a, b, c], block),
            [a, b] => run_series::<2, L, ALL>([a, b], block),
            [a] => run_series::<1, L, ALL>([a], block),
            _ => {}
        }
    }
}

/// Runs `N` sections (at most 4) in series over `block`, in place. Step `n`
/// runs section `k` on frame `n - k`, so no section of a step waits for
/// another ([`super::run_series`] does the same inside one signal).
fn run_series<const N: usize, const L: usize, const ALL: bool>(
    sections: [&mut Sections<L>; N],
    block: &mut [Frame<L>],
) {
    let frames = block.len();
    let mut series = Series {
        sections: sections.each_ref().map(|section| **section),
        inputs: [[0.0; L]; N],
    };
    // From step `N - 1` to step `frames - 1`, every section has a frame.
    let full = N - 1..frames.max(N - 1);
    for step in 0..full.start {
        series.edge::<ALL>(step, block);
    }
    // A copy that no call can see stays in registers.
    let mut inner = series;
    for step in full.clone() {
        inner.step::<ALL>(0..N, step, block);
    }
    series = inner;
    for step in full.end..frames + N - 1 {
        series.edge::<ALL>(step, block);
    }
    for (section, after) in sections.into_iter().zip(series.sections) {
        *section = after;
    }
}

/// The sections of [`run_series`], and the input of each in the next step.
/// The first section reads the block.
#[derive(Clone, Copy)]
struct Series<const N: usize, const L: usize> {
    sections: [Sections<L>; N],
    inputs: [[f64; L]; N],
}

impl<const N: usize, const L: usize> Series<N, L> {
    /// A step at either end of the block, where some sections have no frame.
    #[inline(never)]
    fn edge<const ALL: bool>(&mut self, step: usize, block: &mut [Frame<L>]) {
        let active = (step + 1).saturating_sub(block.len())..N.min(step + 1);
        self.step::<ALL>(active, step, block);
    }

    /// Step `step` of the sections `active`, the last one first. Written out
    /// for 4 sections: the compiler does not unroll a loop of this size.
    #[inline(always)]
    fn step<const ALL: bool>(&mut self, active: Range<usize>, step: usize, block: &mut [Frame<L>]) {
        self.section::<ALL>(3, &active, step, block);
        self.section::<ALL>(2, &active, step, block);
        self.section::<ALL>(1, &active, step, block);
        self.section::<ALL>(0, &active, step, block);
    }

    /// Section `k` of step `step`, if it is one of `active`.
    #[inline(always)]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a section output is a binary32 value"
    )]
    fn section<const ALL: bool>(
        &mut self,
        k: usize,
        active: &Range<usize>,
        step: usize,
        block: &mut [Frame<L>],
    ) {
        if !active.contains(&k) {
            return;
        }
        let input = if k == 0 {
            block[step].map(f64::from)
        } else {
            self.inputs[k]
        };
        let output = self.sections[k].band::<ALL>(&input);
        if let Some(next) = self.inputs.get_mut(k + 1) {
            *next = output;
        } else {
            block[step - k] = output.map(|sample| sample as f32);
        }
    }
}

impl Batch for HpLp {
    fn is_ready(&mut self) -> bool {
        self.is_settled()
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; recursive state stays f64"
    )]
    fn run<const L: usize, const W: usize>(
        kernels: &mut [Option<&mut Self>],
        signals: &mut Signals<'_>,
    ) {
        let mut first = Sections::<L>::PASS;
        // Runs in the lanes at 24 dB/oct.
        let mut second = Sections::<L>::PASS;
        let mut orders = [0.0; L];
        for (k, kernel) in kernels.iter().flatten().enumerate() {
            let order = f64::from(kernel.fourth_order_mix.value().clamp(0.0, 1.0));
            for c in 0..W {
                let l = k * W + c;
                orders[l] = order;
                first.set(l, &kernel.coefficients[0], kernel.state[0][c]);
                if !kernel.second_is_off() {
                    second.set(l, &kernel.coefficients[1], kernel.state[1][c]);
                }
            }
        }
        if second.runs.contains(&true) {
            signals.chunks::<L>(|block| {
                let (mut one, mut two) = (first, second);
                for frame in block {
                    let low = one.tick(&frame.map(f64::from));
                    let high = two.tick(&low);
                    for l in 0..L {
                        let mixed = low[l] + orders[l] * (high[l] - low[l]);
                        let output = if two.runs[l] { mixed } else { low[l] };
                        frame[l] = flush_subnormal(output as f32);
                    }
                }
                (first, second) = (one, two);
            });
        } else {
            signals.chunks::<L>(|block| {
                let mut one = first;
                for frame in block {
                    let output = one.tick(&frame.map(f64::from));
                    *frame = output.map(|sample| flush_subnormal(sample as f32));
                }
                first = one;
            });
        }
        for (k, kernel) in kernels.iter_mut().flatten().enumerate() {
            for c in 0..W {
                kernel.state[0][c] = first.state(k * W + c);
                if !kernel.second_is_off() {
                    kernel.state[1][c] = second.state(k * W + c);
                }
            }
        }
    }
}
