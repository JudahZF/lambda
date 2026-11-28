//! The preamp model: a colour stage in the base chain of every channel,
//! after trim and polarity. The contract is `spec/dsp/preamp_model.md`.
//!
//! One 2x oversampled path with a 31-tap half-band FIR pair runs one of
//! three circuit families: a dual-stage valve, a tube stage with six voices
//! and a transformer input. The latency is 15 frames for every model and for
//! `In` off. A model or switch change crossfades two copies of the model
//! state; the FIR histories stay continuous.

use std::f64::consts::PI;

use crate::fx::saturation::{ShelfCoefficients, ShelfKind, ShelfState, shelf_coefficients};
use crate::{
    Blend, Crossfade, PARAM_RAMP_MS, ParamDesc, ParamKind, SampleRate, Smoother, Unit, db_to_gain,
    flush_subnormal,
};

/// The length of every FIR history ring. It holds 16 base-rate frames.
const RING: usize = 16;
const MASK: usize = RING - 1;
/// The corner of the coupling high-passes, in Hz.
const COUPLING_HZ: f64 = 10.0;
/// The corner of the dual-stage valve HF shelf, in Hz.
const VALVE_HF_HZ: f64 = 4_000.0;
/// The corner of the transformer HF shelf, in Hz.
const TRANSFORMER_HF_HZ: f64 = 8_000.0;
/// The corner of the tube-stage voice tone shelf, in Hz.
const VOICE_TONE_HZ: f64 = 3_000.0;
/// The corner of the transformer low band, in Hz.
const TRANSFORMER_LOW_HZ: f64 = 120.0;

/// The even-index taps `h[2j]`, j = 0..15, of the 31-tap half-band FIR: an
/// ideal half-band with a Kaiser window (beta 5.8), normalised to a sum of
/// 0.5. The centre tap `h[15]` is 0.5; the other odd-index taps are zero.
const HALF_BAND: [f32; RING] = [
    -3.786_528e-4,
    1.957_129_2e-3,
    -5.556_913e-3,
    1.248_268_2e-2,
    -2.482_276_2e-2,
    4.712_962_7e-2,
    -9.538_437_4e-2,
    3.145_732_6e-1,
    3.145_732_6e-1,
    -9.538_437_4e-2,
    4.712_962_7e-2,
    -2.482_276_2e-2,
    1.248_268_2e-2,
    -5.556_913e-3,
    1.957_129_2e-3,
    -3.786_528e-4,
];

const MODELS: &[&str] = &["Off", "Dual-stage valve", "Tube stage", "Transformer"];
const STAGE_ONE: &[&str] = &["Triode", "Pentode"];
const STAGE_TWO: &[&str] = &["Off", "Triode", "Pentode"];
const VOICES: &[&str] = &["Soft", "Warm", "Round", "Bright", "Crunch", "Hot"];

/// The parameters of the preamp model, IDs 1 to 10.
pub const PARAMS: [ParamDesc; 10] = [
    ParamDesc::choice(1, "model", "Model", MODELS, 0),
    ParamDesc::toggle(2, "in", "In", true),
    ParamDesc::linear(3, "drive_db", "Drive", Unit::Db, 0.0, 30.0, 10.0),
    ParamDesc::choice(4, "stage_one", "Stage one", STAGE_ONE, 0),
    ParamDesc::choice(5, "stage_two", "Stage two", STAGE_TWO, 0),
    ParamDesc::linear(6, "bias_percent", "Bias", Unit::Percent, 0.0, 100.0, 50.0),
    ParamDesc::toggle(7, "hi_drive", "Hi drive", false),
    ParamDesc::choice(8, "voice", "Voice", VOICES, 0),
    ParamDesc::linear(9, "hf_db", "HF", Unit::Db, -6.0, 6.0, 0.0),
    ParamDesc::linear(10, "output_db", "Output", Unit::Db, -24.0, 12.0, -10.0),
];

/// The model choice, parameter ID 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreampModelKind {
    /// No model: the engine leaves the stage out of the plan.
    Off,
    /// Two valve stages in series.
    DualValve,
    /// One valve stage with six voices.
    TubeStage,
    /// A solid-state input with an input transformer.
    Transformer,
}

impl PreampModelKind {
    /// The model with the value `code` of parameter 1, or `None` above 3.
    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Off),
            1 => Some(Self::DualValve),
            2 => Some(Self::TubeStage),
            3 => Some(Self::Transformer),
            _ => None,
        }
    }

    /// The model of a value of parameter 1, or `None` if it is not a
    /// whole number from 0 to 3.
    pub fn from_number(value: f32) -> Option<Self> {
        if value.fract() != 0.0 || !(0.0..=3.0).contains(&value) {
            return None;
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a whole number from 0 to 3"
        )]
        Self::from_code(value as u8)
    }

    /// The keys of the parameters of [`PARAMS`] that the model reads, after
    /// `model` and `in` (spec table "A model reads only its own").
    pub const fn reads(self) -> &'static [&'static str] {
        match self {
            Self::Off => &[],
            Self::DualValve => &[
                "drive_db",
                "stage_one",
                "stage_two",
                "bias_percent",
                "hi_drive",
                "hf_db",
                "output_db",
            ],
            Self::TubeStage => &["drive_db", "voice", "output_db"],
            Self::Transformer => &["drive_db", "hf_db", "output_db"],
        }
    }

    /// The value of parameter 1: 0 to 3.
    pub const fn code(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::DualValve => 1,
            Self::TubeStage => 2,
            Self::Transformer => 3,
        }
    }
}

/// A valve stage character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Valve {
    /// An asymmetric `tanh` curve: mostly even harmonics.
    Triode,
    /// A symmetric hard-knee curve: mostly odd harmonics.
    Pentode,
}

/// The discrete choices that a crossfade switches between. Fields that the
/// model does not read are at their defaults, so a change to them does not
/// start a crossfade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Setting {
    model: PreampModelKind,
    stage_one: Valve,
    stage_two: Option<Valve>,
    hi_drive: bool,
    voice: usize,
}

impl Setting {
    const OFF: Self = Self {
        model: PreampModelKind::Off,
        stage_one: Valve::Triode,
        stage_two: None,
        hi_drive: false,
        voice: 0,
    };

    /// The same setting with the fields that `model` does not read cleared.
    fn effective(self) -> Self {
        match self.model {
            PreampModelKind::Off | PreampModelKind::Transformer => Self {
                model: self.model,
                ..Self::OFF
            },
            PreampModelKind::DualValve => Self { voice: 0, ..self },
            PreampModelKind::TubeStage => Self {
                model: self.model,
                voice: self.voice,
                ..Self::OFF
            },
        }
    }
}

/// A valve transfer curve with slope 1 and value 0 at 0:
/// `c(x) = (g(x + b) - g(b)) * k`.
#[derive(Clone, Copy, Debug)]
struct Curve {
    valve: Valve,
    bias: f32,
    offset: f32,
    scale: f32,
}

impl Curve {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "constants are designed in f64 and stored in f32"
    )]
    fn new(valve: Valve, bias: f32) -> Self {
        let offset = shape(valve, bias);
        let scale = match valve {
            Valve::Triode => 1.0 / (1.0 - f64::from(offset).powi(2)),
            Valve::Pentode => (1.0 + f64::from(bias).powi(4)).powf(1.25),
        };
        Self {
            valve,
            bias,
            offset,
            scale: scale as f32,
        }
    }

    fn eval(self, x: f32) -> f32 {
        (shape(self.valve, x + self.bias) - self.offset) * self.scale
    }
}

/// The unbiased curve `g`: `tanh(x)` for a triode, `x / (1 + x^4)^(1/4)`
/// for a pentode.
fn shape(valve: Valve, x: f32) -> f32 {
    match valve {
        Valve::Triode => x.tanh(),
        Valve::Pentode => {
            let square = x * x;
            x / (1.0 + square * square).sqrt().sqrt()
        }
    }
}

/// The bias of a dual-stage valve curve for a bias of `percent`.
fn valve_bias(valve: Valve, percent: f32) -> f32 {
    match valve {
        Valve::Triode => 0.05 + 0.006 * percent,
        Valve::Pentode => 0.0006 * percent,
    }
}

/// The input gain of stage one and stage two of the dual-stage valve. A
/// stage divides its output by the same gain, so small signals keep unity.
fn stage_gains(hi_drive: bool) -> (f32, f32) {
    if hi_drive { (2.0, 4.0) } else { (0.5, 1.0) }
}

/// The fixed traits of one tube-stage voice.
#[derive(Clone, Copy, Debug)]
struct Voice {
    first: Curve,
    second: Option<Curve>,
    first_gain: f32,
    second_gain: f32,
    /// The shelf on the distortion residual (output less input).
    tone: ShelfCoefficients,
}

/// One row of the voice table: each stage as (character, bias), the stage
/// gains and the residual tone in dB.
struct VoiceTraits {
    first: (Valve, f32),
    second: Option<(Valve, f32)>,
    gains: (f32, f32),
    tone_db: f32,
}

/// Soft, Warm, Round, Bright, Crunch, Hot.
const VOICE_TRAITS: [VoiceTraits; 6] = [
    VoiceTraits {
        first: (Valve::Triode, 0.15),
        second: None,
        gains: (0.5, 1.0),
        tone_db: -3.0,
    },
    VoiceTraits {
        first: (Valve::Triode, 0.35),
        second: None,
        gains: (1.0, 1.0),
        tone_db: -4.0,
    },
    VoiceTraits {
        first: (Valve::Triode, 0.25),
        second: Some((Valve::Triode, 0.25)),
        gains: (0.5, 1.0),
        tone_db: -2.0,
    },
    VoiceTraits {
        first: (Valve::Pentode, 0.05),
        second: None,
        gains: (1.0, 1.0),
        tone_db: 3.0,
    },
    VoiceTraits {
        first: (Valve::Triode, 0.35),
        second: Some((Valve::Pentode, 0.05)),
        gains: (1.0, 2.0),
        tone_db: 0.0,
    },
    VoiceTraits {
        first: (Valve::Triode, 0.45),
        second: Some((Valve::Triode, 0.35)),
        gains: (2.0, 4.0),
        tone_db: -2.0,
    },
];

/// A first-order filter `c (1 + s z^-1) / (1 + p z^-1)` in transposed
/// direct form II: `s = -1` for the coupling high-pass, `s = 1` for the
/// low-pass.
#[derive(Clone, Copy, Debug)]
struct OnePole {
    gain: f32,
    pole: f32,
    sign: f32,
}

impl OnePole {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "coefficients are designed in f64 and stored in f32"
    )]
    fn new(high_pass: bool, corner_hz: f64, high_rate: f64) -> Self {
        let k = (PI * corner_hz / high_rate).tan();
        let (gain, sign) = if high_pass {
            (1.0 / (1.0 + k), -1.0)
        } else {
            (k / (1.0 + k), 1.0)
        };
        Self {
            gain: gain as f32,
            pole: ((k - 1.0) / (k + 1.0)) as f32,
            sign,
        }
    }

    fn process(self, memory: &mut f32, input: f32) -> f32 {
        let driven = self.gain * input;
        let output = flush_subnormal(driven + *memory);
        *memory = flush_subnormal(self.sign * driven - self.pole * output);
        output
    }
}

/// The constants of one rate.
#[derive(Clone, Copy, Debug)]
struct Fixed {
    coupling: OnePole,
    low_band: OnePole,
    valve_hf_k: f64,
    transformer_hf_k: f64,
    voices: [Voice; 6],
}

impl Fixed {
    fn new(rate: SampleRate) -> Self {
        let high_rate = 2.0 * f64::from(rate.hz());
        let voice_k = (PI * VOICE_TONE_HZ / high_rate).tan();
        Self {
            coupling: OnePole::new(true, COUPLING_HZ, high_rate),
            low_band: OnePole::new(false, TRANSFORMER_LOW_HZ, high_rate),
            valve_hf_k: (PI * VALVE_HF_HZ / high_rate).tan(),
            transformer_hf_k: (PI * TRANSFORMER_HF_HZ / high_rate).tan(),
            voices: VOICE_TRAITS.map(|traits| Voice {
                first: Curve::new(traits.first.0, traits.first.1),
                second: traits.second.map(|(valve, bias)| Curve::new(valve, bias)),
                first_gain: traits.gains.0,
                second_gain: traits.gains.1,
                tone: shelf_coefficients(ShelfKind::High, traits.tone_db, voice_k),
            }),
        }
    }
}

/// The values of one frame, shared by both sides.
#[derive(Clone, Copy, Debug)]
struct Controls {
    drive: f32,
    output: f32,
    triode: Curve,
    pentode: Curve,
    valve_hf: ShelfCoefficients,
    transformer_hf: ShelfCoefficients,
}

/// The signal state of one model copy on one side.
#[derive(Clone, Copy, Debug, Default)]
struct Slot {
    interstage: f32,
    output: f32,
    low: f32,
    tone: ShelfState,
}

impl Slot {
    /// Runs one high-rate sample through the model of `setting`.
    fn run(&mut self, setting: Setting, x: f32, controls: &Controls, fixed: &Fixed) -> f32 {
        let coupling = fixed.coupling;
        let driven = x * controls.drive;
        let shaped = match setting.model {
            PreampModelKind::Off => return x,
            PreampModelKind::DualValve => {
                let (first_gain, second_gain) = stage_gains(setting.hi_drive);
                let curve = |valve| match valve {
                    Valve::Triode => controls.triode,
                    Valve::Pentode => controls.pentode,
                };
                let first = curve(setting.stage_one).eval(first_gain * driven) / first_gain;
                let mut v = coupling.process(&mut self.interstage, first);
                if let Some(valve) = setting.stage_two {
                    v = curve(valve).eval(second_gain * v) / second_gain;
                }
                let v = coupling.process(&mut self.output, v);
                self.tone.process(v, controls.valve_hf)
            }
            PreampModelKind::TubeStage => {
                let voice = &fixed.voices[setting.voice];
                let first = voice.first.eval(voice.first_gain * driven) / voice.first_gain;
                let mut v = coupling.process(&mut self.interstage, first);
                if let Some(curve) = voice.second {
                    v = curve.eval(voice.second_gain * v) / voice.second_gain;
                }
                let toned = driven + self.tone.process(v - driven, voice.tone);
                coupling.process(&mut self.output, toned)
            }
            PreampModelKind::Transformer => {
                let low = fixed.low_band.process(&mut self.low, driven);
                let core = driven - low + 0.5 * (2.0 * low).tanh();
                let v = 2.0 * (0.5 * core).tanh();
                let v = coupling.process(&mut self.output, v);
                self.tone.process(v, controls.transformer_hf)
            }
        };
        shaped * controls.output
    }
}

/// The signal state of one side: the FIR histories and two model copies.
#[derive(Clone, Copy, Debug, Default)]
struct Side {
    input: [f32; RING],
    even: [f32; RING],
    odd: [f32; RING],
    slots: [Slot; 2],
}

/// What both sides of one frame share.
#[derive(Clone, Copy, Debug)]
struct Frame {
    cursor: usize,
    active: usize,
    setting: Blend<Setting>,
    switch: Blend<bool>,
    controls: Controls,
}

impl Side {
    /// Runs the model on one high-rate sample, with the model crossfade.
    fn model(&mut self, u: f32, frame: &Frame, fixed: &Fixed) -> f32 {
        let (old, new) = self.slots.split_at_mut(1);
        let (active, other) = if frame.active == 0 {
            (&mut old[0], &mut new[0])
        } else {
            (&mut new[0], &mut old[0])
        };
        match frame.setting {
            Blend::Settled(setting) => {
                flush_subnormal(active.run(setting, u, &frame.controls, fixed))
            }
            Blend::Fade { from, to, alpha } => {
                let old = f64::from(active.run(from, u, &frame.controls, fixed));
                let new = f64::from(other.run(to, u, &frame.controls, fixed));
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "audio samples use f32 precision"
                )]
                flush_subnormal((old + (new - old) * alpha) as f32)
            }
        }
    }

    /// Processes one base-rate sample.
    fn process(&mut self, x: f32, frame: &Frame, fixed: &Fixed) -> f32 {
        let cursor = frame.cursor;
        self.input[cursor] = x;
        let dry = self.input[(cursor + 1) & MASK];
        let mut sum = 0.0;
        for (j, &tap) in HALF_BAND.iter().enumerate() {
            sum += tap * self.input[(cursor + RING - j) & MASK];
        }
        let even = self.model(2.0 * sum, frame, fixed);
        let odd = self.model(self.input[(cursor + RING - 7) & MASK], frame, fixed);
        self.even[cursor] = even;
        let mut wet = 0.5 * self.odd[(cursor + RING - 8) & MASK];
        for (j, &tap) in HALF_BAND.iter().enumerate() {
            wet += tap * self.even[(cursor + RING - j) & MASK];
        }
        self.odd[cursor] = odd;
        frame
            .switch
            .mix(|on| if on { flush_subnormal(wet) } else { dry })
    }
}

/// The preamp model of one channel, mono or stereo. Stereo runs one stage
/// per side with linked controls.
#[derive(Debug)]
pub struct PreampModel {
    sides: [Side; 2],
    channels: usize,
    cursor: usize,
    fixed: Fixed,
    requested: Setting,
    in_on: bool,
    setting: Crossfade<Setting>,
    /// The `In` crossfade: true plays the model, false the delayed input.
    switch: Crossfade<bool>,
    /// The slot that holds the settled setting.
    active: usize,
    fading: bool,
    drive: Smoother,
    bias: Smoother,
    hf: Smoother,
    output: Smoother,
    controls: Controls,
}

impl PreampModel {
    /// The latency in base-rate frames, at both rates, for every model.
    pub const LATENCY: u32 = 15;

    /// A stage for `channels` sides (1 or 2; other values are clamped),
    /// settled at the parameter defaults.
    pub fn new(rate: SampleRate, channels: usize) -> Self {
        let fixed = Fixed::new(rate);
        let smoother = |id: usize| Smoother::new(PARAMS[id - 1].default, rate, PARAM_RAMP_MS);
        let mut model = Self {
            sides: [Side::default(); 2],
            channels: channels.clamp(1, 2),
            cursor: 0,
            fixed,
            requested: Setting::OFF,
            in_on: true,
            setting: Crossfade::with_ms(Setting::OFF, rate, PARAM_RAMP_MS),
            switch: Crossfade::with_ms(false, rate, PARAM_RAMP_MS),
            active: 0,
            fading: false,
            drive: smoother(3),
            bias: smoother(6),
            hf: smoother(9),
            output: smoother(10),
            controls: Controls {
                drive: 1.0,
                output: 1.0,
                triode: Curve::new(Valve::Triode, 0.0),
                pentode: Curve::new(Valve::Pentode, 0.0),
                valve_hf: shelf_coefficients(ShelfKind::High, 0.0, fixed.valve_hf_k),
                transformer_hf: shelf_coefficients(ShelfKind::High, 0.0, fixed.transformer_hf_k),
            },
        };
        model.controls = model.settled_controls();
        model
    }

    /// Sets parameter `id` (1 to 10). A value outside the range, a choice
    /// or toggle that is not a whole number, and an unknown ID are ignored.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "choices are checked whole numbers from 0 to 5"
    )]
    pub fn set_param(&mut self, id: u16, value: f32) {
        let Some(desc) = PARAMS.get(usize::from(id).wrapping_sub(1)) else {
            return;
        };
        let whole = matches!(desc.kind, ParamKind::Continuous) || value.fract() == 0.0;
        if !value.is_finite() || !(desc.min..=desc.max).contains(&value) || !whole {
            return;
        }
        let index = value as usize;
        let choose = |index| {
            if index == 0 {
                Valve::Triode
            } else {
                Valve::Pentode
            }
        };
        match id {
            1 => {
                if let Some(model) = PreampModelKind::from_code(index as u8) {
                    self.requested.model = model;
                }
            }
            2 => self.in_on = index == 1,
            3 => self.drive.set_target(value),
            4 => self.requested.stage_one = choose(index),
            5 => self.requested.stage_two = (index > 0).then(|| choose(index - 1)),
            6 => self.bias.set_target(value),
            7 => self.requested.hi_drive = index == 1,
            8 => self.requested.voice = index,
            9 => self.hf.set_target(value),
            10 => self.output.set_target(value),
            _ => {}
        }
        self.setting.set(self.requested.effective());
        self.switch
            .set(self.in_on && self.requested.model != PreampModelKind::Off);
    }

    fn curves(bias: f32) -> (Curve, Curve) {
        (
            Curve::new(Valve::Triode, valve_bias(Valve::Triode, bias)),
            Curve::new(Valve::Pentode, valve_bias(Valve::Pentode, bias)),
        )
    }

    fn hf_shelves(&self, hf_db: f32) -> (ShelfCoefficients, ShelfCoefficients) {
        (
            shelf_coefficients(ShelfKind::High, hf_db, self.fixed.valve_hf_k),
            shelf_coefficients(ShelfKind::High, hf_db, self.fixed.transformer_hf_k),
        )
    }

    fn settled_controls(&self) -> Controls {
        let (triode, pentode) = Self::curves(self.bias.value());
        let (valve_hf, transformer_hf) = self.hf_shelves(self.hf.value());
        Controls {
            drive: db_to_gain(self.drive.value()),
            output: db_to_gain(self.output.value()),
            triode,
            pentode,
            valve_hf,
            transformer_hf,
        }
    }

    /// Advances every ramp and crossfade by one frame.
    fn next_frame(&mut self) -> Frame {
        if !self.drive.is_settled() {
            self.controls.drive = db_to_gain(self.drive.tick());
        }
        if !self.bias.is_settled() {
            (self.controls.triode, self.controls.pentode) = Self::curves(self.bias.tick());
        }
        if !self.hf.is_settled() {
            let hf_db = self.hf.tick();
            (self.controls.valve_hf, self.controls.transformer_hf) = self.hf_shelves(hf_db);
        }
        if !self.output.is_settled() {
            self.controls.output = db_to_gain(self.output.tick());
        }
        let setting = self.setting.advance();
        match setting {
            Blend::Fade { .. } if !self.fading => {
                // A new fade: the incoming copy starts from silence.
                self.fading = true;
                for side in &mut self.sides {
                    side.slots[1 - self.active] = Slot::default();
                }
            }
            Blend::Settled(_) if self.fading => {
                self.fading = false;
                self.active = 1 - self.active;
            }
            _ => {}
        }
        Frame {
            cursor: self.cursor,
            active: self.active,
            setting,
            switch: self.switch.advance(),
            controls: self.controls,
        }
    }

    /// Processes a mono block in place.
    pub fn process_mono(&mut self, samples: &mut [f32]) {
        for sample in samples {
            let frame = self.next_frame();
            *sample = self.sides[0].process(*sample, &frame, &self.fixed);
            self.cursor = (self.cursor + 1) & MASK;
        }
    }

    /// Processes a stereo block in place. Both sides have the same length;
    /// the stage must be made with two channels.
    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        debug_assert_eq!(self.channels, 2);
        debug_assert_eq!(left.len(), right.len());
        for (left, right) in left.iter_mut().zip(right) {
            let frame = self.next_frame();
            *left = self.sides[0].process(*left, &frame, &self.fixed);
            *right = self.sides[1].process(*right, &frame, &self.fixed);
            self.cursor = (self.cursor + 1) & MASK;
        }
    }

    /// Clears the signal state and settles every ramp and crossfade on its
    /// target.
    pub fn reset(&mut self) {
        self.sides = [Side::default(); 2];
        self.cursor = 0;
        self.setting.settle();
        self.switch.settle();
        self.active = 0;
        self.fading = false;
        for smoother in [
            &mut self.drive,
            &mut self.bias,
            &mut self.hf,
            &mut self.output,
        ] {
            smoother.jump(smoother.target());
        }
        self.controls = self.settled_controls();
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "bounded test indices and test stimuli"
)]
mod tests {
    use super::*;

    const FRAMES_WARM_UP: usize = 8192;

    fn model(rate: SampleRate, channels: usize, params: &[(u16, f32)]) -> PreampModel {
        let mut model = PreampModel::new(rate, channels);
        for &(id, value) in params {
            model.set_param(id, value);
        }
        model.reset();
        model
    }

    fn sine(rate: SampleRate, frequency: f64, amplitude: f64, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|n| {
                (amplitude * (2.0 * PI * frequency * n as f64 / f64::from(rate.hz())).sin()) as f32
            })
            .collect()
    }

    fn amplitude(signal: &[f32], rate: SampleRate, frequency: f64) -> f64 {
        let (mut real, mut imaginary) = (0.0, 0.0);
        for (n, &value) in signal.iter().enumerate() {
            let angle = 2.0 * PI * frequency * n as f64 / f64::from(rate.hz());
            real += f64::from(value) * angle.cos();
            imaginary += f64::from(value) * angle.sin();
        }
        2.0 * real.hypot(imaginary) / signal.len() as f64
    }

    fn mono(model: &mut PreampModel, signal: &mut [f32]) {
        for block in signal.chunks_mut(512) {
            model.process_mono(block);
        }
    }

    /// The steady response to a sine: a 0.1 s window after the warm-up.
    fn response(rate: SampleRate, frequency: f64, level: f64, params: &[(u16, f32)]) -> Vec<f32> {
        let mut model = model(rate, 1, params);
        let window = rate.hz() as usize / 10;
        let mut signal = sine(rate, frequency, level, FRAMES_WARM_UP + window);
        mono(&mut model, &mut signal);
        signal.split_off(FRAMES_WARM_UP)
    }

    /// Every model and voice, with stage and hi-drive choices.
    fn settings() -> Vec<Vec<(u16, f32)>> {
        let mut all = vec![vec![(1, 0.0)]];
        for (one, two, hi) in [
            (0.0, 0.0, 0.0),
            (1.0, 0.0, 0.0),
            (0.0, 2.0, 1.0),
            (1.0, 1.0, 1.0),
        ] {
            all.push(vec![(1, 1.0), (4, one), (5, two), (7, hi)]);
        }
        for voice in 0..6 {
            all.push(vec![(1, 2.0), (8, voice as f32)]);
        }
        all.push(vec![(1, 3.0)]);
        all
    }

    /// The latency is 15 frames for every model; `In` off and `Off` are a
    /// bit-exact 15-frame delay.
    #[test]
    fn latency_is_15_frames_and_in_off_is_an_exact_delay() {
        for rate in SampleRate::ALL {
            for setting in settings() {
                let mut params = setting.clone();
                params.push((3, 0.0));
                let mut impulse = [0.0; 64];
                impulse[0] = 1e-4;
                model(rate, 1, &params).process_mono(&mut impulse);
                let peak = (0..64)
                    .max_by(|&a, &b| impulse[a].abs().total_cmp(&impulse[b].abs()))
                    .unwrap_or(0);
                assert_eq!(peak, PreampModel::LATENCY as usize, "{rate:?} {setting:?}");

                params.push((2, 0.0));
                let input = sine(rate, 997.0, 0.7, 256);
                let mut output = input.clone();
                model(rate, 1, &params).process_mono(&mut output);
                assert!(output[..15].iter().all(|&s| s.to_bits() == 0));
                for (out, inp) in output[15..].iter().zip(&input) {
                    assert_eq!(out.to_bits(), inp.to_bits(), "{rate:?} {setting:?}");
                }
            }
        }
    }

    /// At drive 0, output 0 and HF 0, small signals keep unity within
    /// ±0.5 dB from 50 Hz to 18 kHz (36 kHz at 96 kHz) in every model.
    #[test]
    fn small_signal_passband_is_unity_for_every_model() {
        for rate in SampleRate::ALL {
            let scale = f64::from(rate.hz()) / 48_000.0;
            for setting in settings().into_iter().skip(1) {
                let mut params = setting.clone();
                params.extend([(3, 0.0), (10, 0.0)]);
                for frequency in [50.0, 1000.0, 10_000.0, 18_000.0 * scale] {
                    let signal = response(rate, frequency, 1e-4, &params);
                    let gain_db = 20.0 * (amplitude(&signal, rate, frequency) / 1e-4).log10();
                    assert!(
                        gain_db.abs() < 0.5,
                        "{rate:?} {setting:?} {frequency} Hz: {gain_db} dB"
                    );
                }
            }
        }
    }

    /// A triode stage makes a larger 2nd than 3rd harmonic; a pentode the
    /// reverse.
    #[test]
    fn triode_is_even_and_pentode_is_odd() {
        for rate in SampleRate::ALL {
            for (stage_one, triode) in [(0.0, true), (1.0, false)] {
                let signal = response(rate, 1000.0, 0.25, &[(1, 1.0), (3, 20.0), (4, stage_one)]);
                let second = amplitude(&signal, rate, 2000.0);
                let third = amplitude(&signal, rate, 3000.0);
                assert_eq!(second > third, triode, "{rate:?}: H2 {second}, H3 {third}");
            }
        }
    }

    /// The largest output step during a model crossfade is within 1.25
    /// times the largest step of the two settled models.
    #[test]
    fn model_crossfade_has_no_step() {
        for rate in SampleRate::ALL {
            let frames = rate.hz() as usize / 5;
            let input = sine(rate, 100.0, 0.25, 2 * frames);
            let max_step = |signal: &[f32]| {
                signal
                    .windows(2)
                    .map(|pair| (pair[1] - pair[0]).abs())
                    .fold(0.0, f32::max)
            };
            let settled = |code: f32| {
                let mut output = input.clone();
                mono(&mut model(rate, 1, &[(1, code)]), &mut output);
                max_step(&output[frames..])
            };
            let bound = 1.25 * settled(1.0).max(settled(3.0));
            let mut fade = model(rate, 1, &[(1, 1.0)]);
            let mut output = input.clone();
            mono(&mut fade, &mut output[..frames]);
            fade.set_param(1, 3.0);
            mono(&mut fade, &mut output[frames..]);
            let step = max_step(&output[frames - 1..]);
            assert!(step <= bound, "{rate:?}: step {step}, bound {bound}");
        }
    }

    /// Stereo sides are independent, match a mono stage and share the
    /// ramps; a silent side stays silent.
    #[test]
    fn stereo_sides_are_independent_with_linked_ramps() {
        for rate in SampleRate::ALL {
            let params = [(1, 1.0), (3, 24.0), (5, 2.0), (9, 6.0), (10, -6.0)];
            let mut stereo = PreampModel::new(rate, 2);
            let mut single = PreampModel::new(rate, 1);
            for &(id, value) in &params {
                stereo.set_param(id, value);
                single.set_param(id, value);
            }
            let mut left = sine(rate, 1730.0, 0.5, 4096);
            let mut alone = left.clone();
            let mut right = vec![0.0; 4096];
            for (l, r) in left.chunks_mut(7).zip(right.chunks_mut(7)) {
                stereo.process_stereo(l, r);
            }
            mono(&mut single, &mut alone);
            assert!(
                left.iter()
                    .zip(&alone)
                    .all(|(a, b)| a.to_bits() == b.to_bits())
            );
            assert!(right.iter().all(|&s| s == 0.0));
            assert!(stereo.drive.is_settled() && stereo.output.is_settled());
        }
    }
}
