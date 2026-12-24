//! The monophonic pitch detector and the musical scales of the vocal kinds
//! (`VocalTuner`, `Harmoniser`). See `spec/dsp/vocal_tuner.md`, "Pitch
//! detector" and "Scales". The scales and their note rules are public, so
//! a UI names the notes as the kernels do.
//!
//! The detector is a YIN difference function on a 12 kHz copy of the
//! input. It analyses a fixed window every hop and spreads the work over
//! the frames of the hop, so its result does not depend on block
//! boundaries and its cost is the same on every frame. It allocates
//! nothing.

pub use lambda_catalogue::fx::ROOTS;

use crate::{SampleRate, flush_subnormal};

use super::block::FRAMES;
use super::eq::{Coefficients, Design, FilterState, tangent};

/// The analysis rate, in Hz.
const ANALYSIS_HZ: u32 = 12_000;
/// The integration window, in analysis samples (16 ms).
const WINDOW: usize = 192;
/// The shortest period that the search reads: 1000 Hz.
const MIN_LAG: usize = 12;
/// The longest period that the search reads: about 69.8 Hz.
const MAX_LAG: usize = 172;
/// The analysis samples that one analysis reads.
const SPAN: usize = WINDOW + MAX_LAG + 1;
/// The analysis samples between two analyses (5.33 ms).
const HOP: u32 = 64;
/// The history length, a power of two above `SPAN`.
const HISTORY: usize = 512;
/// The lags that one batch of the analysis computes together.
const LANES: usize = 16;
/// The window samples that each frame of a batch adds to every lag.
const SEGMENT: usize = WINDOW / LANES;
const _: () = assert!(WINDOW.is_multiple_of(LANES));
// The batches end before the next hop, also at 48 kHz (a hop of 256 input
// frames), so each decision sees a complete analysis.
const _: () = assert!((MAX_LAG + 1).div_ceil(LANES) * LANES < HOP as usize * 4);
// A run of frames holds at most one decision.
const _: () = assert!(FRAMES <= HOP as usize * 4);
/// The anti-alias low-pass corner, in Hz.
const LOW_PASS_HZ: f32 = 2_000.0;
/// `1 / Q` of the two sections of a fourth-order Butterworth low-pass.
const BUTTERWORTH_K: [f64; 2] = [1.0 / 0.541_196_100_146_197, 1.0 / 1.306_562_964_876_376_6];
/// The first lag whose normalised difference is below this is the period.
const PICK: f32 = 0.15;
/// An unvoiced detector becomes voiced below this normalised difference.
const VOICED_ON: f32 = 0.15;
/// A voiced detector stays voiced below this normalised difference.
const VOICED_OFF: f32 = 0.3;
/// The lowest mean square of a voiced window: −55 dBFS RMS.
const SILENCE: f32 = 3.162_277_7e-6;

// The pitch classes of each scale, in semitones above the root.
/// Every semitone.
pub const CHROMATIC: &[i32] = &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
/// The major scale.
pub const MAJOR: &[i32] = &[0, 2, 4, 5, 7, 9, 11];
/// The natural minor scale.
pub const MINOR: &[i32] = &[0, 2, 3, 5, 7, 8, 10];
/// The major pentatonic scale.
pub const PENTATONIC_MAJOR: &[i32] = &[0, 2, 4, 7, 9];
/// The minor pentatonic scale.
pub const PENTATONIC_MINOR: &[i32] = &[0, 3, 5, 7, 10];
/// The Dorian mode.
pub const DORIAN: &[i32] = &[0, 2, 3, 5, 7, 9, 10];
/// The Mixolydian mode.
pub const MIXOLYDIAN: &[i32] = &[0, 2, 4, 5, 7, 9, 10];

/// The pitch classes of the scale whose choice label is `label` (`Major`,
/// `Pent. minor`), as the vocal kinds name them; `None` for another label.
pub fn scale_named(label: &str) -> Option<&'static [i32]> {
    match label {
        "Chromatic" => Some(CHROMATIC),
        "Major" => Some(MAJOR),
        "Minor" => Some(MINOR),
        "Pent. major" => Some(PENTATONIC_MAJOR),
        "Pent. minor" => Some(PENTATONIC_MINOR),
        "Dorian" => Some(DORIAN),
        "Mixolydian" => Some(MIXOLYDIAN),
        _ => None,
    }
}

/// The position of `note` in `scale` on `root`: its octave and its index
/// in the scale, or `None` if the scale does not hold the note.
fn degree(scale: &[i32], root: i32, note: i32) -> Option<(i32, usize)> {
    let above = note - root;
    let class = above.rem_euclid(12);
    let index = scale.iter().position(|&pitch| pitch == class)?;
    Some((above.div_euclid(12), index))
}

/// True if `scale` on `root` holds `note`.
pub fn in_scale(scale: &[i32], root: i32, note: i32) -> bool {
    degree(scale, root, note).is_some()
}

/// The note of `scale` on `root` nearest to `midi`. A tie goes to the
/// lower note.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "MIDI values are clamped to a small range first"
)]
pub fn nearest_note(scale: &[i32], root: i32, midi: f32) -> i32 {
    let midi = midi.clamp(0.0, 140.0);
    let centre = midi.round() as i32;
    let mut best = centre;
    let mut distance = f32::INFINITY;
    // No scale has a gap above 3 semitones, so the nearest note is within
    // 2 of the rounded value.
    for note in centre - 2..=centre + 2 {
        let away = (midi - note as f32).abs();
        if in_scale(scale, root, note) && away < distance {
            best = note;
            distance = away;
        }
    }
    best
}

/// The note `steps` scale steps from `note` in `scale` on `root`: with a
/// seven-note scale, 2 steps is a third and 7 an octave. A note outside
/// the scale moves from the nearest scale note below it.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "scales have at most 12 notes"
)]
pub fn scale_step(scale: &[i32], root: i32, note: i32, steps: i32) -> i32 {
    let (octave, index, from) = (0..12)
        .find_map(|below| {
            degree(scale, root, note - below).map(|(octave, index)| (octave, index, note - below))
        })
        .unwrap_or((0, 0, note));
    let count = scale.len() as i32;
    let total = index as i32 + steps;
    let target =
        root + 12 * (octave + total.div_euclid(count)) + scale[total.rem_euclid(count) as usize];
    target + (note - from)
}

/// A monophonic YIN pitch detector with a voicing decision.
///
/// It low-passes the input and keeps every 4th (48 kHz) or 8th (96 kHz)
/// frame. Every 64 analysis samples (a hop) it takes a snapshot of the
/// last 365 and starts an analysis, and decides at the next hop. The
/// estimate stays until then.
///
/// The spec computes one lag of the difference function per input frame.
/// Here a batch of [`LANES`] lags runs over [`LANES`] frames instead: on
/// each frame every lag of the batch adds the next [`SEGMENT`] window
/// terms. The lags are independent sums, so they vectorize, and each adds
/// its terms in window order, so its bits are those of the spec. (A lane
/// starts at +0; a square is never -0, so the sign of the start of a sum
/// does not matter.) The cost is still the same on every frame of an
/// analysis.
#[derive(Clone, Debug)]
pub(crate) struct PitchDetector {
    decimation: u32,
    count: u32,
    coefficients: [Coefficients; 2],
    low_pass: [FilterState; 2],
    history: [f32; HISTORY],
    newest: usize,
    filled: usize,
    since: u32,
    /// The analysed samples, newest first. The zeros after `SPAN` let the
    /// last batch run full; its lags past `MAX_LAG + 1` are dropped.
    snapshot: [f32; SPAN + LANES],
    /// The first lag of the running batch, `1..=MAX_LAG + 1`; `DONE` when
    /// the analysis is complete; 0 when none runs.
    lag: usize,
    /// The frames of the running batch that are done, `0..LANES`.
    segment: usize,
    /// The partial difference sums of the lags of the running batch.
    partial: [f32; LANES],
    /// True when the snapshot window is below the silence floor.
    silent: bool,
    difference: [f32; MAX_LAG + 2],
    normalised: [f32; MAX_LAG + 2],
    sum: f32,
    voiced: bool,
    midi: f32,
}

/// The lag cursor of a complete analysis.
const DONE: usize = MAX_LAG + 2;

impl PitchDetector {
    /// A cleared detector for `rate`. It does not allocate.
    pub(crate) fn new(rate: SampleRate) -> Self {
        let rate_hz = f64::from(rate.hz());
        let g = tangent(LOW_PASS_HZ, rate_hz);
        Self {
            decimation: rate.hz() / ANALYSIS_HZ,
            count: 0,
            coefficients: BUTTERWORTH_K.map(|k| Design::hp_lp(g, k, 1.0).into()),
            low_pass: [FilterState::default(); 2],
            history: [0.0; HISTORY],
            newest: 0,
            filled: 0,
            since: 0,
            snapshot: [0.0; SPAN + LANES],
            lag: 0,
            segment: 0,
            partial: [0.0; LANES],
            silent: true,
            difference: [0.0; MAX_LAG + 2],
            normalised: [1.0; MAX_LAG + 2],
            sum: 0.0,
            voiced: false,
            midi: 0.0,
        }
    }

    /// The last estimate: the fundamental as a MIDI note number with a
    /// fraction (69.0 is 440 Hz), or `None` while unvoiced.
    pub(crate) fn midi(&self) -> Option<f32> {
        self.voiced.then_some(self.midi)
    }

    /// Takes the input of one run of at most [`FRAMES`] frames. Returns the
    /// frame where a decision was made (once per hop, so at most once per
    /// run), if any: the estimate can have changed there.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the filtered sample is stored in f32"
    )]
    pub(crate) fn push(&mut self, input: &[f32]) -> Option<usize> {
        // The filter states stay in locals, out of memory, for the run.
        let [mut first, mut second] = self.low_pass;
        let mut filtered = [0.0; FRAMES];
        for (filtered, &input) in filtered.iter_mut().zip(input) {
            let x = first.tick_lone(f64::from(input), self.coefficients[0]);
            *filtered = second.tick_lone(x, self.coefficients[1]) as f32;
        }
        self.low_pass = [first, second];
        let mut decided = None;
        for (frame, &filtered) in filtered[..input.len()].iter().enumerate() {
            self.count += 1;
            if self.count >= self.decimation {
                self.count = 0;
                self.newest = (self.newest + 1) % HISTORY;
                self.history[self.newest] = flush_subnormal(filtered);
                self.filled = (self.filled + 1).min(SPAN);
                self.since += 1;
                if self.since >= HOP {
                    self.since = 0;
                    decided = Some(frame);
                    if self.lag == DONE {
                        self.decide();
                    } else {
                        self.voiced = false;
                    }
                    self.start();
                }
            }
            if (1..DONE).contains(&self.lag) {
                self.analyse();
            }
        }
        decided
    }

    /// Runs one frame of the running batch. The last frame of a batch
    /// stores its lags in lag order, so the running sum keeps its order.
    #[allow(clippy::cast_precision_loss, reason = "lags are small")]
    fn analyse(&mut self) {
        let first = self.lag;
        let start = self.segment * SEGMENT;
        let window = &self.snapshot[start..start + SEGMENT];
        let lagged = &self.snapshot[start + first..start + first + SEGMENT + LANES - 1];
        let mut partial = self.partial;
        for (&a, lagged) in window.iter().zip(lagged.windows(LANES)) {
            for (sum, &b) in partial.iter_mut().zip(lagged) {
                *sum += (a - b) * (a - b);
            }
        }
        self.segment += 1;
        if self.segment < LANES {
            self.partial = partial;
            return;
        }
        let end = (first + LANES).min(DONE);
        for (lag, d) in (first..end).zip(partial) {
            self.difference[lag] = d;
            self.sum += d;
            self.normalised[lag] = if self.sum > 0.0 {
                d * lag as f32 / self.sum
            } else {
                1.0
            };
        }
        self.lag = end;
        self.segment = 0;
        self.partial = [0.0; LANES];
    }

    /// Takes the snapshot of a new analysis, once the history is full.
    #[allow(clippy::cast_precision_loss, reason = "the window is small")]
    fn start(&mut self) {
        if self.filled < SPAN {
            self.lag = 0;
            return;
        }
        for (age, sample) in self.snapshot[..SPAN].iter_mut().enumerate() {
            *sample = self.history[(self.newest + HISTORY - age) % HISTORY];
        }
        let energy = self.snapshot[..WINDOW].iter().map(|&v| v * v).sum::<f32>() / WINDOW as f32;
        self.silent = energy < SILENCE;
        self.sum = 0.0;
        self.segment = 0;
        self.partial = [0.0; LANES];
        self.lag = if self.silent { DONE } else { 1 };
    }

    /// Decides voicing and the period from a complete analysis.
    #[allow(
        clippy::cast_precision_loss,
        reason = "lags and the window are far below 2^24"
    )]
    fn decide(&mut self) {
        if self.silent {
            self.voiced = false;
            return;
        }
        let normalised = &self.normalised;
        let difference = &self.difference;
        let range = MIN_LAG..=MAX_LAG;
        let lag = range
            .clone()
            .find(|&lag| normalised[lag] < PICK)
            .map_or_else(
                || {
                    range.fold(MIN_LAG, |best, lag| {
                        if normalised[lag] < normalised[best] {
                            lag
                        } else {
                            best
                        }
                    })
                },
                |mut lag| {
                    while lag < MAX_LAG && normalised[lag + 1] < normalised[lag] {
                        lag += 1;
                    }
                    lag
                },
            );
        let threshold = if self.voiced { VOICED_OFF } else { VOICED_ON };
        if normalised[lag] >= threshold {
            self.voiced = false;
            return;
        }
        // The normalisation tilts the dip, so the period is at the local
        // minimum of the raw difference next to the picked lag.
        let mut lag = lag;
        while lag < MAX_LAG && difference[lag + 1] < difference[lag] {
            lag += 1;
        }
        while lag > MIN_LAG && difference[lag - 1] < difference[lag] {
            lag -= 1;
        }
        let (before, at, after) = (difference[lag - 1], difference[lag], difference[lag + 1]);
        let curve = before - 2.0 * at + after;
        let offset = if curve > 0.0 {
            (0.5 * (before - after) / curve).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let period = lag as f32 + offset;
        self.midi = 69.0 + 12.0 * (ANALYSIS_HZ as f32 / (440.0 * period)).log2();
        self.voiced = true;
    }

    /// Clears the filters, the history, the analysis and the estimate.
    pub(crate) fn reset(&mut self) {
        self.count = 0;
        self.low_pass = [FilterState::default(); 2];
        self.history.fill(0.0);
        self.newest = 0;
        self.filled = 0;
        self.since = 0;
        self.snapshot.fill(0.0);
        self.lag = 0;
        self.segment = 0;
        self.partial = [0.0; LANES];
        self.silent = true;
        self.difference.fill(0.0);
        self.normalised.fill(1.0);
        self.sum = 0.0;
        self.voiced = false;
        self.midi = 0.0;
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "test signals have bounded frame counts"
)]
mod tests {
    use super::*;

    fn sine(rate: SampleRate, hz: f64, frames: usize) -> impl Iterator<Item = f32> {
        (0..frames).map(move |n| {
            (0.5 * (std::f64::consts::TAU * hz * n as f64 / f64::from(rate.hz())).sin()) as f32
        })
    }

    /// Sines across the range read within 2 cents at both rates, with a
    /// harmonic that is louder than the fundamental too.
    #[test]
    fn sines_read_within_two_cents() {
        for rate in SampleRate::ALL {
            // 24 frequencies, log spaced from 72 Hz to 990 Hz.
            for hz in (0..24).map(|i| 72.0 * (990.0_f64 / 72.0).powf(f64::from(i) / 23.0)) {
                for harmonic in [0.0, 1.5] {
                    let mut detector = PitchDetector::new(rate);
                    let mut readings = Vec::new();
                    let rate_hz = f64::from(rate.hz());
                    for n in 0..rate.hz() as usize / 2 {
                        let t = std::f64::consts::TAU * hz * n as f64 / rate_hz;
                        let x = 0.3 * (t.sin() + harmonic * (2.0 * t).sin());
                        if detector.push(&[x as f32]).is_some() {
                            readings.push(detector.midi());
                        }
                    }
                    let expected = 69.0 + 12.0 * (hz / 440.0).log2();
                    let settled = &readings[readings.len() / 2..];
                    for reading in settled {
                        let midi = reading.expect("a sine is voiced");
                        let cents = (f64::from(midi) - expected) * 100.0;
                        assert!(
                            cents.abs() < 2.0,
                            "{rate:?} {hz} Hz x{harmonic}: {cents} cents"
                        );
                    }
                }
            }
        }
    }

    /// Noise and silence are unvoiced.
    #[test]
    fn noise_and_silence_are_unvoiced() {
        for rate in SampleRate::ALL {
            let mut detector = PitchDetector::new(rate);
            let mut seed = 0x1234_5678_u32;
            let mut voiced = 0;
            for _ in 0..rate.hz() {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let x = (f64::from(seed) / f64::from(u32::MAX) - 0.5) as f32;
                if detector.push(&[x]).is_some() && detector.midi().is_some() {
                    voiced += 1;
                }
            }
            assert_eq!(voiced, 0, "{rate:?}");
            let mut silent = PitchDetector::new(rate);
            for x in sine(rate, 440.0, rate.hz() as usize) {
                silent.push(&[x * 1e-4]);
            }
            assert_eq!(silent.midi(), None, "{rate:?}");
        }
    }

    /// The scales snap and step as the spec examples say.
    #[test]
    fn scales_snap_and_step() {
        // C# between C and D in C major: a tie goes to the lower note.
        assert_eq!(nearest_note(MAJOR, 0, 61.0), 60);
        assert_eq!(nearest_note(MAJOR, 0, 61.2), 62);
        assert_eq!(nearest_note(CHROMATIC, 0, 61.4), 61);
        assert_eq!(nearest_note(PENTATONIC_MINOR, 9, 70.4), 69);
        // C4 + 2 steps in C major is E4; D4 + 2 is F4; C4 - 2 is A3.
        assert_eq!(scale_step(MAJOR, 0, 60, 2), 64);
        assert_eq!(scale_step(MAJOR, 0, 62, 2), 65);
        assert_eq!(scale_step(MAJOR, 0, 60, -2), 57);
        assert_eq!(scale_step(MAJOR, 0, 60, 7), 72);
        assert_eq!(scale_step(MAJOR, 0, 60, -12), 40);
        // G major: B + 2 steps is D.
        assert_eq!(scale_step(MAJOR, 7, 71, 2), 74);
        assert_eq!(scale_step(PENTATONIC_MAJOR, 0, 60, 5), 72);
        // A note outside the scale keeps its offset from the note below.
        assert_eq!(scale_step(MAJOR, 0, 61, 2), 65);
    }
}
