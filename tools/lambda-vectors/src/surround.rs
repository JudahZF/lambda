//! Vector cases for the bus formats: the panner gains and the fold to
//! stereo. See `spec/dsp/base.md`, "Bus formats".

use lambda_dsp::SampleRate;
use lambda_dsp::surround::{BusFormat, Position, fold_frame, lcr_gains, position_gains};

use crate::base::{direct_parameter, make_case};
use crate::{
    Error,
    data::{Bundle, Case, Check, Operation},
};

/// The kind code of the bus format file: not an FX wire code.
pub(crate) const KIND: u16 = 257;

/// The surround formats with a position control (LCR uses the pan).
const POSITIONED: [BusFormat; 4] = [
    BusFormat::Surround51,
    BusFormat::Surround71,
    BusFormat::Surround514,
    BusFormat::Surround714,
];

pub(crate) fn render() -> Result<(String, Bundle), Error> {
    let mut cases = Vec::new();
    for rate in SampleRate::ALL {
        cases_at(rate, &mut cases)?;
    }
    Ok((
        "panner".to_owned(),
        Bundle {
            version: 1,
            kind: KIND,
            name: "Bus formats: panner gains and fold".to_owned(),
            spec: "spec/dsp/base.md".to_owned(),
            cases,
            audio: Vec::new(),
        },
    ))
}

/// Every case at `rate`. The gains and the fold do not depend on the rate;
/// both rates are stored so that each case identity has both.
fn cases_at(rate: SampleRate, cases: &mut Vec<Case>) -> Result<(), Error> {
    for pan in [-1.0, -0.5, 0.0, 0.5, 1.0] {
        for centre in [0.0, 0.5, 1.0] {
            let gains = lcr_gains(pan, centre);
            cases.push(gain_case(
                &format!("lcr-pan{pan}-centre{centre}"),
                rate,
                BusFormat::Lcr,
                &gains,
                vec![
                    direct_parameter(1, "format", f32::from(BusFormat::Lcr.code())),
                    direct_parameter(5, "centre", centre),
                    direct_parameter(6, "pan", pan),
                ],
            )?);
        }
    }
    for format in POSITIONED {
        for position in points(format) {
            let gains = position_gains(format, position);
            let name = format!(
                "{}-az{}-el{}-div{}-centre{}",
                format.name(),
                position.azimuth,
                position.elevation,
                position.divergence,
                position.centre
            );
            cases.push(gain_case(
                &name,
                rate,
                format,
                &gains,
                vec![
                    direct_parameter(1, "format", f32::from(format.code())),
                    direct_parameter(2, "azimuth", position.azimuth),
                    direct_parameter(3, "elevation", position.elevation),
                    direct_parameter(4, "divergence", position.divergence),
                    direct_parameter(5, "centre", position.centre),
                ],
            )?);
        }
    }
    for format in [BusFormat::Lcr].into_iter().chain(POSITIONED) {
        cases.push(fold_case(rate, format)?);
    }
    Ok(())
}

/// The named points of one format: every ear-layer loudspeaker's azimuth,
/// points between pairs and at the back, the centre share, divergence and
/// (with a height layer) elevation steps.
fn points(format: BusFormat) -> Vec<Position> {
    let mut points: Vec<Position> = format
        .speakers()
        .iter()
        .filter(|speaker| !speaker.height && speaker.label != "LFE")
        .map(|speaker| {
            #[allow(clippy::cast_possible_truncation, reason = "whole degrees")]
            let azimuth = speaker.azimuth as f32;
            Position {
                azimuth,
                ..Position::default()
            }
        })
        .collect();
    for azimuth in [-15.0, 15.0, 60.0, -100.0, 180.0] {
        for centre in [0.0, 0.5, 1.0] {
            points.push(Position {
                azimuth,
                centre,
                ..Position::default()
            });
        }
    }
    for divergence in [0.5, 1.0] {
        points.push(Position {
            divergence,
            ..Position::default()
        });
    }
    if format.has_height() {
        for elevation in [15.0, 30.0, 60.0] {
            points.push(Position {
                azimuth: 45.0,
                elevation,
                ..Position::default()
            });
        }
    }
    points
}

/// One frame of unit input and one expected plane per channel: its gain.
fn gain_case(
    name: &str,
    rate: SampleRate,
    format: BusFormat,
    gains: &[f32],
    parameters: Vec<crate::data::Parameter>,
) -> Result<Case, Error> {
    let input = vec![vec![1.0]];
    let output: Vec<Vec<f32>> = gains[..format.channels()]
        .iter()
        .map(|gain| vec![*gain])
        .collect();
    let mut case = make_case(name, rate, &input, &output, Operation::Panner)?;
    case.parameters = parameters;
    case.checks = vec![Check::SampleError {
        absolute: 2e-7,
        relative: 0.0,
    }];
    "One frame of 1.0 in; each output plane holds one channel's gain, in the format's order (LFE 0). The gains do not depend on the rate. Exact 0 and 1 where the exact-terms rule applies.".clone_into(&mut case.note);
    Ok(case)
}

/// Four frames with distinct values on each channel, and their fold.
fn fold_case(rate: SampleRate, format: BusFormat) -> Result<Case, Error> {
    let channels = format.channels();
    #[allow(clippy::cast_precision_loss, reason = "small counts")]
    let input: Vec<Vec<f32>> = (0..channels)
        .map(|k| {
            (0..4)
                .map(|n| ((k * 4 + n) as f32 + 1.0) / 64.0 * if k % 2 == 0 { 1.0 } else { -1.0 })
                .collect()
        })
        .collect();
    let mut output = vec![vec![0.0; 4]; 2];
    for n in 0..4 {
        let [left, right] = fold_frame(format, |k| input[k][n]);
        output[0][n] = left;
        output[1][n] = right;
    }
    let mut case = make_case(
        &format!("fold-{}", format.name()),
        rate,
        &input,
        &output,
        Operation::Fold,
    )?;
    case.parameters = vec![direct_parameter(1, "format", f32::from(format.code()))];
    case.checks = vec![Check::SampleError {
        absolute: 2e-7,
        relative: 0.0,
    }];
    "Input planes are the bus channels in the format's order; output planes are Lo and Ro. LFE is dropped.".clone_into(&mut case.note);
    Ok(case)
}
