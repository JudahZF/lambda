//! The eight-line feedback delay network reverb. See `spec/dsp/reverb.md`.
//!
//! The delay rings, all-pass diffusers and FDN core are shared with the
//! gated reverb (`gated_reverb.rs`).

use super::delay::one_pole;
use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, Unit, Width,
    flush_subnormal,
};

pub(crate) const LINES: usize = 8;
pub(crate) const DIFFUSERS: usize = 3;
pub(crate) const RIGHT_DIFFUSION_SCALE: f64 = 1.113;
const COEFFICIENT_INTERVAL: u8 = 32;
const MAX_REFERENCE_ABSORPTION_POLE: f64 = 0.99;
const INV_SQRT_8: f32 = std::f32::consts::FRAC_1_SQRT_2 * 0.5;
const INPUT_GAIN: f32 = 0.5;
const MODULATION_MS: f64 = 0.1;
const PHASE_SEEDS: [u32; LINES] = [
    0x243f_6a88,
    0x85a3_08d3,
    0x1319_8a2e,
    0x0370_7344,
    0xa409_3822,
    0x299f_31d0,
    0x082e_fa98,
    0xec4e_6c89,
];
const MODULATION_HZ: [f64; LINES] = [0.071, 0.083, 0.097, 0.113, 0.127, 0.139, 0.157, 0.173];
const LEFT_OUTPUT_SIGNS: [f32; LINES] = [1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0];
const RIGHT_OUTPUT_SIGNS: [f32; LINES] = [1.0, 1.0, 1.0, 1.0, -1.0, -1.0, -1.0, -1.0];
const MODES: &[&str] = &["Room", "Hall", "Plate 140", "Hall 224", "Ambience"];
/// Early reflection taps of the Ambience mode: base frames at 48 kHz.
const EARLY_FRAMES: [f64; LINES] = [149.0, 251.0, 379.0, 509.0, 661.0, 829.0, 1013.0, 1231.0];
const EARLY_LEFT_GAINS: [f32; LINES] = [0.17, -0.145, 0.125, -0.105, 0.09, -0.075, 0.065, -0.055];
const EARLY_RIGHT_GAINS: [f32; LINES] = [0.17, 0.145, -0.125, -0.105, 0.09, 0.075, -0.065, -0.055];
/// The FDN output gain of the Ambience mode. Early reflections carry most
/// of its energy.
const AMBIENCE_LATE_GAIN: f32 = 0.35;
/// The high cut at this value or above is off.
const HIGH_CUT_OFF_HZ: f32 = 20_000.0;
/// The low cut at 0 Hz is off; the filter then rests at this corner.
const LOW_CUT_REST_HZ: f64 = 20.0;
/// The crossover of the bass decay shelf in each FDN line, in Hz.
const BASS_CROSSOVER_HZ: f64 = 200.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Room,
    Hall,
    /// Shown as `Plate 140`.
    Plate,
    /// Shown as `Hall 224`.
    Classic,
    Ambience,
}

impl Mode {
    fn from_param(value: f32) -> Option<Self> {
        match value {
            0.0 => Some(Self::Room),
            1.0 => Some(Self::Hall),
            2.0 => Some(Self::Plate),
            3.0 => Some(Self::Classic),
            4.0 => Some(Self::Ambience),
            _ => None,
        }
    }

    /// The FDN line delays: base frames at 48 kHz.
    pub(crate) fn line_frames(self) -> [f64; LINES] {
        match self {
            Self::Room => [
                1013.0, 1213.0, 1429.0, 1637.0, 1889.0, 2099.0, 2357.0, 2633.0,
            ],
            Self::Hall => [
                1789.0, 2081.0, 2543.0, 2957.0, 3449.0, 3821.0, 4297.0, 4871.0,
            ],
            Self::Plate => [541.0, 659.0, 859.0, 947.0, 1151.0, 1409.0, 1493.0, 1789.0],
            Self::Classic => [
                1327.0, 1607.0, 1949.0, 2243.0, 2617.0, 3019.0, 3407.0, 3881.0,
            ],
            Self::Ambience => [263.0, 317.0, 389.0, 461.0, 547.0, 643.0, 739.0, 857.0],
        }
    }

    /// The diffuser delays (base frames at 48 kHz) and the all-pass gain.
    pub(crate) fn diffusion(self) -> ([f64; DIFFUSERS], f32) {
        match self {
            Self::Room => ([61.0, 173.0, 337.0], 0.55),
            Self::Hall => ([149.0, 349.0, 557.0], 0.65),
            Self::Plate => ([31.0, 83.0, 149.0], 0.75),
            Self::Classic => ([113.0, 263.0, 431.0], 0.72),
            Self::Ambience => ([43.0, 101.0, 197.0], 0.5),
        }
    }

    /// Scales the damping control. Classic is brighter: its damping has half
    /// the effect.
    fn damping_scale(self) -> f64 {
        match self {
            Self::Classic => 0.5,
            _ => 1.0,
        }
    }
}

/// A ring of samples with linear-interpolated reads.
#[derive(Debug)]
pub(crate) struct DelayLine {
    samples: Box<[f32]>,
    next: usize,
}

impl DelayLine {
    /// Allocates a ring for delays up to `max_delay` frames.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "maximum delay is positive and below 40000 frames"
    )]
    pub(crate) fn new(max_delay: f64) -> Self {
        Self {
            samples: vec![0.0; max_delay.ceil() as usize + 2].into_boxed_slice(),
            next: 0,
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "delay is nonnegative and inside the allocated ring"
    )]
    fn tap_from(&self, newest: usize, delay: f64) -> f32 {
        let whole = delay.floor() as usize;
        let fraction = (delay - delay.floor()) as f32;
        let newer = if newest >= whole {
            newest - whole
        } else {
            self.samples.len() + newest - whole
        };
        let older = if newer == 0 {
            self.samples.len() - 1
        } else {
            newer - 1
        };
        self.samples[newer] + fraction * (self.samples[older] - self.samples[newer])
    }

    /// Reads `delay` frames before the slot that the next push writes.
    pub(crate) fn tap(&self, delay: f64) -> f32 {
        self.tap_from(self.next, delay)
    }

    /// Reads `delay` frames before the last written slot.
    fn tap_written(&self, delay: f64) -> f32 {
        let last = if self.next == 0 {
            self.samples.len() - 1
        } else {
            self.next - 1
        };
        self.tap_from(last, delay)
    }

    pub(crate) fn push(&mut self, input: f32) {
        self.samples[self.next] = flush_subnormal(input);
        self.next += 1;
        if self.next == self.samples.len() {
            self.next = 0;
        }
    }

    /// Writes `input`, then reads `delay` frames back. A zero delay returns
    /// `input`.
    pub(crate) fn predelay(&mut self, input: f32, delay: f64) -> f32 {
        // Store first: a zero predelay must return this frame, not old ring data.
        self.samples[self.next] = flush_subnormal(input);
        let output = self.tap(delay);
        self.next += 1;
        if self.next == self.samples.len() {
            self.next = 0;
        }
        flush_subnormal(output)
    }

    pub(crate) fn reset(&mut self) {
        self.samples.fill(0.0);
        self.next = 0;
    }
}

/// A Schroeder all-pass diffuser with an interpolated delay.
#[derive(Debug)]
pub(crate) struct AllPass {
    pub(crate) delay: DelayLine,
}

impl AllPass {
    pub(crate) fn process(&mut self, input: f32, frames: f64, gain: f32) -> f32 {
        let delayed = self.delay.tap(frames);
        let output = flush_subnormal(delayed - gain * input);
        self.delay.push(input + gain * output);
        output
    }
}

/// The eight-line FDN: delay lines, absorption filters, the Hadamard
/// feedback matrix and the stereo injection and output vectors.
#[derive(Debug)]
pub(crate) struct Fdn {
    lines: [DelayLine; LINES],
    absorption_state: [f32; LINES],
    absorption_gain: [f32; LINES],
    absorption_pole: [f32; LINES],
    /// `k - 1` of each line's bass shelf; 0 is off.
    bass_shelf: [f32; LINES],
    bass_pole: f32,
    bass_state: [f32; LINES],
}

impl Fdn {
    /// Allocates line `i` for delays up to `max_frames[i]`.
    pub(crate) fn new(max_frames: [f64; LINES]) -> Self {
        Self {
            lines: max_frames.map(DelayLine::new),
            absorption_state: [0.0; LINES],
            absorption_gain: [0.0; LINES],
            absorption_pole: [0.0; LINES],
            bass_shelf: [0.0; LINES],
            bass_pole: 0.0,
            bass_state: [0.0; LINES],
        }
    }

    /// Designs the absorption filters at the 48 kHz reference rate.
    /// `high_decay_ratio` is the Nyquist RT60 over the DC RT60, and
    /// `bass_decay_ratio` the DC RT60 of the bass shelf over the DC RT60
    /// (1 is no shelf).
    #[allow(
        clippy::cast_possible_truncation,
        reason = "stable filter coefficients are in the f32 range"
    )]
    pub(crate) fn design(
        &mut self,
        base_frames: [f64; LINES],
        size: f64,
        rt60_seconds: f64,
        high_decay_ratio: f64,
        bass_decay_ratio: f64,
        rate: f64,
    ) {
        self.bass_pole = one_pole(BASS_CROSSOVER_HZ, rate);
        for (i, base_frames) in base_frames.into_iter().enumerate() {
            let delay_seconds = base_frames * size / 48_000.0;
            let gain = (-3.0 * std::f64::consts::LN_10 * delay_seconds / rt60_seconds).exp();
            let high_gain = (-3.0 * std::f64::consts::LN_10 * delay_seconds
                / (rt60_seconds * high_decay_ratio))
                .exp();
            self.absorption_gain[i] = gain as f32;
            // A ratio of exactly 1 gives the same exponent, so the shelf is 0.
            let bass_gain = (-3.0 * std::f64::consts::LN_10 * delay_seconds
                / (rt60_seconds * bass_decay_ratio))
                .exp();
            self.bass_shelf[i] = (bass_gain / gain - 1.0) as f32;
            // Limit the 48 kHz pole, then preserve its time constant at this rate.
            let reference_pole =
                ((gain - high_gain) / (gain + high_gain)).min(MAX_REFERENCE_ABSORPTION_POLE);
            self.absorption_pole[i] = reference_pole.powf(48_000.0 / rate) as f32;
        }
    }

    /// Runs one frame: reads every line at `frames`, then writes feedback
    /// plus the injected input. Returns the left and right wet outputs.
    pub(crate) fn step(&mut self, frames: &[f64; LINES], input: [f32; 2]) -> [f32; 2] {
        let mut taps = [0.0; LINES];
        let mut feedback = [0.0; LINES];
        for i in 0..LINES {
            taps[i] = flush_subnormal(self.lines[i].tap(frames[i]));
            let pole = self.absorption_pole[i];
            self.absorption_state[i] =
                flush_subnormal((1.0 - pole) * taps[i] + pole * self.absorption_state[i]);
            let mut absorbed = self.absorption_state[i];
            let bass_shelf = self.bass_shelf[i];
            if bass_shelf == 0.0 {
                self.bass_state[i] = 0.0;
            } else {
                let bass_pole = self.bass_pole;
                self.bass_state[i] =
                    flush_subnormal((1.0 - bass_pole) * absorbed + bass_pole * self.bass_state[i]);
                absorbed = flush_subnormal(absorbed + bass_shelf * self.bass_state[i]);
            }
            feedback[i] = flush_subnormal(self.absorption_gain[i] * absorbed);
        }
        hadamard(&mut feedback);
        let mut wet = [0.0; 2];
        for i in 0..LINES {
            let right_sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            let injection = (INPUT_GAIN * INV_SQRT_8) * (input[0] + right_sign * input[1]);
            self.lines[i].push(feedback[i] + injection);
            wet[0] += LEFT_OUTPUT_SIGNS[i] * taps[i];
            wet[1] += RIGHT_OUTPUT_SIGNS[i] * taps[i];
        }
        [wet[0] * INV_SQRT_8, wet[1] * INV_SQRT_8]
    }

    pub(crate) fn reset(&mut self) {
        for line in &mut self.lines {
            line.reset();
        }
        self.absorption_state.fill(0.0);
        self.bass_state.fill(0.0);
    }
}

/// A room, hall, plate, classic or ambience reverb for mono and stereo
/// return buses, with wet low and high cuts, added early reflections and a
/// bass decay control.
#[derive(Debug)]
pub struct Reverb {
    rate: f64,
    width: Width,
    mode: Mode,
    predelay_ms: Smoother,
    decay_ms: Smoother,
    damping_percent: Smoother,
    size_percent: Smoother,
    width_percent: Smoother,
    mix_percent: Smoother,
    early_percent: Smoother,
    bass_decay: Smoother,
    /// The low cut: the pole of its one-pole low-pass, and the amount of
    /// that low-pass to subtract (0 is off).
    low_cut_pole: Smoother,
    low_cut_amount: Smoother,
    /// The pole of the high cut one-pole low-pass (0 is off).
    high_cut_pole: Smoother,
    low_cut_state: [f32; 2],
    high_cut_state: [f32; 2],
    predelays: [DelayLine; 2],
    diffusers: [[AllPass; DIFFUSERS]; 2],
    fdn: Fdn,
    phases: [u32; LINES],
    phase_steps: [u32; LINES],
    coefficient_clock: u8,
    /// The mode and the size, decay, damping and bass decay bits of the last
    /// absorption design. The design depends on nothing else.
    designed: Option<(Mode, [u32; 4])>,
}

impl Reverb {
    fn update_absorption(&mut self) {
        let key = (
            self.mode,
            [
                self.size_percent.value(),
                self.decay_ms.value(),
                self.damping_percent.value(),
                self.bass_decay.value(),
            ]
            .map(f32::to_bits),
        );
        if self.designed == Some(key) {
            return;
        }
        self.designed = Some(key);
        let size = f64::from(self.size_percent.value()) * 0.01;
        let rt60_seconds = f64::from(self.decay_ms.value()) * 0.001;
        let damping = f64::from(self.damping_percent.value()) * 0.01;
        let high_decay_ratio = 1.0 - 0.9 * damping * self.mode.damping_scale();
        self.fdn.design(
            self.mode.line_frames(),
            size,
            rt60_seconds,
            high_decay_ratio,
            f64::from(self.bass_decay.value()),
            self.rate,
        );
    }

    /// Ticks the cut controls, then runs the wet low cut and the wet high
    /// cut on each wet channel. Each state follows the wet signal even when
    /// its cut is off, and an off cut leaves the wet value unchanged, bit
    /// for bit.
    fn cut(&mut self, wet: &mut [f32; 2]) {
        let low_pole = self.low_cut_pole.tick().clamp(0.0, 1.0);
        let low_amount = self.low_cut_amount.tick().clamp(0.0, 1.0);
        let high_pole = self.high_cut_pole.tick().clamp(0.0, 1.0);
        let channels = self.width.channels();
        let states = self.low_cut_state.iter_mut().zip(&mut self.high_cut_state);
        for (wet, (low, high)) in wet.iter_mut().zip(states).take(channels) {
            *low = flush_subnormal((1.0 - low_pole) * *wet + low_pole * *low);
            if low_amount > 0.0 {
                *wet = flush_subnormal(*wet - low_amount * *low);
            }
            if high_pole > 0.0 {
                *high = flush_subnormal((1.0 - high_pole) * *wet + high_pole * *high);
                *wet = *high;
            } else {
                *high = *wet;
            }
        }
    }

    fn frame(&mut self, input: [f32; 2]) -> [f32; 2] {
        let predelay = f64::from(self.predelay_ms.tick()) * self.rate * 0.001;
        self.decay_ms.tick();
        self.damping_percent.tick();
        let size = f64::from(self.size_percent.tick()) * 0.01;
        let width = self.width_percent.tick() * 0.01;
        let mix = self.mix_percent.tick() * 0.01;
        let early_gain = self.early_percent.tick() * 0.01;
        self.bass_decay.tick();
        if self.coefficient_clock == 0 {
            self.update_absorption();
        }
        self.coefficient_clock += 1;
        if self.coefficient_clock == COEFFICIENT_INTERVAL {
            self.coefficient_clock = 0;
        }

        let rate_scale = self.rate / 48_000.0;
        let (diffusion_frames, diffusion_gain) = self.mode.diffusion();
        let mut diffused = [0.0; 2];
        let mut early = [0.0; 2];
        for channel in 0..self.width.channels() {
            let mut sample = self.predelays[channel].predelay(input[channel], predelay);
            let channel_scale = if channel == 0 {
                1.0
            } else {
                RIGHT_DIFFUSION_SCALE
            };
            if self.mode == Mode::Ambience || early_gain > 0.0 {
                let gains = if channel == 0 {
                    EARLY_LEFT_GAINS
                } else {
                    EARLY_RIGHT_GAINS
                };
                for (base_frames, gain) in EARLY_FRAMES.into_iter().zip(gains) {
                    let frames = predelay + base_frames * rate_scale * size * channel_scale;
                    early[channel] += gain * self.predelays[channel].tap_written(frames);
                }
            }
            for (diffuser, base_frames) in self.diffusers[channel].iter_mut().zip(diffusion_frames)
            {
                sample = diffuser.process(
                    sample,
                    base_frames * rate_scale * size * channel_scale,
                    diffusion_gain,
                );
            }
            diffused[channel] = sample;
        }

        let mut frames = [0.0; LINES];
        for (i, base_frames) in self.mode.line_frames().into_iter().enumerate() {
            let phase = f64::from(self.phases[i]) / 4_294_967_296.0;
            let triangle = if phase < 0.5 {
                4.0 * phase - 1.0
            } else {
                3.0 - 4.0 * phase
            };
            frames[i] =
                base_frames * rate_scale * size + MODULATION_MS * self.rate * 0.001 * triangle;
            self.phases[i] = self.phases[i].wrapping_add(self.phase_steps[i]);
        }
        let mut wet = self.fdn.step(&frames, diffused);
        if self.mode == Mode::Ambience {
            // Ambience has the bank built in at level 1; the control adds to it.
            let early_level = 1.0 + early_gain;
            for channel in 0..2 {
                wet[channel] = flush_subnormal(
                    AMBIENCE_LATE_GAIN * wet[channel] + early_level * early[channel],
                );
            }
        } else if early_gain > 0.0 {
            for channel in 0..2 {
                wet[channel] = flush_subnormal(wet[channel] + early_gain * early[channel]);
            }
        }
        if self.width == Width::Stereo {
            let mid = 0.5 * (wet[0] + wet[1]);
            let stereo_side = 0.5 * (wet[0] - wet[1]) * width;
            wet = [mid + stereo_side, mid - stereo_side];
        }
        self.cut(&mut wet);
        [
            flush_subnormal((1.0 - mix) * input[0] + mix * wet[0]),
            flush_subnormal((1.0 - mix) * input[1] + mix * wet[1]),
        ]
    }
}

/// The normalized eight-point Hadamard transform, in place.
fn hadamard(values: &mut [f32; LINES]) {
    for stride in [1, 2, 4] {
        for start in (0..LINES).step_by(stride * 2) {
            for offset in 0..stride {
                let a = values[start + offset];
                let b = values[start + offset + stride];
                values[start + offset] = a + b;
                values[start + offset + stride] = a - b;
            }
        }
    }
    for value in values {
        *value *= INV_SQRT_8;
    }
}

impl Kernel for Reverb {
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::choice(1, "mode", "Mode", MODES, 1),
        ParamDesc::linear(2, "predelay_ms", "Pre-delay", Unit::Ms, 0.0, 200.0, 20.0),
        ParamDesc::log(3, "decay_ms", "Decay", Unit::Ms, 200.0, 10_000.0, 1_800.0),
        ParamDesc::linear(5, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
        ParamDesc::linear(6, "size_percent", "Size", Unit::Percent, 50.0, 200.0, 100.0),
        ParamDesc::linear(
            7,
            "width_percent",
            "Width",
            Unit::Percent,
            0.0,
            100.0,
            100.0,
        ),
        // ID 4 belonged to the removed damping_hz draft. Do not reuse it.
        ParamDesc::linear(
            8,
            "damping_percent",
            "Damping",
            Unit::Percent,
            0.0,
            100.0,
            50.0,
        ),
        ParamDesc::linear(9, "low_cut_hz", "Low cut", Unit::Hz, 0.0, 1_000.0, 0.0),
        ParamDesc::log(
            10,
            "high_cut_hz",
            "High cut",
            Unit::Hz,
            500.0,
            HIGH_CUT_OFF_HZ,
            HIGH_CUT_OFF_HZ,
        ),
        ParamDesc::linear(
            11,
            "early_percent",
            "Early reflections",
            Unit::Percent,
            0.0,
            100.0,
            0.0,
        ),
        ParamDesc::linear(12, "bass_decay", "Bass decay", Unit::Ratio, 0.5, 2.0, 1.0),
    ];

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "positive phase steps are below 16000 and fit in u32"
    )]
    fn new(config: &KernelConfig) -> Self {
        let rate = f64::from(config.rate().hz());
        let rate_scale = rate / 48_000.0;
        let smoother = |value| Smoother::new(value, config.rate(), PARAM_RAMP_MS);
        // Hall has the longest lines and diffusers of every mode.
        let max_early = EARLY_FRAMES[LINES - 1] * rate_scale * 2.0 * RIGHT_DIFFUSION_SCALE;
        let mut reverb = Self {
            rate,
            width: config.width(),
            mode: Mode::Hall,
            predelay_ms: smoother(20.0),
            decay_ms: smoother(1_800.0),
            damping_percent: smoother(50.0),
            size_percent: smoother(100.0),
            width_percent: smoother(100.0),
            mix_percent: smoother(100.0),
            early_percent: smoother(0.0),
            bass_decay: smoother(1.0),
            low_cut_pole: smoother(one_pole(LOW_CUT_REST_HZ, rate)),
            low_cut_amount: smoother(0.0),
            high_cut_pole: smoother(0.0),
            low_cut_state: [0.0; 2],
            high_cut_state: [0.0; 2],
            predelays: std::array::from_fn(|_| DelayLine::new(0.2 * rate + max_early)),
            diffusers: std::array::from_fn(|_| {
                std::array::from_fn(|stage| AllPass {
                    delay: DelayLine::new(
                        Mode::Hall.diffusion().0[stage] * rate_scale * 2.0 * RIGHT_DIFFUSION_SCALE,
                    ),
                })
            }),
            fdn: Fdn::new(
                Mode::Hall
                    .line_frames()
                    .map(|base| base * rate_scale * 2.0 + MODULATION_MS * rate * 0.001),
            ),
            phases: PHASE_SEEDS,
            phase_steps: std::array::from_fn(|i| {
                (MODULATION_HZ[i] * 4_294_967_296.0 / rate).round() as u32
            }),
            coefficient_clock: 0,
            designed: None,
        };
        reverb.update_absorption();
        reverb
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => {
                let Some(mode) = Mode::from_param(value) else {
                    return;
                };
                self.mode = mode;
                // Apply the new mode's absorption on the next frame.
                self.coefficient_clock = 0;
            }
            2 => self.predelay_ms.set_target(value),
            3 => self.decay_ms.set_target(value),
            8 => self.damping_percent.set_target(value),
            5 => self.mix_percent.set_target(value),
            6 => self.size_percent.set_target(value),
            7 => self.width_percent.set_target(value),
            9 => {
                let cutoff = if value > 0.0 {
                    f64::from(value)
                } else {
                    LOW_CUT_REST_HZ
                };
                self.low_cut_pole.set_target(one_pole(cutoff, self.rate));
                self.low_cut_amount
                    .set_target(if value > 0.0 { 1.0 } else { 0.0 });
            }
            10 => {
                let pole = if value >= HIGH_CUT_OFF_HZ {
                    0.0
                } else {
                    one_pole(f64::from(value), self.rate)
                };
                self.high_cut_pole.set_target(pole);
            }
            11 => self.early_percent.set_target(value),
            12 => self.bass_decay.set_target(value),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        match self.width {
            Width::Mono => {
                for sample in channels[0].iter_mut() {
                    *sample = self.frame([*sample, 0.0])[0];
                }
            }
            Width::Stereo => {
                let (left, right) = channels.split_at_mut(1);
                for (left, right) in left[0].iter_mut().zip(right[0].iter_mut()) {
                    let output = self.frame([*left, *right]);
                    *left = output[0];
                    *right = output[1];
                }
            }
        }
    }

    fn reset(&mut self) {
        for predelay in &mut self.predelays {
            predelay.reset();
        }
        for channel in &mut self.diffusers {
            for diffuser in channel {
                diffuser.delay.reset();
            }
        }
        self.fdn.reset();
        self.low_cut_state = [0.0; 2];
        self.high_cut_state = [0.0; 2];
        self.phases = PHASE_SEEDS;
        self.coefficient_clock = 0;
        for smoother in [
            &mut self.predelay_ms,
            &mut self.decay_ms,
            &mut self.damping_percent,
            &mut self.size_percent,
            &mut self.width_percent,
            &mut self.mix_percent,
            &mut self.early_percent,
            &mut self.bass_decay,
            &mut self.low_cut_pole,
            &mut self.low_cut_amount,
            &mut self.high_cut_pole,
        ] {
            smoother.jump(smoother.target());
        }
        self.update_absorption();
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "test frame counts and bounded sample values fit these casts"
)]
mod tests {
    use super::*;

    fn configured(rate: SampleRate, width: Width, params: &[(u16, f32)]) -> Reverb {
        let config = KernelConfig::new(rate, width, 1024).unwrap();
        let mut reverb = Reverb::new(&config);
        for &(id, value) in params {
            reverb.set_param(ParamId(id), value);
        }
        reverb.reset();
        reverb
    }

    fn render(reverb: &mut Reverb, audio: &mut [Vec<f32>], block: usize) {
        if audio.len() == 1 {
            for chunk in audio[0].chunks_mut(block) {
                reverb.process(&mut [chunk]);
            }
        } else {
            let (left, right) = audio.split_at_mut(1);
            for (left, right) in left[0].chunks_mut(block).zip(right[0].chunks_mut(block)) {
                reverb.process(&mut [left, right]);
            }
        }
    }

    fn impulse(rate: SampleRate, seconds: usize, width: Width) -> Vec<Vec<f32>> {
        let mut audio = vec![vec![0.0; rate.hz() as usize * seconds]; width.channels()];
        for channel in &mut audio {
            channel[0] = 1.0;
        }
        audio
    }

    fn measured_rt60(audio: &[f32], rate: SampleRate) -> f64 {
        let mut energy = vec![0.0; audio.len()];
        let mut sum = 0.0;
        for (i, &sample) in audio.iter().enumerate().rev() {
            sum += f64::from(sample).powi(2);
            energy[i] = sum;
        }
        let total = energy[0];
        assert!(total > 0.0);
        let (mut count, mut time_sum, mut db_sum, mut time_square_sum, mut time_db_sum) =
            (0.0, 0.0, 0.0, 0.0, 0.0);
        for (i, energy) in energy.into_iter().enumerate() {
            let db = 10.0 * (energy / total).log10();
            if (-35.0..=-5.0).contains(&db) {
                let time = i as f64 / f64::from(rate.hz());
                count += 1.0;
                time_sum += time;
                db_sum += db;
                time_square_sum += time * time;
                time_db_sum += time * db;
            }
        }
        assert!(count > 100.0);
        let slope = (count * time_db_sum - time_sum * db_sum)
            / (count * time_square_sum - time_sum * time_sum);
        -60.0 / slope
    }

    #[test]
    fn reverb_rt60_matches_two_decay_settings() {
        for rate in SampleRate::ALL {
            // Hall and Classic. Ambience's early reflections bend the energy curve.
            for (mode, decay_ms) in [(1.0, 800.0), (1.0, 2_400.0), (3.0, 800.0), (3.0, 2_400.0)] {
                let mut reverb =
                    configured(rate, Width::Mono, &[(1, mode), (3, decay_ms), (8, 0.0)]);
                let mut audio = impulse(rate, 10, Width::Mono);
                render(&mut reverb, &mut audio, 1024);
                let measured = measured_rt60(&audio[0], rate);
                let target = f64::from(decay_ms) * 0.001;
                println!(
                    "RT60 {rate:?}, mode={mode}, target={target:.3} s, measured={measured:.3} s"
                );
                assert!(
                    (measured / target - 1.0).abs() <= 0.15,
                    "rate={rate:?}, mode={mode}, target={target}, measured={measured}"
                );
            }
        }
    }

    #[test]
    fn reverb_absorption_matches_dc_and_reference_nyquist_decay() {
        for rate in SampleRate::ALL {
            for mode in [0.0, 1.0, 2.0, 3.0, 4.0] {
                for size in [50.0, 200.0] {
                    for decay_ms in [200.0, 10_000.0] {
                        for damping in [0.0, 50.0, 100.0] {
                            let reverb = configured(
                                rate,
                                Width::Mono,
                                &[(1, mode), (3, decay_ms), (6, size), (8, damping)],
                            );
                            for i in 0..LINES {
                                let delay_seconds = reverb.mode.line_frames()[i]
                                    * (f64::from(size) * 0.01)
                                    / 48_000.0;
                                let gain = f64::from(reverb.fdn.absorption_gain[i]);
                                // Undo rate matching before checking the 24 kHz reference gain.
                                let reference_pole = f64::from(reverb.fdn.absorption_pole[i])
                                    .powf(f64::from(rate.hz()) / 48_000.0);
                                let reference_nyquist_gain =
                                    gain * (1.0 - reference_pole) / (1.0 + reference_pole);
                                let low_rt60 =
                                    -3.0 * std::f64::consts::LN_10 * delay_seconds / gain.ln();
                                let high_rt60 = -3.0 * std::f64::consts::LN_10 * delay_seconds
                                    / reference_nyquist_gain.ln();
                                let target = f64::from(decay_ms) * 0.001;
                                let requested_high = target
                                    * (1.0
                                        - 0.9
                                            * (f64::from(damping) * 0.01)
                                            * reverb.mode.damping_scale());
                                let reference_nyquist_floor = gain
                                    * (1.0 - MAX_REFERENCE_ABSORPTION_POLE)
                                    / (1.0 + MAX_REFERENCE_ABSORPTION_POLE);
                                let pole_limited_rt60 =
                                    -3.0 * std::f64::consts::LN_10 * delay_seconds
                                        / reference_nyquist_floor.ln();
                                let high_target = requested_high.max(pole_limited_rt60);
                                assert!((low_rt60 / target - 1.0).abs() < 1e-4);
                                assert!((high_rt60 / high_target - 1.0).abs() < 1e-4);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[allow(
        clippy::cast_sign_loss,
        reason = "maximum delays are positive and below 20000 frames"
    )]
    fn reverb_maximum_delay_reads_keep_the_impulse() {
        fn check_tap(line: &mut DelayLine, delay: f64) {
            let whole = delay.floor() as usize;
            let fraction = (delay - delay.floor()) as f32;
            line.push(1.0);
            for _ in 1..whole {
                line.push(0.0);
            }
            assert_eq!(line.tap(delay).to_bits(), (1.0 - fraction).to_bits());
            line.push(0.0);
            assert_eq!(line.tap(delay).to_bits(), fraction.to_bits());
        }

        // Every mode fits the Hall allocation.
        for mode in [Mode::Room, Mode::Plate, Mode::Classic, Mode::Ambience] {
            let (diffusers, _) = mode.diffusion();
            assert!(
                mode.line_frames()
                    .iter()
                    .zip(Mode::Hall.line_frames())
                    .all(|(a, b)| *a <= b)
            );
            assert!(
                diffusers
                    .iter()
                    .zip(Mode::Hall.diffusion().0)
                    .all(|(a, b)| *a <= b)
            );
        }
        for rate in SampleRate::ALL {
            let mut reverb = configured(rate, Width::Stereo, &[(2, 200.0), (6, 200.0)]);
            let hz = f64::from(rate.hz());
            for (line, base) in reverb.fdn.lines.iter_mut().zip(Mode::Hall.line_frames()) {
                check_tap(line, base * hz / 48_000.0 * 2.0 + 0.0001 * hz);
            }
            for channel in &mut reverb.diffusers {
                for (diffuser, base) in channel.iter_mut().zip(Mode::Hall.diffusion().0) {
                    check_tap(&mut diffuser.delay, base * hz / 48_000.0 * 2.0 * 1.113);
                }
            }
            let max_predelay = 0.2 * hz;
            let max_early = EARLY_FRAMES[LINES - 1] * hz / 48_000.0 * 2.0 * 1.113;
            for predelay in &mut reverb.predelays {
                check_tap(predelay, max_predelay + max_early);
                predelay.reset();
                assert_eq!(predelay.predelay(1.0, max_predelay).to_bits(), 0);
                for _ in 1..max_predelay as usize {
                    assert_eq!(predelay.predelay(0.0, max_predelay).to_bits(), 0);
                }
                assert_eq!(
                    predelay.predelay(0.0, max_predelay).to_bits(),
                    1.0_f32.to_bits()
                );
            }
            // Exercise process at the maximum delays, including the modulation peak.
            reverb.reset();
            reverb.phases.fill(0x8000_0000);
            reverb.process(&mut [&mut [1.0], &mut [1.0]]);
            reverb.set_param(ParamId(1), 4.0);
            reverb.process(&mut [&mut [1.0], &mut [1.0]]);
        }
    }

    #[test]
    fn reverb_mode_change_updates_next_frame_and_keeps_state() {
        for rate in SampleRate::ALL {
            let mut reverb = configured(rate, Width::Stereo, &[]);
            let mut control = configured(rate, Width::Stereo, &[]);
            let mut warmup = impulse(rate, 1, Width::Stereo);
            for channel in &mut warmup {
                channel.truncate(rate.hz() as usize / 4 + 7);
            }
            let mut control_audio = warmup.clone();
            render(&mut reverb, &mut warmup, 1024);
            render(&mut control, &mut control_audio, 1024);
            assert_ne!(reverb.coefficient_clock, 0);
            assert!(
                reverb
                    .fdn
                    .absorption_state
                    .iter()
                    .any(|&state| state != 0.0)
            );

            reverb.set_param(ParamId(1), 0.0);
            assert!(matches!(reverb.mode, Mode::Room));
            assert_eq!(reverb.phases, control.phases);
            assert_eq!(
                reverb.fdn.absorption_state.map(f32::to_bits),
                control.fdn.absorption_state.map(f32::to_bits)
            );
            let rings = reverb
                .predelays
                .iter()
                .chain(reverb.diffusers.iter().flatten().map(|stage| &stage.delay))
                .chain(&reverb.fdn.lines);
            let control_rings = control
                .predelays
                .iter()
                .chain(control.diffusers.iter().flatten().map(|stage| &stage.delay))
                .chain(&control.fdn.lines);
            for (ring, control_ring) in rings.zip(control_rings) {
                assert_eq!(ring.next, control_ring.next);
                assert_eq!(ring.samples, control_ring.samples);
            }
            // Change only the mode and clock in the control instance.
            control.mode = Mode::Room;
            control.coefficient_clock = 0;
            reverb.process(&mut [&mut [0.0], &mut [0.0]]);
            control.process(&mut [&mut [0.0], &mut [0.0]]);
            let fresh_room = configured(rate, Width::Stereo, &[(1, 0.0)]);
            assert_eq!(
                reverb.fdn.absorption_gain.map(f32::to_bits),
                fresh_room.fdn.absorption_gain.map(f32::to_bits)
            );
            assert_eq!(
                reverb.fdn.absorption_pole.map(f32::to_bits),
                fresh_room.fdn.absorption_pole.map(f32::to_bits)
            );

            reverb.set_param(ParamId(1), 1.5);
            reverb.set_param(ParamId(4), 1_000.0);
            assert!(matches!(reverb.mode, Mode::Room));
            assert_eq!(reverb.coefficient_clock, control.coefficient_clock);
            let mut audio = impulse(rate, 1, Width::Stereo);
            let mut control_audio = audio.clone();
            render(&mut reverb, &mut audio, 1024);
            render(&mut control, &mut control_audio, 1024);
            assert_eq!(audio, control_audio);
        }
    }

    fn noise(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 8) as f32 / 8_388_608.0 - 1.0
    }

    #[test]
    fn reverb_maximum_decay_is_finite_and_bounded_for_twenty_seconds() {
        for rate in SampleRate::ALL {
            // Every mode at the defaults of the new controls, then Hall (the
            // longest lines) and Plate (the shortest) with the longest bass
            // decay and every early reflection.
            for (mode, bass, early) in [0.0, 1.0, 2.0, 3.0, 4.0]
                .map(|mode| (mode, 1.0, 0.0))
                .into_iter()
                .chain([(1.0, 2.0, 100.0), (2.0, 2.0, 100.0)])
            {
                let mut reverb = configured(
                    rate,
                    Width::Stereo,
                    &[
                        (1, mode),
                        (2, 200.0),
                        (3, 10_000.0),
                        (8, 0.0),
                        (6, 50.0),
                        (11, early),
                        (12, bass),
                    ],
                );
                let mut seed = 0x1234_5678;
                let mut left = [0.0; 1024];
                let mut right = [0.0; 1024];
                let mut remaining = rate.hz() as usize * 20;
                while remaining > 0 {
                    let frames = remaining.min(1024);
                    for i in 0..frames {
                        left[i] = noise(&mut seed);
                        right[i] = noise(&mut seed);
                    }
                    reverb.process(&mut [&mut left[..frames], &mut right[..frames]]);
                    for &sample in left[..frames].iter().chain(&right[..frames]) {
                        assert!(
                            sample.is_finite() && sample.abs() < 8.0,
                            "{rate:?}, {mode}, bass {bass}, {sample}"
                        );
                    }
                    remaining -= frames;
                }
            }
        }
    }

    #[test]
    fn reverb_stereo_tail_is_decorrelated_and_width_zero_is_mono() {
        for rate in SampleRate::ALL {
            for mode in [0.0, 1.0, 2.0, 3.0, 4.0] {
                let mut reverb = configured(rate, Width::Stereo, &[(1, mode)]);
                let mut audio = impulse(rate, 3, Width::Stereo);
                render(&mut reverb, &mut audio, 128);
                let start = rate.hz() as usize / 10;
                let end = rate.hz() as usize * 2;
                let (mut cross, mut left_energy, mut right_energy) = (0.0, 0.0, 0.0);
                for (&left, &right) in audio[0][start..end].iter().zip(&audio[1][start..end]) {
                    let left = f64::from(left);
                    let right = f64::from(right);
                    cross += left * right;
                    left_energy += left * left;
                    right_energy += right * right;
                }
                let correlation = cross / (left_energy * right_energy).sqrt();
                println!("Stereo correlation {rate:?}, mode={mode}, r={correlation:.4}");
                assert!(correlation.abs() < 0.35, "{rate:?}, {mode}, {correlation}");
                reverb.set_param(ParamId(7), 0.0);
                reverb.reset();
                let mut audio = impulse(rate, 1, Width::Stereo);
                render(&mut reverb, &mut audio, 1024);
                assert_eq!(audio[0], audio[1]);
            }
        }
    }

    #[test]
    fn reverb_is_deterministic_block_invariant_and_resettable() {
        for (rate, width, mode) in SampleRate::ALL
            .into_iter()
            .flat_map(|rate| Width::ALL.map(|width| (rate, width)))
            .flat_map(|(rate, width)| [1.0, 4.0].map(|mode| (rate, width, mode)))
        {
            {
                let mut source = impulse(rate, 1, width);
                let mut seed = 0x89ab_cdef;
                for channel in &mut source {
                    for sample in channel {
                        *sample = noise(&mut seed);
                    }
                }
                let mut first = configured(rate, width, &[(1, mode)]);
                let mut second = configured(rate, width, &[(1, mode)]);
                let mut a = source.clone();
                let mut b = source.clone();
                // Compare moving parameters too. Updates start at the same frame.
                for reverb in [&mut first, &mut second] {
                    reverb.set_param(ParamId(3), 2_700.0);
                    reverb.set_param(ParamId(8), 75.0);
                    reverb.set_param(ParamId(6), 120.0);
                    reverb.set_param(ParamId(9), 300.0);
                    reverb.set_param(ParamId(10), 6_000.0);
                    reverb.set_param(ParamId(11), 50.0);
                    reverb.set_param(ParamId(12), 1.5);
                }
                render(&mut first, &mut a, 1024);
                render(&mut second, &mut b, 7);
                assert_eq!(a, b);
                first.reset();
                second.reset();
                let mut a = source.clone();
                let mut b = source.clone();
                render(&mut first, &mut a, 1);
                render(&mut second, &mut b, 1024);
                assert_eq!(a, b);
                let mut fresh = configured(
                    rate,
                    width,
                    &[
                        (1, mode),
                        (3, 2_700.0),
                        (8, 75.0),
                        (6, 120.0),
                        (9, 300.0),
                        (10, 6_000.0),
                        (11, 50.0),
                        (12, 1.5),
                    ],
                );
                let mut c = source;
                render(&mut fresh, &mut c, 128);
                assert_eq!(a, c);
            }
        }
    }

    /// Ambience is a short space: most of its energy is in the early
    /// reflections. Hall is not.
    #[test]
    fn ambience_energy_is_mostly_early() {
        for rate in SampleRate::ALL {
            let early_fraction = |mode: f32| {
                let mut reverb = configured(rate, Width::Mono, &[(1, mode), (2, 0.0)]);
                let mut audio = impulse(rate, 3, Width::Mono);
                render(&mut reverb, &mut audio, 1024);
                let energy = |samples: &[f32]| {
                    samples
                        .iter()
                        .map(|&sample| f64::from(sample).powi(2))
                        .sum::<f64>()
                };
                let early_end = 3 * rate.hz() as usize / 100;
                energy(&audio[0][..early_end]) / energy(&audio[0])
            };
            let ambience = early_fraction(4.0);
            let hall = early_fraction(1.0);
            println!("Early energy {rate:?}: ambience={ambience:.3}, hall={hall:.3}");
            assert!(ambience > 0.5, "{rate:?}, {ambience}");
            assert!(hall < 0.1, "{rate:?}, {hall}");
        }
    }

    #[test]
    fn reverb_predelay_moves_the_wet_onset_and_dry_has_zero_latency() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut immediate = configured(rate, width, &[(2, 0.0)]);
                let mut delayed = configured(rate, width, &[(2, 100.0)]);
                let mut a = impulse(rate, 1, width);
                let mut b = a.clone();
                render(&mut immediate, &mut a, 1024);
                render(&mut delayed, &mut b, 1024);
                let onset =
                    |samples: &[f32]| samples.iter().position(|&sample| sample != 0.0).unwrap();
                // The LFO runs during predelay, so the FDN onset can move by one frame.
                let shift = onset(&b[0]) - onset(&a[0]);
                assert!(shift.abs_diff(rate.hz() as usize / 10) <= 1);
                let mut dry = configured(rate, width, &[(5, 0.0)]);
                let mut audio = impulse(rate, 1, width);
                let input = audio.clone();
                render(&mut dry, &mut audio, 1024);
                assert_eq!(audio, input);
                assert_eq!(Reverb::latency(rate), 0);
            }
        }
    }

    /// The squared magnitude of the DFT of `samples` at `hz`.
    fn band_energy(samples: &[f32], hz: f64, rate: SampleRate) -> f64 {
        let omega = std::f64::consts::TAU * hz / f64::from(rate.hz());
        let (mut re, mut im) = (0.0, 0.0);
        for (n, &sample) in samples.iter().enumerate() {
            let phase = omega * n as f64;
            re += f64::from(sample) * phase.cos();
            im -= f64::from(sample) * phase.sin();
        }
        re * re + im * im
    }

    /// The wet cuts are first-order filters on the wet output: each one
    /// cuts its stop band and leaves its pass band.
    #[test]
    fn reverb_wet_low_and_high_cuts_shape_the_tail() {
        for rate in SampleRate::ALL {
            let response = |params: &[(u16, f32)]| {
                let mut params = params.to_vec();
                params.push((3, 800.0));
                let mut reverb = configured(rate, Width::Mono, &params);
                let mut audio = impulse(rate, 3, Width::Mono);
                render(&mut reverb, &mut audio, 1024);
                audio.remove(0)
            };
            let plain = response(&[]);
            let low_cut = response(&[(9, 500.0)]);
            let high_cut = response(&[(10, 1_000.0)]);
            let db = |cut: &[f32], hz: f64| {
                10.0 * (band_energy(cut, hz, rate) / band_energy(&plain, hz, rate)).log10()
            };
            println!(
                "Wet cuts {rate:?}: low cut {:.1} dB at 50 Hz, {:.1} dB at 8 kHz; \
                 high cut {:.1} dB at 50 Hz, {:.1} dB at 8 kHz",
                db(&low_cut, 50.0),
                db(&low_cut, 8_000.0),
                db(&high_cut, 50.0),
                db(&high_cut, 8_000.0)
            );
            assert!(db(&low_cut, 50.0) < -12.0, "{rate:?}");
            assert!(db(&low_cut, 8_000.0).abs() < 0.5, "{rate:?}");
            assert!(db(&high_cut, 8_000.0) < -12.0, "{rate:?}");
            assert!(db(&high_cut, 50.0).abs() < 0.5, "{rate:?}");
        }
    }

    /// A cut at its off value, set after creation, leaves the output bit
    /// for bit as it was: 0 Hz and 20 kHz are exact bypasses, and so are
    /// no early reflections and a bass decay of 1.
    #[test]
    fn reverb_new_controls_at_their_off_values_are_exact_bypasses() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                for mode in [0.0, 1.0, 2.0, 3.0, 4.0] {
                    let mut plain = configured(rate, width, &[(1, mode)]);
                    // Move every new control away and back, then settle.
                    let mut moved = configured(
                        rate,
                        width,
                        &[(1, mode), (9, 400.0), (10, 2_000.0), (11, 80.0), (12, 0.5)],
                    );
                    for (id, value) in [(9, 0.0), (10, 20_000.0), (11, 0.0), (12, 1.0)] {
                        moved.set_param(ParamId(id), value);
                    }
                    moved.reset();
                    assert!(moved.fdn.bass_shelf.iter().all(|&shelf| shelf == 0.0));
                    let mut a = impulse(rate, 1, width);
                    let mut b = a.clone();
                    render(&mut plain, &mut a, 1024);
                    render(&mut moved, &mut b, 1024);
                    let bits = |audio: &[Vec<f32>]| -> Vec<u32> {
                        audio
                            .iter()
                            .flatten()
                            .map(|sample| sample.to_bits())
                            .collect()
                    };
                    assert_eq!(bits(&a), bits(&b), "{rate:?} {width:?} mode {mode}");
                }
            }
        }
    }

    /// Early reflections add the tap bank to every mode. Ambience has the
    /// bank built in, so the control adds to it.
    #[test]
    fn reverb_early_reflections_add_early_energy() {
        for rate in SampleRate::ALL {
            let early_fraction = |mode: f32, early: f32| {
                let mut reverb = configured(rate, Width::Mono, &[(1, mode), (2, 0.0), (11, early)]);
                let mut audio = impulse(rate, 3, Width::Mono);
                render(&mut reverb, &mut audio, 1024);
                let energy = |samples: &[f32]| {
                    samples
                        .iter()
                        .map(|&sample| f64::from(sample).powi(2))
                        .sum::<f64>()
                };
                let early_end = 3 * rate.hz() as usize / 100;
                energy(&audio[0][..early_end]) / energy(&audio[0])
            };
            for mode in [0.0, 1.0, 2.0, 3.0] {
                let none = early_fraction(mode, 0.0);
                let full = early_fraction(mode, 100.0);
                println!("Early energy {rate:?}, mode={mode}: 0% {none:.3}, 100% {full:.3}");
                assert!(full > none + 0.05, "{rate:?} mode {mode}: {none} {full}");
            }
            assert!(early_fraction(4.0, 100.0) > early_fraction(4.0, 0.0));
        }
    }

    /// Bass decay sets the DC RT60 of each line to `bass_decay` times the
    /// decay; at the reference Nyquist the shelf has almost no effect.
    #[test]
    fn reverb_bass_decay_scales_the_low_frequency_rt60() {
        for rate in SampleRate::ALL {
            for bass in [0.5_f32, 1.0, 2.0] {
                let reverb = configured(rate, Width::Mono, &[(3, 1_500.0), (12, bass)]);
                for i in 0..LINES {
                    let delay_seconds = reverb.mode.line_frames()[i] / 48_000.0;
                    let dc_gain = f64::from(reverb.fdn.absorption_gain[i])
                        * (1.0 + f64::from(reverb.fdn.bass_shelf[i]));
                    let low_rt60 = -3.0 * std::f64::consts::LN_10 * delay_seconds / dc_gain.ln();
                    let target = 1.5 * f64::from(bass);
                    assert!((low_rt60 / target - 1.0).abs() < 1e-4, "{rate:?} {bass}");
                }
            }
            // The late tail keeps more low end with a longer bass decay.
            let late_bass = |bass: f32| {
                let mut reverb = configured(rate, Width::Mono, &[(3, 1_500.0), (12, bass)]);
                let mut audio = impulse(rate, 4, Width::Mono);
                render(&mut reverb, &mut audio, 1024);
                let tail = &audio[0][rate.hz() as usize..];
                band_energy(tail, 60.0, rate) / band_energy(tail, 4_000.0, rate)
            };
            let (short, unity, long) = (late_bass(0.5), late_bass(1.0), late_bass(2.0));
            println!("Late 60 Hz / 4 kHz {rate:?}: {short:.3e} {unity:.3e} {long:.3e}");
            assert!(short < unity && unity < long, "{rate:?}");
        }
    }
}
