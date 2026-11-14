//! Loudness after ITU-R BS.1770-4 and EBU R 128: momentary, short-term,
//! integrated loudness and loudness range (EBU Tech 3342). The contract is
//! `spec/dsp/meters.md` ("Loudness").
//!
//! The meter is for the control thread. It allocates its histograms when it
//! is made, and never after: memory is fixed over a show of any length.

use crate::SampleRate;

/// The length of a block, in ms. Momentary and short-term loudness move in
/// steps of one block.
pub const BLOCK_MS: u32 = 100;
/// Blocks in the momentary window (400 ms).
const MOMENTARY_BLOCKS: usize = 4;
/// Blocks in the short-term window (3 s).
const SHORT_TERM_BLOCKS: usize = 30;
/// The absolute gate, in LUFS.
pub const ABSOLUTE_GATE: f64 = -70.0;
/// The relative gate of the integrated loudness, in LU.
pub const INTEGRATED_GATE: f64 = -10.0;
/// The relative gate of the loudness range, in LU.
pub const RANGE_GATE: f64 = -20.0;
/// The width of a histogram bin, in LU.
const BIN_LU: f64 = 0.1;
/// Bins from the absolute gate up: -70 to +30 LUFS. A block above the top
/// counts in the last bin.
const BINS: usize = 1_000;

/// The loudness of a mean square `energy` (summed over channels), in LUFS.
/// 0 gives `-inf`.
pub fn lufs(energy: f64) -> f64 {
    -0.691 + 10.0 * energy.log10()
}

/// One second-order section in direct form I, in `f64`.
#[derive(Clone, Copy, Debug, Default)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        // A decayed state flushes to 0, so silence reads -inf.
        let y = if y.abs() < 1e-20 { 0.0 } else { y };
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// The K-weighting filter of BS.1770-4 for one channel: a high shelf (the
/// head) and a high pass (RLB), both from their analogue prototypes by the
/// bilinear transform with the centre frequency prewarped.
#[derive(Clone, Copy, Debug)]
pub struct KWeighting {
    shelf: Biquad,
    high_pass: Biquad,
}

impl KWeighting {
    /// The shelf: centre, gain and Q of the prototype.
    const SHELF_HZ: f64 = 1_681.974_450_955_533;
    const SHELF_DB: f64 = 3.999_843_853_973_347;
    const SHELF_Q: f64 = 0.707_175_236_955_419_6;
    /// The high pass: corner and Q of the prototype.
    const HIGH_PASS_HZ: f64 = 38.135_470_876_024_44;
    const HIGH_PASS_Q: f64 = 0.500_327_037_323_877_3;

    /// The filter at `rate`, at rest.
    pub fn new(rate: SampleRate) -> Self {
        let fs = f64::from(rate.hz());
        let k = (std::f64::consts::PI * Self::SHELF_HZ / fs).tan();
        let vh = 10.0_f64.powf(Self::SHELF_DB / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let q = Self::SHELF_Q;
        let a0 = 1.0 + k / q + k * k;
        let shelf = Biquad {
            b: [
                (vh + vb * k / q + k * k) / a0,
                2.0 * (k * k - vh) / a0,
                (vh - vb * k / q + k * k) / a0,
            ],
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
            ..Biquad::default()
        };
        let k = (std::f64::consts::PI * Self::HIGH_PASS_HZ / fs).tan();
        let q = Self::HIGH_PASS_Q;
        let a0 = 1.0 + k / q + k * k;
        let high_pass = Biquad {
            b: [1.0, -2.0, 1.0],
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
            ..Biquad::default()
        };
        Self { shelf, high_pass }
    }

    /// The coefficients `[b0, b1, b2, a1, a2]` of the shelf and of the high
    /// pass.
    pub fn coefficients(&self) -> [[f64; 5]; 2] {
        [self.shelf, self.high_pass].map(|s| [s.b[0], s.b[1], s.b[2], s.a[0], s.a[1]])
    }

    /// Filters one sample.
    pub fn process(&mut self, x: f64) -> f64 {
        self.high_pass.process(self.shelf.process(x))
    }
}

/// A histogram of block loudness above the absolute gate, in bins of
/// [`BIN_LU`]. Each bin keeps its block count and the sum of their
/// energies, so a gated mean is exact for every bin that it takes.
#[derive(Clone, Debug)]
struct Histogram {
    counts: Box<[u64]>,
    energies: Box<[f64]>,
}

impl Histogram {
    fn new() -> Self {
        Self {
            counts: vec![0; BINS].into_boxed_slice(),
            energies: vec![0.0; BINS].into_boxed_slice(),
        }
    }

    /// Adds one block of `energy` if it is above the absolute gate.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the bin index is clamped into the histogram"
    )]
    fn add(&mut self, energy: f64) {
        let loudness = lufs(energy);
        if loudness > ABSOLUTE_GATE {
            let bin = (((loudness - ABSOLUTE_GATE) / BIN_LU) as usize).min(BINS - 1);
            self.counts[bin] += 1;
            self.energies[bin] += energy;
        }
    }

    fn clear(&mut self) {
        self.counts.fill(0);
        self.energies.fill(0.0);
    }

    /// The bins whose mean loudness is above `gate`, as (bin, count,
    /// energy). `gate` is `None` for every bin.
    fn above(&self, gate: Option<f64>) -> impl Iterator<Item = (usize, u64, f64)> + '_ {
        (self.counts.iter().zip(self.energies.iter()))
            .enumerate()
            .filter(|&(_, (&count, _))| count > 0)
            .map(|(bin, (&count, &energy))| (bin, count, energy))
            .filter(move |&(_, count, energy)| {
                #[allow(clippy::cast_precision_loss, reason = "block counts are small")]
                let mean = energy / count as f64;
                gate.is_none_or(|gate| lufs(mean) > gate)
            })
    }

    /// The gated mean energy of the bins above `gate`, or `None` if none.
    fn mean(&self, gate: Option<f64>) -> Option<f64> {
        let (count, energy) = (self.above(gate))
            .fold((0_u64, 0.0), |(n, e), (_, count, energy)| {
                (n + count, e + energy)
            });
        #[allow(clippy::cast_precision_loss, reason = "block counts are small")]
        (count > 0).then(|| energy / count as f64)
    }

    /// The loudness of the relative gate: the mean of every bin, offset by
    /// `relative` LU.
    fn relative_gate(&self, relative: f64) -> Option<f64> {
        self.mean(None).map(|mean| lufs(mean) + relative)
    }
}

/// Momentary, short-term and integrated loudness and loudness range of a
/// mono or stereo signal. Each channel has the weight 1. A mono signal is
/// one channel, so a mono sine reads 3 dB below the same sine on both
/// sides of a stereo signal.
#[derive(Clone, Debug)]
pub struct Loudness {
    channels: usize,
    filters: [KWeighting; 2],
    /// Frames in a block.
    block: u32,
    /// Frames of the current block so far, and their energy sum.
    filled: u32,
    sum: f64,
    /// The mean-square energy of the last [`SHORT_TERM_BLOCKS`] blocks; `next`
    /// is the oldest.
    blocks: [f64; SHORT_TERM_BLOCKS],
    next: usize,
    /// Blocks since creation, to the most [`SHORT_TERM_BLOCKS`]: a window
    /// that is not full yet does not reach the histograms.
    seen: usize,
    running: bool,
    /// The 400 ms gating blocks, for the integrated loudness.
    integrated: Histogram,
    /// The 3 s short-term values, for the loudness range.
    range: Histogram,
}

/// The readings of a [`Loudness`] meter, in LUFS and LU. `-inf` means no
/// value: silence, or no block above the gates yet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LoudnessReading {
    /// Momentary loudness, over the last 400 ms.
    pub momentary: f32,
    /// Short-term loudness, over the last 3 s.
    pub short_term: f32,
    /// Integrated loudness since the last reset, gated.
    pub integrated: f32,
    /// Loudness range since the last reset, in LU. 0 until two short-term
    /// values pass the gates.
    pub range: f32,
}

impl Loudness {
    /// A meter of `channels` (1 or 2; more counts as 2) at `rate`. It
    /// runs from the start. Allocates its histograms.
    pub fn new(rate: SampleRate, channels: usize) -> Self {
        Self {
            channels: channels.clamp(1, 2),
            filters: [KWeighting::new(rate); 2],
            block: rate.hz() * BLOCK_MS / 1_000,
            filled: 0,
            sum: 0.0,
            blocks: [0.0; SHORT_TERM_BLOCKS],
            next: 0,
            seen: 0,
            running: true,
            integrated: Histogram::new(),
            range: Histogram::new(),
        }
    }

    /// The channel count: 1 or 2.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Sets the channel count (1 or 2). The integrated values keep their
    /// blocks; a new right channel starts at rest.
    pub fn set_channels(&mut self, channels: usize) {
        let channels = channels.clamp(1, 2);
        if channels != self.channels {
            self.channels = channels;
            self.filters[1] = KWeighting::new_like(&self.filters[0]);
        }
    }

    /// True while blocks reach the integrated loudness and the range.
    pub fn running(&self) -> bool {
        self.running
    }

    /// Starts or stops the integration. Momentary and short-term loudness
    /// run on while it is stopped; the integrated loudness and the range
    /// hold.
    pub fn set_running(&mut self, running: bool) {
        self.running = running;
    }

    /// Clears the integrated loudness and the range.
    pub fn reset(&mut self) {
        self.integrated.clear();
        self.range.clear();
    }

    /// Adds frames. `left` and `right` have the same length; `right` is
    /// read only for a stereo meter.
    pub fn process(&mut self, left: &[f32], right: &[f32]) {
        let stereo = self.channels == 2;
        for (n, &l) in left.iter().enumerate() {
            let l = self.filters[0].process(f64::from(l));
            let mut energy = l * l;
            if stereo {
                let r = self.filters[1].process(f64::from(right.get(n).copied().unwrap_or(0.0)));
                energy += r * r;
            }
            self.sum += energy;
            self.filled += 1;
            if self.filled == self.block {
                self.end_block();
            }
        }
    }

    fn end_block(&mut self) {
        self.blocks[self.next] = self.sum / f64::from(self.block);
        self.next = (self.next + 1) % SHORT_TERM_BLOCKS;
        self.sum = 0.0;
        self.filled = 0;
        self.seen = (self.seen + 1).min(SHORT_TERM_BLOCKS);
        if !self.running {
            return;
        }
        if self.seen >= MOMENTARY_BLOCKS {
            self.integrated.add(self.window(MOMENTARY_BLOCKS));
        }
        if self.seen >= SHORT_TERM_BLOCKS {
            self.range.add(self.window(SHORT_TERM_BLOCKS));
        }
    }

    /// The mean energy of the last `count` blocks. Blocks before creation
    /// count as silence.
    fn window(&self, count: usize) -> f64 {
        let sum: f64 = (1..=count)
            .map(|back| self.blocks[(self.next + SHORT_TERM_BLOCKS - back) % SHORT_TERM_BLOCKS])
            .sum();
        #[allow(clippy::cast_precision_loss, reason = "a window has at most 30 blocks")]
        let mean = sum / count as f64;
        mean
    }

    /// The integrated loudness, in LUFS: the mean of the gating blocks
    /// above the absolute gate and the relative gate (-10 LU).
    fn integrated(&self) -> f64 {
        let gate = self.integrated.relative_gate(INTEGRATED_GATE);
        gate.and_then(|gate| self.integrated.mean(Some(gate)))
            .map_or(f64::NEG_INFINITY, lufs)
    }

    /// The loudness range, in LU (EBU Tech 3342): the 10th to the 95th
    /// percentile of the short-term values above the absolute gate and the
    /// relative gate (-20 LU). A value is the mean loudness of its bin.
    fn loudness_range(&self) -> f64 {
        let Some(gate) = self.range.relative_gate(RANGE_GATE) else {
            return 0.0;
        };
        let bins = || {
            (self.range.above(Some(gate))).map(|(_, count, energy)| {
                #[allow(clippy::cast_precision_loss, reason = "block counts are small")]
                let loudness = lufs(energy / count as f64);
                (count, loudness)
            })
        };
        let total: u64 = bins().map(|(count, _)| count).sum();
        if total < 2 {
            return 0.0;
        }
        let percentile = |p: f64| {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss,
                reason = "an index into the sorted values"
            )]
            let index = ((total - 1) as f64 * p + 0.5) as u64;
            let mut below = 0;
            let mut last = 0.0;
            for (count, loudness) in bins() {
                below += count;
                last = loudness;
                if index < below {
                    break;
                }
            }
            last
        };
        percentile(0.95) - percentile(0.10)
    }

    /// The readings now.
    #[allow(clippy::cast_possible_truncation, reason = "readings are shown as f32")]
    pub fn read(&self) -> LoudnessReading {
        LoudnessReading {
            momentary: lufs(self.window(MOMENTARY_BLOCKS)) as f32,
            short_term: lufs(self.window(SHORT_TERM_BLOCKS)) as f32,
            integrated: self.integrated() as f32,
            range: self.loudness_range() as f32,
        }
    }
}

impl KWeighting {
    /// A filter with the coefficients of `other`, at rest.
    fn new_like(other: &Self) -> Self {
        let mut filter = *other;
        for section in [&mut filter.shelf, &mut filter.high_pass] {
            section.x = [0.0; 2];
            section.y = [0.0; 2];
        }
        filter
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    reason = "test signals are short and positive; -inf is an exact reading"
)]
mod tests {
    use super::*;

    /// A sine of `freq_hz` and peak `db` dBFS, `seconds` long, starting at
    /// phase `start` samples.
    fn sine(rate: SampleRate, freq_hz: f64, db: f64, seconds: f64, start: usize) -> Vec<f32> {
        let fs = f64::from(rate.hz());
        let amplitude = 10.0_f64.powf(db / 20.0);
        let frames = (seconds * fs).round() as usize;
        (start..start + frames)
            .map(|n| (amplitude * (std::f64::consts::TAU * freq_hz * n as f64 / fs).sin()) as f32)
            .collect()
    }

    /// Runs a stereo meter on `left` (both sides) in chunks of 480 frames.
    fn stereo(rate: SampleRate, signal: &[f32]) -> Loudness {
        let mut meter = Loudness::new(rate, 2);
        for chunk in signal.chunks(480) {
            meter.process(chunk, chunk);
        }
        meter
    }

    /// Sections of a 1 kHz stereo sine, each `(seconds, dBFS)`, back to back.
    fn sections(rate: SampleRate, parts: &[(f64, f64)]) -> Vec<f32> {
        let mut signal = Vec::new();
        for &(seconds, db) in parts {
            let start = signal.len();
            signal.extend(sine(rate, 1_000.0, db, seconds, start));
        }
        signal
    }

    /// The 48 kHz coefficients derived from the prototypes match the table
    /// of BS.1770-4 within 1e-8: the derivation is right, so the 96 kHz
    /// coefficients that it gives are too.
    #[test]
    fn the_48k_filter_matches_the_standard_table() {
        let table = [
            [
                1.535_124_859_586_97,
                -2.691_696_189_406_38,
                1.198_392_810_852_85,
                -1.690_659_293_182_41,
                0.732_480_774_215_85,
            ],
            [1.0, -2.0, 1.0, -1.990_047_454_833_98, 0.990_072_250_366_21],
        ];
        let derived = KWeighting::new(SampleRate::Hz48000).coefficients();
        for (section, expected) in derived.iter().zip(table) {
            for (value, expected) in section.iter().zip(expected) {
                assert!((value - expected).abs() < 1e-8, "{value} vs {expected}");
            }
        }
    }

    /// EBU Tech 3341 cases 1 and 2: a 1 kHz stereo sine at -23 and at
    /// -33 dBFS reads its level within 0.1 LU for momentary, short-term and
    /// integrated loudness, at both rates.
    #[test]
    fn a_1khz_stereo_sine_reads_its_level() {
        for rate in SampleRate::ALL {
            for db in [-23.0, -33.0] {
                let meter = stereo(rate, &sine(rate, 1_000.0, db, 20.0, 0));
                let reading = meter.read();
                for (what, value) in [
                    ("M", reading.momentary),
                    ("S", reading.short_term),
                    ("I", reading.integrated),
                ] {
                    assert!(
                        (f64::from(value) - db).abs() <= 0.1,
                        "{rate:?} {db} dBFS: {what} reads {value}"
                    );
                }
            }
        }
    }

    /// A mono tap is one channel: the same sine reads 3.01 LU lower than
    /// on both sides of a stereo tap.
    #[test]
    fn a_mono_signal_counts_as_one_channel() {
        let rate = SampleRate::Hz48000;
        let signal = sine(rate, 1_000.0, -23.0, 5.0, 0);
        let mut mono = Loudness::new(rate, 1);
        mono.process(&signal, &[]);
        let difference = stereo(rate, &signal).read().integrated - mono.read().integrated;
        assert!((difference - 3.01).abs() < 0.01, "{difference}");
    }

    /// The gates (Tech 3341 case 3 and a quiet middle): sections more than
    /// 10 LU below the rest do not count, so the reading is the loud level
    /// within 0.1 LU; with no gate it would be about 1 LU lower.
    #[test]
    fn quiet_sections_are_gated_out() {
        for rate in SampleRate::ALL {
            for parts in [
                [(10.0, -36.0), (60.0, -23.0), (10.0, -36.0)],
                [(20.0, -23.0), (10.0, -36.0), (20.0, -23.0)],
            ] {
                let meter = stereo(rate, &sections(rate, &parts));
                let integrated = meter.read().integrated;
                assert!(
                    (integrated + 23.0).abs() <= 0.1,
                    "{rate:?} {parts:?}: {integrated}"
                );
            }
        }
    }

    /// EBU Tech 3342 case 1: 20 s at -20 dBFS then 20 s at -30 dBFS reads
    /// a loudness range of 10 ±1 LU.
    #[test]
    fn the_loudness_range_of_two_levels() {
        for rate in SampleRate::ALL {
            let meter = stereo(rate, &sections(rate, &[(20.0, -20.0), (20.0, -30.0)]));
            let range = meter.read().range;
            assert!((range - 10.0).abs() <= 1.0, "{rate:?}: {range} LU");
        }
    }

    /// Stop holds the integrated value while momentary loudness runs on;
    /// reset clears it; silence reads -inf, not a number.
    #[test]
    fn stop_holds_and_reset_clears() {
        let rate = SampleRate::Hz48000;
        let mut meter = stereo(rate, &sine(rate, 1_000.0, -23.0, 5.0, 0));
        meter.set_running(false);
        let quiet = sine(rate, 1_000.0, -40.0, 5.0, 0);
        meter.process(&quiet, &quiet);
        let held = meter.read();
        assert!((held.integrated + 23.0).abs() <= 0.1);
        assert!((held.momentary + 40.0).abs() <= 0.1);
        meter.reset();
        assert_eq!(meter.read().integrated, f32::NEG_INFINITY);
        assert!(meter.read().range.abs() < f32::EPSILON);
        let silence = vec![0.0; 48_000];
        meter.process(&silence, &silence);
        assert_eq!(meter.read().momentary, f32::NEG_INFINITY);
    }
}
