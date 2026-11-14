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
/// The step of the histogram, in LU: a block's loudness counts at the
/// centre of its bin, within half a step (0.001 LU) of its value.
const STEP_LU: f64 = 0.002;
/// Bins from the absolute gate up: -70 to +61.072 LUFS. A block at or above
/// the top is over range.
const BINS: usize = 65_536;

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
/// The high pass keeps the pass-band gain of the 48 kHz table at every
/// rate.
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
        let q = Self::HIGH_PASS_Q;
        let high_pass_a0 = |fs: f64| {
            let k = (std::f64::consts::PI * Self::HIGH_PASS_HZ / fs).tan();
            1.0 + k / q + k * k
        };
        let k = (std::f64::consts::PI * Self::HIGH_PASS_HZ / fs).tan();
        let a0 = high_pass_a0(fs);
        // The table's numerator [1, -2, 1] gives the high pass a pass-band
        // gain of its a0 (+0.043 dB at 48 kHz). Every rate keeps the gain
        // of the 48 kHz table; at 48 kHz the factor is exactly 1.
        let gain = high_pass_a0(48_000.0) / a0;
        let high_pass = Biquad {
            b: [gain, -2.0 * gain, gain],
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

/// The loudness at the centre of bin `bin`, in LUFS.
#[allow(clippy::cast_precision_loss, reason = "a bin index is below 2^16")]
fn bin_lufs(bin: usize) -> f64 {
    ABSOLUTE_GATE + (bin as f64 + 0.5) * STEP_LU
}

/// The energy of a loudness in LUFS: the inverse of [`lufs`].
fn energy(loudness: f64) -> f64 {
    10.0_f64.powf((loudness + 0.691) / 10.0)
}

/// Where a block of `energy` counts: below the absolute gate, in a bin,
/// or over range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bin {
    /// At or below -70 LUFS, or not finite and not over: no bin.
    Gated,
    /// In bin `0..BINS`.
    In(usize),
    /// At or above the top of the histogram.
    Over,
}

/// The bin of a block of mean-square `energy`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the index is checked against the histogram before the cast"
)]
fn bin(energy: f64) -> Bin {
    let loudness = lufs(energy);
    if loudness.is_nan() || loudness <= ABSOLUTE_GATE {
        return Bin::Gated;
    }
    let index = ((loudness - ABSOLUTE_GATE) / STEP_LU).floor();
    #[allow(clippy::cast_precision_loss, reason = "BINS is 2^16")]
    if index >= BINS as f64 {
        Bin::Over
    } else {
        Bin::In(index as usize)
    }
}

/// A histogram of block loudness above the absolute gate, in bins of
/// [`STEP_LU`]. It keeps a count per bin, the count and the energy sum of
/// every bin (at the bin centres), and the count over range. Gating on it
/// is gating, block by block, on the blocks at their bin centres.
#[derive(Clone, Debug)]
struct Histogram {
    counts: Box<[u32]>,
    total: u64,
    energy: f64,
    over: u64,
    /// The highest bin with a block, or 0.
    high: usize,
}

impl Histogram {
    fn new() -> Self {
        Self {
            counts: vec![0; BINS].into_boxed_slice(),
            total: 0,
            energy: 0.0,
            over: 0,
            high: 0,
        }
    }

    /// Adds one block of `energy`. Returns false if the block is gated.
    fn add(&mut self, energy_sum: f64) -> bool {
        match bin(energy_sum) {
            Bin::Gated => return false,
            Bin::Over => self.over += 1,
            Bin::In(index) => {
                self.counts[index] += 1;
                self.total += 1;
                self.energy += energy(bin_lufs(index));
                self.high = self.high.max(index);
            }
        }
        true
    }

    fn clear(&mut self) {
        self.counts.fill(0);
        self.total = 0;
        self.energy = 0.0;
        self.over = 0;
        self.high = 0;
    }

    /// The relative gate: the loudness of the mean of every block, offset
    /// by `relative` LU. `None` with no block.
    fn relative_gate(&self, relative: f64) -> Option<f64> {
        #[allow(clippy::cast_precision_loss, reason = "block counts are below 2^53")]
        (self.total > 0).then(|| lufs(self.energy / self.total as f64) + relative)
    }

    /// The bins with a block whose centre is above `gate`, lowest first, as
    /// (bin, count).
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the first bin is clamped into the histogram"
    )]
    fn above(&self, gate: f64) -> impl Iterator<Item = (usize, u32)> + '_ {
        // The rounded guess can be one bin off; the filter is exact.
        let guess = ((gate - ABSOLUTE_GATE) / STEP_LU - 1.5).max(0.0) as usize;
        (guess.min(BINS)..=self.high)
            .filter(move |&index| bin_lufs(index) > gate)
            .map(|index| (index, self.counts[index]))
            .filter(|&(_, count)| count > 0)
    }

    /// The integrated loudness, in LUFS: the mean of the gating blocks
    /// above the absolute gate and the relative gate (-10 LU).
    fn integrated(&self) -> f64 {
        if self.over > 0 {
            return f64::INFINITY;
        }
        let Some(gate) = self.relative_gate(INTEGRATED_GATE) else {
            return f64::NEG_INFINITY;
        };
        let (count, sum) = self.above(gate).fold((0_u64, 0.0), |(n, e), (bin, count)| {
            (
                n + u64::from(count),
                e + f64::from(count) * energy(bin_lufs(bin)),
            )
        });
        #[allow(clippy::cast_precision_loss, reason = "block counts are below 2^53")]
        if count > 0 {
            lufs(sum / count as f64)
        } else {
            f64::NEG_INFINITY
        }
    }

    /// The loudness range, in LU (EBU Tech 3342): the 10th to the 95th
    /// percentile of the short-term values above the absolute gate and the
    /// relative gate (-20 LU).
    fn loudness_range(&self) -> f64 {
        if self.over > 0 {
            return f64::INFINITY;
        }
        let Some(gate) = self.relative_gate(RANGE_GATE) else {
            return 0.0;
        };
        let total: u64 = self.above(gate).map(|(_, count)| u64::from(count)).sum();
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
            let mut last = 0;
            for (bin, count) in self.above(gate) {
                below += u64::from(count);
                last = bin;
                if index < below {
                    break;
                }
            }
            bin_lufs(last)
        };
        percentile(0.95) - percentile(0.10)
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
    running: bool,
    /// Blocks in a row that lay wholly in running time, to the most
    /// [`SHORT_TERM_BLOCKS`]: a window reaches a histogram only when all
    /// its blocks did.
    counted: usize,
    /// True while the current block began before a start: it does not
    /// count.
    started_late: bool,
    /// The 400 ms gating blocks, for the integrated loudness.
    integrated: Histogram,
    /// The 3 s short-term values, for the loudness range.
    range: Histogram,
    /// The integrated loudness and the range, until a histogram changes.
    cached: Option<(f64, f64)>,
}

/// The readings of a [`Loudness`] meter, in LUFS and LU. `-inf` means no
/// value: silence, or no block above the gates yet. `+inf` means over
/// range: a block at or above the top of the histogram (+61.072 LUFS) since
/// the last reset.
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
            running: true,
            counted: 0,
            started_late: false,
            integrated: Histogram::new(),
            range: Histogram::new(),
            cached: None,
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

    /// Starts or stops the integration, from the next frame. Momentary and
    /// short-term loudness run on while it is stopped; the integrated
    /// loudness and the range hold. After a start, a window counts once
    /// every block of it lies after the start.
    pub fn set_running(&mut self, running: bool) {
        if running && !self.running {
            self.counted = 0;
            self.started_late = self.filled > 0;
        }
        self.running = running;
    }

    /// Clears the integrated loudness, the range and every window: the
    /// next frame starts a new block, and the blocks before it count as
    /// silence. The filters keep their state, so a signal that goes on
    /// has no edge.
    pub fn reset(&mut self) {
        self.filled = 0;
        self.sum = 0.0;
        self.blocks = [0.0; SHORT_TERM_BLOCKS];
        self.next = 0;
        self.counted = 0;
        self.started_late = false;
        self.integrated.clear();
        self.range.clear();
        self.cached = None;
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

    /// Runs frames through the filters only: no block, window or reading
    /// takes them. For audio that comes before a reset.
    pub fn warm(&mut self, left: &[f32], right: &[f32]) {
        for (n, &l) in left.iter().enumerate() {
            self.filters[0].process(f64::from(l));
            if self.channels == 2 {
                self.filters[1].process(f64::from(right.get(n).copied().unwrap_or(0.0)));
            }
        }
    }

    fn end_block(&mut self) {
        self.blocks[self.next] = self.sum / f64::from(self.block);
        self.next = (self.next + 1) % SHORT_TERM_BLOCKS;
        self.sum = 0.0;
        self.filled = 0;
        if !self.running {
            return;
        }
        if std::mem::take(&mut self.started_late) {
            return;
        }
        self.counted = (self.counted + 1).min(SHORT_TERM_BLOCKS);
        if self.counted >= MOMENTARY_BLOCKS && self.integrated.add(self.window(MOMENTARY_BLOCKS)) {
            self.cached = None;
        }
        if self.counted >= SHORT_TERM_BLOCKS && self.range.add(self.window(SHORT_TERM_BLOCKS)) {
            self.cached = None;
        }
    }

    /// The mean energy of the last `count` blocks. Blocks before creation
    /// or the last reset count as silence.
    fn window(&self, count: usize) -> f64 {
        let sum: f64 = (1..=count)
            .map(|back| self.blocks[(self.next + SHORT_TERM_BLOCKS - back) % SHORT_TERM_BLOCKS])
            .sum();
        #[allow(clippy::cast_precision_loss, reason = "a window has at most 30 blocks")]
        let mean = sum / count as f64;
        mean
    }

    /// The readings now. The integrated loudness and the range are
    /// computed again only after a histogram changed.
    #[allow(clippy::cast_possible_truncation, reason = "readings are shown as f32")]
    pub fn read(&mut self) -> LoudnessReading {
        let (integrated, range) = if let Some(values) = self.cached {
            values
        } else {
            let values = (self.integrated.integrated(), self.range.loudness_range());
            self.cached = Some(values);
            values
        };
        LoudnessReading {
            momentary: lufs(self.window(MOMENTARY_BLOCKS)) as f32,
            short_term: lufs(self.window(SHORT_TERM_BLOCKS)) as f32,
            integrated: integrated as f32,
            range: range as f32,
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
                let mut meter = stereo(rate, &sine(rate, 1_000.0, db, 20.0, 0));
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
                let mut meter = stereo(rate, &sections(rate, &parts));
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
            let mut meter = stereo(rate, &sections(rate, &[(20.0, -20.0), (20.0, -30.0)]));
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

    /// Block-by-block gating of BS.1770-4 on a plain list of gating-block
    /// energies: the reference for the histogram.
    fn reference_integrated(blocks: &[f64]) -> f64 {
        let kept: Vec<f64> = blocks
            .iter()
            .copied()
            .filter(|&z| lufs(z) > -70.0)
            .collect();
        if kept.is_empty() {
            return f64::NEG_INFINITY;
        }
        let gate = lufs(kept.iter().sum::<f64>() / kept.len() as f64) - 10.0;
        let above: Vec<f64> = kept.into_iter().filter(|&z| lufs(z) > gate).collect();
        if above.is_empty() {
            return f64::NEG_INFINITY;
        }
        lufs(above.iter().sum::<f64>() / above.len() as f64)
    }

    /// EBU Tech 3342 on a plain list of short-term energies: the reference
    /// for the histogram's loudness range.
    fn reference_range(values: &[f64]) -> f64 {
        let kept: Vec<f64> = values
            .iter()
            .copied()
            .filter(|&z| lufs(z) > -70.0)
            .collect();
        if kept.is_empty() {
            return 0.0;
        }
        let gate = lufs(kept.iter().sum::<f64>() / kept.len() as f64) - 20.0;
        let mut above: Vec<f64> = kept.into_iter().map(lufs).filter(|&l| l > gate).collect();
        if above.len() < 2 {
            return 0.0;
        }
        above.sort_by(f64::total_cmp);
        let at = |p: f64| above[((above.len() - 1) as f64 * p + 0.5) as usize];
        at(0.95) - at(0.10)
    }

    /// The energies moved to the centres of their bins, as the histogram
    /// keeps them. A block over range stays as it is.
    fn quantised(blocks: &[f64]) -> Vec<f64> {
        (blocks.iter())
            .map(|&z| match bin(z) {
                Bin::In(index) => energy(bin_lufs(index)),
                Bin::Gated | Bin::Over => z,
            })
            .collect()
    }

    fn histogram(blocks: &[f64]) -> Histogram {
        let mut histogram = Histogram::new();
        for &z in blocks {
            histogram.add(z);
        }
        histogram
    }

    /// True if a block lies within half a step of `gate`, where moving it
    /// to its bin centre can move it across the gate.
    fn near(blocks: &[f64], gate: f64) -> bool {
        blocks
            .iter()
            .any(|&z| (lufs(z) - gate).abs() <= STEP_LU / 2.0)
    }

    /// Levels in LUFS from a fixed seed: clusters of a few LU around
    /// `centres`, with rare loud outliers.
    fn random_levels(count: usize, centres: &[f64], mut seed: u64) -> Vec<f64> {
        let mut next = move || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 11) as f64 / (1_u64 << 53) as f64
        };
        (0..count)
            .map(|_| {
                let centre = centres[(next() * centres.len() as f64) as usize % centres.len()];
                let level = if next() < 0.01 {
                    centre + 30.0 * next()
                } else {
                    centre + 6.0 * (next() - 0.5)
                };
                energy(level)
            })
            .collect()
    }

    /// The reviewer's case: 49.5 % of the gating blocks at -50.09 LUFS,
    /// 49.5 % at -50.01 and 1 % at -20.50. The relative gate is -50.0475,
    /// so block by block the -50.01 blocks count and I is about -37.3; a
    /// gate by whole 0.1 LU bins read about -20.5. The histogram reads the
    /// reference within 0.001 LU.
    #[test]
    fn gating_is_block_by_block_on_the_adversarial_case() {
        let mut blocks = Vec::new();
        for _ in 0..99 {
            blocks.extend([energy(-50.09), energy(-50.01)]);
        }
        blocks.extend([energy(-20.5); 2]);
        let reference = reference_integrated(&blocks);
        assert!((reference + 37.3).abs() < 0.05, "{reference}");
        let integrated = histogram(&blocks).integrated();
        assert!(
            (integrated - reference).abs() <= STEP_LU / 2.0 + 1e-9,
            "{integrated} vs {reference}"
        );
    }

    /// On random level sequences the histogram's I and LRA are those of
    /// block-by-block gating on the blocks at their bin centres (within
    /// float rounding), and within 0.001 LU of block-by-block gating on
    /// the exact blocks whenever no block lies within half a step of a
    /// gate.
    #[test]
    fn gating_matches_the_block_by_block_reference_on_random_levels() {
        let mut exact_cases = 0;
        for seed in 0..40 {
            let centres: &[f64] = match seed % 4 {
                0 => &[-23.0],
                1 => &[-40.0, -18.0],
                2 => &[-60.0, -35.0, -12.0],
                _ => &[-75.0, -30.0],
            };
            let blocks = random_levels(500 + 97 * seed as usize, centres, seed);
            let held = histogram(&blocks);
            let centred = quantised(&blocks);
            for (what, value, on_centres, exact, gate) in [
                (
                    "I",
                    held.integrated(),
                    reference_integrated(&centred),
                    reference_integrated(&blocks),
                    held.relative_gate(INTEGRATED_GATE),
                ),
                (
                    "LRA",
                    held.loudness_range(),
                    reference_range(&centred),
                    reference_range(&blocks),
                    held.relative_gate(RANGE_GATE),
                ),
            ] {
                assert!(
                    (value - on_centres).abs() < 1e-9,
                    "seed {seed} {what}: {value} vs {on_centres} on the bin centres"
                );
                if gate.is_some_and(|gate| !near(&blocks, gate)) {
                    exact_cases += 1;
                    // LRA is a difference of two values, each within half
                    // a step.
                    assert!(
                        (value - exact).abs() <= STEP_LU,
                        "seed {seed} {what}: {value} vs {exact}"
                    );
                }
            }
        }
        assert!(exact_cases > 60, "{exact_cases} cases away from a gate");
    }

    /// Internal audio is not limited to full scale: sections at +45 and
    /// +35 dBFS read a range of 10 LU, and a block over the top of the
    /// histogram (+61.072 LUFS) reads over range (+inf), not a number.
    #[test]
    fn loud_sections_keep_their_range_and_over_range_says_so() {
        let rate = SampleRate::Hz48000;
        let mut meter = stereo(rate, &sections(rate, &[(20.0, 45.0), (20.0, 35.0)]));
        let reading = meter.read();
        assert!((reading.range - 10.0).abs() <= 0.1, "{}", reading.range);
        assert!(
            (reading.integrated - 42.4).abs() <= 0.1,
            "{}",
            reading.integrated
        );
        let loud = sine(rate, 1_000.0, 70.0, 1.0, 0);
        meter.process(&loud, &loud);
        let over = meter.read();
        assert_eq!(over.integrated, f32::INFINITY);
        assert_eq!(over.range, f32::INFINITY);
        meter.reset();
        assert_eq!(meter.read().integrated, f32::NEG_INFINITY);
    }

    /// A reset starts every window empty: after 10.05 s at -10 dBFS, a
    /// reset and 400 ms at -40 dBFS, the first gating block holds only
    /// the new audio (before the fix it held 300 ms of the old and read
    /// about -11.25 LUFS), and momentary loudness right after the reset
    /// reads -inf. The filters keep their state, so the first block also
    /// holds the K-weighting's response to the 30 dB step: +0.24 LU.
    #[test]
    fn a_reset_starts_every_window_empty() {
        let rate = SampleRate::Hz48000;
        let mut meter = stereo(rate, &sine(rate, 1_000.0, -10.0, 10.05, 0));
        meter.reset();
        assert_eq!(meter.read().momentary, f32::NEG_INFINITY);
        let quiet = sine(rate, 1_000.0, -40.0, 0.4, 482_400);
        meter.process(&quiet, &quiet);
        let integrated = meter.read().integrated;
        assert!((integrated + 40.0).abs() <= 0.3, "{integrated}");
    }

    /// After a start, a gating block counts only when it lies wholly after
    /// the start: 2.05 s at -10 dBFS while stopped, then a start and
    /// 1 s at -40 dBFS, reads -40 LUFS.
    #[test]
    fn a_start_counts_only_audio_after_it() {
        let rate = SampleRate::Hz48000;
        let mut meter = Loudness::new(rate, 2);
        meter.set_running(false);
        let loud = sine(rate, 1_000.0, -10.0, 2.05, 0);
        meter.process(&loud, &loud);
        meter.set_running(true);
        let quiet = sine(rate, 1_000.0, -40.0, 1.0, loud.len());
        meter.process(&quiet, &quiet);
        let integrated = meter.read().integrated;
        assert!((integrated + 40.0).abs() <= 0.1, "{integrated}");
    }

    /// The gain of `filter` at `freq_hz`, in dB, from a sine through it
    /// (the RMS of the last second over that of the input).
    fn measured_db(rate: SampleRate, freq_hz: f64) -> f64 {
        let mut filter = KWeighting::new(rate);
        let input = sine(rate, freq_hz, 0.0, 3.0, 0);
        let start = 2 * rate.hz() as usize;
        let mut power = [0.0; 2];
        for (n, &x) in input.iter().enumerate() {
            let y = filter.process(f64::from(x));
            if n >= start {
                power[0] += f64::from(x) * f64::from(x);
                power[1] += y * y;
            }
        }
        10.0 * (power[1] / power[0]).log10()
    }

    /// The gain of the biquads `[b0, b1, b2, a1, a2]` at `freq_hz`, in dB.
    fn response_db(sections: &[[f64; 5]], freq_hz: f64, fs: f64) -> f64 {
        let w = std::f64::consts::TAU * freq_hz / fs;
        let gain = |c: &[f64; 5]| {
            let (cos, sin) = (w.cos(), w.sin());
            let (cos2, sin2) = ((2.0 * w).cos(), (2.0 * w).sin());
            let num = (c[0] + c[1] * cos + c[2] * cos2, -(c[1] * sin + c[2] * sin2));
            let den = (1.0 + c[3] * cos + c[4] * cos2, -(c[3] * sin + c[4] * sin2));
            ((num.0 * num.0 + num.1 * num.1) / (den.0 * den.0 + den.1 * den.1)).sqrt()
        };
        sections.iter().map(|c| 20.0 * gain(c).log10()).sum()
    }

    /// The analogue prototype at `freq_hz`, in dB, with the 48 kHz table's
    /// pass-band gain: at `fs` the frequency is warped as the bilinear
    /// transform warps it; with `fs = None` it is not warped.
    fn prototype_db(freq_hz: f64, fs: Option<f64>) -> f64 {
        let omega = |f0: f64| match fs {
            Some(fs) => {
                (std::f64::consts::PI * freq_hz / fs).tan() / (std::f64::consts::PI * f0 / fs).tan()
            }
            None => freq_hz / f0,
        };
        let vh = 10.0_f64.powf(KWeighting::SHELF_DB / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let (w, q) = (omega(KWeighting::SHELF_HZ), KWeighting::SHELF_Q);
        let shelf = ((1.0 - vh * w * w).powi(2) + (vb * w / q).powi(2))
            / ((1.0 - w * w).powi(2) + (w / q).powi(2));
        let (w, q) = (omega(KWeighting::HIGH_PASS_HZ), KWeighting::HIGH_PASS_Q);
        let high_pass = w.powi(4) / ((1.0 - w * w).powi(2) + (w / q).powi(2));
        let k = (std::f64::consts::PI * KWeighting::HIGH_PASS_HZ / 48_000.0).tan();
        let table_gain = 1.0 + k / q + k * k;
        10.0 * (shelf * high_pass).log10() + 20.0 * table_gain.log10()
    }

    /// The K-weighting away from 1 kHz. At 48 kHz the filter's gain at
    /// 100 Hz and 10 kHz is that of the BS.1770-4 table, and at both rates
    /// it is that of the analogue prototype at the warped frequency, within
    /// 0.002 dB. The values are in `spec/dsp/meters.md`.
    #[test]
    fn the_k_weighting_has_the_prototype_response_at_100_hz_and_10_khz() {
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
        for rate in SampleRate::ALL {
            let fs = f64::from(rate.hz());
            for freq_hz in [100.0, 1_000.0, 10_000.0] {
                let measured = measured_db(rate, freq_hz);
                let prototype = prototype_db(freq_hz, Some(fs));
                let table_48k = response_db(&table, freq_hz, 48_000.0);
                println!(
                    "{rate:?} {freq_hz} Hz: measured {measured:.4} dB, prototype (warped) \
                     {prototype:.4}, unwarped {:.4}, 48 kHz table {table_48k:.4}",
                    prototype_db(freq_hz, None)
                );
                assert!(
                    (measured - prototype).abs() < 0.002,
                    "{rate:?} {freq_hz} Hz"
                );
                if rate == SampleRate::Hz48000 {
                    assert!((measured - table_48k).abs() < 0.002, "{freq_hz} Hz");
                }
            }
        }
    }
}
