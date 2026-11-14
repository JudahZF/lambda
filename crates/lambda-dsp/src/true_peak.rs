//! True-peak detection: the oversampled peak of ITU-R BS.1770-4 annex 2.
//! The contract is `spec/dsp/meters.md` ("True peak").
//!
//! The interpolator is the 48-tap FIR of the annex, in 4 phases of 12 taps.
//! Phase `p` gives the point at `(p + 0.5) / 4` of a sample after
//! `x[n - 6]`. At 48 kHz the meter uses all 4 phases (4× oversampling); at
//! 96 kHz it uses phases 0 and 2, two points half a sample apart (2×).

use crate::SampleRate;

/// Taps per phase.
pub const TAPS: usize = 12;

/// The delay of an interpolated point: the points of [`interval_peak`]
/// lie between `x[n - DELAY]` and `x[n - DELAY + 1]`.
pub const DELAY: usize = 6;

/// The FIR of BS.1770-4 annex 2, by phase. Phase 3 is phase 0 reversed and
/// phase 2 is phase 1 reversed. `PHASES[p][k]` multiplies `x[n - k]`.
#[allow(
    clippy::excessive_precision,
    reason = "the digits of the standard's table; each value is a multiple of 2^-13, exact in f32"
)]
pub const PHASES: [[f32; TAPS]; 4] = [
    [
        0.001_708_984_375,
        0.010_986_328_125,
        -0.019_653_320_312_5,
        0.033_203_125,
        -0.059_448_242_187_5,
        0.137_329_101_562_5,
        0.972_167_968_75,
        -0.102_294_921_875,
        0.047_607_421_875,
        -0.026_611_328_125,
        0.014_892_578_125,
        -0.008_300_781_25,
    ],
    [
        -0.029_174_804_687_5,
        0.029_296_875,
        -0.051_757_812_5,
        0.089_111_328_125,
        -0.166_503_906_25,
        0.465_087_890_625,
        0.779_785_156_25,
        -0.200_317_382_812_5,
        0.101_562_5,
        -0.058_227_539_062_5,
        0.033_081_054_687_5,
        -0.018_920_898_437_5,
    ],
    [
        -0.018_920_898_437_5,
        0.033_081_054_687_5,
        -0.058_227_539_062_5,
        0.101_562_5,
        -0.200_317_382_812_5,
        0.779_785_156_25,
        0.465_087_890_625,
        -0.166_503_906_25,
        0.089_111_328_125,
        -0.051_757_812_5,
        0.029_296_875,
        -0.029_174_804_687_5,
    ],
    [
        -0.008_300_781_25,
        0.014_892_578_125,
        -0.026_611_328_125,
        0.047_607_421_875,
        -0.102_294_921_875,
        0.972_167_968_75,
        0.137_329_101_562_5,
        -0.059_448_242_187_5,
        0.033_203_125,
        -0.019_653_320_312_5,
        0.010_986_328_125,
        0.001_708_984_375,
    ],
];

/// The phases that a rate uses: all 4 at 48 kHz, phases 0 and 2 at 96 kHz.
pub const fn phases(rate: SampleRate) -> &'static [usize] {
    match rate {
        SampleRate::Hz48000 => &[0, 1, 2, 3],
        SampleRate::Hz96000 => &[0, 2],
    }
}

/// The largest magnitude of the interpolated points between `x[n - 6]`
/// and `x[n - 5]`, for the `phases` given. `sample(k)` is `x[n - k]`, for
/// `k` from 0 to 11.
pub fn interval_peak(phases: &[usize], sample: impl Fn(usize) -> f32) -> f32 {
    let mut peak = 0.0_f32;
    for &phase in phases {
        let taps = &PHASES[phase];
        let mut sum = 0.0_f32;
        for (k, tap) in taps.iter().enumerate() {
            sum += tap * sample(k);
        }
        peak = peak.max(sum.abs());
    }
    peak
}

/// A true-peak meter for one channel. It keeps the peak since the last
/// read and a held maximum that [`TruePeak::reset_max`] clears. A value is
/// the larger of the sample peak and the interpolated peak, as a linear
/// magnitude. Its points lag the input by [`DELAY`] samples. No allocation.
#[derive(Clone, Debug)]
pub struct TruePeak {
    phases: &'static [usize],
    /// The last [`TAPS`] samples, twice, so that a window is one slice.
    history: [f32; 2 * TAPS],
    /// The position of the newest sample in the first half.
    newest: usize,
    peak: f32,
    max: f32,
}

impl TruePeak {
    /// A meter at `rate` with an empty history.
    pub fn new(rate: SampleRate) -> Self {
        Self {
            phases: phases(rate),
            history: [0.0; 2 * TAPS],
            newest: 0,
            peak: 0.0,
            max: 0.0,
        }
    }

    /// Adds `samples` to the meter.
    pub fn process(&mut self, samples: impl IntoIterator<Item = f32>) {
        for x in samples {
            self.newest = (self.newest + TAPS - 1) % TAPS;
            self.history[self.newest] = x;
            self.history[self.newest + TAPS] = x;
            let window = &self.history[self.newest..self.newest + TAPS];
            let level = interval_peak(self.phases, |k| window[k]).max(x.abs());
            self.peak = self.peak.max(level);
        }
        self.max = self.max.max(self.peak);
    }

    /// The peak since the last read, then starts a new one. Linear.
    pub fn read(&mut self) -> f32 {
        std::mem::take(&mut self.peak)
    }

    /// The held maximum since creation or the last [`TruePeak::reset_max`].
    pub fn max(&self) -> f32 {
        self.max
    }

    /// Clears the held maximum, down to the peak since the last read.
    pub fn reset_max(&mut self) {
        self.max = self.peak;
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "test signals are short"
)]
mod tests {
    use super::*;
    use crate::gain_to_db;

    /// The table is the annex's symmetric 48-tap filter: phase 3 is phase 0
    /// reversed and phase 2 is phase 1 reversed. The DC gain of each phase
    /// is the exact sum of the table (spec/dsp/meters.md): a wrong digit
    /// changes it.
    #[test]
    fn the_table_is_symmetric_with_the_stated_dc_gains() {
        for k in 0..TAPS {
            assert!((PHASES[3][k] - PHASES[0][TAPS - 1 - k]).abs() < 1e-12);
            assert!((PHASES[2][k] - PHASES[1][TAPS - 1 - k]).abs() < 1e-12);
        }
        let dc = PHASES.map(|phase| phase.iter().map(|&tap| f64::from(tap)).sum::<f64>());
        assert!((dc[0] - 1.001_586_914_062_5).abs() < 1e-12, "{dc:?}");
        assert!((dc[1] - 0.973_022_460_937_5).abs() < 1e-12, "{dc:?}");
    }

    /// The spec's check: a sine at a quarter of the rate, sampled at 45°
    /// of phase, has sample peaks 3.01 dB below its true peak. The meter
    /// reads 3.01 ±0.2 dB over the sample peak at both rates.
    #[test]
    fn a_quarter_rate_sine_at_45_degrees_reads_its_true_peak() {
        for rate in SampleRate::ALL {
            let mut meter = TruePeak::new(rate);
            let amplitude = 0.5_f64;
            let signal: Vec<f32> = (0..4_000)
                .map(|n| {
                    let phase =
                        std::f64::consts::FRAC_PI_2 * f64::from(n) + std::f64::consts::FRAC_PI_4;
                    (amplitude * phase.sin()) as f32
                })
                .collect();
            let sample_peak = signal.iter().fold(0.0_f32, |m, x| m.max(x.abs()));
            meter.process(signal.iter().copied());
            let over = gain_to_db(meter.read()) - gain_to_db(sample_peak);
            assert!((over - 3.01).abs() <= 0.2, "{rate:?}: {over} dB over");
        }
    }

    /// The held maximum keeps the largest read until a reset, and a read
    /// starts a new peak.
    #[test]
    fn the_maximum_holds_until_reset() {
        let mut meter = TruePeak::new(SampleRate::Hz48000);
        meter.process([0.0, 0.8, 0.0, 0.0]);
        let first = meter.read();
        assert!(first >= 0.8);
        meter.process([0.1; 20]);
        assert!(meter.read() < first);
        assert!((meter.max() - first).abs() < 1e-9);
        meter.reset_max();
        meter.process([0.1; 20]);
        assert!(meter.max() < first);
    }
}
