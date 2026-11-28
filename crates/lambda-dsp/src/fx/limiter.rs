//! The look-ahead peak limiter. The contract is `spec/dsp/limiter.md`.

use super::Memo;
use super::dynamics::time_step;
use crate::math::{fast_db_to_gain, fast_gain_to_db};
use crate::true_peak::{DELAY, TAPS, interval_peak};
use crate::{
    Kernel, KernelConfig, MeterDesc, MeterId, MeterRead, PARAM_RAMP_MS, ParamDesc, ParamId,
    SUBNORMAL_FLOOR, SampleRate, Smoother, Unit, db_to_gain, flush_subnormal, gain_to_db,
};

/// The fixed-point scale of the moving average: `e = 1` is `Q`.
const Q: u32 = 1 << 24;
/// The largest look-ahead in frames: 1.5 ms at 96 kHz. The buffers have
/// this size at both rates, so `new` does not allocate (a [`crate::Transfer`]
/// builds a kernel).
const MAX_LOOK_AHEAD: usize = 144;
/// The largest window: the look-ahead and the current frame.
const MAX_WINDOW: usize = MAX_LOOK_AHEAD + 1;
/// The stated true-peak margin of true-peak mode, in dB over the ceiling
/// (`spec/dsp/limiter.md`, "Ceiling guarantee").
pub const TRUE_PEAK_MARGIN_DB: f32 = 0.1;
/// The detector uses every phase of the annex 2 filter at both rates: 4×
/// oversampling, so the margin at 96 kHz is as small as at 48 kHz.
const ALL_PHASES: [usize; 4] = [0, 1, 2, 3];
/// The mode bits of frames `n` to `n - D`: the detector runs while one of
/// them entered in true-peak mode.
const DETECTING: u8 = (1 << (DELAY + 1)) - 1;
/// The mode bit of frame `n - D`: its true-peak gain guards it.
const GUARDED: u8 = 1 << DELAY;
/// The labels of the `detect` choice.
const DETECT_LABELS: &[&str] = &["Sample", "True peak"];

/// A linked look-ahead peak limiter with a fixed 1.5 ms look-ahead.
///
/// No output sample is above the ceiling, for any finite input. The audio
/// goes through a delay of `L` frames. The gain path finds the needed gain
/// of each undelayed frame, takes its sliding minimum over `L + 1` frames,
/// lets it recover with the release time and averages it over the same
/// window, so the gain is down when a peak leaves the delay.
///
/// In true-peak mode the gain computer also reads the oversampled peak of
/// the driven signal (BS.1770 annex 2), [`DELAY`] frames late, so true
/// peaks stay within a stated margin of the ceiling. Sample mode runs the
/// sample-peak code alone.
#[derive(Debug)]
pub struct Limiter {
    rate: SampleRate,
    /// The look-ahead `L` in frames.
    look_ahead: usize,
    drive: Smoother,
    ceiling_db: f32,
    /// The linear ceiling.
    ceiling: f32,
    release_step: f32,
    /// The release state `E`: the reduction in dB.
    release: f64,
    /// The driven audio of the last `L` frames, per channel.
    audio: [[f32; MAX_LOOK_AHEAD]; 2],
    /// The needed gain `r` of the last `L` frames.
    needed: [f32; MAX_LOOK_AHEAD],
    /// The position in `audio` and `needed`: the oldest frame.
    cursor: usize,
    window: MinWindow,
    /// The fixed-point gains `q` of the last `L + 1` frames.
    averaged: [u32; MAX_WINDOW],
    /// The position in `averaged`: the oldest frame.
    average_cursor: usize,
    /// The sum of `averaged`.
    sum: u64,
    /// The frame count, for the window stamps. It wraps.
    frame: u32,
    reduction: f32,
    detector_db: f32,
    /// True in true-peak mode: frames that enter now are true-peak frames.
    true_peak: bool,
    /// Bit j is set if frame `n - j` entered in true-peak mode.
    modes: u8,
    /// The true-peak needed gain `t` that entered in each of the last `L`
    /// frames: `t[n - D]` at frame n. Indexed with `cursor`.
    true_needed: [f32; MAX_LOOK_AHEAD],
    /// The interpolated peak between the frames `n - D - 1` and `n - D`.
    interval: f32,
    /// The largest level that the gain computer saw in the block.
    detected_db: f32,
    /// `fast_gain_to_db` of the held gain: it often holds for many frames.
    held_db: Memo,
    /// `fast_db_to_gain` of the release state: it holds while `E` holds.
    release_gain: Memo,
}

/// The sliding minimum of the needed gain: a monotonic deque of (frame,
/// value) pairs in a ring of `capacity` entries. Values rise from front to
/// back.
#[derive(Debug)]
struct MinWindow {
    entries: [(u32, f32); MAX_WINDOW],
    capacity: usize,
    head: usize,
    len: usize,
}

impl MinWindow {
    fn new(capacity: usize) -> Self {
        Self {
            entries: [(0, 1.0); MAX_WINDOW],
            capacity,
            head: 0,
            len: 0,
        }
    }

    /// Adds `value` for `frame` and returns the minimum over the frames
    /// `frame - span ..= frame`. Frames before the first push count as 1.
    /// `span` is below the capacity.
    fn push(&mut self, frame: u32, value: f32, span: u32) -> f32 {
        let capacity = self.capacity;
        // `head < capacity` and `len <= capacity`, so one subtraction wraps.
        let wrap = |index: usize| {
            if index >= capacity {
                index - capacity
            } else {
                index
            }
        };
        while self.len > 0 && frame.wrapping_sub(self.entries[self.head].0) > span {
            self.head = wrap(self.head + 1);
            self.len -= 1;
        }
        while self.len > 0 && self.entries[wrap(self.head + self.len - 1)].1 >= value {
            self.len -= 1;
        }
        self.entries[wrap(self.head + self.len)] = (frame, value);
        self.len += 1;
        self.entries[self.head].1
    }

    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}

/// The largest `f32` gain `r <= 1` with `r * peak <= ceiling` after rounding.
fn needed_gain(peak: f32, ceiling: f32) -> f32 {
    if peak <= ceiling {
        return 1.0;
    }
    let mut gain = ceiling / peak;
    while gain * peak > ceiling {
        gain = gain.next_down();
    }
    gain
}

impl Limiter {
    /// The settled static curve.
    pub(crate) fn transfer(&self) -> LimiterCurve {
        LimiterCurve {
            drive_db: self.drive.value(),
            ceiling_db: self.ceiling_db,
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the look-ahead is at most 144 frames"
    )]
    fn span(&self) -> u32 {
        self.look_ahead as u32
    }

    /// The true-peak needed gain `t[n - D]` and its level `z[n - D]`, at
    /// frame n before `driven` enters the delay: the largest of the sample
    /// `s[n - D]` and the interpolated points on both sides of it, over the
    /// channels.
    fn true_needed_gain(&mut self, driven: [f32; 2], channels: usize) -> (f32, f32) {
        let span = self.look_ahead;
        let mut interval = 0.0_f32;
        let mut sample = 0.0_f32;
        for (audio, newest) in self.audio.iter().zip(driven).take(channels) {
            // `window[k]` is `s[n - k]`. `cursor < span` and `k < TAPS <= span`,
            // so one subtraction wraps the index.
            let window: [f32; TAPS] = std::array::from_fn(|k| {
                if k == 0 {
                    newest
                } else {
                    let index = self.cursor + span - k;
                    audio[if index >= span { index - span } else { index }]
                }
            });
            interval = interval.max(interval_peak(&ALL_PHASES, |k| window[k]));
            sample = sample.max(window[DELAY].abs());
        }
        let level = sample.max(self.interval).max(interval);
        self.interval = interval;
        (needed_gain(level, self.ceiling), level)
    }
}

/// The settled static curve of a [`Limiter`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct LimiterCurve {
    drive_db: f32,
    ceiling_db: f32,
}

impl LimiterCurve {
    /// The output level for an input level of `input_db`, both in dBFS.
    pub(crate) fn output_db(self, input_db: f32) -> f32 {
        (input_db + self.drive_db).min(self.ceiling_db)
    }
}

impl Kernel for Limiter {
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::linear(1, "drive_db", "Drive", Unit::Db, 0.0, 24.0, 0.0),
        ParamDesc::linear(2, "ceiling_db", "Ceiling", Unit::Db, -12.0, 0.0, -1.0),
        ParamDesc::log(3, "release_ms", "Release", Unit::Ms, 10.0, 1_000.0, 100.0),
        ParamDesc::choice(4, "detect", "Detect", DETECT_LABELS, 0),
    ];

    const METERS: &'static [MeterDesc] = &[
        MeterDesc::DETECTOR,
        MeterDesc {
            id: MeterId(2),
            key: "detected_peak_db",
            name: "Detected peak",
            unit: Unit::Db,
            read: MeterRead::Max,
            group: None,
        },
    ];

    /// 1.5 ms: 72 frames at 48 kHz, 144 at 96 kHz.
    fn latency(rate: SampleRate) -> u32 {
        rate.hz() * 3 / 2_000
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let look_ahead = Self::latency(rate) as usize;
        let params = Self::PARAMS;
        let ceiling_db = params[1].default;
        let mut kernel = Self {
            rate,
            look_ahead,
            drive: Smoother::new(params[0].default, rate, PARAM_RAMP_MS),
            ceiling_db,
            ceiling: db_to_gain(ceiling_db),
            release_step: time_step(params[2].default, rate),
            release: 0.0,
            audio: [[0.0; MAX_LOOK_AHEAD]; 2],
            needed: [1.0; MAX_LOOK_AHEAD],
            cursor: 0,
            window: MinWindow::new(look_ahead + 1),
            averaged: [Q; MAX_WINDOW],
            average_cursor: 0,
            sum: 0,
            frame: 0,
            reduction: 0.0,
            detector_db: f32::NEG_INFINITY,
            true_peak: false,
            modes: 0,
            true_needed: [1.0; MAX_LOOK_AHEAD],
            interval: 0.0,
            detected_db: f32::NEG_INFINITY,
            held_db: Memo::new(1.0, fast_gain_to_db),
            release_gain: Memo::new(0.0, fast_db_to_gain),
        };
        kernel.reset();
        kernel
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.drive.set_target(value),
            2 => {
                self.ceiling_db = value;
                self.ceiling = db_to_gain(value);
            }
            3 => self.release_step = time_step(value, self.rate),
            // The mode of each frame is the mode when it entered.
            4 => self.true_peak = value >= 0.5,
            _ => {}
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "e is in 0..=1, so e * Q is in 0..=2^24; the sum is below 2^32"
    )]
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let span = self.span();
        let window = self.look_ahead + 1;
        let window_q = (window as f64) * f64::from(Q);
        let mut peak = 0.0_f32;
        let mut lowest_gain = 1.0_f32;
        let mut detected = 0.0_f32;
        // A settled drive gives the same gain on every frame of the block,
        // with the same conversion as a moving one: block splits keep bits.
        let settled_drive = self
            .drive
            .is_settled()
            .then(|| fast_db_to_gain(self.drive.value()));
        for frame in 0..channels[0].len() {
            // Steps 1 and 2: drive and the needed gain.
            let drive = match settled_drive {
                Some(drive) => drive,
                None => fast_db_to_gain(self.drive.tick()),
            };
            let mut driven = [0.0_f32; 2];
            let mut level = 0.0_f32;
            for (sample, channel) in driven.iter_mut().zip(channels.iter()) {
                peak = peak.max(channel[frame].abs());
                *sample = flush_subnormal(drive * channel[frame]);
                level = level.max(sample.abs());
            }
            let needed = needed_gain(level, self.ceiling);
            // While frame n or one of the D frames before it is a true-peak
            // frame: the needed gain of frame n - D from its oversampled
            // peak, which the window takes with the sample gain. It guards
            // frame n - D in step 6 only if that frame is a true-peak frame.
            self.modes = (self.modes << 1) | u8::from(self.true_peak);
            let mut true_needed = 1.0;
            let entering = if self.modes & DETECTING != 0 {
                let (gain, level) = self.true_needed_gain(driven, channels.len());
                if self.modes & GUARDED != 0 {
                    true_needed = gain;
                }
                detected = detected.max(level);
                needed.min(gain)
            } else {
                self.interval = 0.0;
                detected = detected.max(level);
                needed
            };
            // Step 3: the sliding minimum.
            let held = self.window.push(self.frame, entering, span);
            self.frame = self.frame.wrapping_add(1);
            // Step 4: the release, in dB.
            let target = if held < 1.0 {
                -self.held_db.get(held, fast_gain_to_db)
            } else {
                0.0
            };
            let target = f64::from(target);
            if target > self.release {
                self.release = target;
            } else {
                self.release += f64::from(self.release_step) * (target - self.release);
            }
            if self.release < f64::from(SUBNORMAL_FLOOR) {
                self.release = 0.0;
            }
            let recovered = if self.release > 0.0 {
                self.release_gain
                    .get(-(self.release as f32), fast_db_to_gain)
                    .min(held)
            } else {
                1.0
            };
            // Step 5: the moving average, in exact integers.
            let quantum = (recovered * Q as f32) as u32;
            let oldest = std::mem::replace(&mut self.averaged[self.average_cursor], quantum);
            self.sum = self.sum + u64::from(quantum) - u64::from(oldest);
            self.average_cursor += 1;
            if self.average_cursor == window {
                self.average_cursor = 0;
            }
            let average = (self.sum as f64 / window_q) as f32;
            // Step 6: the applied gain is at most the needed gain of the
            // frame that leaves the delay. Its true-peak gain entered L - D
            // frames ago; it is 1 for a sample frame, so Sample mode keeps
            // its bits.
            // `cursor < L` and `D < L`: one subtraction wraps the index.
            let guard = self.cursor + DELAY;
            let guard = if guard >= self.look_ahead {
                guard - self.look_ahead
            } else {
                guard
            };
            let leaving = std::mem::replace(&mut self.needed[self.cursor], needed)
                .min(self.true_needed[guard]);
            self.true_needed[self.cursor] = true_needed;
            let gain = average.min(leaving);
            lowest_gain = lowest_gain.min(gain);
            // Step 7: the delayed audio.
            for (index, channel) in channels.iter_mut().enumerate() {
                let slot = &mut self.audio[index][self.cursor];
                let delayed = std::mem::replace(slot, driven[index]);
                channel[frame] = flush_subnormal(gain * delayed);
            }
            self.cursor += 1;
            if self.cursor == self.look_ahead {
                self.cursor = 0;
            }
        }
        self.reduction = if lowest_gain < 1.0 {
            -gain_to_db(lowest_gain)
        } else {
            0.0
        };
        self.detector_db = gain_to_db(peak.max(SUBNORMAL_FLOOR));
        self.detected_db = gain_to_db(detected.max(SUBNORMAL_FLOOR));
    }

    fn reset(&mut self) {
        self.drive.jump(self.drive.target());
        self.release = 0.0;
        self.audio = [[0.0; MAX_LOOK_AHEAD]; 2];
        self.needed.fill(1.0);
        self.cursor = 0;
        self.window.clear();
        self.averaged.fill(Q);
        self.average_cursor = 0;
        self.sum = u64::from(Q) * (self.look_ahead as u64 + 1);
        self.frame = 0;
        self.reduction = 0.0;
        self.detector_db = f32::NEG_INFINITY;
        // The zero history before a reset counts as entered in the mode.
        self.modes = if self.true_peak { u8::MAX } else { 0 };
        self.true_needed.fill(1.0);
        self.interval = 0.0;
        self.detected_db = f32::NEG_INFINITY;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.reduction
    }

    fn meters(&self, values: &mut [f32]) {
        for (value, meter) in values.iter_mut().zip([self.detector_db, self.detected_db]) {
            *value = meter;
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    reason = "test stimuli have small frame counts; the pass-through checks are exact"
)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width};

    fn limiter(rate: SampleRate, width: Width, params: &[(u16, f32)]) -> Limiter {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid config");
        let mut kernel = Limiter::new(&config);
        for &(id, value) in params {
            kernel.set_param(ParamId(id), value);
        }
        kernel.reset();
        kernel
    }

    /// `input` through `kernel` in blocks of `block` frames.
    fn render(kernel: &mut Limiter, input: &[Vec<f32>], block: usize) -> Vec<Vec<f32>> {
        let mut output = input.to_vec();
        let frames = output[0].len();
        for first in (0..frames).step_by(block) {
            let end = (first + block).min(frames);
            let mut channels: Vec<&mut [f32]> = output
                .iter_mut()
                .map(|channel| &mut channel[first..end])
                .collect();
            kernel.process(&mut channels);
        }
        output
    }

    fn frames(rate: SampleRate, ms: u32) -> usize {
        (rate.hz() * ms / 1_000) as usize
    }

    fn look_ahead(rate: SampleRate) -> usize {
        Limiter::latency(rate) as usize
    }

    /// Uniform noise of peak `peak` from a fixed seed.
    fn noise(frames: usize, peak: f32, mut seed: u32) -> Vec<f32> {
        (0..frames)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 8) as f32 / 8_388_608.0 - 1.0) * peak
            })
            .collect()
    }

    fn sine(rate: SampleRate, freq_hz: f64, amplitude: f64, frames: usize) -> Vec<f32> {
        let fs = f64::from(rate.hz());
        (0..frames)
            .map(|n| (amplitude * (TAU * freq_hz * n as f64 / fs).sin()) as f32)
            .collect()
    }

    /// The worst-case stimuli of the spec for a ceiling of `ceiling` (linear),
    /// one channel each: steps, impulse trains and sine bursts 12 dB over
    /// the ceiling, and loud noise.
    fn worst_cases(rate: SampleRate, ceiling: f32) -> Vec<(String, Vec<f32>)> {
        let l = look_ahead(rate);
        let mut cases = Vec::new();
        let quiet = frames(rate, 10);
        let mut step = vec![0.0; quiet];
        step.extend(std::iter::repeat_n(1.0, frames(rate, 40)));
        step.extend(std::iter::repeat_n(-1.0, frames(rate, 40)));
        cases.push(("full-scale step".to_owned(), step));
        for spacing in [1, 2, l / 2, l, l + 1, 2 * l] {
            let mut train = vec![0.0; frames(rate, 40)];
            for (count, n) in (0..frames(rate, 30)).step_by(spacing).enumerate() {
                train[n] = if count % 2 == 0 { 4.0 } else { -4.0 };
            }
            cases.push((format!("impulse train every {spacing} frames"), train));
        }
        for freq_hz in [1_000.0, 10_000.0] {
            let on = frames(rate, 20);
            let mut burst = sine(rate, freq_hz, f64::from(ceiling) * 4.0, 6 * on);
            for (n, sample) in burst.iter_mut().enumerate() {
                if (n / on) % 2 == 1 {
                    *sample = 0.0;
                }
            }
            cases.push((format!("{freq_hz} Hz burst 12 dB over"), burst));
        }
        cases.push((
            "noise of peak 8".to_owned(),
            noise(frames(rate, 100), 8.0, 7),
        ));
        cases
    }

    fn assert_below(output: &[Vec<f32>], ceiling: f32, what: &str) {
        for (side, channel) in output.iter().enumerate() {
            for (n, sample) in channel.iter().enumerate() {
                assert!(
                    sample.abs() <= ceiling,
                    "{what}: side {side} frame {n}: {sample} above {ceiling}"
                );
            }
        }
    }

    /// The safety property: no output sample is above the ceiling on any
    /// worst-case stimulus, at both rates, mono and stereo, for every block
    /// size; and the output does not depend on the block size.
    #[test]
    fn no_sample_exceeds_the_ceiling() {
        let points: [&[(u16, f32)]; 4] = [
            &[],
            &[(1, 24.0)],
            &[(2, -12.0), (3, 10.0)],
            &[(1, 24.0), (2, -12.0), (3, 10.0)],
        ];
        for rate in SampleRate::ALL {
            for params in points {
                let ceiling_db = params.iter().find(|p| p.0 == 2).map_or(-1.0, |p| p.1);
                let ceiling = db_to_gain(ceiling_db);
                for (name, left) in worst_cases(rate, ceiling) {
                    // The right side differs: inverted, smaller and later.
                    let right: Vec<f32> = std::iter::repeat_n(0.0, 13)
                        .chain(left.iter().map(|x| -0.8 * x))
                        .take(left.len())
                        .collect();
                    for width in Width::ALL {
                        let input = [left.clone(), right.clone()][..width.channels()].to_vec();
                        let mut whole = None;
                        for block in [1024, 1, 7, 64] {
                            let mut kernel = limiter(rate, width, params);
                            let output = render(&mut kernel, &input, block);
                            let what =
                                format!("{rate:?} {width:?} {params:?} {name} block {block}");
                            assert_below(&output, ceiling, &what);
                            match &whole {
                                None => whole = Some(output),
                                Some(whole) => assert_eq!(&output, whole, "{what}"),
                            }
                        }
                    }
                }
            }
        }
    }

    /// The ceiling holds while every parameter changes each block: each
    /// output sample meets the ceiling that its input frame entered with.
    #[test]
    fn the_ceiling_holds_through_parameter_changes() {
        for rate in SampleRate::ALL {
            let l = look_ahead(rate);
            let input = noise(frames(rate, 500), 8.0, 99);
            let mut kernel = limiter(rate, Width::Mono, &[]);
            let mut ceilings = Vec::new();
            let mut output = input.clone();
            for (index, block) in output.chunks_mut(64).enumerate() {
                let step = index as f32;
                let ceiling_db = -12.0 + (step * 1.7) % 12.0;
                kernel.set_param(ParamId(1), (step * 5.3) % 24.0);
                kernel.set_param(ParamId(2), ceiling_db);
                kernel.set_param(ParamId(3), 10.0 + (step * 97.0) % 990.0);
                ceilings.extend(std::iter::repeat_n(db_to_gain(ceiling_db), block.len()));
                kernel.process(&mut [block]);
            }
            assert!(output[..l].iter().all(|&y| y == 0.0));
            for n in l..output.len() {
                assert!(
                    output[n].abs() <= ceilings[n - l],
                    "{rate:?} frame {n}: {} above {}",
                    output[n],
                    ceilings[n - l]
                );
            }
        }
    }

    /// The 4× true peak of `signal`, linear: the largest of the samples and
    /// every point of the annex 2 filter, at both rates.
    fn true_peak_4x(signal: &[f32]) -> f32 {
        let at = |n: usize, k: usize| if k <= n { signal[n - k] } else { 0.0 };
        (0..signal.len()).fold(0.0_f32, |peak, n| {
            peak.max(signal[n].abs())
                .max(interval_peak(&[0, 1, 2, 3], |k| at(n, k)))
        })
    }

    /// The test signals of the true-peak check: the worst cases, and bursts
    /// of sines at fs/4 (45° of phase), fs/3 and 0.45 fs, 12 dB over the
    /// ceiling, whose true peaks lie between the samples.
    fn true_peak_cases(rate: SampleRate, ceiling: f32) -> Vec<(String, Vec<f32>)> {
        let mut cases = worst_cases(rate, ceiling);
        let fs = f64::from(rate.hz());
        let on = frames(rate, 20);
        for (name, freq_hz, phase) in [
            ("fs/4 at 45°", fs / 4.0, std::f64::consts::FRAC_PI_4),
            ("fs/3", fs / 3.0, 0.3),
            ("0.45 fs", 0.45 * fs, 0.0),
        ] {
            let burst = (0..6 * on)
                .map(|n| {
                    let x =
                        4.0 * f64::from(ceiling) * (TAU * freq_hz * n as f64 / fs + phase).sin();
                    if (n / on) % 2 == 1 { 0.0 } else { x as f32 }
                })
                .collect();
            cases.push((format!("{name} burst 12 dB over"), burst));
        }
        cases
    }

    /// True-peak mode: sample peaks stay at or under the ceiling exactly,
    /// and the 4× true peak of the output stays under the ceiling plus the
    /// margin of the spec, on every test signal, at both rates, mono and
    /// stereo. The latency does not change.
    #[test]
    fn true_peak_mode_keeps_true_peaks_within_the_margin() {
        const MARGIN_DB: f32 = TRUE_PEAK_MARGIN_DB;
        for rate in SampleRate::ALL {
            for params in [
                &[(4, 1.0)][..],
                &[(4, 1.0), (1, 12.0), (2, -6.0), (3, 10.0)],
            ] {
                let ceiling_db = params.iter().find(|p| p.0 == 2).map_or(-1.0, |p| p.1);
                let ceiling = db_to_gain(ceiling_db);
                for (name, left) in true_peak_cases(rate, ceiling) {
                    let right: Vec<f32> = left.iter().map(|x| -0.7 * x).collect();
                    for width in Width::ALL {
                        let input = [left.clone(), right.clone()][..width.channels()].to_vec();
                        let mut kernel = limiter(rate, width, params);
                        let output = render(&mut kernel, &input, 64);
                        let what = format!("{rate:?} {width:?} {params:?} {name}");
                        assert_below(&output, ceiling, &what);
                        for channel in &output {
                            let over = gain_to_db(true_peak_4x(channel)) - ceiling_db;
                            assert!(over <= MARGIN_DB, "{what}: {over} dB over the ceiling");
                        }
                    }
                }
            }
            assert_eq!(
                Limiter::latency(rate),
                rate.hz() * 3 / 2_000,
                "the latency is the look-ahead in both modes"
            );
        }
    }

    /// Sample mode does not reach its true peaks: the fs/4 burst at 45°
    /// comes out about 3 dB over the ceiling between the samples. This is
    /// the case that true-peak mode is for.
    #[test]
    fn sample_mode_leaves_inter_sample_peaks() {
        let rate = SampleRate::Hz48000;
        let ceiling = db_to_gain(-1.0);
        let (_, burst) = true_peak_cases(rate, ceiling)
            .into_iter()
            .find(|(name, _)| name.starts_with("fs/4"))
            .expect("the fs/4 case");
        let output = render(&mut limiter(rate, Width::Mono, &[]), &[burst], 64);
        let over = gain_to_db(true_peak_4x(&output[0])) + 1.0;
        assert!(over > 2.5, "{over} dB");
    }

    /// Mode changes every 64 frames on loud noise keep every sample at or
    /// under the ceiling, and give the same output for any block split.
    #[test]
    fn mode_changes_keep_the_sample_ceiling() {
        for rate in SampleRate::ALL {
            let input = noise(frames(rate, 300), 8.0, 5);
            let ceiling = db_to_gain(-1.0);
            let run = |block: usize| {
                let mut kernel = limiter(rate, Width::Mono, &[]);
                let mut output = input.clone();
                for (index, chunk) in output.chunks_mut(64).enumerate() {
                    kernel.set_param(ParamId(4), (index % 2) as f32);
                    for part in chunk.chunks_mut(block) {
                        kernel.process(&mut [part]);
                    }
                }
                output
            };
            let whole = run(64);
            assert_below(std::slice::from_ref(&whole), ceiling, "mode changes");
            assert_eq!(run(7), whole, "{rate:?}");
        }
    }

    /// A mode change does not step the gain. A settled sine at fs/4 and
    /// 45° with sample magnitudes of 0.9 times the ceiling needs no sample
    /// reduction, but its true peak needs a gain of about 0.78. The
    /// largest change of the applied gain from one frame to the next, after
    /// True peak is switched on and after it is switched off again, is
    /// at most the last step of the attack ramp, `(1 - t) / (W t)`, at
    /// both rates. Before the fix the first delayed true-peak guard stepped the
    /// gain by 0.23 dB at 48 kHz.
    #[test]
    fn a_mode_change_does_not_step_the_gain() {
        for rate in SampleRate::ALL {
            let ceiling = db_to_gain(-1.0);
            let amplitude = 0.9 * f64::from(ceiling) * std::f64::consts::SQRT_2;
            let frames = frames(rate, 200);
            let input: Vec<f32> = (0..3 * frames)
                .map(|n| {
                    let phase =
                        std::f64::consts::FRAC_PI_2 * n as f64 + std::f64::consts::FRAC_PI_4;
                    (amplitude * phase.sin()) as f32
                })
                .collect();
            let mut kernel = limiter(rate, Width::Mono, &[]);
            let mut output = input.clone();
            for (index, block) in output.chunks_mut(64).enumerate() {
                if index * 64 == frames {
                    kernel.set_param(ParamId(4), 1.0);
                }
                if index * 64 == 2 * frames {
                    kernel.set_param(ParamId(4), 0.0);
                }
                kernel.process(&mut [block]);
            }
            let l = look_ahead(rate);
            let gains: Vec<f32> = (l..output.len())
                .map(|n| output[n].abs() / input[n - l].abs())
                .collect();
            let step_db = |range: std::ops::Range<usize>| {
                range
                    .map(|n| (gain_to_db(gains[n]) - gain_to_db(gains[n - 1])).abs())
                    .fold(0.0_f32, f32::max)
            };
            let on = step_db(frames - l..2 * frames - l);
            let off = step_db(2 * frames - l..gains.len());
            let settled = gains[2 * frames - l - 1];
            // The last step of the linear attack ramp, the largest in dB.
            let ramp = gain_to_db(1.0 + (1.0 - settled) / ((l + 1) as f32 * settled));
            println!("{rate:?}: settled {settled}, on {on} dB, off {off} dB, ramp {ramp} dB");
            assert!(settled < 0.79 && settled > 0.77, "{rate:?}: {settled}");
            assert!(on <= ramp * 1.01, "{rate:?}: on {on} dB, ramp {ramp} dB");
            assert!(off <= ramp * 1.01, "{rate:?}: off {off} dB");
        }
    }

    /// The spec equations, computed the slow way: a full scan of each
    /// window and a fresh sum. The kernel's deque and running sum give the
    /// same bits, and the moving average alone meets the needed gain within
    /// rounding, so the guard in step 6 is not a clipper.
    #[test]
    fn the_kernel_matches_the_naive_equations() {
        let rate = SampleRate::Hz48000;
        let span = look_ahead(rate);
        let window = span + 1;
        let beta = f64::from(time_step(30.0, rate));
        let ceiling = db_to_gain(-3.0);
        let drive = fast_db_to_gain(6.0);
        let mut left = noise(4_000, 2.0, 3);
        left.extend(worst_cases(rate, ceiling).into_iter().flat_map(|(_, x)| x));
        let right: Vec<f32> = left.iter().rev().copied().collect();
        let input = vec![left, right];
        let mut kernel = limiter(rate, Width::Stereo, &[(1, 6.0), (2, -3.0), (3, 30.0)]);
        let output = render(&mut kernel, &input, 333);

        let (mut needed, mut quanta) = (Vec::new(), Vec::new());
        let mut release = 0.0_f64;
        let mut largest_excess = 0.0_f32;
        for n in 0..input[0].len() {
            let driven = [0, 1].map(|c| flush_subnormal(drive * input[c][n]));
            needed.push(needed_gain(driven[0].abs().max(driven[1].abs()), ceiling));
            let held = needed[n.saturating_sub(span)..=n]
                .iter()
                .copied()
                .fold(1.0, f32::min);
            let target = f64::from(if held < 1.0 {
                -fast_gain_to_db(held)
            } else {
                0.0
            });
            release = if target > release {
                target
            } else {
                release + beta * (target - release)
            };
            if release < 1e-20 {
                release = 0.0;
            }
            let recovered = if release > 0.0 {
                fast_db_to_gain(-(release as f32)).min(held)
            } else {
                1.0
            };
            quanta.push(u64::from((recovered * Q as f32) as u32));
            let missing = window.saturating_sub(n + 1) as u64;
            let sum: u64 = quanta[(n + 1).saturating_sub(window)..].iter().sum::<u64>()
                + missing * u64::from(Q);
            let average = (sum as f64 / (window as f64 * f64::from(Q))) as f32;
            let leaving = if n >= span { needed[n - span] } else { 1.0 };
            largest_excess = largest_excess.max(average / leaving - 1.0);
            for c in 0..2 {
                let delayed = if n >= span {
                    flush_subnormal(drive * input[c][n - span])
                } else {
                    0.0
                };
                let expected = flush_subnormal(average.min(leaving) * delayed);
                assert_eq!(
                    output[c][n].to_bits(),
                    expected.to_bits(),
                    "side {c} frame {n}"
                );
            }
        }
        assert!(
            largest_excess < 2e-7,
            "the average exceeds the needed gain by {largest_excess}"
        );
    }

    /// The latency is the look-ahead: 72 frames at 48 kHz and 144 at
    /// 96 kHz. An impulse below the ceiling comes out unchanged at frame L,
    /// and every other sample is zero.
    #[test]
    fn latency_is_the_look_ahead() {
        assert_eq!(Limiter::latency(SampleRate::Hz48000), 72);
        assert_eq!(Limiter::latency(SampleRate::Hz96000), 144);
        assert_eq!(look_ahead(SampleRate::Hz96000), MAX_LOOK_AHEAD);
        for rate in SampleRate::ALL {
            let l = look_ahead(rate);
            let mut input = vec![0.0; 4 * l];
            input[0] = 0.5;
            let output = render(&mut limiter(rate, Width::Mono, &[]), &[input], 1024);
            for (n, &y) in output[0].iter().enumerate() {
                assert_eq!(y, if n == l { 0.5 } else { 0.0 }, "{rate:?} frame {n}");
            }
        }
    }

    /// Below the ceiling at drive 0 dB the output is the input delayed by
    /// L frames, bit for bit (a sample below the flush floor, here -0.0,
    /// comes out as +0): after creation, after reset, and again after a
    /// reduction has released.
    #[test]
    fn passes_through_below_the_ceiling_bit_exact() {
        for rate in SampleRate::ALL {
            let l = look_ahead(rate);
            let mut left = sine(rate, 997.0, 0.5, frames(rate, 50));
            left.extend((0..frames(rate, 50)).map(|n| if n % 7 < 3 { 0.89 } else { -0.3 }));
            let right: Vec<f32> = left.iter().map(|x| x * -0.25).collect();
            let input = vec![left, right];
            let delayed = |output: &[Vec<f32>]| {
                for (side, channel) in output.iter().enumerate() {
                    assert!(channel[..l].iter().all(|&y| y.to_bits() == 0));
                    for n in l..channel.len() {
                        assert_eq!(
                            channel[n].to_bits(),
                            flush_subnormal(input[side][n - l]).to_bits(),
                            "{rate:?} side {side} frame {n}"
                        );
                    }
                }
            };
            let mut kernel = limiter(rate, Width::Stereo, &[(3, 10.0)]);
            delayed(&render(&mut kernel, &input, 64));
            let loud = vec![vec![4.0; frames(rate, 20)]; 2];
            render(&mut kernel, &loud, 64);
            kernel.reset();
            delayed(&render(&mut kernel, &input, 64));
            render(&mut kernel, &loud, 64);
            render(&mut kernel, &vec![vec![0.0; frames(rate, 300)]; 2], 1024);
            delayed(&render(&mut kernel, &input, 1024));
        }
    }

    /// The attack: no output frame before the step's look-ahead window
    /// changes; over the window the gain falls linearly and reaches the
    /// needed gain exactly when the step leaves the delay.
    #[test]
    fn the_gain_ramps_over_the_window_and_meets_the_peak() {
        for rate in SampleRate::ALL {
            let l = look_ahead(rate);
            let w = (l + 1) as f32;
            let ceiling = db_to_gain(-1.0);
            let start = 3 * l;
            let mut input = vec![0.1_f32; start];
            input.extend(std::iter::repeat_n(4.0 * ceiling, 3 * l));
            let output = render(&mut limiter(rate, Width::Mono, &[]), &[input.clone()], 1024);
            let needed = needed_gain(4.0 * ceiling, ceiling);
            for n in l..start {
                assert_eq!(output[0][n], input[n - l], "{rate:?} frame {n}");
            }
            for k in 0..l {
                let gain = output[0][start + k] / 0.1;
                let ramp = 1.0 - (k as f32 + 1.0) * (1.0 - needed) / w;
                assert!(
                    (gain - ramp).abs() < 1e-6,
                    "{rate:?} k {k}: {gain} vs {ramp}"
                );
            }
            let arrival = output[0][start + l];
            assert!(
                arrival <= ceiling && arrival > ceiling * (1.0 - 1e-6),
                "{arrival}"
            );
        }
    }

    /// The release: after a settled 12 dB reduction, the applied reduction
    /// falls to 1/e of it at the release time after the quiet signal reaches
    /// the output, plus half the window, within 10 % or one frame.
    #[test]
    fn the_reduction_releases_with_the_release_time() {
        for rate in SampleRate::ALL {
            let l = look_ahead(rate);
            let ceiling = db_to_gain(-1.0);
            for release_ms in [100.0, 1_000.0_f32] {
                let step = frames(rate, 50);
                let quiet = ceiling * db_to_gain(-30.0);
                let mut input = vec![4.0 * ceiling; step];
                input.extend(std::iter::repeat_n(
                    quiet,
                    frames(rate, 2 * release_ms as u32),
                ));
                let mut kernel = limiter(rate, Width::Mono, &[(3, release_ms)]);
                let output = render(&mut kernel, &[input], 1024);
                let settled = -gain_to_db(output[0][step - 1] / (4.0 * ceiling));
                assert!((settled - gain_to_db(4.0)).abs() < 1e-3, "{settled}");
                let arrival = step + l;
                let elapsed = output[0][arrival..]
                    .iter()
                    .position(|&y| -gain_to_db(y / quiet) <= settled / std::f32::consts::E)
                    .expect("the reduction releases")
                    + 1;
                let expected =
                    f64::from(release_ms) * f64::from(rate.hz()) / 1_000.0 + l as f64 / 2.0;
                let tolerance = (0.1 * expected).max(1.0);
                assert!(
                    (elapsed as f64 - expected).abs() <= tolerance,
                    "{rate:?} {release_ms} ms: {elapsed} frames, expected {expected}"
                );
            }
        }
    }

    /// Stereo is linked: a peak on the left reduces the right by the same
    /// gain, and swapping the inputs swaps the outputs.
    #[test]
    fn stereo_gain_is_linked() {
        for rate in SampleRate::ALL {
            let l = look_ahead(rate);
            let n = frames(rate, 60);
            let left: Vec<f32> = sine(rate, 1_000.0, 3.0, n)
                .into_iter()
                .enumerate()
                .map(|(i, x)| if i < n / 3 { x * 0.1 } else { x })
                .collect();
            let right = sine(rate, 300.0, 0.2, n);
            let output = render(
                &mut limiter(rate, Width::Stereo, &[]),
                &[left.clone(), right.clone()],
                64,
            );
            let mut reduced = 0;
            for i in l..n {
                if left[i - l].abs() > 0.05 && right[i - l].abs() > 0.05 {
                    let gain_left = output[0][i] / left[i - l];
                    let gain_right = output[1][i] / right[i - l];
                    assert!((gain_left - gain_right).abs() < 1e-6, "{rate:?} frame {i}");
                    reduced += usize::from(gain_left < 0.5);
                }
            }
            assert!(reduced > 100, "the left peaks reduce both sides");
            let swapped = render(&mut limiter(rate, Width::Stereo, &[]), &[right, left], 64);
            assert_eq!(swapped, [output[1].clone(), output[0].clone()]);
        }
    }

    /// Reset clears all signal state and the meters: afterwards the kernel
    /// gives the output of a new instance with the same parameters.
    #[test]
    fn reset_replays_a_new_instance() {
        let params = [(1, 6.0), (2, -6.0), (3, 50.0)];
        for rate in SampleRate::ALL {
            let input = vec![noise(5_000, 3.0, 11), noise(5_000, 1.0, 12)];
            let mut used = limiter(rate, Width::Stereo, &params);
            render(&mut used, &input, 100);
            assert!(used.gain_reduction_db() > 0.0);
            used.reset();
            assert_eq!(used.gain_reduction_db(), 0.0);
            let mut meter = [0.0];
            used.meters(&mut meter);
            assert_eq!(meter[0], f32::NEG_INFINITY);
            let fresh = render(&mut limiter(rate, Width::Stereo, &params), &input, 100);
            assert_eq!(render(&mut used, &input, 100), fresh);
        }
    }

    /// After a reduction and a long silence, every state value is exactly
    /// at rest: no subnormal, and no release left.
    #[test]
    fn a_long_silence_leaves_no_subnormal_state() {
        let rate = SampleRate::Hz48000;
        let mut kernel = limiter(rate, Width::Stereo, &[(3, 1_000.0)]);
        render(&mut kernel, &vec![vec![4.0; 4_800]; 2], 1024);
        assert!(kernel.release > 10.0);
        let output = render(&mut kernel, &vec![vec![0.0; 60 * 48_000]; 2], 1024);
        let l = look_ahead(rate);
        assert!(
            output
                .iter()
                .all(|channel| channel[l..].iter().all(|&y| y == 0.0))
        );
        assert_eq!(kernel.release, 0.0);
        assert!(kernel.audio.iter().flatten().all(|&x| x == 0.0));
        assert!(kernel.needed.iter().all(|&r| r == 1.0));
        assert!(kernel.averaged.iter().all(|&q| q == Q));
        assert_eq!(kernel.sum, u64::from(Q) * 73);
    }

    /// The meters: `detector_db` is the input sample peak of the block
    /// before the drive, and the reduction is the largest applied
    /// reduction of the block.
    #[test]
    fn meters_read_the_input_peak_and_the_applied_reduction() {
        let rate = SampleRate::Hz48000;
        let mut kernel = limiter(rate, Width::Mono, &[(1, 6.0)]);
        let mut meter = [0.0];
        render(&mut kernel, &[vec![0.0; 256]], 256);
        kernel.meters(&mut meter);
        assert!((meter[0] + 400.0).abs() < 1e-3, "{}", meter[0]);
        assert_eq!(kernel.gain_reduction_db(), 0.0);
        let mut input = vec![0.1; 256];
        input[100] = -0.5;
        render(&mut kernel, &[input], 256);
        kernel.meters(&mut meter);
        assert_eq!(meter[0], gain_to_db(0.5));
        render(&mut kernel, &[vec![0.5; 512]], 512);
        let output = render(&mut kernel, &[vec![0.5; 256]], 256);
        kernel.meters(&mut meter);
        assert_eq!(meter[0], gain_to_db(0.5));
        let gain = output[0][255] / (0.5 * db_to_gain(6.0));
        assert!((kernel.gain_reduction_db() + gain_to_db(gain)).abs() < 1e-4);
        // 0.5 driven by 6 dB is 0.02 dB below full scale, 0.98 dB over -1 dBFS.
        assert!((kernel.gain_reduction_db() - (gain_to_db(0.5) + 6.0 + 1.0)).abs() < 1e-3);
    }
}
