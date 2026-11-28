//! TPT state-variable EQ kernels. See `spec/dsp/eq.md` for the contract.

use std::f64::consts::{PI, SQRT_2};

use crate::curve::{Band as ResponseBand, Biquad, Response};
use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SUBNORMAL_FLOOR, SampleRate, Smoother,
    Unit, flush_subnormal,
};

pub(crate) const SHAPES: &[&str] = &["Bell", "Low shelf", "High shelf"];
/// The shapes of an `Eq12` band: the three band shapes, then two cuts.
const CUT_SHAPES: &[&str] = &["Bell", "Low shelf", "High shelf", "High-pass", "Low-pass"];
pub(crate) const DEFAULT_Q: f32 = 0.707;

macro_rules! band_params {
    ($shapes:expr; $(($band:literal, $freq_hz:literal)),+ $(,)?) => {
        &[$(
            ParamDesc::choice(
                $band * 16 + 1,
                concat!("band", $band, "_shape"),
                concat!("Band ", $band, " shape"),
                $shapes,
                0,
            ).in_group(concat!("Band ", $band), $band),
            ParamDesc::log(
                $band * 16 + 2,
                concat!("band", $band, "_freq_hz"),
                concat!("Band ", $band, " frequency"),
                Unit::Hz, 20.0, 20_000.0, $freq_hz,
            ).in_group(concat!("Band ", $band), $band),
            ParamDesc::linear(
                $band * 16 + 3,
                concat!("band", $band, "_gain_db"),
                concat!("Band ", $band, " gain"),
                Unit::Db, -18.0, 18.0, 0.0,
            ).in_group(concat!("Band ", $band), $band),
            ParamDesc::log(
                $band * 16 + 4,
                concat!("band", $band, "_q"),
                concat!("Band ", $band, " Q"),
                Unit::None, 0.1, 10.0, DEFAULT_Q,
            ).in_group(concat!("Band ", $band), $band),
            ParamDesc::toggle(
                $band * 16 + 5,
                concat!("band", $band, "_enabled"),
                concat!("Band ", $band, " enabled"),
                true,
            ).in_group(concat!("Band ", $band), $band),
        )+]
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    Bell,
    LowShelf,
    HighShelf,
    /// A second-order high-pass with the band's Q. It ignores the gain.
    HighPass,
    /// A second-order low-pass with the band's Q. It ignores the gain.
    LowPass,
}

impl Shape {
    /// The band shapes, in choice order.
    pub(crate) const ALL: [Self; 3] = [Self::Bell, Self::LowShelf, Self::HighShelf];
    /// The band shapes and the cuts, in `Eq12` choice order.
    const WITH_CUTS: [Self; 5] = [
        Self::Bell,
        Self::LowShelf,
        Self::HighShelf,
        Self::HighPass,
        Self::LowPass,
    ];

    const fn is_cut(self) -> bool {
        matches!(self, Self::HighPass | Self::LowPass)
    }

    pub(crate) fn from_param(value: f32) -> Self {
        match value {
            1.0 => Self::LowShelf,
            2.0 => Self::HighShelf,
            _ => Self::Bell,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Design {
    pub(crate) g: f64,
    pub(crate) k: f64,
    pub(crate) mix: [f64; 3],
}

impl Design {
    pub(crate) fn band(shape: Shape, tangent: f64, a: f64, sqrt_a: f64, q: f64) -> Self {
        match shape {
            Shape::Bell => {
                let k = 1.0 / (q * a);
                Self {
                    g: tangent,
                    k,
                    mix: [1.0, k * (a * a - 1.0), 0.0],
                }
            }
            Shape::LowShelf => {
                let k = 1.0 / q;
                Self {
                    g: tangent / sqrt_a,
                    k,
                    mix: [1.0, k * (a - 1.0), a * a - 1.0],
                }
            }
            Shape::HighShelf => {
                let k = 1.0 / q;
                Self {
                    g: tangent * sqrt_a,
                    k,
                    mix: [a * a, k * (1.0 - a) * a, 1.0 - a * a],
                }
            }
            Shape::HighPass => Self::hp_lp(tangent, 1.0 / q, 0.0),
            Shape::LowPass => Self::hp_lp(tangent, 1.0 / q, 1.0),
        }
    }

    pub(crate) fn hp_lp(tangent: f64, k: f64, low_pass_mix: f64) -> Self {
        let high_pass_mix = 1.0 - low_pass_mix;
        Self {
            g: tangent,
            k,
            mix: [high_pass_mix, -high_pass_mix * k, 2.0 * low_pass_mix - 1.0],
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Coefficients {
    a1: f64,
    a2: f64,
    a3: f64,
    mix: [f64; 3],
}

impl From<Design> for Coefficients {
    fn from(design: Design) -> Self {
        let a1 = 1.0 / (1.0 + design.g * (design.g + design.k));
        let a2 = design.g * a1;
        Self {
            a1,
            a2,
            a3: design.g * a2,
            mix: design.mix,
        }
    }
}

/// The exact transfer function of the realised `a1`, `a2`, `a3` and output
/// mix: the state-space form of [`FilterState::tick`].
impl From<Coefficients> for Biquad {
    fn from(c: Coefficients) -> Self {
        let m11 = 2.0 * c.a1 - 1.0;
        let m12 = -2.0 * c.a2;
        let m21 = 2.0 * c.a2;
        let m22 = 1.0 - 2.0 * c.a3;
        let b1 = 2.0 * c.a2;
        let b2 = 2.0 * c.a3;
        let c1 = c.mix[1] * c.a1 + c.mix[2] * c.a2;
        let c2 = -c.mix[1] * c.a2 + c.mix[2] * (1.0 - c.a3);
        let d = c.mix[0] + c.mix[1] * c.a2 + c.mix[2] * c.a3;
        let trace = m11 + m22;
        let determinant = m11 * m22 - m12 * m21;
        Self {
            b: [
                d,
                -d * trace + c1 * b1 + c2 * b2,
                d * determinant + c1 * (m12 * b2 - m22 * b1) + c2 * (m21 * b1 - m11 * b2),
            ],
            a: [1.0, -trace, determinant],
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FilterState {
    ic1: f64,
    ic2: f64,
}

impl FilterState {
    pub(crate) fn tick(&mut self, input: f64, coefficients: Coefficients) -> f64 {
        let v3 = input - self.ic2;
        let v1 = coefficients.a1 * self.ic1 + coefficients.a2 * v3;
        let v2 = self.ic2 + coefficients.a2 * self.ic1 + coefficients.a3 * v3;
        self.ic1 = flush_state(2.0 * v1 - self.ic1);
        self.ic2 = flush_state(2.0 * v2 - self.ic2);
        coefficients.mix[0] * input + coefficients.mix[1] * v1 + coefficients.mix[2] * v2
    }
}

pub(crate) fn flush_state(value: f64) -> f64 {
    if value.abs() < f64::from(SUBNORMAL_FLOOR) {
        0.0
    } else {
        value
    }
}

pub(crate) fn tangent(freq_hz: f32, rate_hz: f64) -> f64 {
    let frequency = f64::from(freq_hz).min(0.49 * rate_hz);
    (PI * frequency / rate_hz).tan()
}

/// The coefficient design interval of a moving design ramp, in frames.
const CONTROL_FRAMES: u32 = 16;

/// Steps a design countdown for a frame. `moving` is true when a design
/// smoother moved at the start of the frame; `settled` is true when all
/// design smoothers have settled after the frame's tick. Returns true when
/// the frame designs new coefficients: on a countdown of zero (the first
/// frame of a ramp, then every 16th frame) and on the final ramp frame.
fn control_tick(countdown: &mut u32, moving: bool, settled: bool) -> bool {
    if !moving {
        return false;
    }
    if *countdown == 0 || settled {
        *countdown = CONTROL_FRAMES - 1;
        true
    } else {
        *countdown -= 1;
        false
    }
}

/// One parametric band with `S` shapes: the first `S` of
/// [`Shape::WITH_CUTS`].
#[derive(Debug)]
struct Band<const S: usize> {
    rate_hz: f64,
    frequency: Smoother,
    gain: Smoother,
    q: Smoother,
    shape_mix: [Smoother; S],
    enabled: Smoother,
    coefficients: Coefficients,
    /// Frames to the next coefficient design while a design ramp runs.
    control_countdown: u32,
    state: [FilterState; 2],
}

impl<const S: usize> Band<S> {
    const SHAPES: [Shape; S] = {
        let mut shapes = [Shape::Bell; S];
        let mut index = 0;
        while index < S {
            shapes[index] = Shape::WITH_CUTS[index];
            index += 1;
        }
        shapes
    };

    /// The shape of choice `value`; Bell for a value that names none.
    #[allow(clippy::float_cmp, reason = "a choice value is a whole number")]
    fn shape(value: f32) -> Shape {
        Self::SHAPES
            .into_iter()
            .zip(0_u8..)
            .find_map(|(shape, index)| (f32::from(index) == value).then_some(shape))
            .unwrap_or(Shape::Bell)
    }

    fn new(rate: SampleRate, params: &[ParamDesc]) -> Self {
        let rate_hz = f64::from(rate.hz());
        let shape = Self::shape(params[0].default);
        let frequency = params[1].default;
        let gain = params[2].default;
        let q = params[3].default;
        let a = 10.0_f64.powf(f64::from(gain) / 40.0);
        Self {
            rate_hz,
            frequency: Smoother::new(frequency, rate, PARAM_RAMP_MS),
            gain: Smoother::new(gain, rate, PARAM_RAMP_MS),
            q: Smoother::new(q, rate, PARAM_RAMP_MS),
            shape_mix: Self::SHAPES.map(|candidate| {
                Smoother::new(
                    if candidate == shape { 1.0 } else { 0.0 },
                    rate,
                    PARAM_RAMP_MS,
                )
            }),
            enabled: Smoother::new(params[4].default, rate, PARAM_RAMP_MS),
            coefficients: Design::band(
                shape,
                tangent(frequency, rate_hz),
                a,
                a.sqrt(),
                f64::from(q),
            )
            .into(),
            control_countdown: 0,
            state: [FilterState::default(); 2],
        }
    }

    fn set_param(&mut self, id: u16, value: f32) {
        match id {
            1 => {
                let shape = Self::shape(value);
                for (mix, candidate) in self.shape_mix.iter_mut().zip(Self::SHAPES) {
                    mix.set_target(if shape == candidate { 1.0 } else { 0.0 });
                }
            }
            2 => self.frequency.set_target(value),
            3 => self.gain.set_target(value),
            4 => self.q.set_target(value),
            5 => {
                self.enabled.set_target(value);
                return;
            }
            _ => return,
        }
        // A design ramp starts or restarts: its first frame designs.
        self.control_countdown = 0;
    }

    fn update_coefficients(&mut self) {
        let weights = self
            .shape_mix
            .map(|mix| f64::from(mix.value().clamp(0.0, 1.0)));
        let total: f64 = weights.iter().sum();
        let tangent = tangent(self.frequency.value(), self.rate_hz);
        let a = 10.0_f64.powf(f64::from(self.gain.value()) / 40.0);
        let sqrt_a = a.sqrt();
        let q = f64::from(self.q.value());
        let mut design = Design {
            g: 0.0,
            k: 0.0,
            mix: [0.0; 3],
        };
        let mut cuts = false;
        for (shape, weight) in Self::SHAPES.into_iter().zip(weights) {
            if weight <= 0.0 {
                continue;
            }
            cuts |= shape.is_cut();
            let weight = weight / total;
            let component = Design::band(shape, tangent, a, sqrt_a, q);
            design.g += weight * component.g;
            design.k += weight * component.k;
            for (sum, value) in design.mix.iter_mut().zip(component.mix) {
                *sum += weight * value;
            }
        }
        // A zero-gain band is exactly dry, including during a shape change
        // between band shapes. A cut is not dry at 0 dB.
        if self.gain.value() == 0.0 && !cuts {
            design.mix = [1.0, 0.0, 0.0];
        }
        self.coefficients = design.into();
    }

    /// Advances every smoother one frame and designs coefficients on the
    /// control grid of [`control_tick`].
    fn advance(&mut self) {
        let moving = !self.design_is_settled();
        self.frequency.tick();
        self.gain.tick();
        self.q.tick();
        for mix in &mut self.shape_mix {
            mix.tick();
        }
        self.enabled.tick();
        let settled = self.design_is_settled();
        if control_tick(&mut self.control_countdown, moving, settled) {
            self.update_coefficients();
        }
    }

    /// True when no design smoother (shape, frequency, gain, Q) moves.
    fn design_is_settled(&self) -> bool {
        self.frequency.is_settled()
            && self.gain.is_settled()
            && self.q.is_settled()
            && self.shape_mix.iter().all(Smoother::is_settled)
    }

    /// True when no smoother of the band moves. A frame then changes
    /// neither the smoothed values nor the coefficients.
    fn is_settled(&self) -> bool {
        self.design_is_settled() && self.enabled.is_settled()
    }

    /// True when any cut shape (high-pass or low-pass) is active or moving.
    /// A cut is not dry at 0 dB.
    fn has_cut(&self) -> bool {
        Self::SHAPES
            .into_iter()
            .zip(&self.shape_mix)
            .any(|(shape, mix)| shape.is_cut() && (mix.value() > 0.0 || !mix.is_settled()))
    }

    /// True when the band output is exactly its flushed input: the enable
    /// weight is settled at zero, or the gain is settled at zero with no
    /// cut shape active or moving. The recurrence then does not run and the
    /// state stays zero.
    fn is_dry(&self) -> bool {
        (self.enabled.is_settled() && self.enabled.value() <= 0.0)
            || (self.gain.is_settled() && self.gain.value() == 0.0 && !self.has_cut())
    }

    /// Runs the band over one block, frame by frame as in the spec order.
    /// Bands are independent, so the series runs band after band. A settled
    /// band skips the smoother ticks and keeps its coefficients in locals.
    fn process_block(&mut self, channels: &mut [&mut [f32]]) {
        if !self.is_settled() {
            for frame in 0..channels[0].len() {
                self.advance();
                if self.is_dry() {
                    // The frame that makes the band dry clears its state.
                    self.state = [FilterState::default(); 2];
                    for channel in channels.iter_mut() {
                        channel[frame] = flush_subnormal(channel[frame]);
                    }
                    continue;
                }
                let enabled = f64::from(self.enabled.value().clamp(0.0, 1.0));
                for (state, channel) in self.state.iter_mut().zip(channels.iter_mut()) {
                    channel[frame] = band_sample(state, self.coefficients, enabled, channel[frame]);
                }
            }
            return;
        }
        if self.is_dry() {
            // A dry, settled band is skipped. Its state is already zero.
            for sample in channels.iter_mut().flat_map(|channel| channel.iter_mut()) {
                *sample = flush_subnormal(*sample);
            }
            return;
        }
        let coefficients = self.coefficients;
        let enabled = f64::from(self.enabled.value().clamp(0.0, 1.0));
        match channels {
            [left, right] => {
                let [mut l_state, mut r_state] = self.state;
                for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                    *l = band_sample(&mut l_state, coefficients, enabled, *l);
                    *r = band_sample(&mut r_state, coefficients, enabled, *r);
                }
                self.state = [l_state, r_state];
            }
            _ => {
                for (state, channel) in self.state.iter_mut().zip(channels.iter_mut()) {
                    let mut local = *state;
                    for sample in channel.iter_mut() {
                        *sample = band_sample(&mut local, coefficients, enabled, *sample);
                    }
                    *state = local;
                }
            }
        }
    }

    /// The settled response: the section mixed with the dry input by the
    /// enable weight, as in [`band_sample`].
    fn response(&self) -> ResponseBand {
        let enabled = f64::from(self.enabled.value().clamp(0.0, 1.0));
        ResponseBand {
            freq_hz: self.frequency.value(),
            sections: [Biquad::from(self.coefficients).wet(enabled), Biquad::UNITY],
        }
    }

    fn reset(&mut self) {
        self.state.fill(FilterState::default());
        self.control_countdown = 0;
        self.frequency.jump(self.frequency.target());
        self.gain.jump(self.gain.target());
        self.q.jump(self.q.target());
        self.enabled.jump(self.enabled.target());
        for mix in &mut self.shape_mix {
            mix.jump(mix.target());
        }
        self.update_coefficients();
    }
}

/// One band sample: the section output mixed with the dry input by the
/// enable weight, rounded to binary32 and flushed.
#[allow(
    clippy::cast_possible_truncation,
    reason = "audio is f32; recursive state stays f64"
)]
fn band_sample(
    state: &mut FilterState,
    coefficients: Coefficients,
    enabled: f64,
    input: f32,
) -> f32 {
    let dry = f64::from(input);
    let wet = state.tick(dry, coefficients);
    flush_subnormal((dry + enabled * (wet - dry)) as f32)
}

// Concrete types keep the closed catalogue small. All band counts share the
// same sample order and the same parameter handling.
macro_rules! equalizer {
    ($name:ident, $doc:literal, $count:literal, $shapes:literal, $params:expr, $numbered:literal) => {
        #[doc = $doc]
        #[derive(Debug)]
        pub struct $name {
            bands: [Band<$shapes>; $count],
        }

        impl $name {
            /// Adds every band, in series order, to a settled response.
            pub(crate) fn add_response(&self, response: &mut Response) {
                for band in &self.bands {
                    response.push(band.response());
                }
            }
        }

        impl Kernel for $name {
            const PARAMS: &'static [ParamDesc] = $params;

            fn latency(_rate: SampleRate) -> u32 {
                0
            }

            fn new(config: &KernelConfig) -> Self {
                Self {
                    bands: std::array::from_fn(|index| {
                        Band::new(config.rate(), &Self::PARAMS[index * 5..(index + 1) * 5])
                    }),
                }
            }

            fn set_param(&mut self, id: ParamId, value: f32) {
                let (index, local_id) = if $numbered {
                    let number = usize::from(id.0 / 16);
                    if number == 0 {
                        return;
                    }
                    (number - 1, id.0 % 16)
                } else {
                    (0, id.0)
                };
                if let Some(band) = self.bands.get_mut(index) {
                    band.set_param(local_id, value);
                }
            }

            fn process(&mut self, channels: &mut [&mut [f32]]) {
                for band in &mut self.bands {
                    band.process_block(channels);
                }
            }

            fn reset(&mut self) {
                for band in &mut self.bands {
                    band.reset();
                }
            }
        }
    };
}

equalizer!(
    EqBand,
    "One bell, low-shelf or high-shelf EQ band.",
    1,
    3,
    &[
        ParamDesc::choice(1, "shape", "Shape", SHAPES, 0),
        ParamDesc::log(2, "freq_hz", "Frequency", Unit::Hz, 20.0, 20_000.0, 1_000.0),
        ParamDesc::linear(3, "gain_db", "Gain", Unit::Db, -18.0, 18.0, 0.0),
        ParamDesc::log(4, "q", "Q", Unit::None, 0.1, 10.0, DEFAULT_Q),
        ParamDesc::toggle(5, "enabled", "Enabled", true),
    ],
    false
);

equalizer!(
    Eq4,
    "Four independent EQ bands in series, in band-number order.",
    4,
    3,
    band_params![SHAPES; (1, 120.0), (2, 480.0), (3, 2_000.0), (4, 8_500.0)],
    true
);

equalizer!(
    Eq8,
    "Eight independent EQ bands in series, in band-number order.",
    8,
    3,
    band_params![
        SHAPES;
        (1, 60.0),
        (2, 120.0),
        (3, 250.0),
        (4, 500.0),
        (5, 1_000.0),
        (6, 2_000.0),
        (7, 4_000.0),
        (8, 8_000.0),
    ],
    true
);

equalizer!(
    Eq12,
    "Twelve independent EQ bands in series, in band-number order. Each band \
     is a bell, a shelf, or a 12 dB/oct high-pass or low-pass.",
    12,
    5,
    band_params![
        CUT_SHAPES;
        (1, 40.0),
        (2, 63.0),
        (3, 100.0),
        (4, 160.0),
        (5, 250.0),
        (6, 400.0),
        (7, 630.0),
        (8, 1_000.0),
        (9, 1_600.0),
        (10, 2_500.0),
        (11, 4_000.0),
        (12, 8_000.0),
    ],
    true
);

/// A Butterworth high-pass or low-pass filter, with 12 or 24 dB/octave slope.
#[derive(Debug)]
pub struct HpLp {
    rate_hz: f64,
    frequency: Smoother,
    low_pass_mix: Smoother,
    fourth_order_mix: Smoother,
    coefficients: [Coefficients; 2],
    /// Frames to the next coefficient design while a ramp runs.
    control_countdown: u32,
    state: [[FilterState; 2]; 2],
}

impl HpLp {
    /// Adds the settled response: the first section, then the second mixed
    /// in by the order weight, as in `process`.
    pub(crate) fn add_response(&self, response: &mut Response) {
        let fourth_order = f64::from(self.fourth_order_mix.value().clamp(0.0, 1.0));
        response.push(ResponseBand {
            freq_hz: self.frequency.value(),
            sections: [
                Biquad::from(self.coefficients[0]),
                Biquad::from(self.coefficients[1]).wet(fourth_order),
            ],
        });
    }

    fn update_coefficients(&mut self) {
        let g = tangent(self.frequency.value(), self.rate_hz);
        let low_pass = f64::from(self.low_pass_mix.value().clamp(0.0, 1.0));
        let fourth_order = f64::from(self.fourth_order_mix.value().clamp(0.0, 1.0));
        let first_k = SQRT_2 + fourth_order * (2.0 * (PI / 8.0).cos() - SQRT_2);
        self.coefficients = [
            Design::hp_lp(g, first_k, low_pass).into(),
            Design::hp_lp(g, 2.0 * (3.0 * PI / 8.0).cos(), low_pass).into(),
        ];
    }

    /// True when no smoother moves. Every `HpLp` smoother is a design smoother.
    fn is_settled(&self) -> bool {
        self.frequency.is_settled()
            && self.low_pass_mix.is_settled()
            && self.fourth_order_mix.is_settled()
    }

    /// True when the order weight is settled at zero (12 dB/oct). The
    /// second section is then silent: it does not run and its state stays
    /// zero, so a later order ramp starts it from zero.
    fn second_is_off(&self) -> bool {
        self.fourth_order_mix.is_settled() && self.fourth_order_mix.value() <= 0.0
    }
}

impl Kernel for HpLp {
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::choice(1, "mode", "Mode", &["High-pass", "Low-pass"], 0),
        ParamDesc::choice(2, "slope", "Slope", &["12 dB/oct", "24 dB/oct"], 0),
        ParamDesc::log(3, "freq_hz", "Frequency", Unit::Hz, 10.0, 20_000.0, 80.0),
    ];

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let rate_hz = f64::from(rate.hz());
        let low_pass = Self::PARAMS[0].default;
        let fourth_order = Self::PARAMS[1].default;
        let frequency = Self::PARAMS[2].default;
        let g = tangent(frequency, rate_hz);
        let first_k = SQRT_2 + f64::from(fourth_order) * (2.0 * (PI / 8.0).cos() - SQRT_2);
        Self {
            rate_hz,
            frequency: Smoother::new(frequency, rate, PARAM_RAMP_MS),
            low_pass_mix: Smoother::new(low_pass, rate, PARAM_RAMP_MS),
            fourth_order_mix: Smoother::new(fourth_order, rate, PARAM_RAMP_MS),
            coefficients: [
                Design::hp_lp(g, first_k, f64::from(low_pass)).into(),
                Design::hp_lp(g, 2.0 * (3.0 * PI / 8.0).cos(), f64::from(low_pass)).into(),
            ],
            control_countdown: 0,
            state: [[FilterState::default(); 2]; 2],
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.low_pass_mix.set_target(value),
            2 => self.fourth_order_mix.set_target(value),
            3 => self.frequency.set_target(value),
            _ => return,
        }
        // A ramp starts or restarts: its first frame designs.
        self.control_countdown = 0;
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; recursive state stays f64"
    )]
    fn process(&mut self, channels: &mut [&mut [f32]]) {
        if self.is_settled() {
            // No frame of this block moves a smoother or the coefficients.
            let [first_c, second_c] = self.coefficients;
            if self.second_is_off() {
                // 12 dB/oct: only the first section runs. The second
                // section's state is already zero.
                let sample = |state: &mut FilterState, input: f32| {
                    flush_subnormal(state.tick(f64::from(input), first_c) as f32)
                };
                let [left_state, right_state] = &mut self.state[0];
                match channels {
                    // One loop for both channels lets their recursions overlap.
                    [left, right] => {
                        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                            *l = sample(left_state, *l);
                            *r = sample(right_state, *r);
                        }
                    }
                    _ => {
                        for (state, channel) in [left_state, right_state].into_iter().zip(channels)
                        {
                            for value in channel.iter_mut() {
                                *value = sample(state, *value);
                            }
                        }
                    }
                }
                return;
            }
            let fourth_order = f64::from(self.fourth_order_mix.value().clamp(0.0, 1.0));
            let sample = |state: &mut [FilterState; 2], input: f32| {
                let first = state[0].tick(f64::from(input), first_c);
                let second = state[1].tick(first, second_c);
                flush_subnormal((first + fourth_order * (second - first)) as f32)
            };
            match channels {
                [left, right] => {
                    let [mut l_state, mut r_state] = [
                        [self.state[0][0], self.state[1][0]],
                        [self.state[0][1], self.state[1][1]],
                    ];
                    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                        *l = sample(&mut l_state, *l);
                        *r = sample(&mut r_state, *r);
                    }
                    self.state = [[l_state[0], r_state[0]], [l_state[1], r_state[1]]];
                }
                _ => {
                    for (index, channel) in channels.iter_mut().enumerate() {
                        let mut local = [self.state[0][index], self.state[1][index]];
                        for value in channel.iter_mut() {
                            *value = sample(&mut local, *value);
                        }
                        [self.state[0][index], self.state[1][index]] = local;
                    }
                }
            }
            return;
        }
        for frame in 0..channels[0].len() {
            let moving = !self.is_settled();
            self.frequency.tick();
            self.low_pass_mix.tick();
            let fourth_order = f64::from(self.fourth_order_mix.tick().clamp(0.0, 1.0));
            let settled = self.is_settled();
            if control_tick(&mut self.control_countdown, moving, settled) {
                self.update_coefficients();
            }
            let second_off = self.second_is_off();
            if second_off {
                // The frame that settles the order at 12 dB/oct clears the
                // second section.
                self.state[1] = [FilterState::default(); 2];
            }
            for (index, channel) in channels.iter_mut().enumerate() {
                let first =
                    self.state[0][index].tick(f64::from(channel[frame]), self.coefficients[0]);
                let output = if second_off {
                    first
                } else {
                    let second = self.state[1][index].tick(first, self.coefficients[1]);
                    first + fourth_order * (second - first)
                };
                channel[frame] = flush_subnormal(output as f32);
            }
        }
    }

    fn reset(&mut self) {
        self.state.fill([FilterState::default(); 2]);
        self.control_countdown = 0;
        self.frequency.jump(self.frequency.target());
        self.low_pass_mix.jump(self.low_pass_mix.target());
        self.fourth_order_mix.jump(self.fourth_order_mix.target());
        self.update_coefficients();
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "test stimuli have small indices and some checks require exact output"
)]
mod tests {
    use super::*;
    use crate::{FxKind, MAX_BLOCK_FRAMES, Width, kernel::testing::assert_passes_through};

    fn config(rate: SampleRate, width: Width) -> KernelConfig {
        KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid test config")
    }

    /// The settled response of `kind` at `frequency`, from the realised
    /// coefficients, in dB.
    fn response_db(kind: FxKind, params: &[(u16, f32)], rate: SampleRate, frequency: f64) -> f64 {
        let response = Response::new(kind, params.iter().map(|&(id, v)| (ParamId(id), v)), rate)
            .expect("a filter kind");
        f64::from(response.db(frequency as f32))
    }

    fn polynomial_response_db(
        numerator: [f64; 3],
        denominator: [f64; 3],
        rate: SampleRate,
        frequency: f64,
    ) -> f64 {
        let omega = 2.0 * PI * frequency / f64::from(rate.hz());
        let magnitude = |coefficients: [f64; 3]| {
            let real = coefficients[0]
                + coefficients[1] * omega.cos()
                + coefficients[2] * (2.0 * omega).cos();
            let imaginary = -coefficients[1] * omega.sin() - coefficients[2] * (2.0 * omega).sin();
            real.hypot(imaginary)
        };
        20.0 * (magnitude(numerator) / magnitude(denominator)).log10()
    }

    // Independent RBJ Cookbook formulas, with alpha = sin(omega)/(2 Q).
    fn rbj_response_db(
        shape: Shape,
        rate: SampleRate,
        center: f64,
        gain: f64,
        q: f64,
        frequency: f64,
    ) -> f64 {
        let omega = 2.0 * PI * center / f64::from(rate.hz());
        let a = 10.0_f64.powf(gain / 40.0);
        let cosine = omega.cos();
        let alpha = omega.sin() / (2.0 * q);
        let beta = 2.0 * a.sqrt() * alpha;
        let (b, denominator) = match shape {
            Shape::Bell => (
                [1.0 + alpha * a, -2.0 * cosine, 1.0 - alpha * a],
                [1.0 + alpha / a, -2.0 * cosine, 1.0 - alpha / a],
            ),
            Shape::LowShelf => (
                [
                    a * ((a + 1.0) - (a - 1.0) * cosine + beta),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cosine),
                    a * ((a + 1.0) - (a - 1.0) * cosine - beta),
                ],
                [
                    (a + 1.0) + (a - 1.0) * cosine + beta,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cosine),
                    (a + 1.0) + (a - 1.0) * cosine - beta,
                ],
            ),
            Shape::HighShelf => (
                [
                    a * ((a + 1.0) + (a - 1.0) * cosine + beta),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cosine),
                    a * ((a + 1.0) + (a - 1.0) * cosine - beta),
                ],
                [
                    (a + 1.0) - (a - 1.0) * cosine + beta,
                    2.0 * ((a - 1.0) - (a + 1.0) * cosine),
                    (a + 1.0) - (a - 1.0) * cosine - beta,
                ],
            ),
            Shape::HighPass | Shape::LowPass => unreachable!("the RBJ cases are the band shapes"),
        };
        polynomial_response_db(b, denominator, rate, frequency)
    }

    #[test]
    fn eq_band_matches_rbj_at_named_frequencies() {
        for rate in SampleRate::ALL {
            for (shape_index, shape) in Shape::ALL.into_iter().enumerate() {
                for center in [20.0_f32, 60.0, 1_000.0, 16_000.0, 20_000.0] {
                    for gain in [-18.0_f32, -6.0, 6.0, 18.0] {
                        for q in [0.1_f32, DEFAULT_Q, 10.0] {
                            let params = [(1, shape_index as f32), (2, center), (3, gain), (4, q)];
                            for frequency in [
                                10.0,
                                20.0,
                                40.0,
                                100.0,
                                500.0,
                                1_000.0,
                                4_000.0,
                                10_000.0,
                                20_000.0,
                                f64::from(center),
                            ] {
                                let realised =
                                    response_db(FxKind::EqBand, &params, rate, frequency);
                                let target = rbj_response_db(
                                    shape,
                                    rate,
                                    f64::from(center),
                                    f64::from(gain),
                                    f64::from(q),
                                    frequency,
                                );
                                assert!(
                                    (realised - target).abs() < 0.05,
                                    "{rate:?} {shape:?} fc={center} gain={gain} Q={q} f={frequency}: {realised} vs {target}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    fn sine_gain_db<K: Kernel>(
        kernel: &mut K,
        rate: SampleRate,
        frequency: f64,
        warm_seconds: usize,
    ) -> f64 {
        let frames = rate.hz() as usize;
        let input: Vec<f32> = (0..frames * (warm_seconds + 1))
            .map(|frame| {
                (0.1 * (2.0 * PI * frequency * frame as f64 / f64::from(rate.hz())).sin()) as f32
            })
            .collect();
        let mut output = input.clone();
        for block in output.chunks_mut(MAX_BLOCK_FRAMES) {
            kernel.process(&mut [block]);
        }
        let power = |samples: &[f32]| {
            samples
                .iter()
                .map(|sample| f64::from(*sample).powi(2))
                .sum::<f64>()
        };
        10.0 * (power(&output[frames * warm_seconds..]) / power(&input[frames * warm_seconds..]))
            .log10()
    }

    #[test]
    fn eq_band_rendered_sines_match_rbj_including_low_frequency_high_q() {
        for rate in SampleRate::ALL {
            for (shape, center, gain, q, warm) in [
                (0.0, 20.0, 18.0, 10.0, 8),
                (0.0, 1_000.0, 12.0, DEFAULT_Q, 1),
                (1.0, 1_000.0, 12.0, DEFAULT_Q, 1),
                (2.0, 1_000.0, -12.0, DEFAULT_Q, 1),
            ] {
                let mut eq = EqBand::new(&config(rate, Width::Mono));
                eq.set_param(ParamId(1), shape);
                eq.set_param(ParamId(2), center);
                eq.set_param(ParamId(3), gain);
                eq.set_param(ParamId(4), q);
                eq.reset();
                let measured = sine_gain_db(&mut eq, rate, f64::from(center), warm);
                let expected = if shape == 0.0 { gain } else { gain / 2.0 };
                assert!(
                    (measured - f64::from(expected)).abs() < 0.05,
                    "{rate:?} shape={shape} fc={center}: {measured} vs {expected}"
                );
            }
        }
    }

    #[test]
    fn eq_hp_lp_butterworth_corner_and_stopband_octave() {
        for rate in SampleRate::ALL {
            for mode in [0.0, 1.0] {
                for slope in [0.0, 1.0] {
                    for center in [10.0_f32, 100.0, 1_000.0, 20_000.0] {
                        let params = [(1, mode), (2, slope), (3, center)];
                        let realised =
                            |frequency| response_db(FxKind::HpLp, &params, rate, frequency);
                        assert!(
                            (realised(f64::from(center)) + 10.0 * 2.0_f64.log10()).abs() < 0.05
                        );
                        let stopband = if mode == 0.0 {
                            f64::from(center) / 2.0
                        } else {
                            (2.0 * f64::from(center)).min(0.45 * f64::from(rate.hz()))
                        };
                        let ratio = (PI * stopband / f64::from(rate.hz())).tan()
                            / (PI * f64::from(center) / f64::from(rate.hz())).tan();
                        let ratio = if mode == 0.0 { 1.0 / ratio } else { ratio };
                        let order = if slope == 0.0 { 4 } else { 8 };
                        let target = -10.0 * (1.0 + ratio.powi(order)).log10();
                        assert!(
                            (realised(stopband) - target).abs() < 0.05,
                            "{rate:?} mode={mode} slope={slope} fc={center}"
                        );
                    }
                    let mut filter = HpLp::new(&config(rate, Width::Mono));
                    filter.set_param(ParamId(1), mode);
                    filter.set_param(ParamId(2), slope);
                    filter.set_param(ParamId(3), 1_000.0);
                    filter.reset();
                    assert!(
                        (sine_gain_db(&mut filter, rate, 1_000.0, 1) + 10.0 * 2.0_f64.log10())
                            .abs()
                            < 0.05
                    );
                }
            }
        }
    }

    fn assert_descriptor_defaults<K: Kernel>() {
        for rate in SampleRate::ALL {
            let cfg = config(rate, Width::Mono);
            let mut fresh = K::new(&cfg);
            let mut explicit = K::new(&cfg);
            for param in K::PARAMS {
                explicit.set_param(param.id, param.default);
            }
            explicit.reset();
            for probe_gain in [false, true] {
                if probe_gain {
                    // Nonzero gains expose the default frequency, Q and shape
                    // of bands that were initially flat.
                    for param in K::PARAMS
                        .iter()
                        .filter(|param| param.key.ends_with("gain_db"))
                    {
                        let gain = (param.default + 6.0).min(param.max);
                        fresh.set_param(param.id, gain);
                        explicit.set_param(param.id, gain);
                    }
                }
                let mut input: [f32; 1024] = std::array::from_fn(|n| 0.2 * (n as f32 * 0.07).sin());
                let mut expected = input;
                fresh.process(&mut [&mut input]);
                explicit.process(&mut [&mut expected]);
                assert_eq!(input, expected);
            }
        }
    }

    #[test]
    fn eq_creation_matches_descriptor_defaults_and_reset() {
        assert_descriptor_defaults::<EqBand>();
        assert_descriptor_defaults::<Eq4>();
        assert_descriptor_defaults::<Eq8>();
        assert_descriptor_defaults::<Eq12>();
        assert_descriptor_defaults::<HpLp>();
    }

    #[test]
    fn eq_flat_bands_are_transparent_at_both_rates_and_widths() {
        assert_passes_through::<EqBand>();
        assert_passes_through::<Eq4>();
        assert_passes_through::<Eq8>();
        assert_passes_through::<Eq12>();
        for rate in SampleRate::ALL {
            let mut eq = Eq4::new(&config(rate, Width::Mono));
            for number in 1..=4 {
                eq.set_param(
                    ParamId(number * 16 + 1),
                    if number % 2 == 0 { 1.0 } else { 2.0 },
                );
                eq.set_param(ParamId(number * 16 + 2), 20.0);
                eq.set_param(ParamId(number * 16 + 4), 10.0);
            }
            let input: Vec<f32> = (0..4096).map(|n| (n as f32 * 0.1).sin()).collect();
            let mut output = input.clone();
            for block in output.chunks_mut(173) {
                eq.process(&mut [block]);
            }
            assert_eq!(output, input);
        }
    }

    #[test]
    fn eq_numbered_bands_match_a_series_of_single_bands() {
        for rate in SampleRate::ALL {
            let cfg = config(rate, Width::Mono);
            let mut eq4 = Eq4::new(&cfg);
            let mut eq8 = Eq8::new(&cfg);
            let mut singles: [EqBand; 8] = std::array::from_fn(|_| EqBand::new(&cfg));
            for (index, band) in singles.iter_mut().enumerate() {
                let number = u16::try_from(index + 1).expect("eight bands");
                for (local_id, value) in [
                    (1, (index % 3) as f32),
                    (
                        2,
                        60.0 * 2.0_f32.powi(i32::try_from(index).expect("eight bands")),
                    ),
                    (3, if index % 2 == 0 { 6.0 } else { -6.0 }),
                    (4, 1.5),
                ] {
                    band.set_param(ParamId(local_id), value);
                    eq8.set_param(ParamId(number * 16 + local_id), value);
                    if index < 4 {
                        eq4.set_param(ParamId(number * 16 + local_id), value);
                    }
                }
                band.reset();
            }
            eq4.reset();
            eq8.reset();
            let input: Vec<f32> = (0..512).map(|n| if n == 0 { 0.5 } else { 0.0 }).collect();
            let mut expected = input.clone();
            let mut actual4 = input.clone();
            let mut actual8 = input.clone();
            for (index, band) in singles.iter_mut().enumerate() {
                band.process(&mut [&mut expected]);
                if index == 3 {
                    eq4.process(&mut [&mut actual4]);
                    assert_eq!(actual4, expected);
                }
            }
            eq8.process(&mut [&mut actual8]);
            assert_eq!(actual8, expected);
        }
    }

    /// The bell and shelf bands of `Eq12` are the bands of `EqBand`, and
    /// its numbering follows `Eq4` and `Eq8`: twelve bands in series give
    /// the samples of twelve single bands in series.
    #[test]
    fn eq12_bands_match_a_series_of_single_bands() {
        for rate in SampleRate::ALL {
            let cfg = config(rate, Width::Mono);
            let mut eq12 = Eq12::new(&cfg);
            let mut singles: [EqBand; 12] = std::array::from_fn(|_| EqBand::new(&cfg));
            for (number, band) in (1_u16..).zip(&mut singles) {
                let index = f32::from(number - 1);
                for (local_id, value) in [
                    (1, index % 3.0),
                    (2, 40.0 * 2.0_f32.powf(0.75 * index)),
                    (3, if number % 2 == 0 { -6.0 } else { 6.0 }),
                    (4, 1.5),
                ] {
                    band.set_param(ParamId(local_id), value);
                    eq12.set_param(ParamId(number * 16 + local_id), value);
                }
                band.reset();
            }
            eq12.reset();
            let input: Vec<f32> = (0..512).map(|n| if n == 0 { 0.5 } else { 0.0 }).collect();
            let mut expected = input.clone();
            for band in &mut singles {
                band.process(&mut [&mut expected]);
            }
            let mut actual = input;
            eq12.process(&mut [&mut actual]);
            assert_eq!(actual, expected, "{rate:?}");
        }
    }

    /// The cut shapes of `Eq12`: a second-order high-pass or low-pass at
    /// the band frequency with gain `Q` at the corner (-3 dB at Q
    /// 1/sqrt 2, the `HpLp` Butterworth), 12 dB per octave beyond it. They
    /// ignore the gain and cut at 0 dB.
    #[test]
    fn eq12_cuts_are_second_order_filters_with_the_band_q() {
        let butterworth = std::f32::consts::FRAC_1_SQRT_2;
        for rate in SampleRate::ALL {
            for (shape, mode) in [(3.0, 0.0), (4.0, 1.0)] {
                for gain in [0.0, 12.0] {
                    let cut = [(17, shape), (18, 1_000.0), (19, gain), (20, butterworth)];
                    let reference = [(1, mode), (2, 0.0), (3, 1_000.0)];
                    for frequency in [250.0, 1_000.0, 4_000.0] {
                        let ours = response_db(FxKind::Eq12, &cut, rate, frequency);
                        let theirs = response_db(FxKind::HpLp, &reference, rate, frequency);
                        assert!((ours - theirs).abs() < 1e-3, "{rate:?} {shape} {frequency}");
                    }
                    let corner = response_db(FxKind::Eq12, &cut, rate, 1_000.0);
                    assert!((corner + 3.0103).abs() < 0.01, "{rate:?} {corner}");
                }
                let resonant = [(17, shape), (18, 1_000.0), (20, 2.0)];
                let peak = response_db(FxKind::Eq12, &resonant, rate, 1_000.0);
                assert!((peak - 6.0206).abs() < 0.01, "{rate:?} {peak}");
                let stop = if shape == 3.0 { 125.0 } else { 8_000.0 };
                let octaves = response_db(FxKind::Eq12, &resonant, rate, stop);
                assert!(
                    octaves < -30.0,
                    "{rate:?} {shape}: {octaves} dB three octaves out"
                );
            }
        }
    }

    fn partitioned_render<K: Kernel>(
        rate: SampleRate,
        numbered: bool,
        block_size: usize,
    ) -> Vec<f32> {
        let mut kernel = K::new(&config(rate, Width::Stereo));
        let mut mono_kernel = K::new(&config(rate, Width::Mono));
        let input: Vec<f32> = (0..4096).map(|n| 0.2 * (n as f32 * 0.07).sin()).collect();
        let mut mono = input.clone();
        let mut left = input.clone();
        let mut right = vec![0.0; input.len()];
        let changes = if numbered {
            [(17, 2.0), (18, 60.0), (19, 12.0), (20, 3.0), (21, 0.0)]
        } else {
            [(1, 2.0), (2, 60.0), (3, 12.0), (4, 3.0), (5, 0.0)]
        };
        for (id, value) in changes {
            kernel.set_param(ParamId(id), value);
            mono_kernel.set_param(ParamId(id), value);
        }
        kernel.set_param(ParamId(u16::MAX), 0.0);
        mono_kernel.set_param(ParamId(u16::MAX), 0.0);
        for ((l, r), m) in left
            .chunks_mut(block_size)
            .zip(right.chunks_mut(block_size))
            .zip(mono.chunks_mut(block_size))
        {
            kernel.process(&mut [l, r]);
            mono_kernel.process(&mut [m]);
        }
        assert_eq!(mono, left);
        assert!(right.iter().all(|sample| *sample == 0.0));
        assert!(
            left.iter()
                .all(|sample| sample.is_finite() && sample.abs() < 128.0)
        );
        let ramp_frames = rate.hz() as usize / 50;
        assert_eq!(&left[ramp_frames..], &input[ramp_frames..]);
        left
    }

    #[test]
    fn eq_parameter_morph_and_enable_are_block_independent_and_stereo_independent() {
        for rate in SampleRate::ALL {
            for size in [19, 127, MAX_BLOCK_FRAMES] {
                assert_eq!(
                    partitioned_render::<EqBand>(rate, false, 1),
                    partitioned_render::<EqBand>(rate, false, size)
                );
                assert_eq!(
                    partitioned_render::<Eq4>(rate, true, 1),
                    partitioned_render::<Eq4>(rate, true, size)
                );
                assert_eq!(
                    partitioned_render::<Eq8>(rate, true, 1),
                    partitioned_render::<Eq8>(rate, true, size)
                );
                assert_eq!(
                    partitioned_render::<Eq12>(rate, true, 1),
                    partitioned_render::<Eq12>(rate, true, size)
                );
            }
        }
    }

    #[test]
    fn eq_hp_lp_morph_is_block_independent_and_reset_keeps_targets() {
        for rate in SampleRate::ALL {
            let cfg = config(rate, Width::Stereo);
            let render = |size| {
                let mut filter = HpLp::new(&cfg);
                let mut mono_filter = HpLp::new(&config(rate, Width::Mono));
                for (id, value) in [(1, 1.0), (2, 1.0), (3, 10.0)] {
                    filter.set_param(ParamId(id), value);
                    mono_filter.set_param(ParamId(id), value);
                }
                let mut left: Vec<f32> = (0..4096).map(|n| 0.2 * (n as f32 * 0.07).sin()).collect();
                let mut mono = left.clone();
                let mut right = vec![0.0; left.len()];
                for ((l, r), m) in left
                    .chunks_mut(size)
                    .zip(right.chunks_mut(size))
                    .zip(mono.chunks_mut(size))
                {
                    filter.process(&mut [l, r]);
                    mono_filter.process(&mut [m]);
                }
                assert_eq!(mono, left);
                assert!(right.iter().all(|sample| *sample == 0.0));
                assert!(
                    left.iter()
                        .all(|sample| sample.is_finite() && sample.abs() < 4.0)
                );
                assert!(
                    filter
                        .state
                        .iter()
                        .flatten()
                        .all(|state| state.ic1.is_finite() && state.ic2.is_finite())
                );
                filter.reset();
                assert!(filter.frequency.is_settled());
                assert_eq!(filter.frequency.value(), 10.0);
                assert_eq!(filter.low_pass_mix.value(), 1.0);
                assert_eq!(filter.fourth_order_mix.value(), 1.0);
                assert!(
                    filter
                        .state
                        .iter()
                        .flatten()
                        .all(|state| state.ic1 == 0.0 && state.ic2 == 0.0)
                );
                left
            };
            for size in [19, 127, MAX_BLOCK_FRAMES] {
                assert_eq!(render(1), render(size));
            }
        }
    }

    /// Renders a stereo kernel with parameter events at exact frame
    /// offsets. Blocks are at most `block` frames and also end at events.
    fn render_events<K: Kernel>(
        rate: SampleRate,
        events: &[(usize, u16, f32)],
        frames: usize,
        block: usize,
    ) -> (K, [Vec<f32>; 2]) {
        let mut kernel = K::new(&config(rate, Width::Stereo));
        let mut left: Vec<f32> = (0..frames).map(|n| 0.2 * (n as f32 * 0.07).sin()).collect();
        let mut right: Vec<f32> = (0..frames)
            .map(|n| 0.3 * (n as f32 * 0.031).cos())
            .collect();
        let mut pending = events.iter().peekable();
        let mut start = 0;
        while start < frames {
            while let Some(&&(_, id, value)) = pending.peek().filter(|event| event.0 == start) {
                kernel.set_param(ParamId(id), value);
                pending.next();
            }
            let next_event = pending.peek().map_or(frames, |event| event.0);
            let end = (start + block).min(next_event);
            kernel.process(&mut [&mut left[start..end], &mut right[start..end]]);
            start = end;
        }
        (kernel, [left, right])
    }

    /// Ramps design coefficients on the 16-frame grid, the dry-band state
    /// clear and the 12 dB/oct second-section clear all happen at frame
    /// offsets, not at block edges.
    #[test]
    fn eq_events_at_any_frame_offset_are_block_independent() {
        for rate in SampleRate::ALL {
            let n = rate.hz() as usize / 50;
            // Gain up, disable, enable after the band is dry, a frequency
            // retarget mid-ramp, gain to 0 dB, then back up.
            let band = [
                (0, 3, 12.0),
                (5, 2, 3_000.0),
                (n / 3, 5, 0.0),
                (n / 3 + n + 37, 5, 1.0),
                (n / 3 + n + 101, 2, 200.0),
                (3 * n, 3, 0.0),
                (4 * n + 11, 3, -9.0),
            ];
            let numbered = band.map(|(frame, id, value)| (frame, 32 + id, value));
            // 24 dB/oct, back to 12 dB/oct, then 24 dB/oct after it settles.
            let filter = [
                (0, 2, 1.0),
                (3, 3, 400.0),
                (n / 2, 2, 0.0),
                (n / 2 + n + 29, 2, 1.0),
                (3 * n + 5, 1, 1.0),
            ];
            let frames = 6 * n;
            let reference_band = render_events::<EqBand>(rate, &band, frames, 1).1;
            let reference_eq8 = render_events::<Eq8>(rate, &numbered, frames, 1).1;
            let reference_filter = render_events::<HpLp>(rate, &filter, frames, 1).1;
            for block in [7, 16, 19, 127, MAX_BLOCK_FRAMES] {
                assert_eq!(
                    render_events::<EqBand>(rate, &band, frames, block).1,
                    reference_band
                );
                assert_eq!(
                    render_events::<Eq8>(rate, &numbered, frames, block).1,
                    reference_eq8
                );
                assert_eq!(
                    render_events::<HpLp>(rate, &filter, frames, block).1,
                    reference_filter
                );
            }
        }
    }

    /// While a design ramp runs, coefficients change on its first frame,
    /// every 16th frame after it and its final frame, which lands exactly
    /// on the settled design.
    #[test]
    fn eq_ramp_coefficients_follow_the_control_grid() {
        for rate in SampleRate::ALL {
            let n = rate.hz() as usize / 50;
            let retarget = 37;
            let expected: Vec<usize> = (0..retarget)
                .step_by(16)
                .chain((retarget..retarget + n).step_by(16))
                .chain([retarget + n - 1])
                .collect();
            let cfg = config(rate, Width::Mono);
            let mut eq = EqBand::new(&cfg);
            let mut filter = HpLp::new(&cfg);
            eq.set_param(ParamId(3), 6.0);
            filter.set_param(ParamId(3), 1_000.0);
            let mut band_changes = Vec::new();
            let mut filter_changes = Vec::new();
            for frame in 0..retarget + n + 64 {
                if frame == retarget {
                    eq.set_param(ParamId(2), 5_000.0);
                    filter.set_param(ParamId(3), 200.0);
                }
                let band_before = eq.bands[0].coefficients.a1;
                let filter_before = filter.coefficients[0].a1;
                eq.process(&mut [&mut [0.1]]);
                filter.process(&mut [&mut [0.1]]);
                if eq.bands[0].coefficients.a1 != band_before {
                    band_changes.push(frame);
                }
                if filter.coefficients[0].a1 != filter_before {
                    filter_changes.push(frame);
                }
            }
            assert_eq!(band_changes, expected, "{rate:?} band");
            assert_eq!(filter_changes, expected, "{rate:?} HpLp");
            let mut settled_eq = EqBand::new(&cfg);
            settled_eq.set_param(ParamId(2), 5_000.0);
            settled_eq.set_param(ParamId(3), 6.0);
            settled_eq.reset();
            let mut settled_filter = HpLp::new(&cfg);
            settled_filter.set_param(ParamId(3), 200.0);
            settled_filter.reset();
            let bits = |c: Coefficients| [c.a1, c.a2, c.a3, c.mix[0], c.mix[1], c.mix[2]];
            assert_eq!(
                bits(eq.bands[0].coefficients),
                bits(settled_eq.bands[0].coefficients)
            );
            for (moved, settled) in filter.coefficients.iter().zip(settled_filter.coefficients) {
                assert_eq!(bits(*moved), bits(settled));
            }
        }
    }

    /// A band that becomes dry clears its state, so a later enable or gain
    /// ramp starts exactly like a band that was dry since reset.
    #[test]
    fn eq_dry_bands_clear_state_and_restart_cold() {
        for rate in SampleRate::ALL {
            let n = rate.hz() as usize / 50;
            let cfg = config(rate, Width::Mono);
            let input: Vec<f32> = (0..4 * n).map(|k| 0.3 * (k as f32 * 0.05).sin()).collect();
            for (dry_id, dry_value, wet_value) in [(5, 0.0, 1.0), (3, 0.0, 12.0)] {
                let mut warm = EqBand::new(&cfg);
                warm.set_param(ParamId(2), 300.0);
                warm.set_param(ParamId(3), 12.0);
                warm.reset();
                let mut audio = input.clone();
                warm.process(&mut [&mut audio]);
                warm.set_param(ParamId(dry_id), dry_value);
                let mut audio = input.clone();
                warm.process(&mut [&mut audio]);
                assert_eq!(&audio[n..], &input[n..], "dry after the ramp");
                assert!(
                    warm.bands[0]
                        .state
                        .iter()
                        .all(|state| state.ic1 == 0.0 && state.ic2 == 0.0)
                );

                let mut cold = EqBand::new(&cfg);
                cold.set_param(ParamId(2), 300.0);
                cold.set_param(ParamId(3), 12.0);
                cold.set_param(ParamId(dry_id), dry_value);
                cold.reset();
                warm.set_param(ParamId(dry_id), wet_value);
                cold.set_param(ParamId(dry_id), wet_value);
                let mut expected = input.clone();
                let mut actual = input.clone();
                cold.process(&mut [&mut expected]);
                warm.process(&mut [&mut actual]);
                assert_eq!(actual, expected, "{rate:?} id {dry_id}");
            }
        }
    }

    /// At a settled 12 dB/oct order the second section's state is zero, so
    /// an order ramp to 24 dB/oct starts it from zero.
    #[test]
    fn eq_hp_lp_second_section_is_cleared_at_twelve_db() {
        for rate in SampleRate::ALL {
            let n = rate.hz() as usize / 50;
            let events = [(0, 2, 1.0), (n + 3, 2, 0.0)];
            let (filter, _) = render_events::<HpLp>(rate, &events, 3 * n, 1);
            assert!(filter.second_is_off());
            assert!(
                filter.state[0]
                    .iter()
                    .any(|state| state.ic1 != 0.0 && state.ic2 != 0.0)
            );
            assert!(
                filter.state[1]
                    .iter()
                    .all(|state| state.ic1 == 0.0 && state.ic2 == 0.0)
            );
        }
    }

    #[test]
    fn eq_fast_frequency_and_shape_sweeps_stay_finite_and_bounded() {
        for rate in SampleRate::ALL {
            let cfg = config(rate, Width::Mono);
            let mut eq = EqBand::new(&cfg);
            let mut hp_lp = HpLp::new(&cfg);
            eq.set_param(ParamId(3), 18.0);
            eq.set_param(ParamId(4), 10.0);
            eq.reset();
            for block_index in 0..4096 {
                // First stress rapid retargeting, then complete full-range
                // 20 ms sweeps before the next frequency target arrives.
                let period = if block_index < 2048 { 1 } else { 64 };
                let frequency = if (block_index / period) % 2 == 0 {
                    20.0
                } else {
                    20_000.0
                };
                if block_index % period == 0 {
                    eq.set_param(ParamId(2), frequency);
                    hp_lp.set_param(ParamId(3), if frequency == 20.0 { 10.0 } else { frequency });
                }
                eq.set_param(ParamId(1), (block_index % 3) as f32);
                hp_lp.set_param(ParamId(1), (block_index % 2) as f32);
                hp_lp.set_param(ParamId(2), (block_index % 2) as f32);
                let mut band_input: [f32; 32] =
                    std::array::from_fn(|n| 0.25 * ((block_index * 32 + n) as f32 * 0.11).sin());
                let mut hp_input = band_input;
                eq.process(&mut [&mut band_input]);
                hp_lp.process(&mut [&mut hp_input]);
                assert!(
                    eq.bands
                        .iter()
                        .flat_map(|band| &band.state)
                        .chain(hp_lp.state.iter().flatten())
                        .all(|state| state.ic1.is_finite() && state.ic2.is_finite())
                );
                assert!(
                    band_input
                        .iter()
                        .all(|sample| sample.is_finite() && sample.abs() < 128.0)
                );
                assert!(
                    hp_input
                        .iter()
                        .all(|sample| sample.is_finite() && sample.abs() < 4.0)
                );
            }
        }
    }

    #[test]
    fn eq_reset_clears_history_keeps_targets_and_flushes_small_state() {
        let cfg = config(SampleRate::Hz96000, Width::Mono);
        let mut eq = EqBand::new(&cfg);
        eq.set_param(ParamId(1), 1.0);
        eq.set_param(ParamId(2), 20.0);
        eq.set_param(ParamId(3), 18.0);
        eq.set_param(ParamId(4), 10.0);
        eq.set_param(ParamId(5), 0.0);
        eq.process(&mut [&mut [0.5; 64]]);
        eq.reset();
        let band = &eq.bands[0];
        assert!(
            band.frequency.is_settled()
                && band.gain.is_settled()
                && band.q.is_settled()
                && band.enabled.is_settled()
        );
        assert_eq!(
            (
                band.frequency.value(),
                band.gain.value(),
                band.q.value(),
                band.enabled.value()
            ),
            (20.0, 18.0, 10.0, 0.0)
        );
        assert_eq!(band.shape_mix.map(|mix| mix.value()), [0.0, 1.0, 0.0]);
        assert!(
            band.state
                .iter()
                .all(|state| state.ic1 == 0.0 && state.ic2 == 0.0)
        );
        let mut state = FilterState {
            ic1: 1e-25,
            ic2: -1e-25,
        };
        state.tick(1e-25, band.coefficients);
        assert_eq!((state.ic1, state.ic2), (0.0, 0.0));
    }
}
