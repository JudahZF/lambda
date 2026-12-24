//! The settled magnitude response of the EQ kinds, for the kernel tests.
//!
//! It comes from a kernel of the kind that is made with the given values and
//! reset, so it reads the kernel's own coefficients.

use std::f64::consts::TAU;

use crate::fx::{
    eq::{Eq4, Eq8, Eq12, EqBand, HpLp},
    graphic_eq::GraphicEq,
};
use crate::{FxKind, Kernel, KernelConfig, ParamId, SampleRate, Width};

/// The sections of a kernel in series, then its output trim.
pub(crate) struct Response {
    rate_hz: f64,
    /// The linear output trim.
    trim: f64,
    sections: Vec<Biquad>,
}

/// The transfer function `B(z) / A(z)` of one realised filter section, with
/// coefficients of `z^0`, `z^-1` and `z^-2`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Biquad {
    pub(crate) b: [f64; 3],
    pub(crate) a: [f64; 3],
}

impl Biquad {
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
    pub(crate) fn new(
        kind: FxKind,
        params: impl IntoIterator<Item = (ParamId, f32)>,
        rate: SampleRate,
    ) -> Option<Self> {
        let mut response = Self {
            rate_hz: f64::from(rate.hz()),
            trim: 1.0,
            sections: Vec::new(),
        };
        match kind {
            FxKind::EqBand => settle::<EqBand>(params, rate)?.add_response(&mut response),
            FxKind::HpLp => settle::<HpLp>(params, rate)?.add_response(&mut response),
            FxKind::Eq4 => settle::<Eq4>(params, rate)?.add_response(&mut response),
            FxKind::Eq8 => settle::<Eq8>(params, rate)?.add_response(&mut response),
            FxKind::Eq12 => settle::<Eq12>(params, rate)?.add_response(&mut response),
            FxKind::GraphicEq => settle::<GraphicEq>(params, rate)?.add_response(&mut response),
            _ => return None,
        }
        Some(response)
    }

    pub(crate) fn push(&mut self, section: Biquad) {
        self.sections.push(section);
    }

    pub(crate) fn set_trim(&mut self, gain: f32) {
        self.trim = f64::from(gain);
    }

    /// The gain at `freq_hz`, in dB, with every band and the output trim.
    /// It is `-inf` at a zero of the response, for example 0 Hz through a
    /// high-pass.
    #[allow(clippy::cast_possible_truncation, reason = "the tests compare in f32")]
    pub(crate) fn db(&self, freq_hz: f32) -> f32 {
        let point = Point::new(freq_hz, self.rate_hz);
        let magnitude: f64 = self
            .sections
            .iter()
            .map(|section| section.magnitude(&point))
            .product();
        (20.0 * (magnitude * self.trim).log10()) as f32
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
    reason = "test stimuli have small frame counts"
)]
mod tests {
    use super::*;
    use crate::{Fx, MAX_BLOCK_FRAMES};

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
    /// tolerance of the EQ specs.
    #[test]
    fn responses_match_rendered_sines() {
        struct Case {
            kind: FxKind,
            params: &'static [(u16, f32)],
            probes: &'static [f64],
        }
        let cases = [
            Case {
                kind: FxKind::EqBand,
                params: &[(2, 1_000.0), (3, 12.0), (4, 2.0)],
                probes: &[500.0, 1_000.0, 2_000.0],
            },
            Case {
                kind: FxKind::EqBand,
                params: &[(1, 1.0), (2, 200.0), (3, -9.0)],
                probes: &[100.0, 200.0, 1_000.0],
            },
            Case {
                kind: FxKind::HpLp,
                params: &[(2, 1.0), (3, 200.0)],
                probes: &[150.0, 200.0, 400.0],
            },
            Case {
                kind: FxKind::HpLp,
                params: &[(1, 1.0), (3, 2_000.0)],
                probes: &[1_000.0, 2_000.0, 4_000.0],
            },
            Case {
                kind: FxKind::Eq4,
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
                params: &[(83, 12.0), (129, 2.0), (131, 6.0)],
                probes: &[1_000.0, 5_000.0, 12_000.0],
            },
            Case {
                kind: FxKind::GraphicEq,
                params: &[(18, 12.0), (19, -6.0), (28, 9.0), (32, -3.0)],
                probes: &[300.0, 1_000.0, 1_120.0, 10_000.0],
            },
            // Hybrid: a proportional-Q boost and a narrow cut.
            Case {
                kind: FxKind::GraphicEq,
                params: &[(18, 3.0), (25, -12.0), (33, 3.0)],
                probes: &[900.0, 1_250.0, 4_500.0, 5_000.0],
            },
            // A high-pass, a bell, a high shelf and a low-pass.
            Case {
                kind: FxKind::Eq12,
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
        ];
        for rate in SampleRate::ALL {
            let frames = rate.hz() as usize;
            for case in &cases {
                let response =
                    Response::new(case.kind, values(case.params), rate).expect("a filter kind");
                for &probe in case.probes {
                    let input = sine(rate, probe, 0.1, frames);
                    let output = render(case.kind, rate, case.params, &input);
                    let measured = power_ratio_db(&input, &output);
                    let curve = f64::from(response.db(probe as f32));
                    assert!(
                        (measured - curve).abs() < 0.05,
                        "{rate:?} {:?} at {probe} Hz: rendered {measured}, curve {curve}",
                        case.kind
                    );
                }
            }
        }
    }
}
