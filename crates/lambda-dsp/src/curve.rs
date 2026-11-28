//! Settled curves for effect views: the magnitude response of the filter
//! kinds and the static transfer curve of the dynamics kinds.
//!
//! A curve comes from a kernel of the kind that is made with the given
//! values and reset, so it reads the kernel's own coefficients and gain
//! computer. It shows the settled state: smoothing ramps and detector
//! ballistics are not in it. Building a curve and evaluating a point do not
//! allocate.

use std::f64::consts::TAU;

use crate::fx::{
    character::CharacterCompressor,
    console_eq::ConsoleEq,
    deesser::DeEsser,
    dynamics::{Compressor, DualExpander, Expander, Gate},
    eq::{Eq4, Eq8, Eq12, EqBand, HpLp},
    graphic_eq::GraphicEq,
    limiter::Limiter,
    multiband::{DynamicEq, Multiband},
};
use crate::{FxKind, Kernel, KernelConfig, ParamId, SampleRate, Width};

/// The most bands of one response: the 31 bands of the graphic EQ.
const MAX_BANDS: usize = 31;

/// The magnitude response of a filter kind at its settled parameters.
///
/// It covers [`FxKind::EqBand`], [`FxKind::HpLp`], [`FxKind::Eq4`],
/// [`FxKind::Eq8`], [`FxKind::Eq12`], [`FxKind::GraphicEq`] (with its
/// curve), [`FxKind::ConsoleEq`] and [`FxKind::DynamicEq`]. The bands are in series, so the response in dB is
/// the sum of the band responses in dB, plus the output trim of the graphic
/// and console EQs. The console EQ's transformer stage is left out: its
/// small-signal gain is unity.
#[derive(Clone, Debug)]
pub struct Response {
    rate_hz: f64,
    /// The linear output trim.
    trim: f64,
    bands: [Band; MAX_BANDS],
    len: usize,
}

/// One band of a [`Response`]: up to two sections in series.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Band {
    pub(crate) freq_hz: f32,
    pub(crate) sections: [Biquad; 2],
}

/// The transfer function `B(z) / A(z)` of one realised filter section, with
/// coefficients of `z^0`, `z^-1` and `z^-2`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Biquad {
    pub(crate) b: [f64; 3],
    pub(crate) a: [f64; 3],
}

impl Biquad {
    /// The section that passes its input unchanged.
    pub(crate) const UNITY: Self = Self {
        b: [1.0, 0.0, 0.0],
        a: [1.0, 0.0, 0.0],
    };

    /// The section mixed with its own input: `dry + wet * (filtered - dry)`.
    pub(crate) fn wet(self, wet: f64) -> Self {
        Self {
            b: std::array::from_fn(|n| wet * self.b[n] + (1.0 - wet) * self.a[n]),
            a: self.a,
        }
    }

    fn magnitude(&self, point: &Point) -> f64 {
        let at = |c: [f64; 3]| {
            (c[0] + c[1] * point.cos[0] + c[2] * point.cos[1])
                .hypot(c[1] * point.sin[0] + c[2] * point.sin[1])
        };
        at(self.b) / at(self.a)
    }
}

/// `z^-1` and `z^-2` on the unit circle at one frequency.
struct Point {
    cos: [f64; 2],
    sin: [f64; 2],
}

impl Point {
    fn new(freq_hz: f32, rate_hz: f64) -> Self {
        let omega = TAU * f64::from(freq_hz) / rate_hz;
        Self {
            cos: [omega.cos(), (2.0 * omega).cos()],
            sin: [omega.sin(), (2.0 * omega).sin()],
        }
    }
}

impl Response {
    /// The response of `kind` with `params` at `rate`. A parameter that is
    /// not given has its catalogue default. A value outside the descriptor
    /// range is clamped to it; NaN and unknown IDs are ignored. Returns
    /// `None` for a kind that is not a filter kind.
    pub fn new(
        kind: FxKind,
        params: impl IntoIterator<Item = (ParamId, f32)>,
        rate: SampleRate,
    ) -> Option<Self> {
        let mut response = Self::empty(rate);
        match kind {
            FxKind::EqBand => settle::<EqBand>(params, rate)?.add_response(&mut response),
            FxKind::HpLp => settle::<HpLp>(params, rate)?.add_response(&mut response),
            FxKind::Eq4 => settle::<Eq4>(params, rate)?.add_response(&mut response),
            FxKind::Eq8 => settle::<Eq8>(params, rate)?.add_response(&mut response),
            FxKind::Eq12 => settle::<Eq12>(params, rate)?.add_response(&mut response),
            FxKind::GraphicEq => settle::<GraphicEq>(params, rate)?.add_response(&mut response),
            FxKind::ConsoleEq => settle::<ConsoleEq>(params, rate)?.add_response(&mut response),
            FxKind::DynamicEq => {
                settle::<DynamicEq>(params, rate)?.add_response(&mut response, false);
            }
            _ => return None,
        }
        Some(response)
    }

    /// The response of a dynamic EQ with the gain of every band moved by
    /// its full dynamic range (`band{n}_range_db`): the far limit of its
    /// movement. Returns `None` for any other kind. Other rules as
    /// [`Response::new`].
    pub fn full_range(
        kind: FxKind,
        params: impl IntoIterator<Item = (ParamId, f32)>,
        rate: SampleRate,
    ) -> Option<Self> {
        if kind != FxKind::DynamicEq {
            return None;
        }
        let mut response = Self::empty(rate);
        settle::<DynamicEq>(params, rate)?.add_response(&mut response, true);
        Some(response)
    }

    fn empty(rate: SampleRate) -> Self {
        Self {
            rate_hz: f64::from(rate.hz()),
            trim: 1.0,
            bands: [Band {
                freq_hz: 0.0,
                sections: [Biquad::UNITY; 2],
            }; MAX_BANDS],
            len: 0,
        }
    }

    pub(crate) fn push(&mut self, band: Band) {
        if let Some(slot) = self.bands.get_mut(self.len) {
            *slot = band;
            self.len += 1;
        }
    }

    pub(crate) fn set_trim(&mut self, gain: f32) {
        self.trim = f64::from(gain);
    }

    fn bands(&self) -> &[Band] {
        &self.bands[..self.len]
    }

    /// The number of bands. Band 0 is the first band: `band1_…` keys and
    /// parameter group index 1. A single-band kind has one band. The
    /// console EQ has four: high-pass, low, mid and high.
    pub fn band_count(&self) -> usize {
        self.len
    }

    /// The frequency of `band` as the kernel uses it, in Hz: the centre of
    /// a bell, the corner of a shelf or a high-pass or low-pass. `None` if
    /// there is no such band.
    pub fn band_hz(&self, band: usize) -> Option<f32> {
        self.bands().get(band).map(|band| band.freq_hz)
    }

    /// The gain at `freq_hz`, in dB, with every band and the output trim.
    /// It is `-inf` at a zero of the response, for example 0 Hz through a
    /// high-pass.
    #[allow(clippy::cast_possible_truncation, reason = "the curve is drawn in f32")]
    pub fn db(&self, freq_hz: f32) -> f32 {
        let point = Point::new(freq_hz, self.rate_hz);
        let magnitude: f64 = self
            .bands()
            .iter()
            .flat_map(|band| band.sections)
            .map(|section| section.magnitude(&point))
            .product();
        (20.0 * (magnitude * self.trim).log10()) as f32
    }

    /// The gain of `band` alone at `freq_hz`, in dB, without the output
    /// trim. `None` if there is no such band.
    #[allow(clippy::cast_possible_truncation, reason = "the curve is drawn in f32")]
    pub fn band_db(&self, band: usize, freq_hz: f32) -> Option<f32> {
        let band = self.bands().get(band)?;
        let point = Point::new(freq_hz, self.rate_hz);
        let magnitude: f64 = band
            .sections
            .iter()
            .map(|section| section.magnitude(&point))
            .product();
        Some((20.0 * magnitude.log10()) as f32)
    }
}

/// The static transfer curve of a dynamics kind: the settled output level
/// for a constant detector level.
///
/// It covers [`FxKind::Compressor`] (every type), [`FxKind::Gate`],
/// [`FxKind::Expander`], [`FxKind::DualExpander`],
/// [`FxKind::CharacterCompressor`] (every model), [`FxKind::DeEsser`],
/// [`FxKind::Limiter`] and each band of [`FxKind::Multiband`].
///
/// The input level is the level that the kind's detector reads, in dBFS:
/// the key after any key filter, as a peak, RMS or VU level as the type or
/// model says. For a constant (DC) input with no key filter, it is the input
/// level. For the de-esser it is the RMS level of the band-passed key; for a
/// multiband band it is that band's level. For the limiter it is the input
/// sample peak before the drive. The output level includes make-up, mix,
/// band gain, output trim and the limiter's drive.
///
/// The gate curve is for a closed gate: it opens at the threshold. With
/// hysteresis, an open gate closes only below `threshold - hysteresis`. The
/// character compressor's colour stage is left out: on a constant level its
/// DC blocker removes it.
#[derive(Clone, Copy, Debug)]
pub struct Transfer {
    law: Law,
}

#[derive(Clone, Copy, Debug)]
enum Law {
    Compressor(crate::fx::dynamics::CompressorCurve),
    Gate(crate::fx::dynamics::GateCurve),
    Expander(crate::fx::dynamics::ExpanderCurve),
    DualExpander(crate::fx::dynamics::DualCurve),
    Character(crate::fx::character::CharacterCurve),
    DeEsser(crate::fx::deesser::DeEsserCurve),
    Multiband(crate::fx::multiband::MultibandCurve),
    Limiter(crate::fx::limiter::LimiterCurve),
}

impl Transfer {
    /// The transfer curve of `kind` with `params` at `rate`. Parameter
    /// rules as [`Response::new`]. Returns `None` for a kind without a
    /// static gain law.
    pub fn new(
        kind: FxKind,
        params: impl IntoIterator<Item = (ParamId, f32)>,
        rate: SampleRate,
    ) -> Option<Self> {
        let law = match kind {
            FxKind::Compressor => Law::Compressor(settle::<Compressor>(params, rate)?.transfer()),
            FxKind::Gate => Law::Gate(settle::<Gate>(params, rate)?.transfer()),
            FxKind::Expander => Law::Expander(settle::<Expander>(params, rate)?.transfer()),
            FxKind::DualExpander => {
                Law::DualExpander(settle::<DualExpander>(params, rate)?.transfer())
            }
            FxKind::CharacterCompressor => {
                Law::Character(settle::<CharacterCompressor>(params, rate)?.transfer())
            }
            FxKind::DeEsser => Law::DeEsser(settle::<DeEsser>(params, rate)?.transfer()),
            FxKind::Multiband => Law::Multiband(settle::<Multiband>(params, rate)?.transfer()),
            FxKind::Limiter => Law::Limiter(settle::<Limiter>(params, rate)?.transfer()),
            _ => return None,
        };
        Some(Self { law })
    }

    /// The number of bands: 4 for the multiband compressor, else 1. Band 0
    /// is the first band (`band1_…` keys, parameter group index 1).
    pub fn band_count(&self) -> usize {
        match self.law {
            Law::Multiband(_) => crate::fx::multiband::BANDS,
            _ => 1,
        }
    }

    /// The settled output level of `band` for a detector level of
    /// `input_db`, both in dBFS. `None` if there is no such band.
    pub fn output_db(&self, band: usize, input_db: f32) -> Option<f32> {
        match &self.law {
            Law::Multiband(curve) => curve.output_db(band, input_db),
            _ if band != 0 => None,
            Law::Compressor(curve) => Some(curve.output_db(input_db)),
            Law::Gate(curve) => Some(curve.output_db(input_db)),
            Law::Expander(curve) => Some(curve.output_db(input_db)),
            Law::DualExpander(curve) => Some(curve.output_db(input_db)),
            Law::Character(curve) => Some(curve.output_db(input_db)),
            Law::DeEsser(curve) => Some(curve.output_db(input_db)),
            Law::Limiter(curve) => Some(curve.output_db(input_db)),
        }
    }

    /// The crossover frequencies of the multiband compressor in Hz, in
    /// parameter order (`xover1_freq_hz` first), as the kernel uses them.
    /// The kernel does not sort them. Empty for every other kind.
    pub fn crossovers_hz(&self) -> &[f32] {
        match &self.law {
            Law::Multiband(curve) => &curve.crossovers_hz,
            _ => &[],
        }
    }
}

/// A kernel of type `K` with `params` set and reset, so every smoother is at
/// its target and every coefficient is current.
fn settle<K: Kernel>(
    params: impl IntoIterator<Item = (ParamId, f32)>,
    rate: SampleRate,
) -> Option<K> {
    let mut kernel = K::new(&KernelConfig::new(rate, Width::Mono, 1)?);
    for (id, value) in params {
        if let Some(desc) = K::PARAMS.iter().find(|desc| desc.id == id)
            && !value.is_nan()
        {
            kernel.set_param(id, value.clamp(desc.min, desc.max));
        }
    }
    kernel.reset();
    Some(kernel)
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    reason = "test stimuli have small frame counts; table-driven tests list many cases"
)]
mod tests {
    use super::*;
    use crate::{Fx, MAX_BLOCK_FRAMES, db_to_gain, gain_to_db};

    fn values(params: &[(u16, f32)]) -> impl Iterator<Item = (ParamId, f32)> + '_ {
        params.iter().map(|&(id, value)| (ParamId(id), value))
    }

    /// The output of a settled `kind` for `input`, in blocks.
    fn render(kind: FxKind, rate: SampleRate, params: &[(u16, f32)], input: &[f32]) -> Vec<f32> {
        let config = KernelConfig::new(rate, Width::Mono, MAX_BLOCK_FRAMES).expect("valid");
        let mut fx = Fx::new(kind, &config).expect("a kernel kind");
        for (id, value) in values(params) {
            fx.set_param(id, value);
        }
        fx.reset();
        let mut output = input.to_vec();
        for block in output.chunks_mut(MAX_BLOCK_FRAMES) {
            fx.process(&mut [block]);
        }
        output
    }

    fn sine(rate: SampleRate, freq_hz: f64, amplitude: f64, frames: usize) -> Vec<f32> {
        let fs = f64::from(rate.hz());
        (0..frames)
            .map(|n| (amplitude * (TAU * freq_hz * n as f64 / fs).sin()) as f32)
            .collect()
    }

    /// The output/input power ratio in dB over the second half.
    fn power_ratio_db(input: &[f32], output: &[f32]) -> f64 {
        let power = |s: &[f32]| s.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>();
        let half = input.len() / 2;
        10.0 * (power(&output[half..]) / power(&input[half..])).log10()
    }

    /// Each response agrees with its kernel: the settled gain of a rendered
    /// 0.1 sine at the probe frequencies, within the 0.05 dB response
    /// tolerance of the EQ specs (0.1 dB for the dynamic EQ's full move,
    /// whose detector reads a sine).
    #[test]
    fn responses_match_rendered_sines() {
        struct Case {
            kind: FxKind,
            full_range: bool,
            params: &'static [(u16, f32)],
            probes: &'static [f64],
        }
        let cases = [
            Case {
                kind: FxKind::EqBand,
                full_range: false,
                params: &[(2, 1_000.0), (3, 12.0), (4, 2.0)],
                probes: &[500.0, 1_000.0, 2_000.0],
            },
            Case {
                kind: FxKind::EqBand,
                full_range: false,
                params: &[(1, 1.0), (2, 200.0), (3, -9.0)],
                probes: &[100.0, 200.0, 1_000.0],
            },
            Case {
                kind: FxKind::HpLp,
                full_range: false,
                params: &[(2, 1.0), (3, 200.0)],
                probes: &[150.0, 200.0, 400.0],
            },
            Case {
                kind: FxKind::HpLp,
                full_range: false,
                params: &[(1, 1.0), (3, 2_000.0)],
                probes: &[1_000.0, 2_000.0, 4_000.0],
            },
            Case {
                kind: FxKind::Eq4,
                full_range: false,
                params: &[
                    (17, 1.0),
                    (19, 6.0),
                    (35, -6.0),
                    (36, 1.5),
                    (51, 9.0),
                    (52, 3.0),
                    (53, 0.0),
                    (65, 2.0),
                    (67, -6.0),
                ],
                probes: &[100.0, 480.0, 2_000.0, 9_000.0],
            },
            Case {
                kind: FxKind::Eq8,
                full_range: false,
                params: &[(83, 12.0), (129, 2.0), (131, 6.0)],
                probes: &[1_000.0, 5_000.0, 12_000.0],
            },
            Case {
                kind: FxKind::GraphicEq,
                full_range: false,
                params: &[(18, 12.0), (19, -6.0), (28, 9.0), (32, -3.0)],
                probes: &[300.0, 1_000.0, 1_120.0, 10_000.0],
            },
            // Hybrid: a proportional-Q boost and a narrow cut.
            Case {
                kind: FxKind::GraphicEq,
                full_range: false,
                params: &[(18, 3.0), (25, -12.0), (33, 3.0)],
                probes: &[900.0, 1_250.0, 4_500.0, 5_000.0],
            },
            // A high-pass, a bell, a high shelf and a low-pass.
            Case {
                kind: FxKind::Eq12,
                full_range: false,
                params: &[
                    (17, 3.0),
                    (18, 80.0),
                    (20, 1.2),
                    (131, 6.0),
                    (132, 2.0),
                    (177, 2.0),
                    (179, -6.0),
                    (193, 4.0),
                    (194, 15_000.0),
                ],
                probes: &[60.0, 200.0, 1_000.0, 8_000.0, 15_000.0],
            },
            Case {
                kind: FxKind::ConsoleEq,
                full_range: false,
                params: &[
                    (1, 3.0),
                    (3, 8.0),
                    (4, 3.0),
                    (5, -10.0),
                    (6, 1.0),
                    (7, 6.0),
                    (9, 2.0),
                ],
                probes: &[160.0, 300.0, 3_200.0, 12_000.0],
            },
            Case {
                kind: FxKind::DynamicEq,
                full_range: false,
                params: &[
                    (18, 1_000.0),
                    (19, 6.0),
                    (20, 2.0),
                    (22, 0.0),
                    (24, -12.0),
                    (33, 2.0),
                    (34, 4_000.0),
                    (35, -6.0),
                ],
                probes: &[500.0, 1_000.0, 3_000.0],
            },
            Case {
                kind: FxKind::DynamicEq,
                full_range: true,
                params: &[
                    (18, 1_000.0),
                    (19, 3.0),
                    (20, 2.0),
                    (22, -60.0),
                    (23, 20.0),
                    (24, -12.0),
                    (25, 0.1),
                ],
                probes: &[700.0, 1_000.0, 1_400.0],
            },
        ];
        for rate in SampleRate::ALL {
            let frames = rate.hz() as usize;
            for case in &cases {
                let response = if case.full_range {
                    Response::full_range(case.kind, values(case.params), rate)
                } else {
                    Response::new(case.kind, values(case.params), rate)
                }
                .expect("a filter kind");
                let tolerance = if case.full_range { 0.1 } else { 0.05 };
                for &probe in case.probes {
                    let input = sine(rate, probe, 0.1, frames);
                    let output = render(case.kind, rate, case.params, &input);
                    let measured = power_ratio_db(&input, &output);
                    let curve = f64::from(response.db(probe as f32));
                    assert!(
                        (measured - curve).abs() < tolerance,
                        "{rate:?} {:?} at {probe} Hz: rendered {measured}, curve {curve}",
                        case.kind
                    );
                }
            }
        }
    }

    /// Each transfer curve agrees with its kernel's settled output level for
    /// constant levels around the threshold, within the spec tolerances:
    /// 0.02 dB for the dynamics kinds, 0.001 dB for the limiter, 0.05 dB
    /// for the character compressor and 0.5 dB for the de-esser, which
    /// reads the RMS of a sine.
    #[test]
    fn transfer_curves_match_settled_kernel_levels() {
        // Kind, parameters, band, levels in dBFS, tolerance in dB.
        type Case = (FxKind, Vec<(u16, f32)>, usize, &'static [f32], f32);
        let compressor = |kind: f32| {
            vec![
                (1, -20.0),
                (2, 4.0),
                (3, 1.0),
                (4, 50.0),
                (5, 6.0),
                (6, 6.0),
                (7, 75.0),
                (10, kind),
            ]
        };
        let character = |model: f32| {
            vec![
                (1, model),
                (2, -20.0),
                (3, 4.0),
                (4, 1.0),
                (5, 50.0),
                (7, 3.0),
                (8, 0.0),
                (9, 60.0),
            ]
        };
        let mut cases: Vec<Case> = Vec::new();
        for kind in 0..4_u8 {
            let levels: &[f32] = &[-30.0, -23.0, -20.0, -17.0, -10.0, 0.0];
            cases.push((
                FxKind::Compressor,
                compressor(f32::from(kind)),
                0,
                levels,
                0.02,
            ));
        }
        let gate = vec![(1, -40.0), (2, 30.0), (6, 6.0)];
        cases.push((FxKind::Gate, gate, 0, &[-50.0, -41.0, -40.0, -30.0], 0.02));
        let expander = vec![(1, -40.0), (2, 3.0), (3, 20.0)];
        cases.push((
            FxKind::Expander,
            expander,
            0,
            &[-60.0, -45.0, -40.0, -30.0],
            0.02,
        ));
        let dual = vec![
            (1, -30.0),
            (2, 1.5),
            (3, -50.0),
            (4, 4.0),
            (5, 40.0),
            (7, 0.0),
        ];
        let levels: &[f32] = &[-70.0, -55.0, -45.0, -30.0, -20.0];
        cases.push((FxKind::DualExpander, dual, 0, levels, 0.02));
        for model in 0..8_u8 {
            let levels: &[f32] = &[-30.0, -20.0, -10.0, -5.0];
            cases.push((
                FxKind::CharacterCompressor,
                character(f32::from(model)),
                0,
                levels,
                0.05,
            ));
        }
        for (drive, ceiling) in [(0.0, -1.0), (6.0, -1.0), (0.0, -6.0), (6.0, -6.0)] {
            let levels: &[f32] = &[-20.0, -10.0, -7.0, -1.0, 0.0, 6.0];
            let limiter = vec![(1, drive), (2, ceiling)];
            cases.push((FxKind::Limiter, limiter, 0, levels, 0.001));
        }
        for band in [0, 3] {
            let mut multiband = vec![(4, 6.0), (5, -2.0)];
            for number in 1..=4_u16 {
                let base = number * 16;
                if usize::from(number) == band + 1 {
                    multiband.extend([
                        (base + 1, -20.0),
                        (base + 2, 4.0),
                        (base + 3, 1.0),
                        (base + 5, 3.0),
                    ]);
                } else {
                    multiband.push((base + 2, 1.0));
                }
            }
            cases.push((
                FxKind::Multiband,
                multiband,
                band,
                &[-30.0, -20.0, -17.0, -10.0],
                0.02,
            ));
        }
        for rate in SampleRate::ALL {
            for (kind, params, band, levels, tolerance) in &cases {
                let transfer = Transfer::new(*kind, values(params), rate).expect("a dynamics kind");
                for &level in *levels {
                    // A constant is all in band 1; alternating samples are all
                    // in band 4.
                    let amplitude = db_to_gain(level);
                    let input: Vec<f32> = (0..rate.hz() as usize)
                        .map(|n| {
                            if *band == 3 && n % 2 == 1 {
                                -amplitude
                            } else {
                                amplitude
                            }
                        })
                        .collect();
                    let output = render(*kind, rate, params, &input);
                    let measured = level + gain_to_db(output[input.len() - 1] / amplitude);
                    let curve = transfer.output_db(*band, level).expect("a band");
                    assert!(
                        (measured - curve).abs() < *tolerance,
                        "{rate:?} {kind:?} {params:?} at {level} dBFS: kernel {measured}, curve {curve}"
                    );
                }
            }
            // The de-esser reads the band RMS: a centre sine of peak 0.5.
            let rms_db = gain_to_db(0.5 / 2.0_f32.sqrt());
            for threshold in [-6.0, -12.0, -18.0, -30.0] {
                let params = [(2, threshold), (3, 12.0)];
                let transfer =
                    Transfer::new(FxKind::DeEsser, values(&params), rate).expect("a dynamics kind");
                let input = sine(rate, 6_500.0, 0.5, rate.hz() as usize);
                let output = render(FxKind::DeEsser, rate, &params, &input);
                let measured = f64::from(rms_db) + power_ratio_db(&input, &output);
                let curve = f64::from(transfer.output_db(0, rms_db).expect("one band"));
                assert!(
                    (measured - curve).abs() < 0.5,
                    "{rate:?} de-esser threshold {threshold}: kernel {measured}, curve {curve}"
                );
            }
        }
    }

    /// The bands are in series: the band responses in dB, plus the output
    /// trim, sum to the whole response.
    #[test]
    fn band_responses_sum_to_the_whole() {
        let eq8: Vec<(u16, f32)> = (1..=8_u16)
            .flat_map(|band| {
                [
                    (band * 16 + 1, f32::from(band % 3)),
                    (band * 16 + 3, if band % 2 == 0 { 9.0 } else { -7.0 }),
                    (band * 16 + 4, 0.5 + f32::from(band) * 0.5),
                ]
            })
            .collect();
        let graphic: Vec<(u16, f32)> = (1..=31_u16)
            .map(|id| (id, f32::from(id % 7) - 3.0))
            .chain([(32, 4.0)])
            .collect();
        let console = [(1, 2.0), (3, -6.0), (5, 9.0), (7, 4.0), (9, -4.0)];
        let dynamic = [
            (19, 6.0),
            (35, -3.0),
            (49, 2.0),
            (51, 9.0),
            (67, -12.0),
            (24, -9.0),
        ];
        let cases = [
            (FxKind::Eq8, eq8.as_slice(), 0.0),
            (FxKind::GraphicEq, graphic.as_slice(), 4.0),
            (FxKind::ConsoleEq, console.as_slice(), -4.0),
            (FxKind::DynamicEq, dynamic.as_slice(), 0.0),
        ];
        for rate in SampleRate::ALL {
            for (kind, params, trim_db) in cases {
                for full_range in [false, true] {
                    let Some(response) = (if full_range {
                        Response::full_range(kind, values(params), rate)
                    } else {
                        Response::new(kind, values(params), rate)
                    }) else {
                        assert!(full_range && kind != FxKind::DynamicEq);
                        continue;
                    };
                    for step in 0..=40 {
                        let freq_hz = 20.0 * 1_000.0_f32.powf(step as f32 / 40.0);
                        let sum: f32 = (0..response.band_count())
                            .map(|band| response.band_db(band, freq_hz).expect("a band"))
                            .sum();
                        let whole = response.db(freq_hz);
                        assert!(
                            (sum + trim_db - whole).abs() < 1e-3,
                            "{rate:?} {kind:?} at {freq_hz} Hz: {sum} + {trim_db} vs {whole}"
                        );
                    }
                }
            }
        }
    }

    /// The curves cover exactly their kinds, and take any input without a
    /// panic: values out of range, infinite or NaN, unknown IDs, odd
    /// frequencies and levels, and bands that do not exist.
    #[test]
    fn curves_cover_their_kinds_and_accept_any_input() {
        use FxKind as K;
        let filters = [
            K::EqBand,
            K::HpLp,
            K::Eq4,
            K::Eq8,
            K::Eq12,
            K::GraphicEq,
            K::ConsoleEq,
            K::DynamicEq,
        ];
        let dynamics = [
            K::Compressor,
            K::Gate,
            K::Expander,
            K::DualExpander,
            K::CharacterCompressor,
            K::DeEsser,
            K::Multiband,
            K::Limiter,
        ];
        for kind in FxKind::ALL {
            for odd in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, -1e30] {
                let params: Vec<(ParamId, f32)> = kind
                    .params()
                    .iter()
                    .map(|p| (p.id, odd))
                    .chain([(ParamId(9_999), odd)])
                    .collect();
                let rate = SampleRate::Hz96000;
                let response = Response::new(kind, params.iter().copied(), rate);
                assert_eq!(response.is_some(), filters.contains(&kind), "{kind:?}");
                assert_eq!(
                    Response::full_range(kind, params.iter().copied(), rate).is_some(),
                    kind == K::DynamicEq
                );
                if let Some(response) = response {
                    for freq_hz in [f32::NAN, -1.0, 0.0, 1_000.0, 1e9] {
                        std::hint::black_box(response.db(freq_hz));
                    }
                    assert_eq!(response.band_db(MAX_BANDS, 1_000.0), None);
                    assert_eq!(response.band_hz(MAX_BANDS), None);
                }
                let transfer = Transfer::new(kind, params.iter().copied(), rate);
                assert_eq!(transfer.is_some(), dynamics.contains(&kind), "{kind:?}");
                if let Some(transfer) = transfer {
                    for level in [f32::NAN, f32::NEG_INFINITY, -1e9, 0.0, 1e9] {
                        std::hint::black_box(transfer.output_db(0, level));
                    }
                    assert_eq!(transfer.output_db(transfer.band_count(), 0.0), None);
                    let crossovers = if kind == K::Multiband { 3 } else { 0 };
                    assert_eq!(transfer.crossovers_hz().len(), crossovers);
                }
            }
        }
    }
}
