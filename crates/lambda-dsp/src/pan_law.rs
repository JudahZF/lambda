//! The constant-power pan law of a block of positions, with no libm call
//! for almost every block.
//!
//! The law is `[cos(a) as f32, sin(a) as f32]` with libm's `cos` and `sin`
//! in `f64` (`spec/dsp/base.md`). A moving pan needs both on every frame,
//! and the two calls were most of the price of a moving send. This module
//! gives the same bits from a polynomial, and proves per value that it
//! does:
//!
//! - Both gains are a sine: `cos(a) = sin(pi/2 - a)`, with `pi/2` in two
//!   parts so that the difference keeps its relative accuracy near `pi/2`.
//! - The sine is its Taylor series to `x^21` on `0 < x < pi/2`. The series
//!   ends below 2e-18 of the value. Horner's rule in `f64` and the rounded
//!   argument add at most `77 u` of the value, with `u = 2^-53`: 8.5e-15.
//! - libm is within a few units in the last place of the true value: at
//!   most 1e-15 of it.
//! - So when the polynomial value is farther than [`MARGIN`] of itself from
//!   the next point where rounding to `f32` changes (the middle of two
//!   adjacent `f32`), the true value and libm's value are on the same side
//!   of that point, and all three round to the same `f32`. Otherwise (about
//!   one position in a million) the caller asks libm.
//!
//! One value at a time, libm is faster: the polynomial is one long chain of
//! operations. [`gains`] takes a block of positions and runs the chains of
//! eight values side by side, with no branch and no call.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

/// `pi/2` less [`FRAC_PI_2`], its nearest `f64`.
const FRAC_PI_2_LOW: f64 = 6.123_233_995_736_766e-17;

/// The share of a polynomial value within which it does not decide the
/// rounding to `f32`: more than its own error plus libm's. `2^-45`.
const MARGIN: f64 = 1.0 / 35_184_372_088_832.0;

/// The coefficients `(-1)^k / (2k + 1)!` of `sin(x) / x` in `x^2`, highest
/// power first.
const SIN: [f64; 11] = {
    let mut coefficients = [0.0; 11];
    let mut factorial = 1.0;
    let mut k = 0;
    while k < 11 {
        if k > 0 {
            #[allow(clippy::cast_precision_loss, reason = "factors up to 21")]
            let odd = (2 * k + 1) as f64;
            factorial *= (odd - 1.0) * odd;
        }
        let sign = if k % 2 == 0 { 1.0 } else { -1.0 };
        coefficients[10 - k] = sign / factorial;
        k += 1;
    }
    coefficients
};

/// The most positions of one [`gains`] call: a multiple of [`LANES`].
pub(crate) const BLOCK: usize = 64;

/// The values that one pass of [`sines`] takes side by side. Each Horner
/// step runs over all of them, so they share the length of one chain, and
/// the compiler makes vector operations of the steps.
const LANES: usize = 8;

/// Writes `sin(x)` over each `x`, for `0 <= x < pi/2`. Takes a multiple of
/// [`LANES`] values.
fn sines(values: &mut [f64]) {
    debug_assert!(values.len().is_multiple_of(LANES));
    for lanes in values.chunks_exact_mut(LANES) {
        let mut z = [0.0; LANES];
        for (z, x) in z.iter_mut().zip(&*lanes) {
            *z = x * x;
        }
        let mut sum = [0.0; LANES];
        for coefficient in SIN {
            for (sum, z) in sum.iter_mut().zip(&z) {
                *sum = *sum * z + coefficient;
            }
        }
        for (x, sum) in lanes.iter_mut().zip(&sum) {
            *x *= sum;
        }
    }
}

/// Writes each value rounded to `f32`. True if, for each value, every
/// value within [`MARGIN`] of it rounds to the same `f32`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the rounding to f32 is the result"
)]
fn round(values: &[f64], out: &mut [f32]) -> bool {
    let mut decided = true;
    for (out, &value) in out.iter_mut().zip(values) {
        let near = value as f32;
        // The adjacent `f32` on the side of `value`: for a positive `f32`
        // the bit patterns are in the order of the values.
        let bits = near.to_bits();
        let beside = f32::from_bits(if value >= f64::from(near) {
            bits.wrapping_add(1)
        } else {
            bits.wrapping_sub(1)
        });
        // The middle of two adjacent `f32`: the sum and the half are exact.
        let turn = (f64::from(near) + f64::from(beside)) * 0.5;
        decided &= (near >= f32::MIN_POSITIVE) & ((value - turn).abs() > MARGIN * value);
        *out = near;
    }
    decided
}

/// Writes the left and right pan gains of each position (at most
/// [`BLOCK`]) from the polynomial. True if they are the gains of the law,
/// bit for bit, for every position; else the caller must ask libm. False if
/// a position is outside `-1 < position < 1`, where the law has fixed
/// values.
pub(crate) fn gains(positions: &[f32], left: &mut [f32], right: &mut [f32]) -> bool {
    let frames = positions.len();
    assert!(frames <= BLOCK && left.len() == frames && right.len() == frames);
    // The arguments of the sines. A lane past the last position holds 0,
    // and its sine is not read.
    let (mut left_values, mut right_values) = ([0.0; BLOCK], [0.0; BLOCK]);
    let angles = positions
        .iter()
        .zip(&mut left_values)
        .zip(&mut right_values);
    for ((&position, left), right) in angles {
        let angle = (f64::from(position) + 1.0) * FRAC_PI_4;
        *left = (FRAC_PI_2 - angle) + FRAC_PI_2_LOW;
        *right = angle;
    }
    let padded = frames.next_multiple_of(LANES);
    sines(&mut left_values[..padded]);
    sines(&mut right_values[..padded]);
    let inside = positions
        .iter()
        .all(|&position| position > -1.0 && position < 1.0);
    // No `&&`: both sides write their gains.
    inside & round(&left_values[..frames], left) & round(&right_values[..frames], right)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The law as the spec states it, with libm.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the law rounds its gains to f32"
    )]
    fn law(position: f32) -> [f32; 2] {
        let angle = (f64::from(position) + 1.0) * FRAC_PI_4;
        [angle.cos() as f32, angle.sin() as f32]
    }

    /// Checks every `stride`-th `f32` in `-1 < position < 1`, in blocks.
    /// Returns how many positions the polynomial decided and how many it
    /// left to libm.
    fn sweep(stride: usize) -> (u64, u64) {
        let (mut decided, mut undecided) = (0, 0);
        let (mut left, mut right) = ([0.0; BLOCK], [0.0; BLOCK]);
        let mut check = |positions: &[f32]| {
            let (left, right) = (&mut left[..positions.len()], &mut right[..positions.len()]);
            if !gains(positions, left, right) {
                return false;
            }
            for ((&position, left), right) in positions.iter().zip(left).zip(right) {
                let law = law(position);
                assert!(
                    left.to_bits() == law[0].to_bits() && right.to_bits() == law[1].to_bits(),
                    "{position}: {left}, {right} is not {law:?}"
                );
            }
            true
        };
        let one = 1.0_f32.to_bits();
        let mut block = Vec::with_capacity(BLOCK);
        for sign in [0, 1 << 31] {
            for first in (0..one).step_by(stride * BLOCK) {
                block.clear();
                block.extend(
                    (first..one)
                        .step_by(stride)
                        .take(BLOCK)
                        .map(|bits| f32::from_bits(bits | sign)),
                );
                if check(&block) {
                    decided += block.len() as u64;
                } else {
                    // Some position of the block is not decided: find which.
                    for position in &block {
                        if check(std::slice::from_ref(position)) {
                            decided += 1;
                        } else {
                            undecided += 1;
                        }
                    }
                }
            }
        }
        (decided, undecided)
    }

    /// A sample of the positions: decided gains have the bits of libm's law,
    /// and almost every position is decided, also next to the ends.
    #[test]
    fn decided_gains_are_the_law_bit_for_bit() {
        let (decided, undecided) = sweep(1_021);
        assert!(undecided * 10_000 < decided, "{undecided} of {decided}");
        let near_ends: Vec<f32> = (1..=32_u32)
            .map(|bits| f32::from_bits(1.0_f32.to_bits() - bits))
            .flat_map(|position| [position, -position])
            .collect();
        let (mut left, mut right) = ([0.0; BLOCK], [0.0; BLOCK]);
        assert!(gains(&near_ends, &mut left, &mut right));
        for ((position, left), right) in near_ends.into_iter().zip(left).zip(right) {
            assert_eq!(
                [left, right].map(f32::to_bits),
                law(position).map(f32::to_bits),
                "{position}"
            );
        }
    }

    /// Every `f32` position: 2.1e9 values, under a minute in a release
    /// build. Run it after a change to this module, and on a new libm:
    /// `cargo test -p lambda-dsp --release -- --ignored every_position`.
    #[test]
    #[ignore = "sweeps every f32 position; run it in a release build"]
    fn every_position_is_the_law_bit_for_bit() {
        let (decided, undecided) = sweep(1);
        println!("{decided} decided, {undecided} left to libm");
        assert!(undecided > 0, "no position tests the margin");
        assert!(undecided * 10_000 < decided, "{undecided} of {decided}");
    }

    /// A position outside the open range, where the law has fixed values,
    /// leaves its whole block to the caller.
    #[test]
    fn a_position_outside_the_open_range_is_not_decided() {
        let (mut left, mut right) = ([0.0; 3], [0.0; 3]);
        assert!(gains(&[-0.5, 0.0, 0.5], &mut left, &mut right));
        for end in [-1.0, 1.0, -1.5, 2.0, f32::NAN, f32::INFINITY] {
            assert!(!gains(&[-0.5, end, 0.5], &mut left, &mut right), "{end}");
        }
    }
}
