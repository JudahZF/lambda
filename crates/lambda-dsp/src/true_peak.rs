//! True-peak detection: the oversampled peak of ITU-R BS.1770-4 annex 2.
//! The contract is `spec/dsp/meters.md` ("True peak").
//!
//! The interpolator is the 48-tap FIR of the annex, in 4 phases of 12 taps.
//! Phase `p` gives the point at `(p + 0.5) / 4` of a sample after
//! `x[n - 6]`. At 48 kHz the meter uses all 4 phases (4× oversampling); at
//! 96 kHz it uses phases 0 and 2, two points half a sample apart (2×), so
//! its largest gap between points is a quarter of a 48 kHz sample, as at
//! 48 kHz.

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
#[inline]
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
/// read and a held maximum that [`TruePeak::reset`] clears. A value is
/// the larger of the sample peak and the interpolated peak, as a linear
/// magnitude. Its points lag the input by [`DELAY`] samples. No allocation.
#[derive(Clone, Debug)]
pub struct TruePeak {
    phases: &'static [usize],
    /// The last [`TAPS`] samples, twice, so that a window is one slice.
    history: [f32; 2 * TAPS],
    /// The position of the newest sample in the first half.
    newest: usize,
    /// Samples to come whose interpolated points lie before the last reset
    /// or warm-up: they count only their sample.
    skip: usize,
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
            skip: 0,
            peak: 0.0,
            max: 0.0,
        }
    }

    /// Moves the newest position back one place, with a wrap instead of a
    /// division.
    #[inline]
    fn push(&mut self, x: f32) {
        self.newest = if self.newest == 0 {
            TAPS - 1
        } else {
            self.newest - 1
        };
        self.history[self.newest] = x;
        self.history[self.newest + TAPS] = x;
    }

    /// Adds `samples` to the meter.
    pub fn process(&mut self, samples: impl IntoIterator<Item = f32>) {
        for x in samples {
            self.push(x);
            let mut level = x.abs();
            if self.skip > 0 {
                self.skip -= 1;
            } else {
                let window = &self.history[self.newest..self.newest + TAPS];
                level = level.max(interval_peak(self.phases, |k| window[k]));
            }
            self.peak = self.peak.max(level);
        }
        self.max = self.max.max(self.peak);
    }

    /// Adds `samples` to the history only: no peak takes them or a point
    /// between them. For audio that comes before a reset.
    pub fn warm(&mut self, samples: impl IntoIterator<Item = f32>) {
        for x in samples {
            self.push(x);
        }
        self.skip = DELAY;
    }

    /// The peak since the last read, then starts a new one. Linear.
    pub fn read(&mut self) -> f32 {
        std::mem::take(&mut self.peak)
    }

    /// The held maximum since creation or the last [`TruePeak::reset`].
    pub fn max(&self) -> f32 {
        self.max
    }

    /// Starts from silence: clears the held maximum and the peak since the
    /// last read. The history stays, so a signal that goes on has no edge,
    /// but a point counts again only when both samples that it lies
    /// between come after the reset.
    pub fn reset(&mut self) {
        self.peak = 0.0;
        self.max = 0.0;
        self.skip = DELAY;
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "test signals are short; silence is an exact reading"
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
        meter.reset();
        meter.process([0.1; 20]);
        assert!(meter.max() < first);
    }

    /// A reset starts from silence: a 0.9 transient after the last read,
    /// then a reset and silence, reads no peak (before the fix the held
    /// maximum kept the transient, -0.92 dBTP). A transient right before
    /// the reset leaves only the ringing of its points after the reset,
    /// below -12 dBTP.
    #[test]
    fn a_reset_starts_from_silence() {
        for before in [100, 1] {
            let mut meter = TruePeak::new(SampleRate::Hz48000);
            meter.process([0.1; 50]);
            meter.read();
            let mut transient = vec![0.0; before];
            transient[0] = 0.9;
            meter.process(transient);
            meter.reset();
            meter.process(std::iter::repeat_n(0.0, 4_800));
            let max = gain_to_db(meter.max());
            let read = gain_to_db(meter.read());
            if before == 100 {
                assert_eq!(max, f32::NEG_INFINITY, "{before}");
            } else {
                assert!(max < -12.0, "{before}: {max} dBTP");
            }
            assert_eq!(read.to_bits(), max.to_bits());
        }
    }

    /// Samples given to `warm` never reach a peak, and the points between
    /// them never count after it.
    #[test]
    fn warm_samples_are_history_only() {
        let mut meter = TruePeak::new(SampleRate::Hz96000);
        meter.warm([0.0, 0.0, 0.95, 0.0, 0.0]);
        meter.process([0.0; 2]);
        assert_eq!(meter.read(), 0.0);
    }

    /// The 96 kHz meter reads phases 0 and 2: the points 1/8 and 5/8 of a
    /// sample after a sample, 2× oversampling with gaps of 1/8, 1/2 and
    /// 3/8 of a sample. The largest gap is a quarter of a 48 kHz sample,
    /// as for the 4 points at 48 kHz. A sine of peak 0.5, after the first
    /// 200 samples (no start edge), reads at both rates 0.045 dB over its
    /// peak at fs/4 and 45° (3.055 dB over the sample peak); at 20 kHz, over
    /// 64 phases, it reads at worst 0.108 dB under its peak at 48 kHz and
    /// 0.019 dB under at 96 kHz.
    #[test]
    fn the_96k_meter_is_no_worse_than_the_48k_meter() {
        let reading_db = |rate: SampleRate, freq_hz: f64, start: f64| {
            let fs = f64::from(rate.hz());
            let mut meter = TruePeak::new(rate);
            let signal: Vec<f32> = (0..2_000)
                .map(|n| {
                    let phase = std::f64::consts::TAU * freq_hz * f64::from(n) / fs + start;
                    (0.5 * phase.sin()) as f32
                })
                .collect();
            meter.process(signal.iter().copied().take(200));
            meter.read();
            meter.process(signal.iter().copied().skip(200));
            gain_to_db(meter.read()) - gain_to_db(0.5)
        };
        let mut worst = Vec::new();
        for rate in SampleRate::ALL {
            let fs = f64::from(rate.hz());
            let quarter = reading_db(rate, fs / 4.0, std::f64::consts::FRAC_PI_4);
            assert!((quarter - 0.045).abs() < 0.005, "{rate:?}: {quarter}");
            let low = (0..64)
                .map(|k| reading_db(rate, 20_000.0, std::f64::consts::TAU * f64::from(k) / 64.0))
                .fold(f32::INFINITY, f32::min);
            assert!(low > -0.12, "{rate:?}: {low}");
            worst.push(low);
        }
        assert!(worst[1] >= worst[0], "{worst:?}");
        assert_eq!(phases(SampleRate::Hz96000), &[0, 2]);
    }
}
