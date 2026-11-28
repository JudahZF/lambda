//! A live monophonic vocal pitch corrector. See `spec/dsp/vocal_tuner.md`.
//!
//! The pitch detector reads the input. Each analysis sets a correction
//! target toward the nearest note of the scale; a one-pole at the speed
//! follows it. The two-tap shifter applies the correction to a mono delay
//! line, and two shelves shape the formant tilt of the wet signal.

use crate::{
    Kernel, KernelConfig, MeterDesc, MeterId, MeterRead, PARAM_RAMP_MS, ParamDesc, ParamId,
    SampleRate, Smoother, Unit,
};

use super::eq::{Coefficients, Design, FilterState, Shape, tangent};
use super::pitch::{DelayLine, Shifter};
use super::pitch_detect::{
    CHROMATIC, DORIAN, MAJOR, MINOR, MIXOLYDIAN, PENTATONIC_MAJOR, PENTATONIC_MINOR, PitchDetector,
    ROOTS, in_scale, nearest_note,
};

const MODES: &[&str] = &["Natural", "Gridder"];
const SCALES: &[&str] = &[
    "Chromatic",
    "Major",
    "Minor",
    "Pent. major",
    "Pent. minor",
    "Dorian",
    "Mixolydian",
];
/// The pitch classes of each `scale` choice.
const SCALE_NOTES: [&[i32]; 7] = [
    CHROMATIC,
    MAJOR,
    MINOR,
    PENTATONIC_MAJOR,
    PENTATONIC_MINOR,
    DORIAN,
    MIXOLYDIAN,
];
/// The tap sweep window.
const WINDOW_MS: f64 = 20.0;
/// A new nearest note must be this much nearer than the held target note.
const NOTE_HYSTERESIS: f32 = 0.1;
/// The one-pole weight of the note centre per analysis: a 150 ms time
/// constant at the 5.33 ms analysis hop.
const CENTRE_WEIGHT: f32 = 0.034_930_88;
/// The largest deviation from the centre that Humanise keeps, in semitones.
const MAX_DEVIATION: f32 = 0.5;
/// The largest correction, in cents.
const MAX_CENTS: f32 = 100.0;
/// Gridder divides the speed by this and caps the result.
const GRIDDER_DIVISOR: f32 = 8.0;
const GRIDDER_MAX_MS: f32 = 2.0;
/// The correction jumps to its target when it is this near, in cents.
const SNAP_CENTS: f32 = 1e-3;
/// The formant shelves: low and high corner, and dB per formant semitone.
const FORMANT_LOW_HZ: f32 = 250.0;
const FORMANT_HIGH_HZ: f32 = 1_600.0;
const FORMANT_LOW_DB: f64 = -0.25;
const FORMANT_HIGH_DB: f64 = 0.5;
const SHELF_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// A live vocal pitch corrector with scale quantisation. The dry path is
/// not delayed, so the kernel latency is 0.
#[derive(Debug)]
pub struct VocalTuner {
    stereo: bool,
    frames_per_ms: f32,
    window_frames: f64,
    low_tangent: f64,
    high_tangent: f64,
    detector: PitchDetector,
    line: DelayLine,
    shifter: Shifter,
    gridder: bool,
    root: i32,
    scale: &'static [i32],
    speed_ms: f32,
    humanise: f32,
    /// The per-frame weight of the correction one-pole.
    weight: f32,
    amount: Smoother,
    formant: Smoother,
    formant_coefficients: [Coefficients; 2],
    formant_state: [FilterState; 2],
    mix: Smoother,
    /// The target note, while voiced.
    note: Option<i32>,
    /// The slow centre of the detected pitch, in MIDI notes.
    centre: f32,
    /// The correction target before Amount, in cents. 0 while unvoiced.
    target_cents: f32,
    /// The applied correction, in cents.
    correction: f32,
    detected_midi: f32,
    target_midi: f32,
}

impl VocalTuner {
    /// Sets the correction weight from the mode and speed.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the weight is computed in f64 and stored in f32"
    )]
    fn update_weight(&mut self) {
        let ms = if self.gridder {
            (self.speed_ms / GRIDDER_DIVISOR).min(GRIDDER_MAX_MS)
        } else {
            self.speed_ms
        };
        let frames = f64::from(ms) * f64::from(self.frames_per_ms);
        self.weight = (1.0 - (-1.0 / frames).exp()) as f32;
    }

    fn formant_design(&self, semitones: f32) -> [Coefficients; 2] {
        let design = |shape, tangent, db_per_semitone: f64| -> Coefficients {
            let a = 10.0_f64.powf(f64::from(semitones) * db_per_semitone / 40.0);
            Design::band(shape, tangent, a, a.sqrt(), SHELF_Q).into()
        };
        [
            design(Shape::LowShelf, self.low_tangent, FORMANT_LOW_DB),
            design(Shape::HighShelf, self.high_tangent, FORMANT_HIGH_DB),
        ]
    }

    /// Reads a new estimate and sets the correction target and meters.
    #[allow(clippy::cast_precision_loss, reason = "MIDI notes are small")]
    fn update_target(&mut self) {
        let Some(midi) = self.detector.midi() else {
            self.note = None;
            self.target_cents = 0.0;
            self.detected_midi = 0.0;
            self.target_midi = 0.0;
            return;
        };
        let nearest = nearest_note(self.scale, self.root, midi);
        let note = match self.note {
            Some(held)
                if in_scale(self.scale, self.root, held)
                    && (midi - nearest as f32).abs() + NOTE_HYSTERESIS
                        >= (midi - held as f32).abs() =>
            {
                held
            }
            Some(_) => nearest,
            None => {
                self.centre = midi;
                nearest
            }
        };
        self.centre += (midi - self.centre) * CENTRE_WEIGHT;
        self.note = Some(note);
        let humanise = if self.gridder { 0.0 } else { self.humanise };
        let deviation = (midi - self.centre).clamp(-MAX_DEVIATION, MAX_DEVIATION);
        let pitch = note as f32 + humanise * deviation;
        self.target_cents = ((pitch - midi) * 100.0).clamp(-MAX_CENTS, MAX_CENTS);
        self.detected_midi = midi;
        self.target_midi = note as f32;
    }
}

impl Kernel for VocalTuner {
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::choice(1, "mode", "Mode", MODES, 0),
        ParamDesc::choice(2, "root", "Root", ROOTS, 0),
        ParamDesc::choice(3, "scale", "Scale", SCALES, 0),
        ParamDesc::log(4, "speed_ms", "Speed", Unit::Ms, 1.0, 200.0, 35.0),
        ParamDesc::linear(
            5,
            "amount_percent",
            "Amount",
            Unit::Percent,
            0.0,
            100.0,
            100.0,
        ),
        ParamDesc::linear(
            6,
            "humanise_percent",
            "Humanise",
            Unit::Percent,
            0.0,
            100.0,
            20.0,
        ),
        ParamDesc::linear(
            7,
            "formant_semitones",
            "Formant",
            Unit::Semitones,
            -12.0,
            12.0,
            0.0,
        ),
        ParamDesc::linear(8, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
    ];

    const METERS: &'static [MeterDesc] = &[
        MeterDesc {
            id: MeterId(1),
            key: "detected_midi",
            name: "Detected note",
            unit: Unit::None,
            read: MeterRead::Last,
            group: None,
        },
        MeterDesc {
            id: MeterId(2),
            key: "target_midi",
            name: "Target note",
            unit: Unit::None,
            read: MeterRead::Last,
            group: None,
        },
        MeterDesc {
            id: MeterId(3),
            key: "correction_cents",
            name: "Correction",
            unit: Unit::Cents,
            read: MeterRead::Last,
            group: None,
        },
    ];

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the window is a small positive frame count"
    )]
    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let rate_hz = f64::from(rate.hz());
        let window_frames = WINDOW_MS * rate_hz / 1_000.0;
        let mut tuner = Self {
            stereo: config.width().channels() == 2,
            frames_per_ms: (rate_hz / 1_000.0) as f32,
            window_frames,
            low_tangent: tangent(FORMANT_LOW_HZ, rate_hz),
            high_tangent: tangent(FORMANT_HIGH_HZ, rate_hz),
            detector: PitchDetector::new(rate),
            line: DelayLine::new(window_frames.ceil() as usize),
            shifter: Shifter::new(rate),
            gridder: false,
            root: 0,
            scale: CHROMATIC,
            speed_ms: 35.0,
            humanise: 0.2,
            weight: 0.0,
            amount: Smoother::new(1.0, rate, PARAM_RAMP_MS),
            formant: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            formant_coefficients: [Design::hp_lp(0.0, 1.0, 1.0).into(); 2],
            formant_state: [FilterState::default(); 2],
            mix: Smoother::new(1.0, rate, PARAM_RAMP_MS),
            note: None,
            centre: 0.0,
            target_cents: 0.0,
            correction: 0.0,
            detected_midi: 0.0,
            target_midi: 0.0,
        };
        for param in Self::PARAMS {
            tuner.set_param(param.id, param.default);
        }
        tuner.reset();
        tuner
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "choice values are small whole numbers, clamped first"
    )]
    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => {
                self.gridder = value >= 0.5;
                self.update_weight();
            }
            2 => self.root = value.round().clamp(0.0, 11.0) as i32,
            3 => self.scale = SCALE_NOTES[value.round().clamp(0.0, 6.0) as usize],
            4 => {
                self.speed_ms = value.max(1.0);
                self.update_weight();
            }
            5 => self.amount.set_target(value / 100.0),
            6 => self.humanise = (value / 100.0).clamp(0.0, 1.0),
            7 => self.formant.set_target(value),
            8 => self.mix.set_target(value / 100.0),
            _ => {}
        }
    }

    #[allow(clippy::float_cmp, reason = "the hold is for an exact zero correction")]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the wet sample is stored in f32"
    )]
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        for frame in 0..channels[0].len() {
            let mix = self.mix.tick().clamp(0.0, 1.0);
            let amount = self.amount.tick().clamp(0.0, 1.0);
            if !self.formant.is_settled() {
                let semitones = self.formant.tick();
                self.formant_coefficients = self.formant_design(semitones);
            }
            let input = if self.stereo {
                0.5 * (channels[0][frame] + channels[1][frame])
            } else {
                channels[0][frame]
            };
            if self.detector.push(input) {
                self.update_target();
            }
            let target = amount * self.target_cents;
            self.correction += (target - self.correction) * self.weight;
            if (target - self.correction).abs() < SNAP_CENTS {
                self.correction = target;
            }
            self.shifter.set_unity(self.correction == 0.0);
            self.line.push(input);
            let ratio = (f64::from(self.correction) / 1_200.0).exp2();
            let mut wet = f64::from(
                self.shifter
                    .tick(&self.line, self.window_frames, 0.0, ratio),
            );
            for (state, coefficients) in
                self.formant_state.iter_mut().zip(self.formant_coefficients)
            {
                wet = state.tick(wet, coefficients);
            }
            let wet = wet as f32;
            if mix > 0.0 {
                for samples in channels.iter_mut() {
                    samples[frame] = (1.0 - mix) * samples[frame] + mix * wet;
                }
            }
        }
    }

    fn reset(&mut self) {
        self.detector.reset();
        self.line.clear();
        self.shifter.set_unity(true);
        self.shifter.reset();
        self.amount.jump(self.amount.target());
        self.formant.jump(self.formant.target());
        self.formant_coefficients = self.formant_design(self.formant.value());
        self.formant_state = [FilterState::default(); 2];
        self.mix.jump(self.mix.target());
        self.note = None;
        self.centre = 0.0;
        self.target_cents = 0.0;
        self.correction = 0.0;
        self.detected_midi = 0.0;
        self.target_midi = 0.0;
    }

    fn meters(&self, values: &mut [f32]) {
        let meters = [self.detected_midi, self.target_midi, self.correction];
        for (value, meter) in values.iter_mut().zip(meters) {
            *value = meter;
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
pub(crate) mod tests {
    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width};

    fn make(rate: SampleRate, width: Width, changes: &[(u16, f32)]) -> VocalTuner {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid test config");
        let mut tuner = VocalTuner::new(&config);
        for &(id, value) in changes {
            tuner.set_param(ParamId(id), value);
        }
        tuner.reset();
        tuner
    }

    /// Renders `audio` in blocks of `block` frames and returns the meters
    /// after each block.
    fn render(kernel: &mut impl Kernel, audio: &mut [Vec<f32>], block: usize) -> Vec<[f32; 3]> {
        let mut meters = Vec::new();
        let frames = audio[0].len();
        for start in (0..frames).step_by(block) {
            let end = (start + block).min(frames);
            let mut channels: Vec<&mut [f32]> =
                audio.iter_mut().map(|ch| &mut ch[start..end]).collect();
            kernel.process(&mut channels);
            let mut values = [0.0; 3];
            kernel.meters(&mut values);
            meters.push(values);
        }
        meters
    }

    pub(crate) fn sine(hz: f64, rate: SampleRate, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|n| {
                (0.5 * (std::f64::consts::TAU * hz * n as f64 / f64::from(rate.hz())).sin()) as f32
            })
            .collect()
    }

    pub(crate) fn noise(frames: usize, seed: u32) -> Vec<f32> {
        let mut seed = seed;
        (0..frames)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (f64::from(seed) / f64::from(u32::MAX) - 0.5) as f32
            })
            .collect()
    }

    /// The share of the zero-crossing periods of `signal` within
    /// `tolerance_cents` of a pitch of `hz`. One tap plays alone half of
    /// the time; a crossfade between taps bends the periods it covers.
    pub(crate) fn share_at(signal: &[f32], rate: SampleRate, hz: f64, tolerance_cents: f64) -> f64 {
        let crossings: Vec<f64> = signal
            .windows(2)
            .enumerate()
            .filter(|(_, pair)| pair[0] < 0.0 && pair[1] >= 0.0)
            .map(|(n, pair)| {
                let (a, b) = (f64::from(pair[0]), f64::from(pair[1]));
                n as f64 + a / (a - b)
            })
            .collect();
        let expected = f64::from(rate.hz()) / hz;
        let periods: Vec<f64> = crossings.windows(2).map(|w| w[1] - w[0]).collect();
        let clean = periods
            .iter()
            .filter(|&&period| (1_200.0 * (expected / period).log2()).abs() <= tolerance_cents)
            .count();
        clean as f64 / periods.len() as f64
    }

    /// A sharp and a flat A4 come out at A4; the meters show the note and
    /// the correction.
    #[test]
    fn a_sharp_or_flat_a4_corrects_to_a4() {
        for rate in SampleRate::ALL {
            for (hz, expected_cents) in [(450.0, -38.9), (430.0, 39.8)] {
                let mut tuner = make(rate, Width::Mono, &[]);
                let frames = rate.hz() as usize;
                let mut audio = vec![sine(hz, rate, frames)];
                let meters = render(&mut tuner, &mut audio, 256);
                let share = share_at(&audio[0][frames / 2..], rate, 440.0, 2.5);
                assert!(share >= 0.4, "{rate:?} {hz}: {share} at 440 Hz");
                let [detected, target, correction] = meters[meters.len() - 1];
                assert!((detected - 69.0 + expected_cents as f32 / 100.0).abs() < 0.03);
                assert_eq!(target, 69.0);
                assert!(
                    (correction - expected_cents as f32).abs() < 3.0,
                    "{correction}"
                );
            }
        }
    }

    /// In C major a C# snaps to the nearer of C and D.
    #[test]
    fn a_major_scale_snaps_c_sharp_to_c_or_d() {
        for rate in SampleRate::ALL {
            for (cents_off, note) in [(10.0, 62.0), (-10.0, 60.0)] {
                let hz = 440.0 * ((61.0 + cents_off / 100.0 - 69.0) / 12.0_f64).exp2();
                let mut tuner = make(rate, Width::Mono, &[(3, 1.0), (6, 0.0)]);
                let frames = rate.hz() as usize;
                let mut audio = vec![sine(hz, rate, frames)];
                let meters = render(&mut tuner, &mut audio, 512);
                assert_eq!(meters[meters.len() - 1][1], note, "{rate:?} {cents_off}");
                let expected = 440.0 * ((f64::from(note) - 69.0) / 12.0).exp2();
                let share = share_at(&audio[0][frames / 2..], rate, expected, 2.5);
                assert!(
                    share >= 0.4,
                    "{rate:?} {cents_off}: {share} at {expected} Hz"
                );
            }
        }
    }

    /// Gridder reaches the target note sooner than Natural at the same
    /// speed.
    #[test]
    fn gridder_corrects_faster_than_natural() {
        for rate in SampleRate::ALL {
            let settle = |mode: f32| {
                let mut tuner = make(rate, Width::Mono, &[(1, mode), (6, 0.0)]);
                let mut audio = vec![sine(450.0, rate, rate.hz() as usize / 2)];
                let meters = render(&mut tuner, &mut audio, 32);
                let last = meters[meters.len() - 1][2];
                meters
                    .iter()
                    .position(|values| (values[2] - last).abs() < 0.1 * last.abs())
                    .expect("the correction settles")
            };
            let natural = settle(0.0);
            let gridder = settle(1.0);
            // 35 ms against 2 ms: Natural needs about 80 ms (2.3 time
            // constants) more.
            let blocks_per_ms = f64::from(rate.hz()) / 1_000.0 / 32.0;
            assert!(
                (natural - gridder) as f64 > 50.0 * blocks_per_ms,
                "{rate:?}: natural {natural}, gridder {gridder}"
            );
        }
    }

    /// Amount 0 keeps the pitch: the wet path is the input delayed by half
    /// the window, bit for bit. Mix 0 is the dry input, bit for bit.
    #[test]
    fn zero_amount_and_zero_mix_are_transparent() {
        for rate in SampleRate::ALL {
            let delay = (WINDOW_MS / 2.0 * f64::from(rate.hz()) / 1_000.0) as usize;
            let input = sine(450.0, rate, rate.hz() as usize / 2);
            let mut tuner = make(rate, Width::Mono, &[(5, 0.0), (7, 0.0)]);
            let mut audio = vec![input.clone()];
            render(&mut tuner, &mut audio, 100);
            assert!(audio[0][..delay].iter().all(|&x| x == 0.0));
            assert_eq!(audio[0][delay..], input[..input.len() - delay], "{rate:?}");
            for width in Width::ALL {
                let mut tuner = make(rate, width, &[(8, 0.0), (7, 6.0), (1, 1.0)]);
                let mut audio = vec![input.clone(); width.channels()];
                audio[0][0] = -0.0;
                audio[0][1] = 1e-40;
                let original = audio.clone();
                render(&mut tuner, &mut audio, 100);
                assert!(
                    audio
                        .iter()
                        .flatten()
                        .zip(original.iter().flatten())
                        .all(|(a, b)| a.to_bits() == b.to_bits())
                );
            }
        }
    }

    /// Noise is unvoiced: no correction, so the wet path is one tap at a
    /// fixed delay, with no comb, and the note meters read 0.
    #[test]
    fn unvoiced_noise_passes_as_a_delayed_copy() {
        for rate in SampleRate::ALL {
            let delay = (WINDOW_MS / 2.0 * f64::from(rate.hz()) / 1_000.0) as usize;
            let input = noise(rate.hz() as usize, 0x9E37_79B9);
            let mut tuner = make(rate, Width::Mono, &[(1, 1.0)]);
            let mut audio = vec![input.clone()];
            let meters = render(&mut tuner, &mut audio, 256);
            assert!(meters.iter().all(|values| *values == [0.0; 3]), "{rate:?}");
            assert_eq!(audio[0][delay..], input[..input.len() - delay]);
        }
    }

    /// A voiced phrase then noise: the correction returns to exactly 0 and
    /// the wet path settles on one tap again.
    #[test]
    fn the_correction_returns_to_zero_when_the_voice_stops() {
        for rate in SampleRate::ALL {
            let mut tuner = make(rate, Width::Mono, &[]);
            let mut audio = vec![sine(450.0, rate, rate.hz() as usize / 2)];
            render(&mut tuner, &mut audio, 256);
            assert!(tuner.correction < -30.0);
            let mut audio = vec![noise(rate.hz() as usize, 7)];
            let meters = render(&mut tuner, &mut audio, 256);
            assert_eq!(meters[meters.len() - 1], [0.0; 3], "{rate:?}");
            assert_eq!(tuner.shifter.hold_value(), 1.0);
        }
    }

    #[test]
    fn block_splits_do_not_change_the_output() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut one = make(rate, width, &[(3, 1.0)]);
                let mut many = make(rate, width, &[(3, 1.0)]);
                for segment in 0..5_usize {
                    let changes: &[(u16, f32)] = match segment {
                        1 => &[(1, 1.0), (7, 5.0), (8, 70.0)],
                        2 => &[(2, 2.0), (4, 120.0), (5, 60.0)],
                        3 => &[(1, 0.0), (3, 4.0), (6, 100.0), (7, -9.0)],
                        _ => &[],
                    };
                    for &(id, value) in changes {
                        one.set_param(ParamId(id), value);
                        many.set_param(ParamId(id), value);
                    }
                    let hz = 300.0 + 37.0 * segment as f64;
                    let input: Vec<Vec<f32>> = (0..width.channels())
                        .map(|_| sine(hz, rate, 6_011))
                        .collect();
                    let mut expected = input.clone();
                    let mut actual = input;
                    let a = render(&mut one, &mut expected, 1);
                    let b = render(&mut many, &mut actual, 389);
                    assert_eq!(actual, expected, "{rate:?} {width:?} segment {segment}");
                    assert_eq!(a[a.len() - 1], b[b.len() - 1]);
                }
            }
        }
    }

    #[test]
    fn reset_clears_audio_and_settles_parameters() {
        for rate in SampleRate::ALL {
            let mut dirty = make(rate, Width::Stereo, &[(1, 1.0)]);
            let mut audio = vec![sine(430.0, rate, 8_192); 2];
            render(&mut dirty, &mut audio, 512);
            let mut clean = make(rate, Width::Stereo, &[]);
            for kernel in [&mut dirty, &mut clean] {
                for (id, value) in [(1, 0.0), (3, 2.0), (5, 80.0), (7, 4.0), (8, 60.0)] {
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
