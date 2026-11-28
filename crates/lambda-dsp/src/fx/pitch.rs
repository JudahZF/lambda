//! A two-voice pitch shifter and doubler. See `spec/dsp/pitch.md`.
//!
//! Each voice reads one shared mono delay line through two taps. The taps
//! sweep through a fixed 30 ms window at the rate that the pitch ratio sets,
//! half a window apart, with complementary flat-top gains.

use std::f64::consts::PI;

use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, Unit,
    base::pan_gains, db_to_gain, flush_subnormal,
};

/// The length of the tap sweep window.
const WINDOW_MS: f64 = 30.0;
/// The crossfade length, as a fraction of one sweep. Two crossfades per
/// sweep, so one tap plays alone half of the time.
const CROSSFADE: f64 = 0.25;
/// The largest voice delay parameter.
const MAX_DELAY_MS: f32 = 500.0;
/// The largest feedback. With at most 1.25 of Hermite gain, the loop stays below unity.
const MAX_FEEDBACK: f32 = 0.75;

macro_rules! voice_params {
    ($(($base:literal, $key:literal, $name:literal, $cents:literal, $delay_ms:literal, $pan:literal)),+ $(,)?) => {
        &[
            ParamDesc::linear(1, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 50.0),
            ParamDesc::linear(
                2, "feedback_percent", "Feedback", Unit::Percent, 0.0, MAX_FEEDBACK * 100.0, 0.0,
            ),
            $(
                ParamDesc::linear(
                    $base + 1,
                    concat!("voice_", $key, "_semitones"),
                    concat!("Voice ", $name, " pitch"),
                    Unit::Semitones, -12.0, 12.0, 0.0,
                ).in_group(concat!("Voice ", $name), $base / 16),
                ParamDesc::linear(
                    $base + 2,
                    concat!("voice_", $key, "_fine_cents"),
                    concat!("Voice ", $name, " fine"),
                    Unit::Cents, -50.0, 50.0, $cents,
                ).in_group(concat!("Voice ", $name), $base / 16),
                ParamDesc::linear(
                    $base + 3,
                    concat!("voice_", $key, "_delay_ms"),
                    concat!("Voice ", $name, " delay"),
                    Unit::Ms, 0.0, MAX_DELAY_MS, $delay_ms,
                ).in_group(concat!("Voice ", $name), $base / 16),
                ParamDesc::linear(
                    $base + 4,
                    concat!("voice_", $key, "_level_db"),
                    concat!("Voice ", $name, " level"),
                    Unit::Db, f32::NEG_INFINITY, 0.0, 0.0,
                ).in_group(concat!("Voice ", $name), $base / 16),
                ParamDesc::linear(
                    $base + 5,
                    concat!("voice_", $key, "_pan_percent"),
                    concat!("Voice ", $name, " pan"),
                    Unit::Percent, -100.0, 100.0, $pan,
                ).in_group(concat!("Voice ", $name), $base / 16),
            )+
        ]
    };
}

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
    mask: usize,
    newest: usize,
    /// The newest pushes, at most the length, below [`TAME_LIMIT`]. At the
    /// length, every read of the line is finite.
    tame: usize,
}

impl DelayLine {
    /// Makes a cleared line that reads delays up to at least `max_delay_frames`.
    /// Allocates.
    pub(crate) fn new(max_delay_frames: usize) -> Self {
        let len = (max_delay_frames + 3).next_power_of_two();
        Self {
            buffer: vec![0.0; len],
            mask: len - 1,
            newest: 0,
            tame: len,
        }
    }

    /// Writes the newest sample, flushed. It is at delay 0.
    pub(crate) fn push(&mut self, sample: f32) {
        self.newest = (self.newest + 1) & self.mask;
        let sample = flush_subnormal(sample);
        self.buffer[self.newest] = sample;
        self.tame = if sample.abs() < TAME_LIMIT {
            (self.tame + 1).min(self.buffer.len())
        } else {
            0
        };
    }

    fn at(&self, delay: usize) -> f32 {
        self.buffer[self.newest.wrapping_sub(delay) & self.mask]
    }

    /// Reads `delay_frames` before the newest sample. The delay is clamped
    /// to `1..=len-3`, so all four Hermite points are in the line.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "the delay is clamped to the line length, far below 2^52; the fraction is in 0..1"
    )]
    pub(crate) fn read(&self, delay_frames: f64) -> f32 {
        let delay = delay_frames.clamp(1.0, (self.mask - 2) as f64);
        let whole = delay.floor() as usize;
        let fraction = (delay - whole as f64) as f32;
        let x0 = self.at(whole);
        if fraction == 0.0 {
            x0
        } else {
            hermite(
                [
                    self.at(whole - 1),
                    x0,
                    self.at(whole + 1),
                    self.at(whole + 2),
                ],
                fraction,
            )
        }
    }

    /// Clears the line.
    pub(crate) fn clear(&mut self) {
        self.buffer.fill(0.0);
        self.newest = 0;
        self.tame = self.buffer.len();
    }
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

/// Two crossfaded taps whose pitch ratio may change on every frame: the
/// shifter of the vocal kinds (`spec/dsp/vocal_tuner.md`, "Shifter"). It
/// follows the tap sweep, tap gains and hold of [`PitchShift`], with the
/// sweep step set from the ratio of each frame.
#[derive(Debug)]
pub(crate) struct Shifter {
    /// The sweep phase of tap 0, in `0..1`.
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

    /// Advances one frame: reads the two taps at `delay` frames plus their
    /// sweep positions in a window of `window` frames, then moves the
    /// sweep for `ratio`, unless held.
    #[allow(clippy::cast_possible_truncation, reason = "tap weights are in 0..=1")]
    pub(crate) fn tick(&mut self, line: &DelayLine, window: f64, delay: f64, ratio: f64) -> f32 {
        let hold = self.hold.tick().clamp(0.0, 1.0);
        let phase0 = self.phase;
        let phase1 = if phase0 >= 0.5 {
            phase0 - 0.5
        } else {
            phase0 + 0.5
        };
        let free = tap_weight(phase0) as f32;
        let kept = if self.hold_tap0 { 1.0 } else { 0.0 };
        let weight0 = free + hold * (kept - free);
        let weight1 = 1.0 - weight0;
        let out = weight0 * line.read(delay + window * phase0)
            + weight1 * line.read(delay + window * phase1);
        if hold == 0.0 {
            let next = self.phase + (1.0 - ratio) / window;
            let next = next - next.floor();
            self.phase = if next >= 1.0 { 0.0 } else { next };
        }
        out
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

/// One shifted voice: two crossfaded taps, a level and a pan.
#[derive(Debug)]
struct Voice {
    semitones: f32,
    cents: f32,
    /// The sweep phase step per frame: `(1 - ratio) / W`.
    step: f64,
    /// The sweep phase of tap 0, in `0..1`.
    phase: f64,
    /// 1 holds the sweep and fades to one tap; used at a shift of exactly 0.
    hold: Smoother,
    /// The tap that a hold keeps: true for tap 0.
    hold_tap0: bool,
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
            phase: 0.5,
            hold: Smoother::new(1.0, rate, PARAM_RAMP_MS),
            hold_tap0: true,
            delay_frames: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            gain: Smoother::new(1.0, rate, PARAM_RAMP_MS),
            pan: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            pan_gains: pan_gains(0.0),
        }
    }

    #[allow(
        clippy::float_cmp,
        reason = "a hold is for an exact zero shift and exact 0/1 targets"
    )]
    fn update_shift(&mut self, window_frames: f64) {
        let shift = f64::from(self.semitones) + f64::from(self.cents) / 100.0;
        let ratio = (shift / 12.0).exp2();
        self.step = (1.0 - ratio) / window_frames;
        let hold = if shift == 0.0 { 1.0 } else { 0.0 };
        if hold != self.hold.target() {
            if hold == 1.0 && self.hold.value() == 0.0 {
                self.hold_tap0 = tap_weight(self.phase) >= 0.5;
            }
            self.hold.set_target(hold);
        }
    }

    /// Advances one frame and returns the shifted sample before level and pan.
    #[allow(clippy::cast_possible_truncation, reason = "tap weights are in 0..=1")]
    fn tick(&mut self, line: &DelayLine, window_frames: f64) -> f32 {
        let hold = self.hold.tick().clamp(0.0, 1.0);
        let delay = f64::from(self.delay_frames.tick());
        let phase0 = self.phase;
        let phase1 = if phase0 >= 0.5 {
            phase0 - 0.5
        } else {
            phase0 + 0.5
        };
        let free = tap_weight(phase0) as f32;
        let kept = if self.hold_tap0 { 1.0 } else { 0.0 };
        let weight0 = free + hold * (kept - free);
        let weight1 = 1.0 - weight0;
        let read0 = || line.read(delay + window_frames * phase0);
        let read1 = || line.read(delay + window_frames * phase1);
        // A tap of weight 0 adds a signed zero when every read is finite. It
        // changes the sum only if the other term is -0, so only then is it read.
        let finite = line.tame == line.buffer.len();
        let out = if finite && weight1 == 0.0 {
            let near = weight0 * read0();
            if near == 0.0 && near.is_sign_negative() {
                near + weight1 * read1()
            } else {
                near
            }
        } else if finite && weight0 == 0.0 {
            let far = weight1 * read1();
            if far == 0.0 && far.is_sign_negative() {
                weight0 * read0() + far
            } else {
                far
            }
        } else {
            weight0 * read0() + weight1 * read1()
        };
        if hold == 0.0 {
            let next = self.phase + self.step;
            let next = next - next.floor();
            self.phase = if next >= 1.0 { 0.0 } else { next };
        }
        out
    }

    fn next_gains(&mut self) -> (f32, [f32; 2]) {
        if !self.pan.is_settled() {
            self.pan_gains = pan_gains(self.pan.tick());
        }
        (self.gain.tick().clamp(0.0, 1.0), self.pan_gains)
    }

    fn reset(&mut self) {
        self.phase = 0.5;
        self.hold_tap0 = true;
        self.hold.jump(self.hold.target());
        self.delay_frames.jump(self.delay_frames.target());
        self.gain.jump(self.gain.target());
        self.pan.jump(self.pan.target());
        self.pan_gains = pan_gains(self.pan.value());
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
    feedback: Smoother,
    mix: Smoother,
    /// The flushed feedback sample of the previous frame.
    returned: f32,
}

impl Kernel for PitchShift {
    const PARAMS: &'static [ParamDesc] = voice_params![
        (16, "a", "A", 9.0, 0.0, -60.0),
        (32, "b", "B", -9.0, 10.0, 60.0),
    ];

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

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        for frame in 0..channels[0].len() {
            let mix = self.mix.tick().clamp(0.0, 1.0);
            let feedback = self.feedback.tick().clamp(0.0, MAX_FEEDBACK);
            let input = if self.stereo {
                0.5 * (channels[0][frame] + channels[1][frame])
            } else {
                channels[0][frame]
            };
            self.line.push(input + feedback * self.returned);
            let raw = [
                self.voices[0].tick(&self.line, self.window_frames),
                self.voices[1].tick(&self.line, self.window_frames),
            ];
            let (gain0, pan0) = self.voices[0].next_gains();
            let (gain1, pan1) = self.voices[1].next_gains();
            let shifted = [gain0 * raw[0], gain1 * raw[1]];
            self.returned = flush_subnormal(0.5 * (shifted[0] + shifted[1]));
            for (channel, samples) in channels.iter_mut().enumerate() {
                let wet = if self.stereo {
                    pan0[channel] * shifted[0] + pan1[channel] * shifted[1]
                } else {
                    shifted[0] + shifted[1]
                };
                let dry = samples[frame];
                if mix > 0.0 {
                    samples[frame] = (1.0 - mix) * dry + mix * wet;
                }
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
            let weight = tap_weight(shifter.voices[0].phase);
            assert!(
                (0.2..0.8).contains(&weight),
                "the test needs a mid crossfade: {weight}"
            );
            shifter.set_param(ParamId(17), 0.0);
            let mut audio = vec![input[warm..].to_vec()];
            render(&mut shifter, &mut audio, 64);
            let phase = shifter.voices[0].phase;
            assert_eq!(shifter.voices[0].hold.value(), 1.0);
            let tail = &audio[0][audio[0].len() - rate.hz() as usize / 10..];
            let rms = (tail.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / tail.len() as f64)
                .sqrt();
            assert!((rms - 0.5 / 2.0_f64.sqrt()).abs() < 1e-3, "{rate:?}: {rms}");
            assert_eq!(phase, shifter.voices[0].phase, "the sweep stays held");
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
