//! A four-voice vocal harmoniser. See `spec/dsp/harmoniser.md`.
//!
//! The pitch detector of the tuner reads the input. In `AutoKey` each
//! voice moves a number of scale steps from the scale note nearest to the
//! detected pitch; in `Fixed` it moves a number of semitones. Each voice is
//! a two-tap shifter on one shared mono delay line, with a delay, a level,
//! a pan and a detune.

use crate::{
    Kernel, KernelConfig, MeterDesc, MeterId, MeterRead, PARAM_RAMP_MS, ParamDesc, ParamId,
    SampleRate, Smoother, Unit, base::pan_gains, db_to_gain,
};

use super::pitch::{DelayLine, Shifter};
use super::pitch_detect::{
    DORIAN, MAJOR, MINOR, MIXOLYDIAN, PENTATONIC_MAJOR, PENTATONIC_MINOR, PitchDetector, ROOTS,
    nearest_note, scale_step,
};

const MODES: &[&str] = &["AutoKey", "Fixed"];
const SCALES: &[&str] = &[
    "Major",
    "Minor",
    "Pent. major",
    "Pent. minor",
    "Dorian",
    "Mixolydian",
];
/// The pitch classes of each `scale` choice.
const SCALE_NOTES: [&[i32]; 6] = [
    MAJOR,
    MINOR,
    PENTATONIC_MAJOR,
    PENTATONIC_MINOR,
    DORIAN,
    MIXOLYDIAN,
];
/// The tap sweep window, as in `PitchShift`.
const WINDOW_MS: f64 = 30.0;
/// The largest voice delay.
const MAX_DELAY_MS: f32 = 100.0;
/// `AutoKey` harmonises the root in octave 4 until the first voiced estimate.
const FIRST_OCTAVE_NOTE: i32 = 60;

macro_rules! voice_params {
    ($(($n:literal, $interval:literal, $level:expr, $pan:literal, $delay:literal, $detune:literal)),+ $(,)?) => {
        &[
            ParamDesc::choice(1, "mode", "Mode", MODES, 0),
            ParamDesc::choice(2, "root", "Root", ROOTS, 0),
            ParamDesc::choice(3, "scale", "Scale", SCALES, 0),
            ParamDesc::linear(4, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 50.0),
            $(
                ParamDesc::linear(
                    $n * 16 + 1,
                    concat!("voice", $n, "_interval"),
                    concat!("Voice ", $n, " interval"),
                    Unit::Semitones, -12.0, 12.0, $interval,
                ).in_group(concat!("Voice ", $n), $n).with_step(1.0),
                ParamDesc::linear(
                    $n * 16 + 2,
                    concat!("voice", $n, "_level_db"),
                    concat!("Voice ", $n, " level"),
                    Unit::Db, f32::NEG_INFINITY, 0.0, $level,
                ).in_group(concat!("Voice ", $n), $n),
                ParamDesc::linear(
                    $n * 16 + 3,
                    concat!("voice", $n, "_pan_percent"),
                    concat!("Voice ", $n, " pan"),
                    Unit::Percent, -100.0, 100.0, $pan,
                ).in_group(concat!("Voice ", $n), $n),
                ParamDesc::linear(
                    $n * 16 + 4,
                    concat!("voice", $n, "_delay_ms"),
                    concat!("Voice ", $n, " delay"),
                    Unit::Ms, 0.0, MAX_DELAY_MS, $delay,
                ).in_group(concat!("Voice ", $n), $n),
                ParamDesc::linear(
                    $n * 16 + 5,
                    concat!("voice", $n, "_detune_cents"),
                    concat!("Voice ", $n, " detune"),
                    Unit::Cents, -25.0, 25.0, $detune,
                ).in_group(concat!("Voice ", $n), $n),
            )+
        ]
    };
}

/// One harmony voice.
#[derive(Debug)]
struct Voice {
    /// Scale steps (`AutoKey`) or semitones (`Fixed`).
    interval: i32,
    detune_cents: f32,
    /// The pitch ratio of the current shift.
    ratio: f64,
    shifter: Shifter,
    delay_frames: Smoother,
    gain: Smoother,
    pan: Smoother,
    pan_gains: [f32; 2],
}

impl Voice {
    fn new(rate: SampleRate) -> Self {
        Self {
            interval: 0,
            detune_cents: 0.0,
            ratio: 1.0,
            shifter: Shifter::new(rate),
            delay_frames: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            gain: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            pan: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            pan_gains: pan_gains(0.0),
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

/// A four-voice harmoniser. The dry path is not delayed, so the kernel
/// latency is 0.
#[derive(Debug)]
pub struct Harmoniser {
    stereo: bool,
    frames_per_ms: f64,
    window_frames: f64,
    detector: PitchDetector,
    line: DelayLine,
    voices: [Voice; 4],
    fixed: bool,
    root: i32,
    scale: &'static [i32],
    mix: Smoother,
    /// The scale note nearest to the last voiced estimate.
    note: Option<i32>,
    detected_midi: f32,
}

impl Harmoniser {
    /// Sets the ratio and hold of every voice from its interval, the mode,
    /// the scale and the input note.
    #[allow(clippy::float_cmp, reason = "a hold is for an exact zero shift")]
    fn update_shifts(&mut self) {
        let note = self.note.unwrap_or(self.root + FIRST_OCTAVE_NOTE);
        for voice in &mut self.voices {
            let semitones = if self.fixed {
                voice.interval
            } else {
                scale_step(self.scale, self.root, note, voice.interval) - note
            };
            let shift = f64::from(semitones) + f64::from(voice.detune_cents) / 100.0;
            voice.ratio = (shift / 12.0).exp2();
            voice.shifter.set_unity(shift == 0.0);
        }
    }
}

impl Kernel for Harmoniser {
    const PARAMS: &'static [ParamDesc] = voice_params![
        (1, 2.0, -3.0, -50.0, 8.0, 4.0),
        (2, -3.0, -3.0, 50.0, 14.0, -4.0),
        (3, 4.0, f32::NEG_INFINITY, -85.0, 20.0, 7.0),
        (4, 7.0, f32::NEG_INFINITY, 85.0, 26.0, -7.0),
    ];

    const METERS: &'static [MeterDesc] = &[MeterDesc {
        id: MeterId(1),
        key: "detected_midi",
        name: "Detected note",
        unit: Unit::None,
        read: MeterRead::Last,
        group: None,
    }];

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
        let mut harmoniser = Self {
            stereo: config.width().channels() == 2,
            frames_per_ms,
            window_frames,
            detector: PitchDetector::new(rate),
            line: DelayLine::new(max_delay),
            voices: std::array::from_fn(|_| Voice::new(rate)),
            fixed: false,
            root: 0,
            scale: MAJOR,
            mix: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            note: None,
            detected_midi: 0.0,
        };
        for param in Self::PARAMS {
            harmoniser.set_param(param.id, param.default);
        }
        harmoniser.reset();
        harmoniser
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "choices and intervals are small whole numbers, clamped first"
    )]
    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => {
                self.fixed = value >= 0.5;
                self.update_shifts();
            }
            2 => {
                self.root = value.round().clamp(0.0, 11.0) as i32;
                self.update_shifts();
            }
            3 => {
                self.scale = SCALE_NOTES[value.round().clamp(0.0, 5.0) as usize];
                self.update_shifts();
            }
            4 => self.mix.set_target(value / 100.0),
            17..=21 | 33..=37 | 49..=53 | 65..=69 => {
                let voice = &mut self.voices[usize::from(id.0 / 16 - 1)];
                match id.0 % 16 {
                    1 => {
                        voice.interval = value.round().clamp(-12.0, 12.0) as i32;
                        self.update_shifts();
                    }
                    2 => voice.gain.set_target(db_to_gain(value)),
                    3 => voice.pan.set_target(value / 100.0),
                    4 => voice
                        .delay_frames
                        .set_target((f64::from(value) * self.frames_per_ms) as f32),
                    _ => {
                        voice.detune_cents = value;
                        self.update_shifts();
                    }
                }
            }
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        for frame in 0..channels[0].len() {
            let mix = self.mix.tick().clamp(0.0, 1.0);
            let input = if self.stereo {
                0.5 * (channels[0][frame] + channels[1][frame])
            } else {
                channels[0][frame]
            };
            if self.detector.push(input) {
                if let Some(midi) = self.detector.midi() {
                    self.detected_midi = midi;
                    let note = nearest_note(self.scale, self.root, midi);
                    if self.note != Some(note) {
                        self.note = Some(note);
                        self.update_shifts();
                    }
                } else {
                    self.detected_midi = 0.0;
                }
            }
            self.line.push(input);
            let mut wet = [0.0_f32; 2];
            for voice in &mut self.voices {
                let delay = f64::from(voice.delay_frames.tick());
                if !voice.pan.is_settled() {
                    voice.pan_gains = pan_gains(voice.pan.tick());
                }
                let gain = voice.gain.tick().clamp(0.0, 1.0);
                // A voice that is off, and settled off, costs nothing.
                if voice.gain.is_settled() && gain == 0.0 {
                    continue;
                }
                let shifted = gain
                    * voice
                        .shifter
                        .tick(&self.line, self.window_frames, delay, voice.ratio);
                if self.stereo {
                    wet[0] += voice.pan_gains[0] * shifted;
                    wet[1] += voice.pan_gains[1] * shifted;
                } else {
                    wet[0] += shifted;
                }
            }
            if mix > 0.0 {
                for (samples, wet) in channels.iter_mut().zip(wet) {
                    samples[frame] = (1.0 - mix) * samples[frame] + mix * wet;
                }
            }
        }
    }

    fn reset(&mut self) {
        self.detector.reset();
        self.line.clear();
        self.mix.jump(self.mix.target());
        self.note = None;
        self.detected_midi = 0.0;
        self.update_shifts();
        for voice in &mut self.voices {
            voice.reset();
        }
    }

    fn meters(&self, values: &mut [f32]) {
        if let Some(value) = values.first_mut() {
            *value = self.detected_midi;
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
    use crate::fx::vocal_tuner::tests::{noise, share_at, sine};
    use crate::{MAX_BLOCK_FRAMES, Width};

    fn make(rate: SampleRate, width: Width, changes: &[(u16, f32)]) -> Harmoniser {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid test config");
        let mut harmoniser = Harmoniser::new(&config);
        for &(id, value) in changes {
            harmoniser.set_param(ParamId(id), value);
        }
        harmoniser.reset();
        harmoniser
    }

    fn render(kernel: &mut Harmoniser, audio: &mut [Vec<f32>], block: usize) {
        let frames = audio[0].len();
        for start in (0..frames).step_by(block) {
            let end = (start + block).min(frames);
            let mut channels: Vec<&mut [f32]> =
                audio.iter_mut().map(|ch| &mut ch[start..end]).collect();
            kernel.process(&mut channels);
        }
    }

    /// Voice 1 alone, fully wet, at `interval`, with no delay or detune.
    fn solo(interval: f32) -> Vec<(u16, f32)> {
        vec![
            (4, 100.0),
            (17, interval),
            (18, 0.0),
            (20, 0.0),
            (21, 0.0),
            (34, f32::NEG_INFINITY),
        ]
    }

    fn hz(midi: f64) -> f64 {
        440.0 * ((midi - 69.0) / 12.0).exp2()
    }

    /// A shifted sine has the expected pitch, and the meter reads the input.
    fn assert_pitch(rate: SampleRate, changes: &[(u16, f32)], input_midi: f64, output_midi: f64) {
        let mut harmoniser = make(rate, Width::Mono, changes);
        let frames = rate.hz() as usize;
        let mut audio = vec![sine(hz(input_midi), rate, frames)];
        render(&mut harmoniser, &mut audio, 256);
        // The shift does not depend on the detector's accuracy: within
        // 1 cent, as for `PitchShift`.
        let share = share_at(&audio[0][frames / 2..], rate, hz(output_midi), 1.0);
        assert!(
            share >= 0.4,
            "{rate:?} {input_midi} -> {output_midi}: {share}"
        );
        let mut meter = [0.0];
        harmoniser.meters(&mut meter);
        assert!((f64::from(meter[0]) - input_midi).abs() < 0.03, "{meter:?}");
    }

    /// In C major, two scale steps up from C4 is E4 (4 semitones) and from
    /// D4 is F4 (3 semitones); two down from C4 is A3.
    #[test]
    fn autokey_moves_by_scale_steps() {
        for rate in SampleRate::ALL {
            assert_pitch(rate, &solo(2.0), 60.0, 64.0);
            assert_pitch(rate, &solo(2.0), 62.0, 65.0);
            assert_pitch(rate, &solo(-2.0), 60.0, 57.0);
            // A slightly flat D4 still harmonises from D4, and keeps its
            // own intonation.
            assert_pitch(rate, &solo(2.0), 61.9, 64.9);
            // G major: B4 + 2 steps is D5.
            let mut g_major = solo(2.0);
            g_major.push((2, 7.0));
            assert_pitch(rate, &g_major, 71.0, 74.0);
        }
    }

    /// Fixed moves by semitones, whatever the scale.
    #[test]
    fn fixed_moves_by_semitones() {
        for rate in SampleRate::ALL {
            let mut changes = solo(7.0);
            changes.push((1, 1.0));
            assert_pitch(rate, &changes, 60.0, 67.0);
            let mut changes = solo(-5.0);
            changes.extend([(1, 1.0), (21, 20.0)]);
            assert_pitch(rate, &changes, 62.0, 57.2);
        }
    }

    /// Fixed 0 with no detune is one tap: the input delayed by half the
    /// window plus the voice delay, bit for bit.
    #[test]
    fn fixed_unison_is_an_exact_delayed_copy() {
        for rate in SampleRate::ALL {
            let mut changes = solo(0.0);
            changes.extend([(1, 1.0), (20, 5.0)]);
            let delay = ((WINDOW_MS / 2.0 + 5.0) * f64::from(rate.hz()) / 1_000.0) as usize;
            let input = sine(330.0, rate, delay + 4_000);
            let mut harmoniser = make(rate, Width::Mono, &changes);
            let mut audio = vec![input.clone()];
            render(&mut harmoniser, &mut audio, 61);
            assert!(audio[0][..delay].iter().all(|&x| x == 0.0));
            assert_eq!(audio[0][delay..], input[..4_000], "{rate:?}");
        }
    }

    /// Voices at −inf dB are silent: with every voice off the wet path is
    /// exactly 0, so the output is the dry part of the mix only.
    #[test]
    fn voices_at_minus_infinity_are_off() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let off: Vec<(u16, f32)> = (1..=4)
                    .map(|voice| (voice * 16 + 2, f32::NEG_INFINITY))
                    .chain([(4, 50.0)])
                    .collect();
                let mut harmoniser = make(rate, width, &off);
                let input = sine(220.0, rate, 8_000);
                let mut audio = vec![input.clone(); width.channels()];
                render(&mut harmoniser, &mut audio, 512);
                for channel in &audio {
                    for (out, x) in channel.iter().zip(&input) {
                        assert_eq!(*out, 0.5 * x, "{rate:?} {width:?}");
                    }
                }
            }
        }
    }

    /// In stereo a hard-left voice reaches the left channel only.
    #[test]
    fn a_hard_left_voice_is_on_the_left_only() {
        for rate in SampleRate::ALL {
            let mut changes = solo(2.0);
            changes.push((19, -100.0));
            let mut harmoniser = make(rate, Width::Stereo, &changes);
            let mut audio = vec![sine(262.0, rate, 8_000); 2];
            render(&mut harmoniser, &mut audio, 300);
            assert!(audio[1].iter().all(|&x| x == 0.0), "{rate:?}");
            assert!(audio[0].iter().any(|&x| x.abs() > 0.1));
        }
    }

    #[test]
    fn block_splits_do_not_change_the_output() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut one = make(rate, width, &[(50, -6.0), (66, -12.0)]);
                let mut many = make(rate, width, &[(50, -6.0), (66, -12.0)]);
                for segment in 0..5_usize {
                    let changes: &[(u16, f32)] = match segment {
                        1 => &[(1, 1.0), (17, 0.0), (21, 0.0), (35, 90.0)],
                        2 => &[(1, 0.0), (2, 9.0), (3, 3.0), (4, 80.0), (18, -6.0)],
                        3 => &[(17, -7.0), (34, f32::NEG_INFINITY), (52, 60.0)],
                        _ => &[],
                    };
                    for &(id, value) in changes {
                        one.set_param(ParamId(id), value);
                        many.set_param(ParamId(id), value);
                    }
                    let input: Vec<Vec<f32>> = (0..width.channels())
                        .map(|_| sine(196.0 + 41.0 * segment as f64, rate, 5_003))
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
    fn loud_noise_stays_finite_and_bounded() {
        for rate in SampleRate::ALL {
            let all_on: Vec<(u16, f32)> = (1..=4)
                .flat_map(|voice| [(voice * 16 + 2, 0.0), (voice * 16 + 1, 12.0)])
                .chain([(4, 100.0)])
                .collect();
            let mut harmoniser = make(rate, Width::Stereo, &all_on);
            let mut audio = vec![noise(rate.hz() as usize, 3), noise(rate.hz() as usize, 5)];
            for channel in &mut audio {
                for x in channel.iter_mut() {
                    *x *= 2.0;
                }
            }
            render(&mut harmoniser, &mut audio, 1_024);
            // Four voices of at most 1.25 times the input peak of 1.
            assert!(
                audio
                    .iter()
                    .flatten()
                    .all(|x| x.is_finite() && x.abs() < 5.0)
            );
        }
    }

    #[test]
    fn reset_clears_audio_and_settles_parameters() {
        for rate in SampleRate::ALL {
            let mut dirty = make(rate, Width::Stereo, &[(1, 1.0)]);
            let mut audio = vec![sine(300.0, rate, 8_192); 2];
            render(&mut dirty, &mut audio, 512);
            let mut clean = make(rate, Width::Stereo, &[]);
            for kernel in [&mut dirty, &mut clean] {
                for (id, value) in [(1, 0.0), (2, 4.0), (4, 70.0), (17, 4.0), (20, 3.0)] {
                    kernel.set_param(ParamId(id), value);
                }
                kernel.reset();
            }
            let mut actual = vec![sine(250.0, rate, 8_192); 2];
            let mut expected = actual.clone();
            render(&mut dirty, &mut actual, 77);
            render(&mut clean, &mut expected, 1_024);
            assert_eq!(actual, expected);
        }
    }
}
