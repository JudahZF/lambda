//! Block forms of the per-frame parts that the modulated delay kinds share:
//! smoother runs, sines without libm, and cubic delay reads.
//!
//! Each form gives the bits of its per-frame rule. A sine here is a
//! polynomial, so it can differ from libm's in its last bits. No kernel uses
//! a sine as it is: each rounds a value made from it to `f32`. So a kernel
//! takes the value less and plus the largest error. Rounding is monotonic:
//! if both round to the same `f32`, libm's value rounds to it too. Else (at
//! most a few frames in ten thousand) the kernel asks libm for that frame.

#![allow(
    clippy::needless_bitwise_bool,
    reason = "a test without a branch lets its loop vectorize"
)]

use std::f64::consts::TAU;

use super::pitch::hermite;
use crate::Smoother;

/// The most frames of one run.
pub(crate) const FRAMES: usize = 64;

/// Ticks `smoother` once per value of `out` and writes each value.
pub(crate) fn fill(smoother: &mut Smoother, out: &mut [f32]) {
    if smoother.is_settled() {
        out.fill(smoother.value());
    } else {
        for value in out {
            *value = smoother.tick();
        }
    }
}

/// The coefficients of `sin(x) / x` in `x^2`, highest power first: the
/// minimax fit of the relative error for `|x| <= pi/2`, at most 1.8e-16.
const SINE: [f64; 8] = [
    -7.370_662_760_366_12e-13,
    1.604_784_463_115_051_2e-10,
    -2.505_187_088_342_983_7e-8,
    2.755_731_642_129_197_5e-6,
    -1.984_126_982_322_250_2e-4,
    8.333_333_333_275_92e-3,
    -0.166_666_666_666_659_66,
    0.999_999_999_999_999_9,
];

/// The largest relative error of [`sine`] against libm: more than the error
/// of the fit and of its roundings (below `64 * 2^-53`).
pub(crate) const SINE_ERROR: f64 = 1.0 / 70_368_744_177_664.0;

/// `sin(x)` for `-pi/2 <= x <= pi/2`, with no branch and no call, so a loop
/// of it vectorizes. The relative error is below [`SINE_ERROR`].
#[inline]
pub(crate) fn sine(x: f64) -> f64 {
    let z = x * x;
    SINE.iter().fold(0.0, |sum, c| sum * z + c) * x
}

/// The largest absolute error of [`turn_sine`] and [`turn_cosine`] against
/// libm's sine and cosine of `TAU * turns`: `2^-48`, more than the error of
/// the fit, of its last roundings and of the arguments (`17 * 2^-53`).
pub(crate) const TURN_ERROR: f64 = 0.25 * SINE_ERROR;

/// `sin(TAU * turns)` for `0 <= turns <= 1`, within [`TURN_ERROR`].
#[inline]
pub(crate) fn turn_sine(turns: f64) -> f64 {
    // Fold the turn on its zero at 1/2, then on the peaks a quarter from it.
    let from_half = 0.5 - turns;
    let folded = 0.25 - (from_half.abs() - 0.25).abs();
    sine(TAU * folded).copysign(from_half)
}

/// `cos(TAU * turns)` for `0 <= turns <= 1`, within [`TURN_ERROR`].
#[inline]
pub(crate) fn turn_cosine(turns: f64) -> f64 {
    sine(TAU * ((turns - 0.5).abs() - 0.25))
}

/// Reads one value per delay, at most [`FRAMES`], from `ring`, whose length
/// is a power of two: in frame `n`, `delays[n]` frames before slot `origin +
/// n`. Each delay is in `1..2^31` frames.
pub(crate) fn read(ring: &[f32], origin: usize, delays: &[f64], out: &mut [f32]) {
    let mut wholes = [0; FRAMES];
    let mut fractions = [0.0; FRAMES];
    for ((whole, fraction), &delay) in wholes.iter_mut().zip(&mut fractions).zip(delays) {
        (*whole, *fraction) = split(delay);
    }
    read_split(ring, origin, &wholes, &fractions, &mut out[..delays.len()]);
}

/// [`read`] for delays that are each within `error` of their values.
/// `exact(n)` gives the value of frame `n`, for a frame where `error` can
/// change the read.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a fraction is rounded to f32"
)]
pub(crate) fn read_within(
    ring: &[f32],
    origin: usize,
    delays: &[f64],
    error: f64,
    exact: impl Fn(usize) -> f64,
    out: &mut [f32],
) {
    let mut wholes = [0; FRAMES];
    let mut fractions = [0.0; FRAMES];
    let certain = |delay: f64| {
        let part = delay - floor(delay);
        let (low, high) = (part - error, part + error);
        (low >= 0.0) & (high < 1.0) & ((low as f32).to_bits() == (high as f32).to_bits())
    };
    let mut all_certain = true;
    for ((whole, fraction), &delay) in wholes.iter_mut().zip(&mut fractions).zip(delays) {
        (*whole, *fraction) = split(delay);
        all_certain &= certain(delay);
    }
    if !all_certain {
        for (n, &delay) in delays.iter().enumerate() {
            if !certain(delay) {
                (wholes[n], fractions[n]) = split(exact(n));
            }
        }
    }
    read_split(ring, origin, &wholes, &fractions, &mut out[..delays.len()]);
}

/// The reads of [`read`] at delays that are split already.
#[inline]
fn read_split(
    ring: &[f32],
    origin: usize,
    wholes: &[u32; FRAMES],
    fractions: &[f32; FRAMES],
    out: &mut [f32],
) {
    let len = out.len();
    let mut points = [[0.0; FRAMES]; 4];
    let [x2, x1, x0, before] = points.each_mut().map(|lane| &mut lane[..len]);
    let (wholes, fractions) = (&wholes[..len], &fractions[..len]);
    for n in 0..len {
        let slot = origin.wrapping_add(n);
        [x2[n], x1[n], x0[n], before[n]] = stored_points(ring, wholes[n], slot);
    }
    let mut on_sample = false;
    for n in 0..len {
        out[n] = hermite([before[n], x0[n], x1[n], x2[n]], fractions[n]);
        on_sample |= fractions[n] == 0.0;
    }
    // A fraction of 0 reads the stored sample, also next to one that is not
    // finite. In its own loop, it does not keep the curve from vectorizing.
    if on_sample {
        for n in 0..len {
            if fractions[n] == 0.0 {
                out[n] = x0[n];
            }
        }
    }
}

/// The four stored samples around a read `whole` frames before the sample in
/// slot `slot`, oldest first.
#[inline]
fn stored_points(ring: &[f32], whole: u32, slot: usize) -> [f32; 4] {
    let mask = ring.len() - 1;
    let oldest = slot.wrapping_sub(whole as usize).wrapping_sub(2) & mask;
    match ring.get(oldest..oldest + 4) {
        Some(&[x2, x1, x0, before]) => [x2, x1, x0, before],
        // The points span the wrap of the ring.
        _ => [0, 1, 2, 3].map(|n| ring[(oldest + n) & mask]),
    }
}

/// One cubic read of `ring`, `delay` frames before the sample in slot `slot`.
pub(crate) fn read_one(ring: &[f32], delay: f64, slot: usize) -> f32 {
    let mut out = [0.0];
    read(ring, slot, &[delay], &mut out);
    out[0]
}

/// `2^52`: a number of this size has a unit in the last place of 1.
const UNIT: f64 = 4_503_599_627_370_496.0;

/// The floor of a value in `0..2^31`. `f64::floor` is a libm call on SSE2,
/// and a cast to an integer saturates, so neither vectorizes there.
#[inline]
fn floor(value: f64) -> f64 {
    let nearest = (value + UNIT) - UNIT;
    nearest - if nearest > value { 1.0 } else { 0.0 }
}

/// The whole and fractional part of a delay in `0..2^31`: its floor, and the
/// exact rest rounded to `f32`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the low bits hold the whole delay; the fraction is rounded to f32"
)]
#[inline]
fn split(delay: f64) -> (u32, f32) {
    let whole = floor(delay);
    ((whole + UNIT).to_bits() as u32, (delay - whole) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sines are within their stated errors of libm: the proof that a
    /// kernel makes from them needs it.
    #[test]
    fn sines_are_within_their_errors_of_libm() {
        for step in 0..=1_000_000 {
            let turns = f64::from(step) / 1e6;
            let (sin, cos) = (TAU * turns).sin_cos();
            // A quarter of the bound: it has room for the values between.
            assert!((turn_sine(turns) - sin).abs() < 0.5 * TURN_ERROR, "{turns}");
            assert!(
                (turn_cosine(turns) - cos).abs() < 0.5 * TURN_ERROR,
                "{turns}"
            );
            let x = 0.25 * TAU * turns;
            let error = (sine(x) - x.sin()).abs();
            assert!(error <= 0.25 * SINE_ERROR * x.sin(), "{x}");
        }
    }
}
