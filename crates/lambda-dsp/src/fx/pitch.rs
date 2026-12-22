//! A two-voice pitch shifter and doubler. See `spec/dsp/pitch.md`.
//!
//! Each voice reads one shared mono delay line through two taps. The taps
//! sweep through a fixed 30 ms window at the rate that the pitch ratio sets,
//! half a window apart, with complementary flat-top gains.

#![allow(
    clippy::needless_bitwise_bool,
    reason = "a test without a branch lets its loop vectorize"
)]

use std::f64::consts::PI;

use lambda_catalogue::fx::pitch::{MAX_DELAY_MS, MAX_FEEDBACK};

use super::block::{self, FRAMES, SINE_ERROR, fill, read_one, sine};
use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, base::pan_gains,
    db_to_gain, flush_subnormal, pan_law,
};

/// The length of the tap sweep window.
const WINDOW_MS: f64 = 30.0;
/// The crossfade length, as a fraction of one sweep. Two crossfades per
/// sweep, so one tap plays alone half of the time.
const CROSSFADE: f64 = 0.25;

/// Evaluates the 4-point cubic Hermite (Catmull-Rom) curve through
/// `[x(-1), x(0), x(1), x(2)]` at `u` in `0..1`, in `f32`.
pub(crate) fn hermite([before, x0, x1, x2]: [f32; 4], u: f32) -> f32 {
    let c1 = 0.5 * (x1 - before);
    let c2 = before - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
    let c3 = 0.5 * (x2 - before) + 1.5 * (x0 - x1);
    ((c3 * u + c2) * u + c1) * u + x0
}

/// The magnitude below which every stored sample keeps a Hermite read
/// finite: the read is at most about 10 times the largest point.
const TAME_LIMIT: f32 = 1e36;

/// A mono circular line with a power-of-two length and Hermite reads.
#[derive(Debug)]
pub(crate) struct DelayLine {
    buffer: Vec<f32>,
    /// The longest delay that a read takes.
    longest: f64,
    newest: usize,
    /// The newest pushes, at most the length, below [`TAME_LIMIT`]. At the
    /// length, every read of the line is finite.
    tame: usize,
}

impl DelayLine {
    /// Makes a cleared line that reads delays up to at least `max_delay_frames`
    /// in any of the last [`FRAMES`] frames. Allocates.
    #[allow(clippy::cast_precision_loss, reason = "the line is far below 2^52")]
    pub(crate) fn new(max_delay_frames: usize) -> Self {
        let len = (max_delay_frames + 3).next_power_of_two();
        let buffer = vec![0.0; (max_delay_frames + 3 + FRAMES).next_power_of_two()];
        Self {
            longest: (len - 3) as f64,
            newest: 0,
            tame: buffer.len(),
            buffer,
        }
    }

    /// Writes the newest samples, flushed, in frame order. The last one is
    /// at delay 0.
    pub(crate) fn push(&mut self, samples: &[f32]) {
        let mask = self.buffer.len() - 1;
        let mut tame = true;
        for &sample in samples {
            self.newest = (self.newest + 1) & mask;
            let sample = flush_subnormal(sample);
            self.buffer[self.newest] = sample;
            tame &= is_tame(sample);
        }
        self.tame = if tame {
            (self.tame + samples.len()).min(self.buffer.len())
        } else {
            0
        };
    }

    /// True when every read of the line is finite.
    fn is_tame(&self) -> bool {
        self.tame == self.buffer.len()
    }

    /// Clears the line.
    pub(crate) fn clear(&mut self) {
        self.buffer.fill(0.0);
        self.newest = 0;
        self.tame = self.buffer.len();
    }
}

fn is_tame(sample: f32) -> bool {
    sample.abs() < TAME_LIMIT
}

/// The gain of a tap at sweep phase `phase`. It is 0 near the wrap at
/// phase 0, 1 near phase 0.5, with a raised-cosine crossfade centred a
/// quarter sweep from the wrap. A tap and the tap half a sweep away have
/// gains that sum to 1.
fn tap_weight(phase: f64) -> f64 {
    let edge = phase.min(1.0 - phase);
    let t = (edge - 0.25) / CROSSFADE + 0.5;
    if t <= 0.0 {
        0.0
    } else if t >= 1.0 {
        1.0
    } else {
        let s = (0.5 * PI * t).sin();
        s * s
    }
}

/// Two crossfaded taps whose sweep step may change on every frame: the
/// voice of [`PitchShift`] and the shifter of the vocal kinds
/// (`spec/dsp/vocal_tuner.md`, "Shifter"). It holds the tap sweep, tap
/// gains and hold of `spec/dsp/pitch.md`.
#[derive(Debug)]
pub(crate) struct Shifter {
    /// The sweep phase of tap 0, in `0..1`. Never -0.
    phase: f64,
    /// 1 holds the sweep and fades to one tap; used at a ratio of exactly 1.
    hold: Smoother,
    /// The tap that a hold keeps: true for tap 0.
    hold_tap0: bool,
}

impl Shifter {
    /// A shifter in the reset state: held on tap 0 at phase 0.5.
    pub(crate) fn new(rate: SampleRate) -> Self {
        Self {
            phase: 0.5,
            hold: Smoother::new(1.0, rate, PARAM_RAMP_MS),
            hold_tap0: true,
        }
    }

    /// The sweep step per frame for `ratio` in a window of `window` frames.
    pub(crate) fn step(ratio: f64, window: f64) -> f64 {
        (1.0 - ratio) / window
    }

    /// Requests the hold when `unity` (the ratio is exactly 1) and the
    /// sweep otherwise. A request that does not change the hold target
    /// does nothing.
    #[allow(clippy::float_cmp, reason = "hold targets are exactly 0 or 1")]
    pub(crate) fn set_unity(&mut self, unity: bool) {
        let hold = if unity { 1.0 } else { 0.0 };
        if hold != self.hold.target() {
            if hold == 1.0 && self.hold.value() == 0.0 {
                self.hold_tap0 = tap_weight(self.phase) >= 0.5;
            }
            self.hold.set_target(hold);
        }
    }

    /// Advances one frame and writes its place in the sweep to frame `n` of
    /// `places`, then moves the sweep by `step` (from [`Shifter::step`]),
    /// unless held.
    #[inline]
    pub(crate) fn tick(&mut self, step: f64, places: &mut Places, n: usize) {
        let hold = self.hold.tick().clamp(0.0, 1.0);
        places.phases[n] = self.phase;
        places.holds[n] = hold;
        places.kept[n] = if self.hold_tap0 { 1.0 } else { 0.0 };
        if hold == 0.0 {
            let next = self.phase + step;
            // The phase is never -0, so neither is `next`. In `0..1` its
            // floor is +0 and `next - floor` is `next`: only a wrap needs
            // `floor`, a libm call on x86-64.
            self.phase = if (0.0..1.0).contains(&next) {
                next
            } else {
                let next = next - next.floor();
                if next >= 1.0 { 0.0 } else { next }
            };
        }
    }

    /// [`Shifter::tick`] for the first `frames` frames of `places`, with one
    /// `step`.
    #[allow(clippy::float_cmp, reason = "a settled hold is exactly 0 or 1")]
    pub(crate) fn run(&mut self, step: f64, places: &mut Places, frames: usize) {
        if self.hold.is_settled() {
            places.holds[..frames].fill(self.hold.value());
            places.kept[..frames].fill(if self.hold_tap0 { 1.0 } else { 0.0 });
            let phases = &mut places.phases[..frames];
            if self.hold.value() == 1.0 {
                phases.fill(self.phase);
                return;
            }
            let mut phase = self.phase;
            for out in phases {
                *out = phase;
                phase += step;
            }
            // The step has one sign, so if the last phase is in range, all
            // are.
            if (0.0..1.0).contains(&phase) {
                self.phase = phase;
                return;
            }
        }
        for n in 0..frames {
            self.tick(step, places, n);
        }
    }

    /// Returns to the reset state; the hold jumps to its target.
    pub(crate) fn reset(&mut self) {
        self.phase = 0.5;
        self.hold_tap0 = true;
        self.hold.jump(self.hold.target());
    }

    /// The current hold ramp value: 1 is one tap at a fixed delay.
    #[cfg(test)]
    pub(crate) fn hold_value(&self) -> f32 {
        self.hold.value()
    }
}

/// The place of a [`Shifter`] in its sweep in each frame of a run.
#[derive(Debug)]
pub(crate) struct Places {
    /// The phase of tap 0.
    phases: [f64; FRAMES],
    holds: [f32; FRAMES],
    /// The gain of tap 0 at a full hold: 1 or 0.
    kept: [f32; FRAMES],
}

impl Places {
    pub(crate) const START: Self = Self {
        phases: [0.0; FRAMES],
        holds: [0.0; FRAMES],
        kept: [0.0; FRAMES],
    };
}

/// The two taps of a shifter over one run of at most [`FRAMES`] frames.
#[derive(Debug)]
pub(crate) struct Taps {
    delays: [[f64; FRAMES]; 2],
    /// The gains of the taps. They sum to 1.
    weights: [[f32; FRAMES]; 2],
}

/// Writes the gain of tap 0 at each phase, before the hold.
#[allow(clippy::cast_possible_truncation, reason = "tap weights are in 0..=1")]
fn free_weights(phases: &[f64], weights: &mut [f32]) {
    // A weight is a square of a sine; the bound also covers the square.
    const ERROR: f64 = 4.0 * SINE_ERROR;
    let mut fades = [0.0; FRAMES];
    let fades = &mut fades[..phases.len()];
    let mut fading = false;
    for ((t, &phase), weight) in fades.iter_mut().zip(phases).zip(&mut *weights) {
        // `min` with no NaN case: a phase is in 0..1.
        let opposite = 1.0 - phase;
        let edge = if phase < opposite { phase } else { opposite };
        *t = (edge - 0.25) / CROSSFADE + 0.5;
        fading |= (*t > 0.0) & (*t < 1.0);
        *weight = if *t > 0.0 { 1.0 } else { 0.0 };
    }
    // One tap plays alone for half of the sweep.
    if !fading {
        return;
    }
    let mut certain = true;
    for (weight, &t) in weights.iter_mut().zip(&*fades) {
        let s = sine(0.5 * PI * t.clamp(0.0, 1.0));
        let square = s * s;
        *weight = (square * (1.0 - ERROR)) as f32;
        certain &= weight.to_bits() == ((square * (1.0 + ERROR)) as f32).to_bits();
    }
    if !certain {
        for (weight, &phase) in weights.iter_mut().zip(phases) {
            *weight = tap_weight(phase) as f32;
        }
    }
}

impl Taps {
    pub(crate) const IDLE: Self = Self {
        delays: [[1.0; FRAMES]; 2],
        weights: [[0.0; FRAMES]; 2],
    };

    /// Sets the taps at `places`, one per value of `delays`: the delays of
    /// the voice in frames. The sweep window is `window` frames.
    pub(crate) fn set(&mut self, places: &Places, delays: &[f32], window: f64, line: &DelayLine) {
        let frames = delays.len();
        let phases = &places.phases[..frames];
        let [near, far] = &mut self.delays;
        for (((near, far), &phase), &delay) in near.iter_mut().zip(far).zip(phases).zip(delays) {
            let opposite = if phase >= 0.5 {
                phase - 0.5
            } else {
                phase + 0.5
            };
            let delay = f64::from(delay);
            *near = (delay + window * phase).clamp(1.0, line.longest);
            *far = (delay + window * opposite).clamp(1.0, line.longest);
        }
        let [first, second] = &mut self.weights;
        let first = &mut first[..frames];
        free_weights(phases, first);
        let places = places.holds.iter().zip(&places.kept);
        for ((first, second), (hold, kept)) in first.iter_mut().zip(second).zip(places) {
            *first += hold * (kept - *first);
            *second = 1.0 - *first;
        }
    }

    /// True if no tap with a gain reads a sample of the run: then the reads
    /// of all `frames` frames can run before the pushes of the run.
    fn is_behind(&self, frames: usize) -> bool {
        self.delays
            .iter()
            .zip(&self.weights)
            .all(|(delays, weights)| {
                (delays[..frames].iter().zip(weights).zip(2_i32..)).fold(
                    true,
                    |behind, ((&delay, &weight), nearest)| {
                        behind & ((weight == 0.0) | (delay >= f64::from(nearest)))
                    },
                )
            })
    }

    /// Writes the sum of the taps for each frame. `origin` is the slot of
    /// the sample of frame 0 in `line`. A tap whose gain is 0 for the whole
    /// run is not read: every read is finite, so it would add a signed zero
    /// to the other tap, whose gain is 1. That sum has the bits of the other
    /// tap, as a read is never `-0.0`: the line holds none.
    fn sum(&self, line: &DelayLine, origin: usize, out: &mut [f32]) {
        let frames = out.len();
        let mut values = [[0.0; FRAMES]; 2];
        for ((delays, weights), values) in self.delays.iter().zip(&self.weights).zip(&mut values) {
            let heard = weights[..frames]
                .iter()
                .fold(false, |any, &w| any | (w != 0.0));
            if heard || !line.is_tame() {
                block::read(&line.buffer, origin, &delays[..frames], values);
            }
        }
        let taps = values[0].iter().zip(&values[1]);
        let weights = self.weights[0].iter().zip(&self.weights[1]);
        for ((out, (first, second)), (weight0, weight1)) in out.iter_mut().zip(taps).zip(weights) {
            *out = weight0 * first + weight1 * second;
        }
    }

    /// [`Taps::sum`] for a line that already holds the samples of the run:
    /// the sample of frame 0 is `pushes` pushes back, 1 for the last push.
    pub(crate) fn sum_written(&self, line: &DelayLine, pushes: usize, out: &mut [f32]) {
        self.sum(line, (line.newest + 1).wrapping_sub(pushes), out);
    }

    /// The sum of the taps for frame `n`, whose sample is the last push.
    fn sum_frame(&self, line: &DelayLine, n: usize) -> f32 {
        let tap = |tap: usize| {
            self.weights[tap][n] * read_one(&line.buffer, self.delays[tap][n], line.newest)
        };
        tap(0) + tap(1)
    }
}

/// One shifted voice: a shifter, a delay, a level and a pan.
#[derive(Debug)]
struct Voice {
    semitones: f32,
    cents: f32,
    /// The sweep phase step per frame: `(1 - ratio) / W`.
    step: f64,
    /// Holds at a shift of exactly 0.
    shifter: Shifter,
    delay_frames: Smoother,
    gain: Smoother,
    pan: Smoother,
    pan_gains: [f32; 2],
}

impl Voice {
    fn new(rate: SampleRate) -> Self {
        Self {
            semitones: 0.0,
            cents: 0.0,
            step: 0.0,
            shifter: Shifter::new(rate),
            delay_frames: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            gain: Smoother::new(1.0, rate, PARAM_RAMP_MS),
            pan: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            pan_gains: pan_gains(0.0),
        }
    }

    #[allow(clippy::float_cmp, reason = "a hold is for an exact zero shift")]
    fn update_shift(&mut self, window_frames: f64) {
        let shift = f64::from(self.semitones) + f64::from(self.cents) / 100.0;
        self.step = Shifter::step((shift / 12.0).exp2(), window_frames);
        self.shifter.set_unity(shift == 0.0);
    }

    /// Advances the voice over `frames` frames: its taps, its level and, if
    /// `stereo`, its pan (mono reads no pan).
    fn run(
        &mut self,
        frames: usize,
        stereo: bool,
        window: f64,
        line: &DelayLine,
        run: &mut VoiceRun,
    ) {
        let mut places = Places::START;
        self.shifter.run(self.step, &mut places, frames);
        let mut delays = [0.0; FRAMES];
        fill(&mut self.delay_frames, &mut delays[..frames]);
        run.taps.set(&places, &delays[..frames], window, line);
        fill(&mut self.gain, &mut run.gains[..frames]);
        for gain in &mut run.gains[..frames] {
            *gain = gain.clamp(0.0, 1.0);
        }
        if stereo {
            fill_pan(&mut self.pan, &mut self.pan_gains, frames, &mut run.pans);
        }
    }

    fn reset(&mut self) {
        self.shifter.reset();
        self.delay_frames.jump(self.delay_frames.target());
        self.gain.jump(self.gain.target());
        self.pan.jump(self.pan.target());
        self.pan_gains = pan_gains(self.pan.value());
    }
}

/// What the audio of one voice needs over one run of frames.
#[derive(Debug)]
struct VoiceRun {
    taps: Taps,
    gains: [f32; FRAMES],
    /// The left and right pan gains.
    pans: [[f32; FRAMES]; 2],
}

impl VoiceRun {
    const IDLE: Self = Self {
        taps: Taps::IDLE,
        gains: [0.0; FRAMES],
        pans: [[0.0; FRAMES]; 2],
    };
}

/// Ticks `pan` over `frames` frames and writes the pan gains of each. `last`
/// holds the gains of the last frame: a settled pan keeps them.
pub(crate) fn fill_pan(
    pan: &mut Smoother,
    last: &mut [f32; 2],
    frames: usize,
    gains: &mut [[f32; FRAMES]; 2],
) {
    let [left, right] = gains;
    let (left, right) = (&mut left[..frames], &mut right[..frames]);
    if pan.is_settled() {
        left.fill(last[0]);
        right.fill(last[1]);
        return;
    }
    let mut positions = [0.0; FRAMES];
    let positions = &mut positions[..frames];
    fill(pan, positions);
    if !pan_law::gains(positions, left, right) {
        for ((&position, left), right) in positions.iter().zip(&mut *left).zip(&mut *right) {
            [*left, *right] = pan_gains(position);
        }
    }
    *last = [left[frames - 1], right[frames - 1]];
}

/// Writes the input of a run of `input.len()` frames from frame `start`: the
/// first channel, or the mean of both if `stereo`.
pub(crate) fn mono_input(channels: &[&mut [f32]], stereo: bool, start: usize, input: &mut [f32]) {
    let run = start..start + input.len();
    if stereo {
        let pairs = channels[0][run.clone()].iter().zip(&channels[1][run]);
        for (input, (&left, &right)) in input.iter_mut().zip(pairs) {
            *input = 0.5 * (left + right);
        }
    } else {
        input.copy_from_slice(&channels[0][run]);
    }
}

/// Mixes `wet` into `samples` with the wet fraction of each frame, clamped
/// to `0..=1`. A fraction of 0 keeps the dry sample.
pub(crate) fn mix_run(samples: &mut [f32], wet: &[f32; FRAMES], mix: &[f32; FRAMES]) {
    for ((sample, &wet), mix) in samples.iter_mut().zip(wet).zip(mix) {
        let mix = mix.clamp(0.0, 1.0);
        let mixed = (1.0 - mix) * *sample + mix * wet;
        *sample = if mix > 0.0 { mixed } else { *sample };
    }
}

/// A two-voice pitch shifter. A small detune with short delays makes a
/// doubler. The dry path is not delayed, so the kernel latency is 0.
#[derive(Debug)]
pub struct PitchShift {
    stereo: bool,
    frames_per_ms: f64,
    window_frames: f64,
    line: DelayLine,
    voices: [Voice; 2],
    /// The current run of each voice.
    runs: [VoiceRun; 2],
    feedback: Smoother,
    mix: Smoother,
    /// The flushed feedback sample of the previous frame.
    returned: f32,
}

impl Kernel for PitchShift {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::pitch::PITCH_SHIFT_PARAMS;

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the line length is a small positive frame count"
    )]
    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let frames_per_ms = f64::from(rate.hz()) / 1_000.0;
        let window_frames = WINDOW_MS * frames_per_ms;
        let max_delay = (f64::from(MAX_DELAY_MS) * frames_per_ms + window_frames).ceil() as usize;
        let mut shifter = Self {
            stereo: config.width().channels() == 2,
            frames_per_ms,
            window_frames,
            line: DelayLine::new(max_delay),
            voices: [Voice::new(rate), Voice::new(rate)],
            runs: [VoiceRun::IDLE; 2],
            feedback: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            mix: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            returned: 0.0,
        };
        for param in Self::PARAMS {
            shifter.set_param(param.id, param.default);
        }
        shifter.reset();
        shifter
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "delay frames are finite and at most 48000"
    )]
    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.mix.set_target(value / 100.0),
            2 => self.feedback.set_target(value / 100.0),
            17..=21 | 33..=37 => {
                let voice = &mut self.voices[usize::from(id.0 / 16 - 1)];
                match id.0 % 16 {
                    1 => {
                        voice.semitones = value;
                        voice.update_shift(self.window_frames);
                    }
                    2 => {
                        voice.cents = value;
                        voice.update_shift(self.window_frames);
                    }
                    3 => voice
                        .delay_frames
                        .set_target((f64::from(value) * self.frames_per_ms) as f32),
                    4 => voice.gain.set_target(db_to_gain(value)),
                    _ => voice.pan.set_target(value / 100.0),
                }
            }
            _ => {}
        }
    }

    /// Runs in stages over at most [`FRAMES`] frames: the controls and
    /// taps, which do not depend on the audio, then the voices, the feedback
    /// into the line and the mix. A tap has a gain only when it is far from
    /// its wrap, so its reads end before the run starts, and the whole run
    /// reads the line before it writes. Where that does not hold, the frames
    /// read and write one by one.
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let total = channels[0].len();
        for start in (0..total).step_by(FRAMES) {
            let frames = FRAMES.min(total - start);
            let mut mix = [0.0; FRAMES];
            let mut feedback = [0.0; FRAMES];
            fill(&mut self.mix, &mut mix[..frames]);
            fill(&mut self.feedback, &mut feedback[..frames]);
            let mut input = [0.0; FRAMES];
            let input = &mut input[..frames];
            mono_input(channels, self.stereo, start, input);
            for (voice, run) in self.voices.iter_mut().zip(&mut self.runs) {
                voice.run(frames, self.stereo, self.window_frames, &self.line, run);
            }
            let runs = &self.runs;

            let mut shifted = [[0.0; FRAMES]; 2];
            let mut written = [0.0; FRAMES];
            let returned = |shifted: &[[f32; FRAMES]; 2], n: usize| {
                flush_subnormal(0.5 * (shifted[0][n] + shifted[1][n]))
            };
            let mut behind =
                self.line.is_tame() && runs.iter().all(|run| run.taps.is_behind(frames));
            if behind {
                for (run, shifted) in runs.iter().zip(&mut shifted) {
                    let shifted = &mut shifted[..frames];
                    run.taps.sum(&self.line, self.line.newest + 1, shifted);
                    for (shifted, gain) in shifted.iter_mut().zip(&run.gains) {
                        *shifted *= gain;
                    }
                }
                for (n, (written, &input)) in written.iter_mut().zip(&*input).enumerate() {
                    let last = match n.checked_sub(1) {
                        Some(last) => returned(&shifted, last),
                        None => self.returned,
                    };
                    *written = input + feedback[n].clamp(0.0, MAX_FEEDBACK) * last;
                }
                // A frame of the run can read, at a gain of 0, a sample of
                // the run that is not finite.
                behind = written[..frames]
                    .iter()
                    .fold(true, |tame, &w| tame & is_tame(w));
            }
            if behind {
                self.line.push(&written[..frames]);
                self.returned = returned(&shifted, frames - 1);
            } else {
                for (n, &input) in input.iter().enumerate() {
                    let feedback = feedback[n].clamp(0.0, MAX_FEEDBACK);
                    self.line.push(&[input + feedback * self.returned]);
                    for (run, shifted) in runs.iter().zip(&mut shifted) {
                        shifted[n] = run.gains[n] * run.taps.sum_frame(&self.line, n);
                    }
                    self.returned = returned(&shifted, n);
                }
            }

            let [first, second] = &shifted;
            for (channel, samples) in channels.iter_mut().enumerate() {
                let mut wet = [0.0; FRAMES];
                if self.stereo {
                    let [pan0, pan1] = runs.each_ref().map(|run| &run.pans[channel]);
                    for (n, wet) in wet[..frames].iter_mut().enumerate() {
                        *wet = pan0[n] * first[n] + pan1[n] * second[n];
                    }
                } else {
                    for (n, wet) in wet[..frames].iter_mut().enumerate() {
                        *wet = first[n] + second[n];
                    }
                }
                mix_run(&mut samples[start..start + frames], &wet, &mix);
            }
        }
    }

    fn reset(&mut self) {
        self.line.clear();
        self.returned = 0.0;
        self.feedback.jump(self.feedback.target());
        self.mix.jump(self.mix.target());
        for voice in &mut self.voices {
            voice.reset();
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "test signals have bounded frame counts and some checks are exact"
)]
mod tests {
    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width};

    fn make(rate: SampleRate, width: Width, changes: &[(u16, f32)]) -> PitchShift {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid test config");
        let mut shifter = PitchShift::new(&config);
        for &(id, value) in changes {
            shifter.set_param(ParamId(id), value);
        }
        shifter.reset();
        shifter
    }

    fn render(kernel: &mut PitchShift, audio: &mut [Vec<f32>], block_frames: usize) {
        let frames = audio[0].len();
        for start in (0..frames).step_by(block_frames) {
            let end = (start + block_frames).min(frames);
            let mut channels: Vec<&mut [f32]> =
                audio.iter_mut().map(|ch| &mut ch[start..end]).collect();
            kernel.process(&mut channels);
        }
    }

    /// Voice A alone, fully wet, centred, with no delay and no feedback.
    fn solo(semitones: f32, cents: f32) -> Vec<(u16, f32)> {
        vec![
            (1, 100.0),
            (2, 0.0),
            (17, semitones),
            (18, cents),
            (19, 0.0),
            (20, 0.0),
            (21, 0.0),
            (36, f32::NEG_INFINITY),
        ]
    }

    fn sine(frequency: f64, rate: SampleRate, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|n| {
                (0.5 * (std::f64::consts::TAU * frequency * n as f64 / f64::from(rate.hz())).sin())
                    as f32
            })
            .collect()
    }

    /// The intervals between rising zero crossings, in frames, with linear
    /// interpolation of each crossing.
    fn periods(signal: &[f32]) -> Vec<f64> {
        let crossings: Vec<f64> = signal
            .windows(2)
            .enumerate()
            .filter(|(_, pair)| pair[0] < 0.0 && pair[1] >= 0.0)
            .map(|(n, pair)| {
                let (a, b) = (f64::from(pair[0]), f64::from(pair[1]));
                n as f64 + a / (a - b)
            })
            .collect();
        crossings.windows(2).map(|w| w[1] - w[0]).collect()
    }

    #[test]
    fn a_sine_moves_by_the_set_interval() {
        for rate in SampleRate::ALL {
            for (semitones, cents) in [(12.0, 0.0), (-12.0, 0.0), (7.0, 0.0), (0.0, 30.0)] {
                let mut shifter = make(rate, Width::Mono, &solo(semitones, cents));
                let frames = rate.hz() as usize * 6 / 5;
                let mut audio = vec![sine(440.0, rate, frames)];
                render(&mut shifter, &mut audio, 256);
                let expected = 440.0 * (f64::from(semitones + cents / 100.0) / 12.0).exp2();
                let expected_period = f64::from(rate.hz()) / expected;
                // One tap plays alone half of the time. There the waveform
                // period must match the shifted pitch within 0.1 % (2 cents).
                let periods = periods(&audio[0][frames / 6..]);
                let clean = periods
                    .iter()
                    .filter(|&&p| (p / expected_period - 1.0).abs() <= 1e-3)
                    .count();
                assert!(
                    clean * 10 >= periods.len() * 4,
                    "{rate:?} {semitones}/{cents}: {clean} of {} periods",
                    periods.len()
                );
            }
        }
    }

    #[test]
    fn zero_shift_is_an_exact_delayed_copy() {
        for rate in SampleRate::ALL {
            for delay_ms in [0.0, 5.0] {
                let mut changes = solo(0.0, 0.0);
                changes.push((19, delay_ms));
                let delay = ((WINDOW_MS / 2.0 + f64::from(delay_ms)) * f64::from(rate.hz())
                    / 1_000.0) as usize;
                let input = sine(997.0, rate, delay + 2_000);
                let mut mono = make(rate, Width::Mono, &changes);
                let mut audio = vec![input.clone()];
                render(&mut mono, &mut audio, 61);
                assert!(audio[0][..delay].iter().all(|&x| x == 0.0));
                assert_eq!(audio[0][delay..], input[..2_000], "{rate:?} {delay_ms} ms");
                // In stereo, a hard-left voice is the mono sum on the left only.
                changes.push((21, -100.0));
                let mut stereo = make(rate, Width::Stereo, &changes);
                let mut audio = vec![input.clone(), input.clone()];
                render(&mut stereo, &mut audio, 61);
                assert_eq!(audio[0][delay..], input[..2_000]);
                assert!(audio[1].iter().all(|&x| x == 0.0));
            }
        }
    }

    #[test]
    fn a_return_to_zero_shift_fades_to_one_tap_without_a_comb() {
        for rate in SampleRate::ALL {
            let mut shifter = make(rate, Width::Mono, &solo(3.0, 0.0));
            // 100 Hz: the two taps, 15 ms apart, are in opposite phase.
            let frames = rate.hz() as usize;
            let input = sine(100.0, rate, frames);
            let warm = rate.hz() as usize / 25;
            let mut audio = vec![input[..warm].to_vec()];
            render(&mut shifter, &mut audio, 64);
            let weight = tap_weight(shifter.voices[0].shifter.phase);
            assert!(
                (0.2..0.8).contains(&weight),
                "the test needs a mid crossfade: {weight}"
            );
            shifter.set_param(ParamId(17), 0.0);
            let mut audio = vec![input[warm..].to_vec()];
            render(&mut shifter, &mut audio, 64);
            let phase = shifter.voices[0].shifter.phase;
            assert_eq!(shifter.voices[0].shifter.hold_value(), 1.0);
            let tail = &audio[0][audio[0].len() - rate.hz() as usize / 10..];
            let rms = (tail.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / tail.len() as f64)
                .sqrt();
            assert!((rms - 0.5 / 2.0_f64.sqrt()).abs() < 1e-3, "{rate:?}: {rms}");
            assert_eq!(
                phase, shifter.voices[0].shifter.phase,
                "the sweep stays held"
            );
        }
    }

    #[test]
    fn zero_mix_is_exactly_dry_with_a_running_voice() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut shifter = make(rate, width, &[(1, 0.0), (2, 75.0), (17, 5.0)]);
                let mut audio: Vec<Vec<f32>> = (0..width.channels())
                    .map(|ch| {
                        (0..4_000)
                            .map(|n| ((n + ch * 31) as f32 * 0.07).sin() * 0.5)
                            .collect()
                    })
                    .collect();
                audio[0][0] = -0.0;
                audio[0][1] = 1e-40;
                let original = audio.clone();
                render(&mut shifter, &mut audio, 100);
                assert!(
                    audio
                        .iter()
                        .flatten()
                        .zip(original.iter().flatten())
                        .all(|(a, b)| a.to_bits() == b.to_bits())
                );
                assert!(shifter.returned != 0.0, "the voices run at mix 0");
            }
        }
    }

    #[test]
    fn block_splits_do_not_change_the_output() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut one = make(rate, width, &[(2, 40.0), (17, -5.0)]);
                let mut many = make(rate, width, &[(2, 40.0), (17, -5.0)]);
                for segment in 0..6_usize {
                    let changes: &[(u16, f32)] = match segment {
                        1 => &[(17, 0.0), (18, 0.0), (21, 100.0), (35, 120.0)],
                        2 => &[(17, 12.0), (36, -6.0), (1, 80.0)],
                        3 => &[(17, 0.0), (33, -12.0), (2, 75.0)],
                        _ => &[],
                    };
                    for &(id, value) in changes {
                        one.set_param(ParamId(id), value);
                        many.set_param(ParamId(id), value);
                    }
                    let input: Vec<Vec<f32>> = (0..width.channels())
                        .map(|ch| {
                            (0..1_733)
                                .map(|n| {
                                    ((n + segment * 1_733 + ch * 7) as f32 * 0.031).sin() * 0.4
                                })
                                .collect()
                        })
                        .collect();
                    let mut expected = input.clone();
                    let mut actual = input;
                    render(&mut one, &mut expected, 1);
                    render(&mut many, &mut actual, 389);
                    assert_eq!(actual, expected, "{rate:?} {width:?} segment {segment}");
                }
            }
        }
    }

    #[test]
    fn maximum_feedback_with_loud_noise_stays_finite_and_bounded() {
        for rate in SampleRate::ALL {
            for changes in [
                [(17, 12.0), (33, -12.0)],
                [(17, 0.0), (33, 0.0)],
                [(17, 0.1), (33, 7.0)],
            ] {
                let mut shifter = make(
                    rate,
                    Width::Stereo,
                    &[
                        (1, 100.0),
                        (2, 75.0),
                        changes[0],
                        changes[1],
                        (18, 0.0),
                        (34, 0.0),
                        (19, 0.0),
                        (35, 0.0),
                    ],
                );
                let mut seed = 0x9E37_79B9_u32;
                let mut peak = 0.0_f32;
                for _ in 0..(5 * rate.hz() as usize / 1_024) {
                    let mut audio: Vec<Vec<f32>> = (0..2)
                        .map(|_| {
                            (0..1_024)
                                .map(|_| {
                                    seed ^= seed << 13;
                                    seed ^= seed >> 17;
                                    seed ^= seed << 5;
                                    (f64::from(seed) / f64::from(u32::MAX) * 2.0 - 1.0) as f32
                                })
                                .collect()
                        })
                        .collect();
                    render(&mut shifter, &mut audio, 1_024);
                    for &x in audio.iter().flatten() {
                        assert!(x.is_finite());
                        peak = peak.max(x.abs());
                    }
                }
                // The loop gain is at most 0.9375, so the line stays below 16
                // and each channel below 2 * 1.25 * 16 = 40 (spec/dsp/pitch.md).
                assert!(peak < 40.0, "{rate:?} {changes:?}: peak {peak}");
            }
        }
    }

    #[test]
    fn reset_clears_audio_and_settles_parameters() {
        for rate in SampleRate::ALL {
            let mut dirty = make(rate, Width::Stereo, &[(2, 60.0), (17, 4.0)]);
            let mut noise = vec![vec![0.5; 4_096]; 2];
            render(&mut dirty, &mut noise, 512);
            let mut clean = make(rate, Width::Stereo, &[]);
            for kernel in [&mut dirty, &mut clean] {
                for (id, value) in [(1, 70.0), (17, -3.0), (19, 2.0), (21, 30.0), (2, 20.0)] {
                    kernel.set_param(ParamId(id), value);
                }
                kernel.reset();
            }
            let mut actual = vec![vec![0.0; 4_096]; 2];
            actual[0][0] = 1.0;
            let mut expected = actual.clone();
            render(&mut dirty, &mut actual, 77);
            render(&mut clean, &mut expected, 1_024);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn hermite_meets_its_points_and_is_cubic_exact() {
        let points = [0.25, -0.5, 1.0, 0.125];
        assert_eq!(hermite(points, 0.0), -0.5);
        assert!((hermite(points, 1.0) - 1.0).abs() < 1e-6);
        // A straight line stays straight.
        assert!((hermite([0.0, 1.0, 2.0, 3.0], 0.25) - 1.25).abs() < 1e-6);
    }
}
