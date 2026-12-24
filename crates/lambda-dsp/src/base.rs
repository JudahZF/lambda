//! Base strip operations. The engine can place these operations around inserts
//! and meter taps. The signal contract is in `spec/dsp/base.md`.

pub use lambda_catalogue::base::{MAX_ALIGNMENT_MS, StereoMode};

use crate::surround::MAX_BUS_CHANNELS;
use crate::{Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Width};
use crate::{SUBNORMAL_FLOOR, flush_subnormal, pan_law};

/// The trim, fader and send gain ramp time, in milliseconds.
pub const GAIN_RAMP_MS: f32 = 10.0;
/// The mute ramp time, in milliseconds.
pub const MUTE_RAMP_MS: f32 = 5.0;
/// The alignment tap crossfade time, in milliseconds.
pub const DELAY_CROSSFADE_MS: f32 = 5.0;
/// The largest delay of one stage of a compensation chain, in milliseconds.
/// This is not the channel range: a change to that range does not change
/// the memory or the stage count of a compensation delay.
pub const COMPENSATION_STAGE_MS: f32 = 10.0;
/// The largest delay of a bus, in milliseconds.
pub const MAX_BUS_DELAY_MS: f32 = 680.0;

/// Converts a delay in milliseconds to whole samples. Half-sample ties round
/// up. NaN selects zero; other values are clamped to `0..=max_ms`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "delay is rounded and clamped to 0..=max_ms of samples"
)]
pub fn delay_samples(rate: SampleRate, delay_ms: f32, max_ms: f32) -> usize {
    let delay_ms = if delay_ms.is_nan() {
        0.0
    } else {
        delay_ms.clamp(0.0, max_ms)
    };
    (f64::from(delay_ms) * f64::from(rate.hz()) / 1000.0 + 0.5).floor() as usize
}

// Evaluate a ramp from its start, not by repeated addition. This keeps every
// step between the endpoints and makes block boundaries irrelevant.
#[derive(Debug)]
pub(crate) struct Ramp {
    value: f32,
    start: f32,
    target: f32,
    elapsed: u32,
    frames: u32,
}

impl Ramp {
    pub(crate) fn new(value: f32, frames: u32) -> Self {
        let value = flush_subnormal(value);
        Self {
            value,
            start: value,
            target: value,
            elapsed: frames,
            frames,
        }
    }

    pub(crate) fn set_target(&mut self, target: f32) {
        let target = flush_subnormal(target);
        if self.target.to_bits() != target.to_bits() {
            self.start = self.value;
            self.target = target;
            self.elapsed = 0;
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio gains use f32 precision"
    )]
    #[inline]
    pub(crate) fn tick(&mut self) -> f32 {
        if self.elapsed < self.frames {
            self.elapsed += 1;
            self.value = if self.elapsed == self.frames {
                self.target
            } else {
                let fraction = f64::from(self.elapsed) / f64::from(self.frames);
                let value = f64::from(self.start)
                    + (f64::from(self.target) - f64::from(self.start)) * fraction;
                flush_subnormal(
                    (value as f32).clamp(self.start.min(self.target), self.start.max(self.target)),
                )
            };
        }
        self.value
    }

    /// Advances `out.len()` frames and writes the value of each: the values
    /// of that many [`Ramp::tick`] calls, bit for bit. The value of a frame
    /// depends only on its place in the ramp, so the loop keeps no state and
    /// vectorizes.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio gains use f32 precision"
    )]
    pub(crate) fn fill(&mut self, out: &mut [f32]) {
        let (moving, settled) = out.split_at_mut(self.remaining().min(out.len()));
        let (low, high) = (self.start.min(self.target), self.start.max(self.target));
        let start = f64::from(self.start);
        let span = f64::from(self.target) - start;
        let frames = f64::from(self.frames);
        for (value, elapsed) in moving.iter_mut().zip(self.elapsed + 1..) {
            let fraction = f64::from(elapsed) / frames;
            *value = flush_subnormal(((start + span * fraction) as f32).clamp(low, high));
        }
        // `moving` is at most the frames that remain, a `u32`.
        self.elapsed += moving.len() as u32;
        if let Some(last) = moving.last_mut() {
            if self.elapsed == self.frames {
                *last = self.target;
            }
            self.value = *last;
        }
        settled.fill(self.value);
    }

    pub(crate) fn reset(&mut self) {
        self.value = self.target;
        self.start = self.target;
        self.elapsed = self.frames;
    }

    /// True while no ramp runs.
    pub(crate) const fn is_settled(&self) -> bool {
        self.elapsed >= self.frames
    }

    /// The frames until the ramp ends: 0 while settled.
    const fn remaining(&self) -> usize {
        self.frames.saturating_sub(self.elapsed) as usize
    }

    /// The value of the last frame.
    pub(crate) const fn value(&self) -> f32 {
        self.value
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "only fixed positive 5..20 ms constants reach this helper"
)]
pub(crate) fn ramp_frames(rate: SampleRate, milliseconds: f32) -> u32 {
    (f64::from(rate.hz()) * f64::from(milliseconds) / 1000.0).round() as u32
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "coefficients are stored as f32"
)]
fn linear_gain(db: f32) -> Option<f32> {
    if db == f32::NEG_INFINITY {
        Some(0.0)
    } else if db.is_finite() {
        Some(flush_subnormal(
            10.0_f64.powf(f64::from(db.min(24.0)) / 20.0) as f32,
        ))
    } else {
        None
    }
}

/// The frames of one pass over the moving part of a block: the values of a
/// ramp for these frames fit a buffer on the stack.
const CHUNK: usize = 64;

/// Applies `y = F(x * g)` in place, with `g` the next gain of `ramp` for each
/// frame. Frames after the ramp ends share its one settled gain, so that
/// loop has no ramp state and can vectorize. The result is bit for bit that
/// of a `tick` per frame: a ramp value is flushed already.
fn apply_ramp(ramp: &mut Ramp, samples: &mut [f32]) {
    let (moving, settled) = samples.split_at_mut(ramp.remaining().min(samples.len()));
    let mut gains = [0.0; CHUNK];
    for chunk in moving.chunks_mut(CHUNK) {
        let gains = &mut gains[..chunk.len()];
        ramp.fill(gains);
        for (sample, gain) in chunk.iter_mut().zip(gains) {
            *sample = flush_subnormal(*sample * *gain);
        }
    }
    let gain = flush_subnormal(ramp.value());
    for sample in settled {
        *sample = flush_subnormal(*sample * gain);
    }
}

/// A shared linear gain for trim, fader or send. The maximum is +24 dB.
#[derive(Debug)]
pub struct GainStage {
    gain: Ramp,
}

impl GainStage {
    /// Makes a settled gain. NaN and positive infinity select unity.
    pub fn new(rate: SampleRate, gain_db: f32) -> Self {
        Self {
            gain: Ramp::new(
                linear_gain(gain_db).unwrap_or(1.0),
                ramp_frames(rate, GAIN_RAMP_MS),
            ),
        }
    }

    /// Starts a 10 ms linear-gain ramp. Negative infinity is off.
    /// NaN and positive infinity are ignored; values above +24 dB are clamped.
    pub fn set_gain_db(&mut self, gain_db: f32) {
        if let Some(target) = linear_gain(gain_db) {
            self.gain.set_target(target);
        }
    }

    /// Advances one frame. Use this gain on both sides of a stereo frame.
    #[inline]
    pub fn next_gain(&mut self) -> f32 {
        let gain = self.gain.tick();
        flush_subnormal(gain)
    }

    /// Advances `gains.len()` frames and writes the gain of each, as that
    /// many [`GainStage::next_gain`] calls give them.
    pub fn next_gains(&mut self, gains: &mut [f32]) {
        self.gain.fill(gains);
    }

    /// Applies the gain to a mono block in place.
    pub fn process(&mut self, samples: &mut [f32]) {
        apply_ramp(&mut self.gain, samples);
    }

    /// Adds `F(x * g)` of a mono block to an equal-length destination:
    /// [`GainStage::process`] and a sum at unity in one pass, with the same
    /// bits (`y * 1` is `y`).
    pub fn add(&mut self, source: &[f32], destination: &mut [f32]) {
        debug_assert_eq!(source.len(), destination.len());
        let moving = self.gain.remaining().min(source.len());
        let (source_moving, source) = source.split_at(moving);
        let (destination_moving, destination) = destination.split_at_mut(moving);
        let mut gains = [0.0; CHUNK];
        let chunks = source_moving
            .chunks(CHUNK)
            .zip(destination_moving.chunks_mut(CHUNK));
        for (source, destination) in chunks {
            let gains = &mut gains[..source.len()];
            self.gain.fill(gains);
            for ((destination, &sample), gain) in destination.iter_mut().zip(source).zip(gains) {
                *destination += flush_subnormal(sample * *gain);
            }
        }
        let gain = flush_subnormal(self.gain.value());
        for (destination, &sample) in destination.iter_mut().zip(source) {
            *destination += flush_subnormal(sample * gain);
        }
    }

    /// The gain of every next frame while no new target comes. `None`
    /// during a ramp.
    pub fn settled(&self) -> Option<f32> {
        (self.gain.elapsed >= self.gain.frames).then_some(self.gain.value)
    }

    /// Jumps to the target gain without a ramp.
    pub fn reset(&mut self) {
        self.gain.reset();
    }
}

/// The polarity of one channel side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Polarity {
    /// Keep the sample sign.
    #[default]
    Normal,
    /// Reverse the sample sign.
    Inverted,
}

impl Polarity {
    /// Applies this polarity to a block in place. It does not ramp.
    pub fn process(self, samples: &mut [f32]) {
        if self == Self::Inverted {
            for sample in samples {
                *sample = -*sample;
            }
        }
    }

    #[inline]
    fn apply(self, sample: f32) -> f32 {
        match self {
            Self::Normal => sample,
            Self::Inverted => -sample,
        }
    }
}

/// A mono integer-sample delay, with a 5 ms linear tap crossfade.
/// Changes during a crossfade queue the latest target for the next crossfade.
/// The channel alignment delay holds up to 340 ms on the PC engine, the bus
/// delay up to 680 ms.
#[derive(Debug)]
pub struct AlignmentDelay {
    history: Vec<f32>,
    write: usize,
    current: usize,
    destination: usize,
    requested: usize,
    elapsed: u32,
    fade_frames: u32,
}

impl AlignmentDelay {
    /// Allocates a zeroed ring for `0..=max_ms`. The initial delay is zero.
    pub fn new(rate: SampleRate, max_ms: f32) -> Self {
        let maximum = delay_samples(rate, max_ms, max_ms);
        let fade_frames = ramp_frames(rate, DELAY_CROSSFADE_MS);
        Self {
            history: vec![0.0; maximum + 1],
            write: 0,
            current: 0,
            destination: 0,
            requested: 0,
            elapsed: fade_frames,
            fade_frames,
        }
    }

    /// Sets the requested whole-sample delay, clamped to the ring's maximum.
    pub fn set_delay_samples(&mut self, samples: usize) {
        self.requested = samples.min(self.history.len() - 1);
    }

    /// Returns the largest supported delay, in whole samples.
    pub fn max_delay_samples(&self) -> usize {
        self.history.len() - 1
    }

    /// The tap of every next frame while no new delay comes. `None` during a
    /// crossfade, and while one is due.
    pub fn settled(&self) -> Option<usize> {
        (self.elapsed == self.fade_frames && self.requested == self.current).then_some(self.current)
    }

    /// The tap that plays now, or that a crossfade in progress leaves.
    pub fn tap(&self) -> usize {
        self.current
    }

    /// Fills the ring as if [`AlignmentDelay::process`] had taken the
    /// samples of the frames before; a crossfade in progress keeps its
    /// place. `read` gets an age and a slice, and fills the slice with the
    /// flushed samples from that many frames before the next frame on.
    pub fn preload(&mut self, mut read: impl FnMut(usize, &mut [f32])) {
        let depth = self.max_delay_samples();
        let start = self.tap_index(depth);
        // The slots from `write - depth` on wrap at most once.
        let first = depth.min(self.history.len() - start);
        read(depth, &mut self.history[start..start + first]);
        read(depth - first, &mut self.history[..depth - first]);
    }

    /// The output of [`AlignmentDelay::process`] for a caller that keeps
    /// the input: `read` gets a tap, a frame of this block and a slice, and
    /// fills the slice with that tap from that frame on, flushed. The ring
    /// takes nothing, so it needs an [`AlignmentDelay::preload`] before the
    /// next `process`.
    pub fn process_taps(
        &mut self,
        output: &mut [f32],
        mut read: impl FnMut(usize, usize, &mut [f32]),
    ) {
        let mut at = 0;
        while at < output.len() {
            if self.elapsed == self.fade_frames {
                if self.requested == self.current {
                    read(self.current, at, &mut output[at..]);
                    return;
                }
                self.destination = self.requested;
                self.elapsed = 0;
            }
            let left = (self.fade_frames - self.elapsed) as usize;
            let frames = (output.len() - at).min(CHUNK).min(left);
            let (mut old, mut new) = ([0.0; CHUNK], [0.0; CHUNK]);
            let (old, new) = (&mut old[..frames], &mut new[..frames]);
            read(self.current, at, old);
            read(self.destination, at, new);
            self.blend(old, new, &mut output[at..at + frames]);
            at += frames;
        }
    }

    /// The ring slot of tap `delay` (at most the ring length − 1), with a
    /// wrap instead of a division.
    #[inline]
    fn tap_index(&self, delay: usize) -> usize {
        if self.write >= delay {
            self.write - delay
        } else {
            self.write + self.history.len() - delay
        }
    }

    /// Writes one sample and returns the delayed sample. Zero delay is direct.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio samples use f32 precision"
    )]
    pub fn process_sample(&mut self, sample: f32) -> f32 {
        if self.elapsed == self.fade_frames && self.requested != self.current {
            self.destination = self.requested;
            self.elapsed = 0;
        }
        self.history[self.write] = flush_subnormal(sample);
        let output = if self.elapsed < self.fade_frames {
            self.elapsed += 1;
            if self.elapsed == self.fade_frames {
                self.current = self.destination;
                self.history[self.tap_index(self.current)]
            } else {
                let old = f64::from(self.history[self.tap_index(self.current)]);
                let new = f64::from(self.history[self.tap_index(self.destination)]);
                let alpha = f64::from(self.elapsed) / f64::from(self.fade_frames);
                (old + (new - old) * alpha) as f32
            }
        } else {
            self.history[self.tap_index(self.current)]
        };
        self.write += 1;
        if self.write == self.history.len() {
            self.write = 0;
        }
        flush_subnormal(output)
    }

    /// Processes a mono block in place: a fade in chunks ([`Self::fade`]),
    /// the settled rest of the block in slices. The result is bit for bit
    /// that of `process_sample`.
    pub fn process(&mut self, mut samples: &mut [f32]) {
        while !samples.is_empty() {
            if self.elapsed == self.fade_frames {
                if self.requested == self.current {
                    self.process_settled(samples);
                    return;
                }
                self.destination = self.requested;
                self.elapsed = 0;
            }
            let left = (self.fade_frames - self.elapsed) as usize;
            let frames = samples.len().min(CHUNK).min(left);
            let (chunk, rest) = std::mem::take(&mut samples).split_at_mut(frames);
            self.fade(chunk);
            samples = rest;
        }
    }

    /// Processes a mono block from `input` into `output`, with the result
    /// of [`Self::process`] on a copy of `input`. While the tap is settled,
    /// the ring and the output take the input with no copy between them.
    pub fn process_from(&mut self, mut input: &[f32], mut output: &mut [f32]) {
        debug_assert_eq!(input.len(), output.len());
        if self.elapsed < self.fade_frames || self.requested != self.current {
            output.copy_from_slice(input);
            self.process(output);
            return;
        }
        let len = self.history.len();
        let delay = self.current;
        let gap = len - delay;
        while !input.is_empty() {
            let write = self.write;
            let read = self.tap_index(delay);
            let frames = input.len().min(len - write).min(len - read);
            let (now, later) = input.split_at(frames);
            let (out, out_later) = std::mem::take(&mut output).split_at_mut(frames);
            if delay == 0 {
                // A frame's tap is its own slot: one pass.
                let slots = &mut self.history[write..write + frames];
                for ((slot, out), &sample) in slots.iter_mut().zip(out).zip(now) {
                    *slot = flush_subnormal(sample);
                    *out = *slot;
                }
            } else {
                let take = |history: &mut [f32]| {
                    let slots = &mut history[write..write + frames];
                    for (slot, &sample) in slots.iter_mut().zip(now) {
                        *slot = flush_subnormal(sample);
                    }
                };
                if frames <= gap {
                    // As in `process_settled`: write all, then read all.
                    take(&mut self.history);
                    out.copy_from_slice(&self.history[read..read + frames]);
                } else {
                    // Here `read = write + gap`: frame `i` reads the old
                    // sample of a slot that frame `i + gap` writes later.
                    // So read all, then write all.
                    out.copy_from_slice(&self.history[read..read + frames]);
                    take(&mut self.history);
                }
            }
            self.write = if write + frames == len {
                0
            } else {
                write + frames
            };
            input = later;
            output = out_later;
        }
    }

    /// Runs `samples.len()` frames of the tap crossfade that is in
    /// progress: at most [`CHUNK`], and at most the frames that the fade
    /// has left. Each tap is read for the whole chunk first, so the blend
    /// is a loop over slices with no ring state.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio samples use f32 precision"
    )]
    fn fade(&mut self, samples: &mut [f32]) {
        let frames = samples.len();
        let (mut old, mut new) = ([0.0; CHUNK], [0.0; CHUNK]);
        let (old, new) = (&mut old[..frames], &mut new[..frames]);
        self.read_tap(self.current, samples, old);
        self.read_tap(self.destination, samples, new);
        let len = self.history.len();
        let mut inputs = &*samples;
        while !inputs.is_empty() {
            let (now, later) = inputs.split_at(inputs.len().min(len - self.write));
            let slots = &mut self.history[self.write..self.write + now.len()];
            for (slot, &sample) in slots.iter_mut().zip(now) {
                *slot = flush_subnormal(sample);
            }
            self.write = (self.write + now.len()) % len;
            inputs = later;
        }
        self.blend(old, new, samples);
    }

    /// Writes the next frames of the tap crossfade in progress from the
    /// samples of both taps, and advances it. The slices have one length:
    /// at most the frames that the fade has left.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio samples use f32 precision"
    )]
    fn blend(&mut self, old: &[f32], new: &[f32], output: &mut [f32]) {
        let fade_frames = f64::from(self.fade_frames);
        let taps = old.iter().zip(new).zip(self.elapsed + 1..);
        for (sample, ((&old, &new), elapsed)) in output.iter_mut().zip(taps) {
            let (old, new) = (f64::from(old), f64::from(new));
            let alpha = f64::from(elapsed) / fade_frames;
            *sample = flush_subnormal((old + (new - old) * alpha) as f32);
        }
        // At most the frames that the fade has left, a `u32`.
        self.elapsed += output.len() as u32;
        if self.elapsed == self.fade_frames {
            // The last frame of a fade plays the new tap alone.
            self.current = self.destination;
            if let (Some(sample), Some(&new)) = (output.last_mut(), new.last()) {
                *sample = new;
            }
        }
    }

    /// Writes what tap `delay` gives for the next `out.len()` frames.
    /// `input` holds the samples of those frames, which the ring has not
    /// taken yet. The first `delay` frames read the ring, where no write of
    /// these frames comes before the read; a later frame reads the input of
    /// `delay` frames before it, flushed as the ring will hold it.
    fn read_tap(&self, delay: usize, input: &[f32], out: &mut [f32]) {
        let (ring, fresh) = out.split_at_mut(delay.min(out.len()));
        // The slots from `write - delay` on wrap at most once.
        let start = self.tap_index(delay);
        let (first, wrapped) = ring.split_at_mut(ring.len().min(self.history.len() - start));
        first.copy_from_slice(&self.history[start..start + first.len()]);
        wrapped.copy_from_slice(&self.history[..wrapped.len()]);
        for (out, &sample) in fresh.iter_mut().zip(input) {
            *out = flush_subnormal(sample);
        }
    }

    /// Processes a block at the settled tap `D` as whole-slice ring writes
    /// and tap reads. Each chunk stops where the write or the read slot
    /// wraps. The ring holds flushed samples, so a tap needs no flush.
    fn process_settled(&mut self, mut samples: &mut [f32]) {
        let len = self.history.len();
        let delay = self.current;
        // The slots from the read slot to the write slot, going forward.
        let gap = len - delay;
        while !samples.is_empty() {
            let write = self.write;
            let read = self.tap_index(delay);
            let frames = samples.len().min(len - write).min(len - read);
            let (chunk, rest) = std::mem::take(&mut samples).split_at_mut(frames);
            if delay == 0 {
                // A frame's tap is its own slot: one pass.
                let slots = &mut self.history[write..write + frames];
                for (slot, sample) in slots.iter_mut().zip(chunk) {
                    *sample = flush_subnormal(*sample);
                    *slot = *sample;
                }
            } else if frames <= gap {
                // Write all, then read all: a read of frame `i` is of frame
                // `i - D`, which no write of this chunk overwrote.
                let slots = &mut self.history[write..write + frames];
                for (slot, &sample) in slots.iter_mut().zip(&*chunk) {
                    *slot = flush_subnormal(sample);
                }
                chunk.copy_from_slice(&self.history[read..read + frames]);
            } else {
                // Here `read = write + gap`: frame `i` reads the old sample of
                // slot `write + gap + i` before frame `i + gap` overwrites it.
                let window = &mut self.history[write..write + gap + frames];
                // The chunk takes the old samples; the window takes the inputs.
                chunk.swap_with_slice(&mut window[gap..]);
                window.copy_within(gap.., 0);
                // The last `gap` slots are not written: they keep their samples.
                window[frames..].copy_from_slice(&chunk[frames - gap..]);
                for slot in &mut window[..frames] {
                    *slot = flush_subnormal(*slot);
                }
            }
            self.write = if write + frames == len {
                0
            } else {
                write + frames
            };
            samples = rest;
        }
    }

    /// Clears the ring and selects the requested delay without a crossfade.
    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.write = 0;
        self.current = self.requested;
        self.destination = self.requested;
        self.elapsed = self.fade_frames;
    }
}

/// The pair that `mode` makes of `left` and `right`.
fn stereo_pair(mode: StereoMode, left: f32, right: f32) -> [f32; 2] {
    match mode {
        StereoMode::LeftRight => [left, right],
        StereoMode::RightLeft => [right, left],
        StereoMode::Mono => {
            let mean = 0.5 * (left + right);
            [mean, mean]
        }
        StereoMode::LeftLeft => [left, left],
        StereoMode::RightRight => [right, right],
        StereoMode::MidSide => [left + right, left - right],
    }
}

/// The stereo mode and width of a stereo channel. A mode change crossfades
/// over 5 ms and queues as [`AlignmentDelay`] does; the width ramps over
/// 20 ms. In L/R mode at full width it leaves the samples unchanged.
#[derive(Debug)]
pub struct StereoImage {
    current: StereoMode,
    destination: StereoMode,
    requested: StereoMode,
    elapsed: u32,
    fade_frames: u32,
    width: Ramp,
}

impl StereoImage {
    /// L/R at full width, settled.
    pub fn new(rate: SampleRate) -> Self {
        let fade_frames = ramp_frames(rate, DELAY_CROSSFADE_MS);
        Self {
            current: StereoMode::LeftRight,
            destination: StereoMode::LeftRight,
            requested: StereoMode::LeftRight,
            elapsed: fade_frames,
            fade_frames,
            width: Ramp::new(1.0, ramp_frames(rate, PARAM_RAMP_MS)),
        }
    }

    /// Requests a mode. It starts after any fade in progress.
    pub fn set_mode(&mut self, mode: StereoMode) {
        self.requested = mode;
    }

    /// Sets the width, 0 (mono) to 1 (full). Values are clamped; NaN is
    /// ignored.
    pub fn set_width(&mut self, width: f32) {
        if !width.is_nan() {
            self.width.set_target(width.clamp(0.0, 1.0));
        }
    }

    /// True if the next frame passes unchanged: L/R, full width, settled.
    fn is_identity(&self) -> bool {
        self.current == StereoMode::LeftRight
            && self.requested == StereoMode::LeftRight
            && self.elapsed == self.fade_frames
            && self.width.elapsed == self.width.frames
            && self.width.value.to_bits() == 1.0_f32.to_bits()
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio samples and gains use f32 precision"
    )]
    fn process_frame(&mut self, left: f32, right: f32) -> [f32; 2] {
        if self.elapsed == self.fade_frames && self.requested != self.current {
            self.destination = self.requested;
            self.elapsed = 0;
        }
        let [a, b] = if self.elapsed < self.fade_frames {
            self.elapsed += 1;
            if self.elapsed == self.fade_frames {
                self.current = self.destination;
                stereo_pair(self.current, left, right)
            } else {
                let [old_a, old_b] = stereo_pair(self.current, left, right);
                let [new_a, new_b] = stereo_pair(self.destination, left, right);
                let alpha = f64::from(self.elapsed) / f64::from(self.fade_frames);
                let fade =
                    |u: f32, v: f32| (f64::from(u) + (f64::from(v) - f64::from(u)) * alpha) as f32;
                [fade(old_a, new_a), fade(old_b, new_b)]
            }
        } else {
            stereo_pair(self.current, left, right)
        };
        let width = f64::from(self.width.tick());
        let near = f64::midpoint(1.0, width) as f32;
        let far = f64::midpoint(1.0, -width) as f32;
        [
            flush_subnormal(a * near + b * far),
            flush_subnormal(b * near + a * far),
        ]
    }

    /// Processes a stereo block in place. A frame in L/R at a settled full
    /// width passes unchanged, so the result does not depend on block
    /// splits.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        debug_assert_eq!(left.len(), right.len());
        if self.is_identity() {
            return;
        }
        for (left, right) in left.iter_mut().zip(right) {
            if !self.is_identity() {
                [*left, *right] = self.process_frame(*left, *right);
            }
        }
    }

    /// Jumps to the requested mode and width without a fade.
    pub fn reset(&mut self) {
        self.current = self.requested;
        self.destination = self.requested;
        self.elapsed = self.fade_frames;
        self.width.reset();
    }
}

/// A 5 ms linear-amplitude mute ramp, shared by both stereo sides.
#[derive(Debug)]
pub struct Mute {
    gain: Ramp,
}

impl Mute {
    /// Makes an unmuted, settled mute.
    pub fn new(rate: SampleRate) -> Self {
        Self {
            gain: Ramp::new(1.0, ramp_frames(rate, MUTE_RAMP_MS)),
        }
    }

    /// Starts a ramp to zero when muted, or unity when unmuted.
    pub fn set_muted(&mut self, muted: bool) {
        self.gain.set_target(if muted { 0.0 } else { 1.0 });
    }

    /// Advances one frame. Use this gain on both sides of a stereo frame.
    #[inline]
    pub fn next_gain(&mut self) -> f32 {
        let gain = self.gain.tick();
        flush_subnormal(gain)
    }

    /// Advances `gains.len()` frames and writes the gain of each, as that
    /// many [`Mute::next_gain`] calls give them.
    pub fn next_gains(&mut self, gains: &mut [f32]) {
        self.gain.fill(gains);
    }

    /// The gain of every next frame while no new target comes: 1 or 0. `None`
    /// during a ramp.
    pub fn settled(&self) -> Option<f32> {
        (self.gain.elapsed >= self.gain.frames).then_some(self.gain.value)
    }

    /// Applies the mute to a mono block in place.
    pub fn process(&mut self, samples: &mut [f32]) {
        apply_ramp(&mut self.gain, samples);
    }

    /// Jumps to the requested mute state without a ramp.
    pub fn reset(&mut self) {
        self.gain.reset();
    }
}

/// Returns constant-power mono pan gains. Position is -1 left to +1 right.
/// NaN selects centre; finite and infinite values are clamped to the endpoints.
#[allow(
    clippy::cast_possible_truncation,
    reason = "coefficients are stored as f32"
)]
pub fn pan_gains(position: f32) -> [f32; 2] {
    let position = if position.is_nan() {
        0.0
    } else {
        position.clamp(-1.0, 1.0)
    };
    if position <= -1.0 {
        [1.0, 0.0]
    } else if position >= 1.0 {
        [0.0, 1.0]
    } else {
        let angle = (f64::from(position) + 1.0) * std::f64::consts::FRAC_PI_4;
        [angle.cos() as f32, angle.sin() as f32]
    }
}

/// Writes [`pan_gains`] of each position: from [`pan_law::gains`], with no
/// libm call, unless a block holds a position that it does not decide (an
/// end of the range, or about one position in a million).
fn pan_gains_block(positions: &[f32], left: &mut [f32], right: &mut [f32]) {
    let blocks = positions
        .chunks(pan_law::BLOCK)
        .zip(left.chunks_mut(pan_law::BLOCK))
        .zip(right.chunks_mut(pan_law::BLOCK));
    for ((positions, left), right) in blocks {
        if !pan_law::gains(positions, left, right) {
            for ((&position, left), right) in positions.iter().zip(left).zip(right) {
                [*left, *right] = pan_gains(position);
            }
        }
    }
}

/// Returns linear stereo balance gains. Centre is unity on both sides.
/// Position is -1 left to +1 right. NaN selects centre.
pub fn balance_gains(position: f32) -> [f32; 2] {
    let position = if position.is_nan() {
        0.0
    } else {
        position.clamp(-1.0, 1.0)
    };
    if position < 0.0 {
        [1.0, 1.0 + position]
    } else {
        [1.0 - position, 1.0]
    }
}

/// A pan or balance position with a 20 ms linear-position ramp.
#[derive(Debug)]
pub struct Pan {
    position: Ramp,
    source_width: Width,
    gains: [f32; 2],
}

impl Pan {
    /// Makes a settled centre position.
    pub fn new(rate: SampleRate) -> Self {
        Self {
            position: Ramp::new(0.0, ramp_frames(rate, PARAM_RAMP_MS)),
            source_width: Width::Mono,
            gains: pan_gains(0.0),
        }
    }

    /// Sets a position in -1..=1. Out-of-range values are clamped; NaN is ignored.
    pub fn set_position(&mut self, position: f32) {
        if !position.is_nan() {
            self.position.set_target(position.clamp(-1.0, 1.0));
        }
    }

    /// The frames until [`Pan::next_gains`] for `source_width` stops
    /// changing its gains: 0 while settled at that width.
    fn moving_frames(&self, source_width: Width) -> usize {
        self.position
            .remaining()
            .max(usize::from(self.source_width != source_width))
    }

    /// The gains of every next frame for `source_width` while no new target
    /// comes, or `None` while the ramp moves or the source width changes.
    #[inline]
    pub fn settled(&self, source_width: Width) -> Option<[f32; 2]> {
        (self.moving_frames(source_width) == 0).then_some(self.gains)
    }

    /// Advances one frame, using mono pan or stereo balance for the source width.
    #[inline]
    pub fn next_gains(&mut self, source_width: Width) -> [f32; 2] {
        if self.position.elapsed < self.position.frames || self.source_width != source_width {
            let position = self.position.tick();
            self.gains = match source_width {
                Width::Mono => pan_gains(position),
                Width::Stereo => balance_gains(position),
            };
            self.source_width = source_width;
        }
        self.gains
    }

    /// Advances `left.len()` frames and writes the gains of each for
    /// `source_width`, as that many [`Pan::next_gains`] calls give them.
    pub fn next_gains_block(&mut self, source_width: Width, left: &mut [f32], right: &mut [f32]) {
        debug_assert_eq!(left.len(), right.len());
        let moving = self.moving_frames(source_width).min(left.len());
        let (left_moving, left_settled) = left.split_at_mut(moving);
        let (right_moving, right_settled) = right.split_at_mut(moving);
        let mut positions = [0.0; CHUNK];
        let chunks = left_moving
            .chunks_mut(CHUNK)
            .zip(right_moving.chunks_mut(CHUNK));
        for (left, right) in chunks {
            let positions = &mut positions[..left.len()];
            self.position.fill(positions);
            match source_width {
                Width::Mono => pan_gains_block(positions, left, right),
                Width::Stereo => {
                    for ((&position, left), right) in positions.iter().zip(left).zip(right) {
                        [*left, *right] = balance_gains(position);
                    }
                }
            }
        }
        if let (Some(&left), Some(&right)) = (left_moving.last(), right_moving.last()) {
            self.gains = [left, right];
            self.source_width = source_width;
        }
        left_settled.fill(self.gains[0]);
        right_settled.fill(self.gains[1]);
    }

    /// Jumps to the requested position without a ramp.
    pub fn reset(&mut self) {
        self.position.reset();
        self.gains = match self.source_width {
            Width::Mono => pan_gains(self.position.value),
            Width::Stereo => balance_gains(self.position.value),
        };
    }
}

/// One send to a stereo destination. The engine chooses the source tap.
#[derive(Debug)]
pub struct Send {
    /// The send gain, in dB at its control interface.
    pub gain: GainStage,
    /// The send pan for mono sources, or balance for stereo sources.
    pub pan: Pan,
}

impl Send {
    /// Makes a unity-gain, centre-position send.
    pub fn new(rate: SampleRate) -> Self {
        Self {
            gain: GainStage::new(rate, 0.0),
            pan: Pan::new(rate),
        }
    }

    /// The frames until the gain and the pan for `source_width` are both
    /// settled, at most `frames`. After them every frame has the same gains,
    /// so the rest of a block can run with constant gains.
    fn moving_frames(&self, source_width: Width, frames: usize) -> usize {
        (self.gain.gain.remaining())
            .max(self.pan.moving_frames(source_width))
            .min(frames)
    }

    /// Advances the gain and the pan for `source_width` by `frames` frames
    /// (at most [`CHUNK`]) into the buffers, and gives the gain and the pan
    /// gains of each frame.
    fn moving_gains<'a>(
        &mut self,
        source_width: Width,
        frames: usize,
        gains: &'a mut [f32; CHUNK],
        pans: &'a mut [[f32; CHUNK]; 2],
    ) -> (&'a [f32], [&'a [f32]; 2]) {
        let gains = &mut gains[..frames];
        self.gain.gain.fill(gains);
        let [left, right] = pans;
        let (left, right) = (&mut left[..frames], &mut right[..frames]);
        self.pan.next_gains_block(source_width, left, right);
        (gains, [left, right])
    }

    /// Adds a mono source into equal-length left and right destination buffers.
    #[inline]
    pub fn add_mono(&mut self, source: &[f32], left: &mut [f32], right: &mut [f32]) {
        debug_assert_eq!(source.len(), left.len());
        debug_assert_eq!(source.len(), right.len());
        let moving = self.moving_frames(Width::Mono, source.len());
        let (source_moving, source) = source.split_at(moving);
        let (left_moving, left) = left.split_at_mut(moving);
        let (right_moving, right) = right.split_at_mut(moving);
        let (mut gains, mut pans) = ([0.0; CHUNK], [[0.0; CHUNK]; 2]);
        let chunks = source_moving
            .chunks(CHUNK)
            .zip(left_moving.chunks_mut(CHUNK))
            .zip(right_moving.chunks_mut(CHUNK));
        for ((source, left), right) in chunks {
            let (gains, [left_gains, right_gains]) =
                self.moving_gains(Width::Mono, source.len(), &mut gains, &mut pans);
            let frames = source.iter().zip(gains).zip(left).zip(left_gains);
            for (((&sample, &gain), left), &left_gain) in frames {
                *left += (sample * gain) * left_gain;
            }
            let frames = source.iter().zip(gains).zip(right).zip(right_gains);
            for (((&sample, &gain), right), &right_gain) in frames {
                *right += (sample * gain) * right_gain;
            }
        }
        let gain = flush_subnormal(self.gain.gain.value());
        let [left_gain, right_gain] = self.pan.gains;
        for ((&sample, left), right) in source.iter().zip(left).zip(right) {
            let scaled = sample * gain;
            *left += scaled * left_gain;
            *right += scaled * right_gain;
        }
    }

    /// Adds a stereo source into equal-length left and right destination buffers.
    #[inline]
    pub fn add_stereo(
        &mut self,
        source_left: &[f32],
        source_right: &[f32],
        left: &mut [f32],
        right: &mut [f32],
    ) {
        debug_assert_eq!(source_left.len(), source_right.len());
        debug_assert_eq!(source_left.len(), left.len());
        debug_assert_eq!(source_left.len(), right.len());
        let moving = self.moving_frames(Width::Stereo, source_left.len());
        let (source_left_moving, source_left) = source_left.split_at(moving);
        let (source_right_moving, source_right) = source_right.split_at(moving);
        let (left_moving, left) = left.split_at_mut(moving);
        let (right_moving, right) = right.split_at_mut(moving);
        let (mut gains, mut pans) = ([0.0; CHUNK], [[0.0; CHUNK]; 2]);
        let chunks = source_left_moving
            .chunks(CHUNK)
            .zip(source_right_moving.chunks(CHUNK))
            .zip(left_moving.chunks_mut(CHUNK))
            .zip(right_moving.chunks_mut(CHUNK));
        for (((source_left, source_right), left), right) in chunks {
            let (gains, [left_gains, right_gains]) =
                self.moving_gains(Width::Stereo, source_left.len(), &mut gains, &mut pans);
            let frames = source_left.iter().zip(gains).zip(left).zip(left_gains);
            for (((&sample, &gain), left), &left_gain) in frames {
                *left += (sample * gain) * left_gain;
            }
            let frames = source_right.iter().zip(gains).zip(right).zip(right_gains);
            for (((&sample, &gain), right), &right_gain) in frames {
                *right += (sample * gain) * right_gain;
            }
        }
        let gain = flush_subnormal(self.gain.gain.value());
        let [left_gain, right_gain] = self.pan.gains;
        for (((&source_left, &source_right), left), right) in
            source_left.iter().zip(source_right).zip(left).zip(right)
        {
            *left += (source_left * gain) * left_gain;
            *right += (source_right * gain) * right_gain;
        }
    }

    /// Jumps both controls to their requested values without ramps.
    pub fn reset(&mut self) {
        self.gain.reset();
        self.pan.reset();
    }
}

/// Adds `source * gain` to an equal-length destination, without fused operations.
/// The engine must call this once per source in a fixed source order.
#[inline]
pub fn sum_into(source: &[f32], gain: f32, destination: &mut [f32]) {
    debug_assert_eq!(source.len(), destination.len());
    for (&source, destination) in source.iter().zip(destination) {
        let scaled = source * gain;
        *destination += scaled;
    }
}

/// The samples that a many-source sum keeps in registers.
const SUM_LANES: usize = 16;

/// Adds `term` of each of `N` sources to `destination`, source by source in
/// order for each sample, so the result is bit for bit that of one pass per
/// source. The sum stays in registers over the sources: one load and one
/// store of the destination for all of them.
#[inline]
fn sum_sources<const N: usize, const C: usize, S: Copy>(
    sources: [[&[f32]; C]; N],
    values: [S; N],
    destination: &mut [f32],
    term: impl Fn([f32; C], S) -> f32,
) {
    let frames = destination.len();
    let sources = sources.map(|sides| sides.map(|side| &side[..frames]));
    let bodies = sources.map(|sides| sides.map(|side| side.as_chunks::<SUM_LANES>().0));
    let (body, tail) = destination.as_chunks_mut::<SUM_LANES>();
    let start = body.len() * SUM_LANES;
    for (index, sums) in body.iter_mut().enumerate() {
        let mut lanes = *sums;
        for (sides, value) in bodies.iter().zip(values) {
            let sides = sides.map(|side| &side[index]);
            for (lane, sum) in lanes.iter_mut().enumerate() {
                *sum += term(sides.map(|side| side[lane]), value);
            }
        }
        *sums = lanes;
    }
    for (frame, sum) in (start..).zip(tail) {
        for (sides, value) in sources.iter().zip(values) {
            *sum += term(sides.map(|side| side[frame]), value);
        }
    }
}

/// Adds `(x * gain) * pan` of each source, with `[gain, pan]` in `gains`, to
/// one side of a stereo bus: that side of [`Send::add_mono`] or
/// [`Send::add_stereo`] at settled gains, for each source in order, with the
/// same bits.
#[inline]
pub fn sum_panned<const N: usize>(
    sources: [[&[f32]; 1]; N],
    gains: [[f32; 2]; N],
    destination: &mut [f32],
) {
    sum_sources(sources, gains, destination, |[sample], [gain, pan]| {
        (sample * gain) * pan
    });
}

/// Adds `F(x * gain)` of each mono source to a mono bus: [`GainStage::add`]
/// at a settled gain, for each source in order, with the same bits.
#[inline]
pub fn sum_mono<const N: usize>(
    sources: [[&[f32]; 1]; N],
    gains: [f32; N],
    destination: &mut [f32],
) {
    sum_sources(sources, gains, destination, |[sample], gain| {
        flush_subnormal(sample * gain)
    });
}

/// Adds `F((left + right) * gain) / 2` of each stereo source to a mono bus,
/// for each source in order (`spec/dsp/base.md`, "Engine signal widths").
#[inline]
pub fn sum_folded<const N: usize>(
    sources: [[&[f32]; 2]; N],
    gains: [f32; N],
    destination: &mut [f32],
) {
    sum_sources(sources, gains, destination, |[left, right], gain| {
        flush_subnormal((left + right) * gain) * 0.5
    });
}

/// The running maxima of a peak loop. More lanes than one vector, so that
/// the loop does not wait for the maximum before it.
const PEAK_LANES: usize = 16;

/// The lanes of [`strip_end`]: its three maxima and its gains fit the
/// registers of any target.
const STRIP_LANES: usize = 8;

/// The running largest magnitude of a signal, per lane.
///
/// `F` is monotonic on magnitudes, so `F(max |x|)` equals `max F(|x|)`, bit
/// for bit. A NaN is not above a lane, so it is skipped, and every
/// magnitude is at least +0: so maxima in any order give the same result.
#[derive(Clone, Copy, Debug)]
struct Peak<const LANES: usize> {
    lanes: [f32; LANES],
}

impl<const LANES: usize> Peak<LANES> {
    const ZERO: Self = Self {
        lanes: [0.0; LANES],
    };

    #[inline]
    fn add(&mut self, samples: &[f32; LANES]) {
        for (lane, sample) in self.lanes.iter_mut().zip(samples) {
            *lane = larger(*lane, *sample);
        }
    }

    /// The peak of the samples added before and of `tail`, flushed.
    #[inline]
    fn finish(self, tail: &[f32]) -> f32 {
        let largest = self.lanes.iter().chain(tail).copied().fold(0.0, larger);
        flush_subnormal(largest)
    }
}

/// `peak` or the magnitude of `sample` if that is larger: one compare, which
/// a NaN sample fails.
#[inline]
fn larger(peak: f32, sample: f32) -> f32 {
    let magnitude = sample.abs();
    if magnitude > peak { magnitude } else { peak }
}

/// The largest magnitude of a block, flushed. A NaN is skipped.
pub fn peak(samples: &[f32]) -> f32 {
    let mut largest = Peak::ZERO;
    let (body, tail) = samples.as_chunks::<PEAK_LANES>();
    for samples in body {
        largest.add(samples);
    }
    largest.finish(tail)
}

/// Writes `F(x * gain)` of a block to an equal-length destination, and gives
/// [`peak`] of the source: a copy, a meter and [`GainStage::process`] at a
/// settled gain in one pass.
pub fn gain_into(source: &[f32], gain: f32, destination: &mut [f32]) -> f32 {
    debug_assert_eq!(source.len(), destination.len());
    let mut largest = Peak::ZERO;
    let (body, tail) = source.as_chunks::<PEAK_LANES>();
    let (body_out, tail_out) = destination.as_chunks_mut::<PEAK_LANES>();
    for (samples, out) in body.iter().zip(body_out) {
        largest.add(samples);
        *out = samples.map(|sample| flush_subnormal(sample * gain));
    }
    for (sample, out) in tail.iter().zip(tail_out) {
        *out = flush_subnormal(*sample * gain);
    }
    largest.finish(tail)
}

/// The settled gains of a strip after its pre-fader tap.
#[derive(Clone, Copy, Debug)]
pub struct StripGains {
    /// The mute gain.
    pub mute: f32,
    /// The fader gain.
    pub fader: f32,
}

/// What [`strip_end`] reads on its way.
#[derive(Clone, Copy, Debug)]
pub struct StripEnd {
    /// [`peak`] of the pre-fader signal.
    pub pre: f32,
    /// [`peak`] of the post-fader meter tap: before pan on a mono strip,
    /// after balance on a stereo strip.
    pub post: f32,
    /// True if a flush changes no sample of the pre-fader signal.
    pub flushed: bool,
}

/// The end of one side of a strip in one pass: from the pre-fader signal
/// `pre`, writes `post = F(F(x * mute) * fader)` and, for each of `outputs`,
/// `F(post * pan)`: both sides of a mono strip, or this side of a stereo
/// strip. Bit for bit that of [`Mute::process`], [`GainStage::process`] and
/// a pan, one after the other, at the same settled gains.
pub fn strip_end<const N: usize>(
    pre: &[f32],
    gains: StripGains,
    post: &mut [f32],
    outputs: [(&mut [f32], f32); N],
) -> StripEnd {
    let StripGains { mute, fader } = gains;
    let scale = |sample: f32| flush_subnormal(flush_subnormal(sample * mute) * fader);
    // The part of a magnitude that a flush removes.
    let removed = |sample: f32| {
        if sample.abs() < SUBNORMAL_FLOOR {
            sample
        } else {
            0.0
        }
    };
    let frames = pre.len();
    let mut pre_peak = Peak::ZERO;
    let mut post_peak = Peak::ZERO;
    let mut residue = Peak::ZERO;
    let (body, tail) = pre.as_chunks::<STRIP_LANES>();
    let (post_body, post_tail) = post[..frames].as_chunks_mut::<STRIP_LANES>();
    let mut outputs = outputs.map(|(out, pan)| (out[..frames].as_chunks_mut::<STRIP_LANES>(), pan));
    for (index, (samples, post)) in body.iter().zip(post_body).enumerate() {
        pre_peak.add(samples);
        residue.add(&samples.map(removed));
        let scaled = samples.map(scale);
        *post = scaled;
        if N != 1 {
            post_peak.add(&scaled);
        }
        for ((out, _), pan) in &mut outputs {
            let panned = scaled.map(|sample| flush_subnormal(sample * *pan));
            if N == 1 {
                post_peak.add(&panned);
            }
            out[index] = panned;
        }
    }
    let mut flushed = residue.lanes.iter().all(|part| part.to_bits() == 0);
    for (index, (sample, post)) in tail.iter().zip(post_tail.iter_mut()).enumerate() {
        flushed &= removed(*sample) == 0.0;
        *post = scale(*sample);
        for ((_, out), pan) in &mut outputs {
            out[index] = flush_subnormal(*post * *pan);
        }
    }
    let metered = match outputs.as_slice() {
        [((_, tail), _)] => &**tail,
        _ => &*post_tail,
    };
    StripEnd {
        pre: pre_peak.finish(tail),
        post: post_peak.finish(metered),
        flushed,
    }
}

/// Absolute sample peaks since the last read, independently per channel.
#[derive(Debug)]
pub struct PeakMeter {
    channels: usize,
    peaks: [f32; MAX_BUS_CHANNELS],
}

impl PeakMeter {
    /// Makes a zeroed meter. A mono meter leaves the right peak at zero.
    pub fn new(width: Width) -> Self {
        Self::with_channels(width.channels())
    }

    /// Makes a zeroed meter of `channels` (1 to [`MAX_BUS_CHANNELS`]; more
    /// are not metered), for a bus format.
    pub fn with_channels(channels: usize) -> Self {
        Self {
            channels: channels.min(MAX_BUS_CHANNELS),
            peaks: [0.0; MAX_BUS_CHANNELS],
        }
    }

    /// Accumulates equal-length planar channels at the meter's width.
    pub fn accumulate(&mut self, channels: &[&[f32]]) {
        debug_assert!(channels.len() <= self.channels);
        for (largest, samples) in self.peaks.iter_mut().zip(channels) {
            *largest = largest.max(peak(samples));
        }
    }

    /// Returns left and right peaks and clears every peak. Mono's right
    /// peak is zero.
    pub fn read_and_reset(&mut self) -> [f32; 2] {
        let [left, right, ..] = self.read_channels_and_reset();
        [left, right]
    }

    /// Returns the peak of every channel, in order, and clears them.
    /// Channels past the meter's count read zero.
    pub fn read_channels_and_reset(&mut self) -> [f32; MAX_BUS_CHANNELS] {
        std::mem::replace(&mut self.peaks, [0.0; MAX_BUS_CHANNELS])
    }

    /// Clears every accumulated peak.
    pub fn reset(&mut self) {
        self.peaks.fill(0.0);
    }
}

/// A base strip convenience kernel without inserts or sends.
/// Mono in-place processing stays unpanned; use `process_mono_to_stereo` to pan.
#[derive(Debug)]
pub struct Base {
    config: KernelConfig,
    trim: GainStage,
    polarity: [Polarity; 2],
    delay: Vec<AlignmentDelay>,
    mute: Mute,
    fader: GainStage,
    pan: Pan,
    /// The post-fader, pre-pan meter. The engine may read it between blocks.
    pub meter: PeakMeter,
}

impl Base {
    fn check_channels(&self, channels: &[&mut [f32]]) {
        debug_assert_eq!(channels.len(), self.config.width().channels());
        debug_assert!(!channels[0].is_empty());
        debug_assert!(channels[0].len() <= self.config.max_frames());
        debug_assert!(
            channels
                .iter()
                .all(|channel| channel.len() == channels[0].len())
        );
    }

    fn strip_sample(&mut self, side: usize, sample: f32, trim: f32, mute: f32, fader: f32) -> f32 {
        let sample = self.polarity[side].apply(flush_subnormal(sample * trim));
        let sample = self.delay[side].process_sample(sample);
        let sample = flush_subnormal(sample * mute);
        let sample = flush_subnormal(sample * fader);
        self.meter.peaks[side] = self.meter.peaks[side].max(sample.abs());
        sample
    }

    /// Processes a mono strip into equal-length stereo output buffers, replacing
    /// their contents. The strip must have been configured as mono.
    pub fn process_mono_to_stereo(&mut self, input: &[f32], left: &mut [f32], right: &mut [f32]) {
        debug_assert_eq!(self.config.width(), Width::Mono);
        debug_assert_eq!(input.len(), left.len());
        debug_assert_eq!(input.len(), right.len());
        debug_assert!(!input.is_empty() && input.len() <= self.config.max_frames());
        for ((&input, left), right) in input.iter().zip(left).zip(right) {
            let trim = self.trim.next_gain();
            let mute = self.mute.next_gain();
            let fader = self.fader.next_gain();
            let sample = self.strip_sample(0, input, trim, mute, fader);
            let [left_gain, right_gain] = self.pan.next_gains(Width::Mono);
            *left = flush_subnormal(sample * left_gain);
            *right = flush_subnormal(sample * right_gain);
        }
    }
}

impl Kernel for Base {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::base::PARAMS;

    // The base is not an FX kind. Its requested alignment offset is separate
    // from fixed algorithmic latency, as specified in base.md.
    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        Self {
            config: *config,
            trim: GainStage::new(config.rate(), 0.0),
            polarity: [Polarity::Normal; 2],
            delay: (0..config.width().channels())
                .map(|_| AlignmentDelay::new(config.rate(), MAX_ALIGNMENT_MS))
                .collect(),
            mute: Mute::new(config.rate()),
            fader: GainStage::new(config.rate(), 0.0),
            pan: Pan::new(config.rate()),
            meter: PeakMeter::new(config.width()),
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.trim.set_gain_db(value),
            2 | 7 => {
                let side = usize::from(id.0 == 7);
                self.polarity[side] = if value >= 0.5 {
                    Polarity::Inverted
                } else {
                    Polarity::Normal
                };
            }
            3 if value.is_finite() => {
                let samples = delay_samples(self.config.rate(), value, MAX_ALIGNMENT_MS);
                for delay in &mut self.delay {
                    delay.set_delay_samples(samples);
                }
            }
            4 => self.mute.set_muted(value >= 0.5),
            5 if value.is_finite() || value == f32::NEG_INFINITY => {
                self.fader.set_gain_db(value.min(10.0));
            }
            6 => self.pan.set_position(value / 100.0),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        self.check_channels(channels);
        for frame in 0..channels[0].len() {
            let trim = self.trim.next_gain();
            let mute = self.mute.next_gain();
            let fader = self.fader.next_gain();
            let balance = self.pan.next_gains(Width::Stereo);
            for (side, channel) in channels.iter_mut().enumerate() {
                let sample = self.strip_sample(side, channel[frame], trim, mute, fader);
                channel[frame] = if self.config.width() == Width::Stereo {
                    flush_subnormal(sample * balance[side])
                } else {
                    sample
                };
            }
        }
    }

    fn reset(&mut self) {
        self.trim.reset();
        for delay in &mut self.delay {
            delay.reset();
        }
        self.mute.reset();
        self.fader.reset();
        self.pan.reset();
        self.meter.reset();
    }
}

#[cfg(test)]
#[allow(
    clippy::float_cmp,
    reason = "endpoint and bit-identical checks are exact"
)]
mod tests {
    use super::*;
    use crate::{MAX_BLOCK_FRAMES, kernel::testing::assert_passes_through};

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the reference curve is rounded once to f32"
    )]
    fn assert_linear_ramp_frame(
        value: f32,
        start: f32,
        target: f32,
        frame: u32,
        frames: u32,
        tolerance: f32,
    ) {
        let reference = (f64::from(start)
            + (f64::from(target) - f64::from(start)) * f64::from(frame) / f64::from(frames))
            as f32;
        assert!(
            (value - reference).abs() <= tolerance * reference.abs().max(1.0),
            "frame {frame}/{frames}: {value} differs from {reference}"
        );
        if frame == frames - 1 {
            assert_ne!(value, target);
        } else if frame == frames {
            assert_eq!(value, target);
        }
    }

    #[test]
    fn default_in_place_strip_is_transparent() {
        assert_passes_through::<Base>();
    }

    #[test]
    fn nonfinite_trim_and_fader_commands_leave_unity_unchanged() {
        for rate in SampleRate::ALL {
            for width in [Width::Mono, Width::Stereo] {
                let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).unwrap();
                for id in [ParamId(1), ParamId(5)] {
                    let mut base = Base::new(&config);
                    for value in [f32::NAN, f32::INFINITY] {
                        base.set_param(id, value);
                        let mut left = [0.1; MAX_BLOCK_FRAMES];
                        let mut right = left;
                        let mut channels = [&mut left[..], &mut right[..]];
                        base.process(&mut channels[..width.channels()]);
                        assert_eq!(left, [0.1; MAX_BLOCK_FRAMES]);
                        assert_eq!(right, left);
                    }
                }
            }
        }
    }

    #[test]
    fn gain_ramps_reach_target_without_overshoot_and_can_retarget() {
        for rate in SampleRate::ALL {
            let frames = ramp_frames(rate, GAIN_RAMP_MS);
            let mut gain = GainStage::new(rate, 0.0);
            for target_db in [24.0, -6.0, f32::NEG_INFINITY, 0.0] {
                let start = gain.gain.value;
                let target = linear_gain(target_db).unwrap();
                gain.set_gain_db(target_db);
                let mut previous = start;
                for frame in 1..=frames {
                    let value = gain.next_gain();
                    assert!(value >= start.min(target) && value <= start.max(target));
                    assert!((value - previous) * (target - start) >= 0.0);
                    assert_linear_ramp_frame(value, start, target, frame, frames, 2e-6);
                    previous = value;
                }
            }
            gain.set_gain_db(f32::NEG_INFINITY);
            for frame in 1..=frames / 2 {
                let value = gain.next_gain();
                assert_linear_ramp_frame(value, 1.0, 0.0, frame, frames, 2e-6);
            }
            let start = gain.gain.value;
            gain.set_gain_db(0.0);
            // A repeated command must not restart the ramp.
            for frame in 1..=frames {
                gain.set_gain_db(0.0);
                let value = gain.next_gain();
                assert!((start..=1.0).contains(&value));
                assert_linear_ramp_frame(value, start, 1.0, frame, frames, 2e-6);
            }
        }
    }

    #[test]
    fn mono_pan_is_constant_power_and_stereo_balance_preserves_near_side() {
        assert_eq!(pan_gains(-1.0), [1.0, 0.0]);
        assert_eq!(pan_gains(1.0), [0.0, 1.0]);
        let [left, right] = pan_gains(0.0);
        assert_eq!(left, std::f32::consts::FRAC_1_SQRT_2);
        assert_eq!(right, left);
        for position in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            let [left, right] = pan_gains(position);
            assert!((left * left + right * right - 1.0).abs() < 2e-7);
        }
        assert_eq!(balance_gains(0.0), [1.0, 1.0]);
        assert_eq!(balance_gains(-1.0), [1.0, 0.0]);
        assert_eq!(balance_gains(1.0), [0.0, 1.0]);
        assert_eq!(balance_gains(-0.5), [1.0, 0.5]);
        assert_eq!(balance_gains(0.5), [0.5, 1.0]);
    }

    #[test]
    fn position_ramp_has_exact_timing_and_retargets_from_the_current_position() {
        for rate in SampleRate::ALL {
            let frames = ramp_frames(rate, PARAM_RAMP_MS);
            let mut pan = Pan::new(rate);
            pan.set_position(1.0);
            for _ in 0..frames / 2 {
                pan.next_gains(Width::Mono);
            }
            assert_eq!(pan.position.value, 0.5);
            pan.set_position(-1.0);
            for _ in 1..frames {
                let gains @ [left, right] = pan.next_gains(Width::Mono);
                assert_eq!(gains, pan_gains(pan.position.value));
                assert!(left > 0.0 && right > 0.0);
                assert!((left * left + right * right - 1.0).abs() < 2e-7);
            }
            assert_eq!(pan.next_gains(Width::Mono), [1.0, 0.0]);
            assert_eq!(pan.next_gains(Width::Mono), [1.0, 0.0]);
            pan.set_position(0.0);
            pan.reset();
            assert_eq!(pan.next_gains(Width::Mono), pan_gains(0.0));
            assert_eq!(pan.next_gains(Width::Stereo), [1.0, 1.0]);
            assert_eq!(pan.next_gains(Width::Stereo), [1.0, 1.0]);
            pan.set_position(0.25);
            pan.reset();
            assert_eq!(pan.next_gains(Width::Stereo), balance_gains(0.25));
            assert_eq!(pan.next_gains(Width::Mono), pan_gains(0.25));
        }
    }

    #[test]
    fn delay_ms_is_quantized_to_nearest_whole_sample() {
        for rate in SampleRate::ALL {
            let config = KernelConfig::new(rate, Width::Mono, 32).unwrap();
            let mut base = Base::new(&config);
            let (hz, half_sample_tie_ms, maximum) = match rate {
                SampleRate::Hz48000 => (48_000.0, 0.03125, 16_320),
                SampleRate::Hz96000 => (96_000.0, 0.015_625, 32_640),
            };
            assert_eq!(base.delay[0].max_delay_samples(), maximum);
            assert_eq!(delay_samples(rate, half_sample_tie_ms, MAX_ALIGNMENT_MS), 2);
            for delay_ms in [f32::NEG_INFINITY, -1.0, 0.0, f32::NAN] {
                assert_eq!(delay_samples(rate, delay_ms, MAX_ALIGNMENT_MS), 0);
            }
            for delay_ms in [MAX_ALIGNMENT_MS, 341.0, f32::INFINITY] {
                assert_eq!(delay_samples(rate, delay_ms, MAX_ALIGNMENT_MS), maximum);
            }
            for (sample_time, expected_index) in [(23.49_f32, 23), (23.51, 24)] {
                let delay_ms = sample_time * 1000.0 / hz;
                assert_eq!(
                    delay_samples(rate, delay_ms, MAX_ALIGNMENT_MS),
                    expected_index
                );
                base.set_param(ParamId(3), delay_ms);
                base.reset();
                let mut impulse = [0.0; 32];
                impulse[0] = 1.0;
                base.process(&mut [&mut impulse]);
                for (index, sample) in impulse.iter().enumerate() {
                    assert_eq!(*sample, if index == expected_index { 1.0 } else { 0.0 });
                }
            }
        }
    }

    #[test]
    fn tiny_signal_and_control_state_is_flushed() {
        let rate = SampleRate::Hz48000;
        let mut gain = GainStage::new(rate, 0.0);
        let mut samples = [1e-25, -1e-25];
        gain.process(&mut samples);
        assert_eq!(samples, [0.0; 2]);
        let mut delay = AlignmentDelay::new(rate, MAX_ALIGNMENT_MS);
        delay.process_sample(f32::MIN_POSITIVE / 2.0);
        assert!(delay.history.iter().all(|sample| *sample == 0.0));
        let mut meter = PeakMeter::new(Width::Mono);
        meter.accumulate(&[&[1e-25, -1e-25]]);
        assert_eq!(meter.read_and_reset(), [0.0; 2]);
        let mut pan = Pan::new(rate);
        pan.set_position(f32::MIN_POSITIVE / 2.0);
        pan.reset();
        assert_eq!(pan.position.target, 0.0);
        assert_eq!(pan.position.value, 0.0);
    }

    #[test]
    fn integer_delay_moves_an_impulse_by_exactly_the_requested_samples() {
        // A compensation stage, the channel alignment ring and the bus delay
        // ring.
        for (rate, max_ms, maximum) in [
            (SampleRate::Hz48000, COMPENSATION_STAGE_MS, 480),
            (SampleRate::Hz96000, COMPENSATION_STAGE_MS, 960),
            (SampleRate::Hz48000, MAX_ALIGNMENT_MS, 16_320),
            (SampleRate::Hz96000, MAX_ALIGNMENT_MS, 32_640),
            (SampleRate::Hz48000, MAX_BUS_DELAY_MS, 32_640),
            (SampleRate::Hz96000, MAX_BUS_DELAY_MS, 65_280),
        ] {
            let mut delay = AlignmentDelay::new(rate, max_ms);
            assert_eq!(delay.max_delay_samples(), maximum);
            for samples in [0, 1, 23, delay.max_delay_samples()] {
                delay.set_delay_samples(samples);
                delay.reset();
                let output: Vec<_> = (0..samples + 3)
                    .map(|frame| delay.process_sample(if frame == 0 { 1.0 } else { 0.0 }))
                    .collect();
                for (frame, sample) in output.iter().enumerate() {
                    assert_eq!(*sample, if frame == samples { 1.0 } else { 0.0 });
                }
            }
        }
    }

    #[test]
    fn delay_change_step_is_bounded_and_mid_fade_updates_are_queued() {
        // Keep tap 0 at +1 and tap maximum at -1 for a full fade.
        // Both tap signals are constant, so only the crossfade creates a step.
        for rate in SampleRate::ALL {
            let mut delay = AlignmentDelay::new(rate, MAX_ALIGNMENT_MS);
            let maximum = delay.max_delay_samples();
            let frames = delay.fade_frames;
            for _ in 0..=maximum {
                delay.process_sample(-1.0);
            }
            assert_eq!(delay.process_sample(1.0), 1.0);
            delay.set_delay_samples(maximum);
            let mut previous = 1.0;
            for frame in 1..=frames {
                if frame == frames / 2 {
                    delay.set_delay_samples(0);
                }
                let sample = delay.process_sample(1.0);
                let bound = 2.0 / f64::from(frames) + 2e-7;
                assert!(f64::from((sample - previous).abs()) <= bound);
                previous = sample;
            }
            assert_eq!(previous, -1.0);
            assert_eq!(delay.current, maximum);
            delay.process_sample(1.0);
            assert_eq!(delay.destination, 0);
            assert_eq!(delay.elapsed, 1);
        }
    }

    /// Each stereo mode on a known left and right, at full width.
    #[test]
    fn stereo_modes_map_left_and_right() {
        let (left, right) = (0.5, -0.25);
        let expected = [
            [0.5, -0.25],
            [-0.25, 0.5],
            [0.125, 0.125],
            [0.5, 0.5],
            [-0.25, -0.25],
            [0.25, 0.75],
        ];
        for (mode, expected) in StereoMode::ALL.into_iter().zip(expected) {
            assert_eq!(StereoMode::from_code(mode.code()), Some(mode));
            let mut image = StereoImage::new(SampleRate::Hz48000);
            image.set_mode(mode);
            image.reset();
            let (mut l, mut r) = ([left; 4], [right; 4]);
            image.process(&mut l, &mut r);
            for frame in 0..4 {
                assert!((l[frame] - expected[0]).abs() <= 2e-7, "{mode:?}");
                assert!((r[frame] - expected[1]).abs() <= 2e-7, "{mode:?}");
            }
        }
        assert_eq!(StereoMode::from_code(6), None);
    }

    /// Width 1 keeps the sides bit for bit, 0.5 halves the side signal, 0
    /// gives both sides the mean. A width change reaches its target on the
    /// last ramp frame.
    #[test]
    fn stereo_width_scales_the_side_signal() {
        for rate in SampleRate::ALL {
            for (width, expected) in [
                (1.0, [0.5, -0.25]),
                (0.5, [0.3125, -0.0625]),
                (0.0, [0.125, 0.125]),
            ] {
                let mut image = StereoImage::new(rate);
                image.set_width(width);
                image.reset();
                let (mut l, mut r) = ([0.5; 4], [-0.25; 4]);
                image.process(&mut l, &mut r);
                assert!(l.iter().all(|s| (s - expected[0]).abs() <= 2e-6), "{width}");
                assert!(r.iter().all(|s| (s - expected[1]).abs() <= 2e-6), "{width}");
            }
            let mut image = StereoImage::new(rate);
            image.set_width(0.0);
            let frames = ramp_frames(rate, PARAM_RAMP_MS) as usize;
            let (mut l, mut r) = (vec![0.5; frames + 1], vec![-0.25; frames + 1]);
            image.process(&mut l, &mut r);
            assert!(l[frames - 2] > 0.125 && l[frames - 1] == 0.125 && l[frames] == 0.125);
            assert!(l.windows(2).all(|pair| pair[1] <= pair[0]));
        }
    }

    /// A mode change crossfades for 5 ms and a request during the fade
    /// waits for it; the result does not depend on block splits.
    #[test]
    fn stereo_mode_changes_crossfade_and_queue() {
        for rate in SampleRate::ALL {
            let fade = ramp_frames(rate, DELAY_CROSSFADE_MS) as usize;
            let render = |blocks: usize| {
                let mut image = StereoImage::new(rate);
                let (mut l, mut r) = (vec![0.5; 3 * fade], vec![-0.25; 3 * fade]);
                image.set_mode(StereoMode::RightLeft);
                let mut start = 0;
                while start < l.len() {
                    if start == fade / 2 {
                        image.set_mode(StereoMode::Mono);
                    }
                    let end = (start + blocks).min(l.len());
                    let end = if start < fade / 2 {
                        end.min(fade / 2)
                    } else {
                        end
                    };
                    image.process(&mut l[start..end], &mut r[start..end]);
                    start = end;
                }
                (l, r)
            };
            let (l, r) = render(MAX_BLOCK_FRAMES);
            assert_eq!(render(1), (l.clone(), r.clone()));
            assert!(l[fade - 2] > -0.25 && l[fade - 1] == -0.25 && r[fade - 1] == 0.5);
            let step = 1.5 / f32::from(u16::try_from(fade).unwrap()) + 2e-7;
            assert!(
                l[..fade]
                    .windows(2)
                    .all(|pair| (pair[1] - pair[0]).abs() <= step)
            );
            // The queued fade to mono starts on the next frame and ends exactly.
            assert!(l[fade] > -0.25 && l[fade] < 0.125);
            assert_eq!(l[2 * fade - 1], 0.125);
            assert_eq!(r[2 * fade - 1], 0.125);
        }
    }

    #[test]
    fn mute_reaches_exact_silence_and_unity_in_five_ms() {
        for rate in SampleRate::ALL {
            let mut mute = Mute::new(rate);
            let frames = ramp_frames(rate, MUTE_RAMP_MS);
            for muted in [true, false] {
                let start = mute.gain.value;
                let target = if muted { 0.0 } else { 1.0 };
                mute.set_muted(muted);
                let mut previous = start;
                for frame in 1..=frames {
                    assert_eq!(mute.settled(), None);
                    let value = mute.next_gain();
                    assert!((value - previous) * (target - start) > 0.0);
                    assert_linear_ramp_frame(value, start, target, frame, frames, 2e-7);
                    previous = value;
                }
                // The engine skips the mute of a pre-fader send by this value.
                assert_eq!(mute.settled(), Some(target));
                assert_eq!(mute.next_gain(), target);
            }
            mute.set_muted(true);
            for frame in 1..=frames / 2 {
                let value = mute.next_gain();
                assert_linear_ramp_frame(value, 1.0, 0.0, frame, frames, 2e-7);
            }
            let start = mute.gain.value;
            mute.set_muted(false);
            for frame in 1..=frames {
                let value = mute.next_gain();
                assert_linear_ramp_frame(value, start, 1.0, frame, frames, 2e-7);
            }
        }
    }

    #[test]
    fn peak_meter_accumulates_each_side_until_read_and_reset() {
        let mut meter = PeakMeter::new(Width::Stereo);
        meter.accumulate(&[&[-0.75, 0.25], &[0.1, -0.2]]);
        meter.accumulate(&[&[0.5], &[-0.9]]);
        assert_eq!(meter.read_and_reset(), [0.75, 0.9]);
        assert_eq!(meter.read_and_reset(), [0.0, 0.0]);
        meter.accumulate(&[&[0.25], &[0.5]]);
        meter.reset();
        assert_eq!(meter.read_and_reset(), [0.0, 0.0]);
        let mut mono = PeakMeter::new(Width::Mono);
        mono.accumulate(&[&[-1.25]]);
        assert_eq!(mono.read_and_reset(), [1.25, 0.0]);
    }

    #[test]
    fn sends_apply_gain_then_pan_or_balance_and_add_without_replacing() {
        let mut send = Send::new(SampleRate::Hz48000);
        send.gain.set_gain_db(-6.0);
        send.pan.set_position(-1.0);
        send.reset();
        let mut left = [0.25; 2];
        let mut right = [0.5; 2];
        send.add_mono(&[1.0, -1.0], &mut left, &mut right);
        let gain = linear_gain(-6.0).unwrap();
        assert_eq!(left, [0.25 + gain, 0.25 - gain]);
        assert_eq!(right, [0.5; 2]);
        send.pan.set_position(0.0);
        send.reset();
        send.add_stereo(&[1.0, 0.0], &[0.0, 1.0], &mut left, &mut right);
        assert_eq!(left[0], (0.25 + gain) + gain);
        assert_eq!(right, [0.5, 0.5 + gain]);
    }

    #[test]
    fn summing_uses_the_callers_source_order() {
        let mut destination = [0.0];
        for sample in [16_777_216.0, 1.0, -16_777_216.0] {
            sum_into(&[sample], 1.0, &mut destination);
        }
        assert_eq!(destination, [0.0]);
        destination.fill(0.0);
        for sample in [16_777_216.0, -16_777_216.0, 1.0] {
            sum_into(&[sample], 1.0, &mut destination);
        }
        assert_eq!(destination, [1.0]);
    }

    #[test]
    fn stereo_polarity_is_independent_and_mono_expansion_has_the_pan_law() {
        let config = KernelConfig::new(SampleRate::Hz48000, Width::Stereo, 16).unwrap();
        let mut base = Base::new(&config);
        base.set_param(ParamId(7), 1.0);
        let mut left = [0.5; 2];
        let mut right = [0.25; 2];
        base.process(&mut [&mut left, &mut right]);
        assert_eq!(left, [0.5; 2]);
        assert_eq!(right, [-0.25; 2]);
        let config = KernelConfig::new(SampleRate::Hz48000, Width::Mono, 16).unwrap();
        let mut base = Base::new(&config);
        base.process_mono_to_stereo(&[1.0, -1.0], &mut left, &mut right);
        let centre = std::f32::consts::FRAC_1_SQRT_2;
        assert_eq!(left, [centre, -centre]);
        assert_eq!(right, left);
        assert_eq!(base.meter.read_and_reset(), [1.0, 0.0]);
    }

    #[test]
    fn processing_is_bit_identical_across_block_boundaries_and_reset_keeps_targets() {
        const CONTROL_FRAME: usize = 32;

        for rate in SampleRate::ALL {
            for width in [Width::Mono, Width::Stereo] {
                let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).unwrap();
                let input: Vec<_> = (0..2048_u16).map(|n| (f32::from(n) * 0.3).sin()).collect();
                let render = |base: &mut Base, block_frames: &[usize]| {
                    for (id, value) in [(1, 6.0), (2, 1.0), (3, 0.5), (5, -12.0), (6, 25.0)] {
                        base.set_param(ParamId(id), value);
                    }
                    let mut left = input.clone();
                    let mut right = input.clone();
                    let mut start = 0;
                    let mut block_index = 0;
                    while start < input.len() {
                        if start == CONTROL_FRAME {
                            base.set_param(ParamId(3), 2.0);
                            base.set_param(ParamId(6), -75.0);
                        }
                        let end = (start + block_frames[block_index % block_frames.len()])
                            .min(input.len());
                        // Every partition must stop at the same control sample.
                        let end = if start < CONTROL_FRAME {
                            end.min(CONTROL_FRAME)
                        } else {
                            end
                        };
                        let mut channels = [&mut left[start..end], &mut right[start..end]];
                        base.process(&mut channels[..width.channels()]);
                        start = end;
                        block_index += 1;
                    }
                    (left, right, base.meter.read_and_reset())
                };
                let mut whole = Base::new(&config);
                let mut split = Base::new(&config);
                let mut single = Base::new(&config);
                let reference = render(&mut whole, &[MAX_BLOCK_FRAMES]);
                assert_eq!(reference, render(&mut split, &[1, 31, 480, 512]));
                assert_eq!(reference, render(&mut single, &[1]));
                whole.set_param(ParamId(4), 1.0);
                whole.reset();
                let mut left = [1.0; 8];
                let mut right = [1.0; 8];
                let mut channels = [&mut left[..], &mut right[..]];
                whole.process(&mut channels[..width.channels()]);
                assert_eq!(left, [0.0; 8]);
                if width == Width::Stereo {
                    assert_eq!(right, [0.0; 8]);
                }
                assert_eq!(whole.meter.read_and_reset(), [0.0; 2]);
            }
        }
    }

    /// Block sizes for the block-path checks: 1 to `MAX_BLOCK_FRAMES`,
    /// with sizes at and next to the ramp and ring lengths.
    const BLOCKS: [usize; 14] = [1, 2, 3, 5, 31, 64, 127, 240, 241, 480, 481, 512, 1023, 1024];

    /// A test signal with the edge values of `F`: subnormals, values just
    /// under and at the floor, `-0` and NaN.
    fn edge_signal(frames: u16) -> Vec<f32> {
        (0..frames)
            .map(|n| match n % 97 {
                0 => f32::MIN_POSITIVE / 2.0,
                1 => -0.0,
                2 => -9.9e-21,
                3 => crate::SUBNORMAL_FLOOR,
                4 => f32::NAN,
                _ => (f32::from(n) * 0.37).sin(),
            })
            .collect()
    }

    fn bits(samples: &[f32]) -> Vec<u32> {
        samples.iter().map(|sample| sample.to_bits()).collect()
    }

    /// Splits `0..frames` into blocks of the sizes of `blocks`, in turn.
    fn partition(frames: usize, blocks: &[usize]) -> Vec<std::ops::Range<usize>> {
        let mut ranges = Vec::new();
        let mut start = 0;
        for &size in blocks.iter().cycle() {
            if start == frames {
                break;
            }
            let end = (start + size).min(frames);
            ranges.push(start..end);
            start = end;
        }
        ranges
    }

    /// The block paths of the delay (slices while settled, in place and
    /// from a copy) give the outputs and the ring contents of
    /// `process_sample`, bit for bit. It covers
    /// zero, small and full delays, rings shorter than a block, every wrap,
    /// edge values, and fades and queued requests across block edges.
    #[test]
    fn block_delay_is_bit_identical_to_frame_by_frame() {
        let rate = SampleRate::Hz48000;
        let input = edge_signal(4096);
        // Rings of 1, 6, 481 and 16 321 slots.
        for max_ms in [0.0, 0.1, COMPENSATION_STAGE_MS, MAX_ALIGNMENT_MS] {
            let maximum = AlignmentDelay::new(rate, max_ms).max_delay_samples();
            let delays = [0, 1, 2, maximum / 2, maximum.saturating_sub(1), maximum];
            // A request every 150 frames queues behind the 240-frame fade.
            for period in [150, 900] {
                let mixed = [1, 1023, 7, 481, 2, 240, 1024, 64];
                for blocks in BLOCKS
                    .map(|size| vec![size])
                    .into_iter()
                    .chain([mixed.to_vec()])
                {
                    let mut block = AlignmentDelay::new(rate, max_ms);
                    let mut copy = AlignmentDelay::new(rate, max_ms);
                    let mut frame = AlignmentDelay::new(rate, max_ms);
                    let mut output = input.clone();
                    let mut copied = vec![0.0; input.len()];
                    let mut reference = input.clone();
                    for range in partition(input.len(), &blocks) {
                        let delay = delays[(range.start / period) % delays.len()];
                        block.set_delay_samples(delay);
                        copy.set_delay_samples(delay);
                        frame.set_delay_samples(delay);
                        block.process(&mut output[range.clone()]);
                        copy.process_from(&input[range.clone()], &mut copied[range.clone()]);
                        for sample in &mut reference[range] {
                            *sample = frame.process_sample(*sample);
                        }
                    }
                    let case = format!("{max_ms} ms, period {period}, blocks {blocks:?}");
                    assert_eq!(bits(&output), bits(&reference), "{case}");
                    assert_eq!(bits(&copied), bits(&reference), "{case}, from a copy");
                    for delay in [&block, &copy] {
                        assert_eq!(bits(&delay.history), bits(&frame.history), "{case}");
                        assert_eq!(
                            (delay.write, delay.current, delay.elapsed),
                            (frame.write, frame.current, frame.elapsed),
                            "{case}"
                        );
                    }
                }
            }
        }
    }

    /// A gain or mute block (one settled gain after the ramp), in place or
    /// added to a sum, is bit for bit a `next_gain` per frame, for ramps
    /// that cross block edges.
    #[test]
    fn ramped_gain_blocks_are_bit_identical_to_frame_by_frame() {
        let rate = SampleRate::Hz48000;
        let input = edge_signal(4096);
        for blocks in BLOCKS {
            let mut gain = [0.0; 3].map(|db| GainStage::new(rate, db));
            let mut mute = [Mute::new(rate), Mute::new(rate)];
            let mut output = input.clone();
            let mut reference = input.clone();
            // A destination that is not silent: the sum adds to it.
            let mut sum = vec![0.25; input.len()];
            let mut summed = sum.clone();
            for range in partition(input.len(), &[blocks]) {
                // A new target every 700 frames: the 480- and 240-frame
                // ramps cross block edges and some retarget mid-ramp. A
                // repeated target is no command.
                let db = [-6.0, 24.0, f32::NEG_INFINITY, 0.0][(range.start / 700) % 4];
                for (gain, mute) in gain.iter_mut().zip(&mut mute) {
                    gain.set_gain_db(db);
                    mute.set_muted(db < 0.0);
                }
                gain[0].process(&mut output[range.clone()]);
                mute[0].process(&mut output[range.clone()]);
                gain[2].set_gain_db(db);
                gain[2].add(&input[range.clone()], &mut sum[range.clone()]);
                for (frame, sample) in range.clone().zip(&mut reference[range]) {
                    let gain = gain[1].next_gain();
                    summed[frame] += flush_subnormal(*sample * gain);
                    *sample = flush_subnormal(*sample * gain);
                    *sample = flush_subnormal(*sample * mute[1].next_gain());
                }
            }
            assert_eq!(bits(&output), bits(&reference), "blocks {blocks}");
            assert_eq!(bits(&sum), bits(&summed), "sum, blocks {blocks}");
        }
    }

    /// `frames` samples of a full range of magnitudes, with silence, values
    /// around the flush floor, infinity and NaN among them.
    fn awkward(seed: &mut u32, frames: usize) -> Vec<f32> {
        let mut next = || {
            *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *seed >> 8
        };
        (0..frames)
            .map(|_| {
                let sample = f32::from(u16::try_from(next() % 65_536).unwrap()) / 32_768.0 - 1.0;
                match next() % 200 {
                    0 => f32::NAN,
                    1 => f32::NEG_INFINITY,
                    2..10 => -0.0,
                    10..30 => sample * 2e-20,
                    _ => sample,
                }
            })
            .collect()
    }

    /// The bits of `samples`, with one value for every NaN: which NaN an
    /// addition of two gives is not specified.
    fn number_bits(samples: &[f32]) -> Vec<u32> {
        (samples.iter())
            .map(|x| if x.is_nan() { f32::NAN } else { *x }.to_bits())
            .collect()
    }

    /// A pass over many sources adds bit for bit what one pass per source
    /// adds, in the same order, for each rule.
    #[test]
    fn many_source_sums_are_bit_identical_to_one_pass_per_source() {
        fn scale(samples: &mut [f32], gain: f32) {
            for sample in samples {
                *sample = flush_subnormal(*sample * gain);
            }
        }
        fn check<const N: usize>(seed: &mut u32, frames: usize) {
            let sides: [[Vec<f32>; 2]; N] =
                std::array::from_fn(|_| [(); 2].map(|()| awkward(seed, frames)));
            let gains: [[f32; 2]; N] = std::array::from_fn(|index| {
                let step = f32::from(u8::try_from(index).unwrap());
                [0.13 + 0.21 * step, 1.0 - 0.05 * step]
            });
            let mut sums = [(); 3].map(|()| awkward(seed, frames));
            let mut expected = sums.clone();
            for ([left, right], [gain, pan]) in sides.iter().zip(gains) {
                for (sum, sample) in expected[0].iter_mut().zip(left) {
                    *sum += (sample * gain) * pan;
                }
                let mut scaled = left.clone();
                scale(&mut scaled, gain);
                sum_into(&scaled, 1.0, &mut expected[1]);
                let mut scaled = left.clone();
                sum_into(right, 1.0, &mut scaled);
                scale(&mut scaled, gain);
                sum_into(&scaled, 0.5, &mut expected[2]);
            }
            let left = sides.each_ref().map(|[left, _]| [&left[..]]);
            let both = (sides.each_ref()).map(|sides| sides.each_ref().map(|x| &x[..]));
            let levels = gains.map(|[gain, _]| gain);
            sum_panned(left, gains, &mut sums[0]);
            sum_mono(left, levels, &mut sums[1]);
            sum_folded(both, levels, &mut sums[2]);
            for (sum, expected) in sums.iter().zip(&expected) {
                assert_eq!(number_bits(sum), number_bits(expected), "{N} x {frames}");
            }
        }
        let mut seed = 7;
        for frames in [1, 15, 16, 17, 64, 100] {
            check::<1>(&mut seed, frames);
            check::<2>(&mut seed, frames);
            check::<4>(&mut seed, frames);
            check::<8>(&mut seed, frames);
        }
    }

    /// The one-pass strip input and strip end give the samples and peaks of
    /// their stages, bit for bit.
    #[test]
    fn strip_passes_are_bit_identical_to_their_stages() {
        let mut seed = 3;
        let stage = |samples: &[f32], gain: f32| -> Vec<f32> {
            samples.iter().map(|x| flush_subnormal(x * gain)).collect()
        };
        for frames in [1, 7, 8, 9, 16, 17, 64, 100] {
            for (mute, fader, pan) in [
                (1.0, 0.7, [0.6, 0.8]),
                (1.0, 3.9, [1.0, 0.0]),
                (0.0, 1.0, [0.5; 2]),
            ] {
                for clean in [false, true] {
                    let mut pre = awkward(&mut seed, frames);
                    if clean {
                        for sample in &mut pre {
                            *sample = flush_subnormal(*sample);
                        }
                    }
                    let mut trimmed = vec![0.0; frames];
                    let input = gain_into(&pre, fader, &mut trimmed);
                    assert_eq!(bits(&trimmed), bits(&stage(&pre, fader)));
                    assert_eq!(input.to_bits(), peak(&pre).to_bits());

                    let faded = stage(&stage(&pre, mute), fader);
                    let sides = pan.map(|gain| stage(&faded, gain));
                    let flushed = pre.iter().all(|x| x.is_nan() || flush_subnormal(*x) == *x);
                    let gains = StripGains { mute, fader };
                    let mut post = vec![0.0; frames];
                    let [mut left, mut right] = [(); 2].map(|()| vec![0.0; frames]);
                    let outputs = [(&mut left[..], pan[0]), (&mut right[..], pan[1])];
                    let mono = strip_end(&pre, gains, &mut post, outputs);
                    assert_eq!(bits(&post), bits(&faded));
                    assert_eq!(
                        [bits(&left), bits(&right)],
                        sides.each_ref().map(|x| bits(x))
                    );
                    let stereo = strip_end(&pre, gains, &mut post, [(&mut left[..], pan[0])]);
                    assert_eq!(bits(&post), bits(&faded));
                    assert_eq!(bits(&left), bits(&sides[0]));
                    for (end, post) in [(mono, &faded), (stereo, &sides[0])] {
                        assert_eq!(end.pre.to_bits(), input.to_bits());
                        assert_eq!(end.post.to_bits(), peak(post).to_bits());
                        assert_eq!(end.flushed, flushed);
                    }
                }
            }
        }
    }

    /// A send block (constant gains once the gain and pan settle) adds bit
    /// for bit what the frame-by-frame rule adds, through ramps, a source
    /// width change and edge values.
    #[test]
    fn send_blocks_are_bit_identical_to_frame_by_frame() {
        let rate = SampleRate::Hz48000;
        let source_left = edge_signal(4096);
        let source_right: Vec<f32> = source_left.iter().map(|sample| -0.5 * sample).collect();
        for blocks in BLOCKS {
            let mut send = Send::new(rate);
            let mut reference = Send::new(rate);
            let start = vec![-0.0; source_left.len()];
            let (mut left, mut right) = (start.clone(), start.clone());
            let (mut expected_left, mut expected_right) = (start.clone(), start);
            for range in partition(source_left.len(), &[blocks]) {
                let phase = range.start / 1000;
                for send in [&mut send, &mut reference] {
                    send.gain.set_gain_db([-6.0, 3.0, 0.0, -20.0][phase % 4]);
                    send.pan.set_position([0.5, -1.0, 0.25, 1.0][phase % 4]);
                }
                let width = if phase % 2 == 0 {
                    Width::Mono
                } else {
                    Width::Stereo
                };
                let r = range.clone();
                if width == Width::Mono {
                    send.add_mono(&source_left[r.clone()], &mut left[r.clone()], &mut right[r]);
                } else {
                    let (source_l, source_r) = (&source_left[r.clone()], &source_right[r.clone()]);
                    send.add_stereo(source_l, source_r, &mut left[r.clone()], &mut right[r]);
                }
                for frame in range {
                    let gain = reference.gain.next_gain();
                    let [left_gain, right_gain] = reference.pan.next_gains(width);
                    let (l, r) = match width {
                        Width::Mono => (source_left[frame], source_left[frame]),
                        Width::Stereo => (source_left[frame], source_right[frame]),
                    };
                    expected_left[frame] += (l * gain) * left_gain;
                    expected_right[frame] += (r * gain) * right_gain;
                }
            }
            assert_eq!(bits(&left), bits(&expected_left), "blocks {blocks}");
            assert_eq!(bits(&right), bits(&expected_right), "blocks {blocks}");
        }
    }

    /// The block peak (`F` once, of the largest magnitude) equals the
    /// per-sample rule `P = max(P, F(|x|))`, bit for bit, for every length
    /// around the lane width and for edge values.
    #[test]
    fn block_peak_is_bit_identical_to_the_per_sample_rule() {
        let edges = [
            f32::MIN_POSITIVE / 2.0,
            -9.9e-21,
            crate::SUBNORMAL_FLOOR,
            -0.0,
            f32::NAN,
            f32::NEG_INFINITY,
            -1.25,
            0.5,
        ];
        for length in 0..40 {
            for offset in 0..edges.len() {
                let samples: Vec<f32> = (0..length)
                    .map(|n| {
                        edges[(n + offset) % edges.len()] * if n % 3 == 0 { 1.0 } else { 1e-3 }
                    })
                    .collect();
                let mut meter = PeakMeter::new(Width::Mono);
                meter.peaks[0] = 1e-3;
                meter.accumulate(&[&samples]);
                let reference = samples.iter().fold(1e-3_f32, |peak, sample| {
                    peak.max(flush_subnormal(sample.abs()))
                });
                assert_eq!(meter.peaks[0].to_bits(), reference.to_bits(), "{samples:?}");
            }
        }
    }
}
