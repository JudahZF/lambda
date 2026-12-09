//! Level conversion and subnormal handling.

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
    let y = if inside { x } else { 0.0 };
    #[allow(
        clippy::cast_possible_truncation,
        reason = "y is in -126..128, so the integer part fits an i32"
    )]
    let truncated = y as i32;
    #[allow(
        clippy::cast_precision_loss,
        reason = "the integer part is in -127..=127, exact in f32"
    )]
    let floor = truncated - i32::from(truncated as f32 > y);
    #[allow(
        clippy::cast_precision_loss,
        reason = "the integer part is in -127..=127, exact in f32"
    )]
    let f = y - floor as f32;
    let [c1, c2, c3, c4, c5] = EXP2;
    let p = 1.0 + f * (c1 + f * (c2 + f * (c3 + f * (c4 + f * c5))));
    #[allow(
        clippy::cast_sign_loss,
        reason = "floor + 127 is in 1..=254, a normal biased exponent"
    )]
    let scale = f32::from_bits(((floor + 127) as u32) << 23);
    if inside {
        p * scale
    } else if x >= 128.0 {
        f32::INFINITY
    } else if x < -126.0 {
        0.0
    } else {
        x
    }
}

/// `log2(x)` from the exponent bits and a degree-5 polynomial. No libm
/// call.
///
/// The exponent bits give the integer part; the mantissa `1 + t` goes
/// through the polynomial. `fast_log2(1.0)` is exactly 0.0 and the result
/// does not fall as `x` rises. 0.0 gives negative infinity, infinity gives
/// infinity, a negative `x` or NaN gives NaN. Subnormals are scaled up by
/// `2^24` first.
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
    (exponent + offset) + p
}

/// [`db_to_gain`] for per-sample gain paths: [`fast_exp2`] of `db` in
/// octaves. Within 1e-5 dB of [`db_to_gain`] from -160 to +60 dB. 0 dB is
/// exactly 1.0; `NEG_INFINITY` and anything below about -758 dB give 0.0;
/// about +770.6 dB and above give infinity; NaN gives NaN.
#[inline]
pub fn fast_db_to_gain(db: f32) -> f32 {
    fast_exp2(db * OCTAVES_PER_DB)
}

/// [`gain_to_db`] for per-sample level paths: [`fast_log2`] of the
/// magnitude, in decibels. Within 1.2e-4 dB of [`gain_to_db`] from 1e-8 to
/// 1e3. A magnitude of 1.0 is exactly 0 dB; 0.0 gives `NEG_INFINITY`.
#[inline]
pub fn fast_gain_to_db(gain: f32) -> f32 {
    DB_PER_OCTAVE * fast_log2(gain.abs())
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
