//! A 31-band graphic EQ. See `spec/dsp/graphic_eq.md`.
//!
//! The bands are bells on the ISO third-octave centres, in series. They
//! reuse the TPT SVF of [`super::eq`]. The curve choice sets how each
//! band's Q follows its gain; the default is constant Q.

use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, Unit,
    db_to_gain, flush_subnormal,
};

use super::eq::{Coefficients, Design, FilterState, Shape, tangent};
use crate::curve::{Band as ResponseBand, Biquad, Response};

/// The number of bands.
const BANDS: usize = 31;

/// The parameter ID of the output trim. Band `n` (1..=31) has ID `n`.
const OUTPUT_ID: u16 = 32;
/// The parameter ID of the curve choice.
const CURVE_ID: u16 = 33;
const CURVES: &[&str] = &["Constant Q", "Proportional Q", "Digi-Q", "Hybrid"];
/// The Q factor of the narrow curves: half the bandwidth.
const NARROW: f64 = 2.0;

/// How a band's Q follows its gain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Curve {
    /// Q is the third-octave Q at every gain.
    Constant,
    /// Q is `0.5 + |gain| / 12` times the third-octave Q: wide at small
    /// gains, narrow at large ones, equal at 6 dB.
    Proportional,
    /// Q is twice the third-octave Q at every gain: less overlap.
    Narrow,
    /// Proportional for a boost, narrow for a cut.
    Hybrid,
}

impl Curve {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "choice value is checked finite and in 0..=3"
    )]
    fn from_param(value: f32) -> Option<Self> {
        if !value.is_finite() || !(0.0..=3.0).contains(&value) {
            return None;
        }
        match value.round() as u8 {
            0 => Some(Self::Constant),
            1 => Some(Self::Proportional),
            2 => Some(Self::Narrow),
            3 => Some(Self::Hybrid),
            _ => None,
        }
    }

    /// The band Q for the third-octave Q `q` at `gain_db`.
    fn q(self, q: f64, gain_db: f32) -> f64 {
        let proportional = || q * (0.5 + f64::from(gain_db.abs()) / 12.0);
        match self {
            Self::Constant => q,
            Self::Proportional => proportional(),
            Self::Hybrid if gain_db > 0.0 => proportional(),
            Self::Narrow | Self::Hybrid => q * NARROW,
        }
    }
}

/// The band Q for a bandwidth of one third of an octave between the
/// half-gain (dB) points. The `w0 / sin(w0)` term corrects the bilinear
/// warp, so high bands keep their width (RBJ Audio EQ Cookbook).
fn band_q(centre_hz: f32, rate_hz: f64) -> f64 {
    let omega = 2.0 * std::f64::consts::PI * f64::from(centre_hz) / rate_hz;
    0.5 / (std::f64::consts::LN_2 / 6.0 * omega / omega.sin()).sinh()
}

macro_rules! graphic_params {
    ($(($id:literal, $key:literal, $name:literal)),+ $(,)?) => {
        &[
            $(ParamDesc::linear(
                $id,
                concat!("gain_", $key, "_db"),
                $name,
                Unit::Db,
                -12.0,
                12.0,
                0.0,
            ).in_group(concat!("Band ", $id), $id),)+
            ParamDesc::linear(OUTPUT_ID, "output_db", "Output", Unit::Db, -12.0, 12.0, 0.0),
            ParamDesc::choice(CURVE_ID, "curve", "Curve", CURVES, 0),
        ]
    };
}

/// The exact centre of band `number` (1..=31): `1000 * 10^((number - 18) / 10)` Hz.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "band numbers are small; the centre is an f32 frequency, as in eq.rs"
)]
fn centre_hz(number: usize) -> f32 {
    (1000.0 * 10.0_f64.powf((number as f64 - 18.0) / 10.0)) as f32
}

#[derive(Debug)]
struct Band {
    /// The prewarped tangent of the fixed centre frequency.
    tangent: f64,
    /// The third-octave Q; the curve scales it.
    q: f64,
    gain: Smoother,
    coefficients: Coefficients,
    state: [FilterState; 2],
}

impl Band {
    fn design(&self, gain_db: f32, curve: Curve) -> Coefficients {
        // A = 1 gives the output mix [1, 0, 0]: a zero-gain frame is exactly dry.
        let a = if gain_db == 0.0 {
            1.0
        } else {
            10.0_f64.powf(f64::from(gain_db) / 40.0)
        };
        let q = curve.q(self.q, gain_db);
        Design::band(Shape::Bell, self.tangent, a, a.sqrt(), q).into()
    }

    /// Runs the band over one block, in place.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "audio is f32; recursive state stays f64"
    )]
    fn process(&mut self, channels: &mut [&mut [f32]], curve: Curve) {
        if self.gain.is_settled() {
            // A flat, settled band is skipped. Its state is already zero.
            if self.gain.value() == 0.0 {
                return;
            }
            let coefficients = self.coefficients;
            let [left_state, right_state] = &mut self.state;
            let tick = |state: &mut FilterState, sample: &mut f32| {
                *sample = flush_subnormal(state.tick(f64::from(*sample), coefficients) as f32);
            };
            match channels {
                // One loop for both channels lets their recursions overlap.
                [left, right] => {
                    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                        tick(left_state, l);
                        tick(right_state, r);
                    }
                }
                _ => {
                    for sample in channels[0].iter_mut() {
                        tick(left_state, sample);
                    }
                }
            }
            return;
        }
        for frame in 0..channels[0].len() {
            if self.gain.is_settled() {
                if self.gain.value() == 0.0 {
                    return;
                }
            } else {
                let gain = self.gain.tick();
                self.coefficients = self.design(gain, curve);
            }
            for (state, channel) in self.state.iter_mut().zip(channels.iter_mut()) {
                let sample = &mut channel[frame];
                *sample = flush_subnormal(state.tick(f64::from(*sample), self.coefficients) as f32);
            }
            if self.gain.is_settled() && self.gain.value() == 0.0 {
                // The band is dry from here on; a cold state makes the next
                // ramp start clean.
                self.state = [FilterState::default(); 2];
            }
        }
    }

    fn reset(&mut self, curve: Curve) {
        self.gain.jump(self.gain.target());
        self.coefficients = self.design(self.gain.value(), curve);
        self.state = [FilterState::default(); 2];
    }
}

/// A 31-band graphic EQ: third-octave bells in series, then an output trim.
/// A band at 0 dB is skipped, so a flat EQ is exact.
#[derive(Debug)]
pub struct GraphicEq {
    curve: Curve,
    bands: [Band; BANDS],
    output: Smoother,
    output_gain: f32,
}

impl GraphicEq {
    /// Adds the 31 bands, then the output trim, to a settled response. A
    /// flat band's coefficients are the dry path, as when `process` skips it.
    pub(crate) fn add_response(&self, response: &mut Response) {
        for (index, band) in self.bands.iter().enumerate() {
            response.push(ResponseBand {
                freq_hz: centre_hz(index + 1),
                sections: [Biquad::from(band.coefficients), Biquad::UNITY],
            });
        }
        response.set_trim(self.output_gain);
    }
}

impl Kernel for GraphicEq {
    const PARAMS: &'static [ParamDesc] = graphic_params![
        (1, "20hz", "20 Hz"),
        (2, "25hz", "25 Hz"),
        (3, "31_5hz", "31.5 Hz"),
        (4, "40hz", "40 Hz"),
        (5, "50hz", "50 Hz"),
        (6, "63hz", "63 Hz"),
        (7, "80hz", "80 Hz"),
        (8, "100hz", "100 Hz"),
        (9, "125hz", "125 Hz"),
        (10, "160hz", "160 Hz"),
        (11, "200hz", "200 Hz"),
        (12, "250hz", "250 Hz"),
        (13, "315hz", "315 Hz"),
        (14, "400hz", "400 Hz"),
        (15, "500hz", "500 Hz"),
        (16, "630hz", "630 Hz"),
        (17, "800hz", "800 Hz"),
        (18, "1khz", "1 kHz"),
        (19, "1_25khz", "1.25 kHz"),
        (20, "1_6khz", "1.6 kHz"),
        (21, "2khz", "2 kHz"),
        (22, "2_5khz", "2.5 kHz"),
        (23, "3_15khz", "3.15 kHz"),
        (24, "4khz", "4 kHz"),
        (25, "5khz", "5 kHz"),
        (26, "6_3khz", "6.3 kHz"),
        (27, "8khz", "8 kHz"),
        (28, "10khz", "10 kHz"),
        (29, "12_5khz", "12.5 kHz"),
        (30, "16khz", "16 kHz"),
        (31, "20khz", "20 kHz"),
    ];

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let rate_hz = f64::from(rate.hz());
        let mut eq = Self {
            curve: Curve::Constant,
            bands: std::array::from_fn(|index| {
                let centre = centre_hz(index + 1);
                let tangent = tangent(centre, rate_hz);
                let q = band_q(centre, rate_hz);
                Band {
                    tangent,
                    q,
                    gain: Smoother::new(0.0, rate, PARAM_RAMP_MS),
                    coefficients: Design::band(Shape::Bell, tangent, 1.0, 1.0, q).into(),
                    state: [FilterState::default(); 2],
                }
            }),
            output: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            output_gain: 1.0,
        };
        eq.reset();
        eq
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            OUTPUT_ID => self.output.set_target(value),
            CURVE_ID => {
                let Some(curve) = Curve::from_param(value) else {
                    return;
                };
                self.curve = curve;
                // A band mid-ramp designs again on its next frame.
                for band in &mut self.bands {
                    band.coefficients = band.design(band.gain.value(), curve);
                }
            }
            number => {
                if let Some(band) = usize::from(number)
                    .checked_sub(1)
                    .and_then(|index| self.bands.get_mut(index))
                {
                    band.gain.set_target(value);
                }
            }
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        for band in &mut self.bands {
            band.process(channels, self.curve);
        }
        if self.output.is_settled() && self.output.value() == 0.0 {
            return;
        }
        for frame in 0..channels[0].len() {
            if !self.output.is_settled() {
                self.output_gain = db_to_gain(self.output.tick());
            }
            for channel in channels.iter_mut() {
                channel[frame] = flush_subnormal(channel[frame] * self.output_gain);
            }
        }
    }

    fn reset(&mut self) {
        for band in &mut self.bands {
            band.reset(self.curve);
        }
        self.output.jump(self.output.target());
        self.output_gain = db_to_gain(self.output.value());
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
    use std::f64::consts::PI;

    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width, kernel::testing::assert_passes_through};

    fn eq(rate: SampleRate, width: Width, params: &[(u16, f32)]) -> GraphicEq {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid config");
        let mut eq = GraphicEq::new(&config);
        for &(id, value) in params {
            eq.set_param(ParamId(id), value);
        }
        eq.reset();
        eq
    }

    /// The settled response of the cascade at `frequency`, in dB.
    fn response_db(rate: SampleRate, gains: &[f32; BANDS], frequency: f64) -> f64 {
        let params = gains.iter().zip(1..).map(|(&gain, id)| (ParamId(id), gain));
        let response =
            Response::new(crate::FxKind::GraphicEq, params, rate).expect("a filter kind");
        f64::from(response.db(frequency as f32))
    }

    fn rendered_db(rate: SampleRate, params: &[(u16, f32)], frequency: f64) -> f64 {
        let mut eq = eq(rate, Width::Mono, params);
        let fs = f64::from(rate.hz());
        let frames = 2 * rate.hz() as usize;
        let mut signal: Vec<f32> = (0..frames)
            .map(|n| (0.1 * (2.0 * PI * frequency * n as f64 / fs).sin()) as f32)
            .collect();
        let input = signal.clone();
        for block in signal.chunks_mut(MAX_BLOCK_FRAMES) {
            eq.process(&mut [block]);
        }
        let power = |s: &[f32]| s.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>();
        let half = frames / 2;
        10.0 * (power(&signal[half..]) / power(&input[half..])).log10()
    }

    #[test]
    fn flat_defaults_pass_through_exactly() {
        assert_passes_through::<GraphicEq>();
    }

    #[test]
    fn centres_follow_the_base_ten_third_octave_series() {
        assert_eq!(centre_hz(18), 1000.0);
        assert!((centre_hz(1) - 19.952_623).abs() < 1e-4);
        assert!((centre_hz(31) - 19_952.623).abs() < 0.01);
        for (index, param) in GraphicEq::PARAMS[..BANDS].iter().enumerate() {
            assert_eq!(param.id, ParamId(index as u16 + 1));
        }
    }

    /// One band gives its gain at its centre and half its gain (in dB) one
    /// sixth of an octave either side: the constant-Q bandwidth.
    #[test]
    fn one_band_has_its_gain_at_the_centre_and_a_third_octave_bandwidth() {
        for rate in SampleRate::ALL {
            for gain in [-12.0_f32, 6.0, 12.0] {
                let mut gains = [0.0; BANDS];
                gains[17] = gain;
                let centre = 1000.0;
                let at_centre = response_db(rate, &gains, centre);
                assert!(
                    (at_centre - f64::from(gain)).abs() < 1e-5,
                    "{rate:?} {gain}"
                );
                for edge in [
                    centre * 2.0_f64.powf(1.0 / 6.0),
                    centre / 2.0_f64.powf(1.0 / 6.0),
                ] {
                    let at_edge = response_db(rate, &gains, edge);
                    assert!(
                        (at_edge - f64::from(gain) / 2.0).abs() < 0.05,
                        "{rate:?} {gain}: {at_edge} dB at {edge} Hz"
                    );
                }
                let rendered = rendered_db(rate, &[(18, gain)], centre);
                assert!((rendered - f64::from(gain)).abs() < 0.05, "{rendered}");
            }
            // The warp correction keeps a high band about as wide as a low one.
            let mut gains = [0.0; BANDS];
            gains[27] = 12.0;
            let centre = f64::from(centre_hz(28));
            for edge in [
                centre * 2.0_f64.powf(1.0 / 6.0),
                centre / 2.0_f64.powf(1.0 / 6.0),
            ] {
                let at_edge = response_db(rate, &gains, edge);
                assert!(
                    (at_edge - 6.0).abs() < 0.25,
                    "{rate:?}: {at_edge} dB at {edge} Hz"
                );
            }
        }
    }

    /// The interaction figures in the spec: neighbour leakage, adjacent
    /// pairs, the all-bands plateau, and the cascade sum rule.
    #[test]
    fn band_interaction_matches_the_spec() {
        let third = 10.0_f64.powf(0.1);
        for rate in SampleRate::ALL {
            let mut one = [0.0; BANDS];
            one[17] = 12.0;
            let leak = |steps: f64| response_db(rate, &one, 1000.0 * third.powf(steps));
            assert!((leak(1.0) - 2.72).abs() < 0.01, "{rate:?}: {}", leak(1.0));
            assert!((leak(2.0) - 0.85).abs() < 0.01, "{rate:?}: {}", leak(2.0));
            assert!((leak(3.0) - 0.37).abs() < 0.01, "{rate:?}: {}", leak(3.0));

            let mut pair = [0.0; BANDS];
            pair[17] = 12.0;
            pair[18] = 12.0;
            let at_centre = response_db(rate, &pair, 1000.0);
            let between = response_db(rate, &pair, 1000.0 * third.sqrt());
            assert!((at_centre - 14.73).abs() < 0.01, "{rate:?}: {at_centre}");
            assert!((between - 12.04).abs() < 0.01, "{rate:?}: {between}");

            let all = [12.0; BANDS];
            let mut extremes = (f64::MAX, f64::MIN);
            for step in 0..=120 {
                let frequency = 125.0 * 2.0_f64.powf(f64::from(step) / 40.0);
                let db = response_db(rate, &all, frequency);
                extremes = (extremes.0.min(db), extremes.1.max(db));
            }
            assert!((extremes.0 - 17.19).abs() < 0.01, "{rate:?}: {extremes:?}");
            assert!((extremes.1 - 20.82).abs() < 0.02, "{rate:?}: {extremes:?}");

            let alternate: [f32; BANDS] =
                std::array::from_fn(|index| if index % 2 == 0 { 12.0 } else { -12.0 });
            let at_cut = response_db(rate, &alternate, 1000.0);
            assert!((at_cut + 7.76).abs() < 0.01, "{rate:?}: {at_cut}");

            // The rendered cascade agrees with the dB sum of the band responses.
            let rendered = rendered_db(rate, &[(18, 12.0), (19, 12.0)], 1000.0 * third.sqrt());
            assert!(
                (rendered - between).abs() < 0.05,
                "{rate:?}: {rendered} vs {between}"
            );
        }
    }

    #[test]
    fn output_trim_scales_and_ramps() {
        for rate in SampleRate::ALL {
            let mut eq = eq(rate, Width::Mono, &[(OUTPUT_ID, -6.0)]);
            let mut signal = [0.5_f32; 64];
            eq.process(&mut [&mut signal]);
            assert!(signal.iter().all(|&x| x == 0.5 * db_to_gain(-6.0)));
            eq.set_param(ParamId(OUTPUT_ID), 0.0);
            let ramp = rate.hz() as usize / 50;
            let mut signal = vec![0.5_f32; ramp];
            eq.process(&mut [&mut signal]);
            assert!(signal[0] > 0.5 * db_to_gain(-6.0) && signal[ramp - 2] < 0.5);
            assert_eq!(signal[ramp - 1], 0.5);
        }
    }

    /// A band ramps on from cold state and off to an exact dry path, and the
    /// result does not depend on block size. Mono equals stereo left, and a
    /// silent right channel stays silent.
    #[test]
    fn ramps_are_block_invariant_and_end_dry() {
        for rate in SampleRate::ALL {
            let stereo = KernelConfig::new(rate, Width::Stereo, MAX_BLOCK_FRAMES).expect("valid");
            let mono = KernelConfig::new(rate, Width::Mono, MAX_BLOCK_FRAMES).expect("valid");
            let frames = rate.hz() as usize / 10;
            let input: Vec<f32> = (0..frames).map(|n| (0.07 * n as f32).sin() * 0.3).collect();
            let off_at = frames / 2;
            let run = |block: usize, config: &KernelConfig| {
                let mut eq = GraphicEq::new(config);
                for id in [3, 17, 18, 19, 31] {
                    eq.set_param(ParamId(id), if id % 2 == 0 { -12.0 } else { 12.0 });
                }
                let mut left = input.clone();
                let mut right = vec![0.0; frames];
                let mut first = 0;
                while first < frames {
                    if first == off_at {
                        for id in [3, 17, 18, 19, 31] {
                            eq.set_param(ParamId(id), 0.0);
                        }
                    }
                    let end = (first + block).min(frames).min(if first < off_at {
                        off_at
                    } else {
                        frames
                    });
                    let mut both = [&mut left[first..end], &mut right[first..end]];
                    let width = config.width().channels();
                    eq.process(&mut both[..width]);
                    first = end;
                }
                (left, right)
            };
            let (reference, right) = run(MAX_BLOCK_FRAMES, &stereo);
            assert!(right.iter().all(|&x| x == 0.0));
            for block in [1, 19, 127] {
                assert_eq!(run(block, &stereo).0, reference, "{rate:?} block {block}");
            }
            assert_eq!(run(MAX_BLOCK_FRAMES, &mono).0, reference);
            let dry_from = off_at + rate.hz() as usize / 50;
            assert_eq!(&reference[dry_from..], &input[dry_from..]);
            assert!(reference[..off_at] != input[..off_at]);
        }
    }

    #[test]
    fn all_bands_at_extremes_stay_finite_with_loud_noise() {
        for rate in SampleRate::ALL {
            for pattern in [[12.0_f32, 12.0], [12.0, -12.0], [-12.0, -12.0]] {
                let params: Vec<(u16, f32)> = (1..=31)
                    .map(|id| (id, pattern[usize::from(id) % 2]))
                    .chain([(OUTPUT_ID, 12.0)])
                    .collect();
                let mut eq = eq(rate, Width::Stereo, &params);
                let mut seed = 0x9e37_79b9_u32;
                let mut peak = 0.0_f32;
                for _ in 0..(3 * rate.hz() as usize / MAX_BLOCK_FRAMES) {
                    let mut left = [0.0_f32; MAX_BLOCK_FRAMES];
                    let mut right = [0.0_f32; MAX_BLOCK_FRAMES];
                    for (l, r) in left.iter_mut().zip(&mut right) {
                        seed ^= seed << 13;
                        seed ^= seed >> 17;
                        seed ^= seed << 5;
                        *l = (seed as f32 / u32::MAX as f32) * 2.0 - 1.0;
                        *r = -*l;
                    }
                    eq.process(&mut [&mut left, &mut right]);
                    peak = left.iter().chain(&right).fold(peak, |p, x| p.max(x.abs()));
                    assert!(left.iter().chain(&right).all(|x| x.is_finite()));
                }
                assert!(peak < 1000.0, "{rate:?} {pattern:?}: {peak}");
            }
        }
    }

    #[test]
    fn reset_clears_state_and_settles_targets() {
        for rate in SampleRate::ALL {
            let mut used = eq(rate, Width::Mono, &[]);
            let mut signal: Vec<f32> = (0..4096).map(|n| (0.03 * n as f32).sin()).collect();
            used.set_param(ParamId(5), 12.0);
            used.set_param(ParamId(OUTPUT_ID), -3.0);
            for block in signal.chunks_mut(MAX_BLOCK_FRAMES) {
                used.process(&mut [block]);
            }
            used.reset();
            let mut fresh = eq(rate, Width::Mono, &[(5, 12.0), (OUTPUT_ID, -3.0)]);
            let mut a: Vec<f32> = (0..2048).map(|n| (0.11 * n as f32).sin()).collect();
            let mut b = a.clone();
            used.process(&mut [&mut a]);
            fresh.process(&mut [&mut b]);
            assert_eq!(a, b);
            let mut silence = [0.0_f32; 256];
            used.reset();
            used.process(&mut [&mut silence]);
            assert!(silence.iter().all(|&x| x == 0.0));
        }
    }

    /// The response of one band at `gain` with `curve`, in dB, at `steps`
    /// third-octaves above its centre.
    fn one_band_db(rate: SampleRate, curve: f32, gain: f32, steps: f64) -> f64 {
        let params = [(ParamId(18), gain), (ParamId(CURVE_ID), curve)];
        let response =
            Response::new(crate::FxKind::GraphicEq, params, rate).expect("a filter kind");
        f64::from(response.db((1000.0 * 10.0_f64.powf(0.1 * steps)) as f32))
    }

    /// Every curve keeps the band gain at the centre. Constant Q is the
    /// same at every gain; proportional Q is wider at small gains and
    /// narrower at large ones; Digi-Q is narrower at every gain; Hybrid
    /// boosts as proportional Q and cuts as Digi-Q. The kernel renders what
    /// the response shows.
    #[test]
    fn curves_set_the_band_width_and_keep_the_centre_gain() {
        for rate in SampleRate::ALL {
            for curve in [0.0, 1.0, 2.0, 3.0] {
                for gain in [-12.0_f32, -3.0, 3.0, 12.0] {
                    let centre = one_band_db(rate, curve, gain, 0.0);
                    assert!((centre - f64::from(gain)).abs() < 1e-5, "{rate:?} {curve}");
                    let rendered = rendered_db(
                        rate,
                        &[(CURVE_ID, curve), (18, gain)],
                        1000.0 * 10.0_f64.powf(0.1),
                    );
                    let shown = one_band_db(rate, curve, gain, 1.0);
                    assert!((rendered - shown).abs() < 0.05, "{rate:?} {curve} {gain}");
                }
            }
            // The neighbour leakage as a share of the band gain.
            let leak =
                |curve: f32, gain: f32| one_band_db(rate, curve, gain, 1.0) / f64::from(gain);
            for gain in [3.0, 12.0] {
                assert!(leak(2.0, gain) < leak(0.0, gain), "{rate:?} {gain}");
            }
            assert!(leak(1.0, 3.0) > leak(0.0, 3.0), "{rate:?}");
            assert!(leak(1.0, 12.0) < leak(0.0, 12.0), "{rate:?}");
            assert!((leak(3.0, 3.0) - leak(1.0, 3.0)).abs() < 1e-9);
            assert!((leak(3.0, -12.0) - leak(2.0, -12.0)).abs() < 1e-9);
            // Proportional Q equals constant Q at 6 dB.
            assert!((leak(1.0, 6.0) - leak(0.0, 6.0)).abs() < 1e-9, "{rate:?}");
        }
    }

    /// Constant Q, the default, is bit-identical to choosing it, and a
    /// curve change applies to settled bands at once.
    #[test]
    fn constant_q_is_the_default_and_curve_changes_apply_at_once() {
        for rate in SampleRate::ALL {
            let input: Vec<f32> = (0..2048).map(|n| (0.05 * n as f32).sin() * 0.3).collect();
            let run = |params: &[(u16, f32)], later: Option<f32>| {
                let mut eq = eq(rate, Width::Mono, params);
                if let Some(curve) = later {
                    eq.set_param(ParamId(CURVE_ID), curve);
                }
                let mut output = input.clone();
                eq.process(&mut [&mut output]);
                output.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
            };
            let bands = [(5, 6.0), (18, -9.0), (27, 12.0)];
            let plain = run(&bands, None);
            let chosen = run(&[bands.as_slice(), &[(CURVE_ID, 0.0)]].concat(), None);
            assert_eq!(plain, chosen, "{rate:?}");
            for curve in [1.0, 2.0, 3.0] {
                let set_first = run(&[bands.as_slice(), &[(CURVE_ID, curve)]].concat(), None);
                assert_ne!(set_first, plain, "{rate:?} {curve}");
                assert_eq!(run(&bands, Some(curve)), set_first, "{rate:?} {curve}");
            }
        }
    }
}
