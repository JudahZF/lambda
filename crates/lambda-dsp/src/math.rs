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

    #[test]
    fn flush_removes_subnormals_only() {
        assert!(flush_subnormal(f32::MIN_POSITIVE / 2.0) == 0.0);
        assert!(flush_subnormal(-1e-25) == 0.0);
        assert!(flush_subnormal(1e-10) == 1e-10);
    }
}
