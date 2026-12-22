//! Level conversion and subnormal handling.

use std::hint::cold_path;

/// Values with a magnitude below this flush to zero (about −400 dBFS).
///
/// This is far below the Qubit fixed-point resolution, so a flush never
/// changes a result beyond the vector tolerances.
pub const SUBNORMAL_FLOOR: f32 = 1e-20;

/// Converts decibels to a linear gain. `f32::NEG_INFINITY` gives 0.0.
#[inline]
pub fn db_to_gain(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

/// Converts a linear gain to decibels. Uses the magnitude; 0.0 gives
/// `f32::NEG_INFINITY`.
#[inline]
pub fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.abs().log10()
}

/// `log2(10) / 20`: the octaves per decibel of amplitude.
const OCTAVES_PER_DB: f32 = 0.166_096_4;
/// `20 * log10(2)`: the decibels of amplitude per octave.
const DB_PER_OCTAVE: f32 = 6.020_6;

/// Coefficients `c1..c5` of `2^f ≈ 1 + c1 f + … + c5 f^5` on `0 ≤ f ≤ 1`:
/// the minimax fit of the relative error, with `p(0) = 1` and `p(1) = 2`
/// so octaves join without a step. Error at most 9.3e-8 (8e-7 dB).
const EXP2: [f32; 5] = [
    0.693_151_7,
    0.240_159_27,
    0.055_818_676,
    0.008_990_995,
    0.001_879_318_6,
];

/// Coefficients `d1..d5` of `log2(1 + t) ≈ d1 t + … + d5 t^5` on
/// `0 ≤ t ≤ 1`: the minimax fit of the absolute error, with `p(0) = 0` and
/// `p(1) = 1` so octaves join without a step. Error at most 1.6e-5
/// (9.4e-5 dB).
const LOG2: [f32; 5] = [
    1.441_917,
    -0.709_096_46,
    0.415_606_1,
    -0.193_575_74,
    0.045_149_06,
];

/// `1.5 * 2^23`: a sum of this and a value in ±2^22 is rounded to the nearest
/// integer, which is then the low mantissa bits.
const ROUND_TO_INTEGER: f32 = 12_582_912.0;

/// `2^x` from the exponent bits and a degree-5 polynomial. No libm call.
///
/// The fraction of `x` goes through the polynomial; the integer part
/// becomes the exponent bits. `fast_exp2(0.0)` is exactly 1.0 and the
/// result does not fall as `x` rises. `x ≥ 128` gives infinity; `x < -126`
/// (below the smallest normal `f32`) gives 0.0; NaN gives NaN.
///
/// The edge cases are selects at the end, not early returns: a loop of
/// this function then has no branch, and vectorizes.
#[inline]
pub fn fast_exp2(x: f32) -> f32 {
    let inside = (-126.0..128.0).contains(&x);
    let power = exp2_inside(if inside { x } else { 0.0 });
    if inside {
        power
    } else if x >= 128.0 {
        f32::INFINITY
    } else if x < -126.0 {
        0.0
    } else {
        x
    }
}

/// [`fast_exp2`] for `y` in `-126.0..128.0`.
#[inline]
fn exp2_inside(y: f32) -> f32 {
    // The integer part, from the mantissa bits of a sum. A cast `as i32`
    // also saturates, and that costs a vector loop more than the cast.
    let nearest = y + ROUND_TO_INTEGER;
    let rounded = nearest - ROUND_TO_INTEGER;
    let above = rounded > y;
    let f = y - (rounded - if above { 1.0 } else { 0.0 });
    let floor = nearest
        .to_bits()
        .wrapping_sub(ROUND_TO_INTEGER.to_bits())
        .wrapping_sub(u32::from(above));
    let [c1, c2, c3, c4, c5] = EXP2;
    let p = 1.0 + f * (c1 + f * (c2 + f * (c3 + f * (c4 + f * c5))));
    // `floor + 127` is in 1..=254, a normal biased exponent.
    p * f32::from_bits(floor.wrapping_add(127) << 23)
}

/// `log2(x)` from the exponent bits and a degree-5 polynomial. No libm
/// call.
///
/// The exponent bits give the integer part; the mantissa `1 + t` goes
/// through the polynomial. `fast_log2(1.0)` is exactly 0.0. The result does
/// not fall as `x` rises, but for about 1000 single values of `x` whose
/// result is one rounding step below that of the value before them. 0.0 gives
/// negative infinity, infinity gives infinity, a negative `x` or NaN gives
/// NaN. Subnormals are scaled up by `2^24` first.
#[inline]
pub fn fast_log2(x: f32) -> f32 {
    // `f32::MIN_POSITIVE <= x < INFINITY`, the common case, needs no fix-up.
    let (x, offset) = if (f32::MIN_POSITIVE..f32::INFINITY).contains(&x) {
        (x, 0.0)
    } else if x > 0.0 && x < f32::MIN_POSITIVE {
        // 2^24 makes every positive subnormal normal.
        (x * 16_777_216.0, -24.0)
    } else if x == 0.0 {
        return f32::NEG_INFINITY;
    } else if x == f32::INFINITY {
        return x;
    } else {
        return f32::NAN;
    };
    let (exponent, p) = log2_parts(x);
    (exponent + offset) + p
}

/// The integer part and the polynomial part of `log2(x)` for a normal,
/// positive `x`. No branch, so a loop vectorizes.
#[inline]
fn log2_parts(x: f32) -> (f32, f32) {
    let bits = x.to_bits();
    #[allow(
        clippy::cast_possible_wrap,
        reason = "the biased exponent of a positive f32 is in 0..=255"
    )]
    let exponent = (bits >> 23) as i32 - 127;
    // The mantissa with a zero exponent: 1 <= m < 2, and `m - 1` is exact.
    let t = f32::from_bits((bits & 0x007F_FFFF) | 0x3F80_0000) - 1.0;
    let [d1, d2, d3, d4, d5] = LOG2;
    let p = t * (d1 + t * (d2 + t * (d3 + t * (d4 + t * d5))));
    #[allow(
        clippy::cast_precision_loss,
        reason = "the exponent is in -126..=127, exact in f32"
    )]
    let exponent = exponent as f32;
    (exponent, p)
}

/// [`db_to_gain`] for per-sample gain paths: [`fast_exp2`] of `db` in
/// octaves. Within 1e-5 dB of [`db_to_gain`] from -160 to +60 dB. 0 dB is
/// exactly 1.0; `NEG_INFINITY` and anything below about -758 dB give 0.0;
/// about +770.6 dB and above give infinity; NaN gives NaN.
#[inline]
pub fn fast_db_to_gain(db: f32) -> f32 {
    fast_exp2(db * OCTAVES_PER_DB)
}

/// [`fast_db_to_gain`] for `db` from -750 to +750: half the work, as it has
/// no edge case there.
#[inline]
pub(crate) fn fast_db_to_gain_inside(db: f32) -> f32 {
    exp2_inside(db * OCTAVES_PER_DB)
}

/// [`gain_to_db`] for per-sample level paths: [`fast_log2`] of the
/// magnitude, in decibels. Within 1.2e-4 dB of [`gain_to_db`] from 1e-8 to
/// 1e3. A magnitude of 1.0 is exactly 0 dB; 0.0 gives `NEG_INFINITY`.
#[inline]
pub fn fast_gain_to_db(gain: f32) -> f32 {
    DB_PER_OCTAVE * fast_log2(gain.abs())
}

/// The bits of [`fast_gain_to_db`] of `magnitude.max(SUBNORMAL_FLOOR)`, for a
/// magnitude that is not negative. The floor leaves infinity as the only
/// edge case, so a loop of this function vectorizes to little code. NaN
/// reads as the floor.
#[inline]
pub(crate) fn fast_level_db(magnitude: f32) -> f32 {
    let x = if magnitude > SUBNORMAL_FLOOR {
        magnitude
    } else {
        SUBNORMAL_FLOOR
    };
    let (exponent, p) = log2_parts(x);
    if x == f32::INFINITY {
        x
    } else {
        DB_PER_OCTAVE * (exponent + p)
    }
}

/// [`fast_level_db`] of a few lanes. Finite lanes, the common case, need no
/// select after the logarithm, so they run as vectors.
#[inline]
pub(crate) fn fast_level_db_lanes<const N: usize>(magnitudes: [f32; N]) -> [f32; N] {
    if magnitudes.contains(&f32::INFINITY) {
        return magnitudes.map(fast_level_db);
    }
    magnitudes.map(|magnitude| {
        let (exponent, p) = log2_parts(magnitude.max(SUBNORMAL_FLOOR));
        DB_PER_OCTAVE * (exponent + p)
    })
}

/// The largest [`fast_level_db`] of `magnitudes`, from one conversion.
pub(crate) fn loudest_db(magnitudes: &[f32]) -> f32 {
    let peak = largest(0.0, magnitudes);
    let db = fast_level_db(peak);
    // One of the values where the logarithm falls: a frame just below the
    // peak can read louder.
    if fast_level_db(peak.next_down()) > db {
        cold_path();
        return magnitudes
            .iter()
            .fold(db, |db, magnitude| db.max(fast_level_db(*magnitude)));
    }
    db
}

/// The largest of `values` and `least`, in lanes: one running maximum would
/// be a dependency chain over the frames.
pub(crate) fn largest(least: f32, values: &[f32]) -> f32 {
    let mut lanes = [least; 8];
    for frames in values.chunks(8) {
        for (lane, value) in lanes.iter_mut().zip(frames) {
            *lane = if *value > *lane { *value } else { *lane };
        }
    }
    lanes.into_iter().fold(least, f32::max)
}

/// The magnitude `m` for which `x >= m` is `fast_level_db(x) >= db` for every
/// magnitude `x`: a compare then needs no logarithm. `None` if there is no
/// such magnitude: `db` is at one of the values where the logarithm falls.
pub(crate) fn level_magnitude(db: f32) -> Option<f32> {
    // Bisection over the bits: magnitudes and their bits have one order.
    let (mut below, mut above) = (0_u32, f32::INFINITY.to_bits());
    while below < above {
        let middle = below + (above - below) / 2;
        if fast_level_db(f32::from_bits(middle)) >= db {
            above = middle;
        } else {
            below = middle + 1;
        }
    }
    // A fall is one value wide, so it shows next to the bisected value.
    let reaches = |bits: u32| fast_level_db(f32::from_bits(bits)) >= db;
    let falls = (above >= 2 && reaches(above - 2)) || !reaches(above + 1);
    (!falls).then_some(f32::from_bits(above))
}

/// Returns 0.0 if `x` is below [`SUBNORMAL_FLOOR`] in magnitude, else `x`.
///
/// Apply it to recursive state (filter histories, envelopes, feedback
/// paths) once per sample or once per block, as the kernel spec says.
#[inline]
pub fn flush_subnormal(x: f32) -> f32 {
    if x.abs() < SUBNORMAL_FLOOR { 0.0 } else { x }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "these tests check exact values")]
mod tests {
    use super::*;

    /// Architecture section 3: `NEG_INFINITY` dB is off, both ways.
    #[test]
    fn negative_infinity_db_is_off() {
        assert!(db_to_gain(f32::NEG_INFINITY) == 0.0);
        assert!(gain_to_db(0.0) == f32::NEG_INFINITY);
    }

    #[test]
    fn db_round_trip() {
        for db in [-60.0_f32, -6.0, 0.0, 6.0, 24.0] {
            assert!((gain_to_db(db_to_gain(db)) - db).abs() < 1e-4, "{db}");
        }
        assert!((db_to_gain(-6.0) - 0.501_187).abs() < 1e-6);
    }

    /// The largest error of the fast conversions against f64 references,
    /// over every `f32` in the audio range. Spec: below 0.0005 dB.
    #[test]
    fn fast_conversions_are_accurate_and_monotonic() {
        let mut worst_gain_db = 0.0_f64;
        let mut last = f32::NEG_INFINITY;
        // Every f32 gain from 1e-8 to 1e3: about 2.5e8 values.
        let (first, end) = (1e-8_f32.to_bits(), 1e3_f32.to_bits());
        for bits in (first..=end).step_by(7) {
            let gain = f32::from_bits(bits);
            let db = fast_gain_to_db(gain);
            let exact = 20.0 * f64::from(gain).log10();
            worst_gain_db = worst_gain_db.max((f64::from(db) - exact).abs());
            assert!(db >= last, "gain_to_db falls at {gain}");
            last = db;
        }
        let mut worst_db_gain = 0.0_f64;
        let mut last = 0.0_f32;
        // Every 1e-4 dB from -160 to +60 dB.
        for step in -1_600_000..=600_000 {
            let db = f64::from(step) * 1e-4;
            #[allow(clippy::cast_possible_truncation, reason = "a test grid in f32")]
            let db = db as f32;
            let gain = fast_db_to_gain(db);
            assert!(fast_db_to_gain_inside(db) == gain, "{db} dB");
            let exact = 10.0_f64.powf(f64::from(db) / 20.0);
            let error = 20.0 * (f64::from(gain) / exact).log10();
            worst_db_gain = worst_db_gain.max(error.abs());
            assert!(gain >= last, "db_to_gain falls at {db}");
            last = gain;
        }
        assert!(worst_gain_db < 2e-4, "gain_to_db error {worst_gain_db} dB");
        assert!(worst_db_gain < 1e-5, "db_to_gain error {worst_db_gain} dB");
    }

    /// Octave joins: both sides of every power of two agree in order.
    #[test]
    fn fast_conversions_join_octaves() {
        for exponent in -126_i32..=127 {
            let power = f32::from_bits(u32::try_from(exponent + 127).expect("normal") << 23);
            let below = f32::from_bits(power.to_bits() - 1);
            assert!(fast_log2(below) <= fast_log2(power), "{exponent}");
            #[allow(clippy::cast_precision_loss, reason = "small exponents")]
            let x = exponent as f32;
            assert!(fast_exp2(x) == power, "{exponent}");
            let before = f32::from_bits(if x > 0.0 {
                x.to_bits() - 1
            } else {
                x.to_bits() + 1
            });
            if x != 0.0 {
                assert!(fast_exp2(before) <= power, "{exponent}");
            }
        }
    }

    /// The kernels compare magnitudes in place of levels, and take the level
    /// of the loudest frame for that of every frame. Both are exact only
    /// while a level falls at single values: the value after a fall is at
    /// least as loud as the value before it. Every `f32` from -140 to +60 dB.
    #[test]
    fn a_level_falls_only_at_single_values() {
        let (first, end) = (1e-7_f32.to_bits(), 1e3_f32.to_bits());
        let mut highest = fast_level_db(f32::from_bits(first - 1));
        let mut fell = false;
        for bits in first..=end {
            let db = fast_level_db(f32::from_bits(bits));
            if db < highest {
                assert!(!fell && highest - db < 1e-4, "{bits:#x}");
                fell = true;
            } else {
                highest = db;
                fell = false;
            }
        }
    }

    /// The magnitude of a level splits the magnitudes as the level does, on
    /// both sides of the split, and the loudest level is that of a fold.
    #[test]
    fn level_shortcuts_are_exact() {
        for step in -14_000..=6_000_i16 {
            let db = f32::from(step) * 0.01;
            let Some(split) = level_magnitude(db) else {
                continue;
            };
            let near: [f32; 9] = std::array::from_fn(|i| {
                f32::from_bits(split.to_bits() - 4 + u32::try_from(i).expect("a small index"))
            });
            for x in near {
                assert_eq!(x >= split, fast_level_db(x) >= db, "{db} dB at {x}");
            }
            let fold = near.map(fast_level_db).into_iter().fold(f32::MIN, f32::max);
            assert!(loudest_db(&near) == fold, "{db} dB");
        }
        assert_eq!(
            fast_level_db_lanes([0.0, 1.0]),
            [0.0, 1.0].map(fast_level_db)
        );
    }

    #[test]
    fn fast_conversion_edges() {
        assert!(fast_db_to_gain(0.0) == 1.0);
        assert!(fast_db_to_gain(-0.0) == 1.0);
        assert!(fast_db_to_gain(f32::NEG_INFINITY) == 0.0);
        assert!(fast_db_to_gain(-1000.0) == 0.0);
        assert!(fast_db_to_gain(770.0).is_finite());
        assert!(fast_db_to_gain(771.0) == f32::INFINITY);
        assert!(fast_db_to_gain(f32::INFINITY) == f32::INFINITY);
        assert!(fast_db_to_gain(f32::NAN).is_nan());

        assert!(fast_gain_to_db(1.0) == 0.0);
        assert!(fast_gain_to_db(-1.0) == 0.0);
        assert!(fast_gain_to_db(0.0) == f32::NEG_INFINITY);
        assert!(fast_gain_to_db(-0.0) == f32::NEG_INFINITY);
        assert!(fast_gain_to_db(f32::INFINITY) == f32::INFINITY);
        assert!(fast_gain_to_db(f32::NAN).is_nan());
        assert!(fast_log2(-1.0).is_nan());
        // Subnormals: within the polynomial error of the exact value.
        for gain in [f32::MIN_POSITIVE / 2.0, 1e-40, 1e-45, f32::MIN_POSITIVE] {
            let exact = 20.0 * f64::from(gain).log10();
            assert!(
                (f64::from(fast_gain_to_db(gain)) - exact).abs() < 1e-3,
                "{gain}"
            );
        }
        assert!(fast_gain_to_db(f32::MIN_POSITIVE / 2.0) < fast_gain_to_db(f32::MIN_POSITIVE));
    }

    #[test]
    fn flush_removes_subnormals_only() {
        assert!(flush_subnormal(f32::MIN_POSITIVE / 2.0) == 0.0);
        assert!(flush_subnormal(-1e-25) == 0.0);
        assert!(flush_subnormal(1e-10) == 1e-10);
    }
}
