//! Base strip primitives, including mono expansion and ordered additions.

use lambda_dsp::{
    Kernel, KernelConfig, MAX_BLOCK_FRAMES, ParamId, SampleRate, Width,
    base::{
        AlignmentDelay, Base, GainStage, MAX_ALIGNMENT_MS, MAX_BUS_DELAY_MS, Mute, Pan, PeakMeter,
        Polarity, Send, StereoImage, StereoMode, delay_samples, sum_into,
    },
};

use crate::{
    Error,
    data::{
        Bundle, Case, Check, Event, Operation, Parameter, Plane, parameters, validate_parameters,
    },
    stimulus::{NOISE_SEED, Stimulus},
};

/// The channel alignment ring of the Qubit role. The 10 ms alignment cases
/// keep it, so `base.cbor` does not change with the PC engine's range.
const QUBIT_ALIGNMENT_MS: f32 = 10.0;

pub(crate) fn render() -> Result<(String, Bundle), Error> {
    let mut cases = Vec::new();
    for rate in SampleRate::ALL {
        for width in Width::ALL {
            composition(rate, width, &mut cases)?;
            gain(rate, width, &mut cases)?;
            polarity(rate, width, &mut cases)?;
            alignment(rate, width, &mut cases)?;
            bus_delay(rate, width, &mut cases)?;
            mute(rate, width, &mut cases)?;
            pan_send(rate, width, &mut cases)?;
            meter(rate, width, &mut cases)?;
        }
        ordered_sum(rate, &mut cases)?;
        stereo_image(rate, &mut cases)?;
    }
    Ok((
        "base".to_owned(),
        Bundle {
            version: 1,
            kind: 0,
            name: "Base operations".to_owned(),
            spec: "spec/dsp/base.md".to_owned(),
            cases,
            audio: Vec::new(),
        },
    ))
}

pub(crate) fn make_case(
    name: &str,
    rate: SampleRate,
    input: &[Vec<f32>],
    output: &[Vec<f32>],
    operation: Operation,
) -> Result<Case, Error> {
    let frames = u32::try_from(output[0].len()).map_err(|_| Error::TooManyFrames)?;
    let input_width = u8::try_from(input.len()).map_err(|_| Error::InvalidConfig)?;
    let output_width = u8::try_from(output.len()).map_err(|_| Error::InvalidConfig)?;
    let mut blocks = Vec::new();
    let mut remaining = frames;
    while remaining != 0 {
        let count = remaining.min(1024);
        blocks.push(count);
        remaining -= count;
    }
    Ok(Case {
        name: name.to_owned(),
        rate_hz: rate.hz(),
        input_width,
        output_width,
        frames,
        parameters: Vec::new(),
        events: Vec::new(),
        input: input
            .iter()
            .map(|plane| Plane::pack(plane))
            .collect::<Result<_, _>>()?,
        expected: output
            .iter()
            .map(|plane| Plane::pack(plane))
            .collect::<Result<_, _>>()?,
        checks: vec![Check::SampleError {
            absolute: 2e-6,
            relative: 0.0,
        }],
        stimulus: String::new(),
        seed: None,
        blocks,
        reductions_db: Vec::new(),
        peaks: Vec::new(),
        note: "Reset at listed targets before frame 0. Commands occur before the indexed sample."
            .to_owned(),
        latency_frames: 0,
        destination: Vec::new(),
        operation,
        expected_first_frame: 0,
    })
}

pub(crate) fn direct_parameter(id: u16, key: &str, value: f32) -> Parameter {
    Parameter {
        id,
        key: key.to_owned(),
        value,
    }
}

fn composition(rate: SampleRate, width: Width, cases: &mut Vec<Case>) -> Result<(), Error> {
    let points = [
        ("default", Vec::new()),
        (
            "trim6_delay23_fader_minus6_pan50",
            vec![
                (1, 6.0),
                (2, 1.0),
                (
                    3,
                    match rate {
                        SampleRate::Hz48000 => 23_000.0 / 48_000.0,
                        SampleRate::Hz96000 => 23_000.0 / 96_000.0,
                    },
                ),
                (5, -6.0),
                (6, 50.0),
                (7, 0.0),
            ],
        ),
    ];
    for (name, changes) in points {
        let params = parameters(Base::PARAMS, &changes);
        validate_parameters(Base::PARAMS, &params, &[])?;
        for stimulus in [
            Stimulus::Impulse {
                amplitude: 1.0,
                side: 0,
            },
            Stimulus::Sweep,
            Stimulus::Levels,
            Stimulus::Noise,
        ] {
            let frames = 1024 * rate.hz() / 48_000;
            let input = stimulus.render(rate, width, frames);
            let mut output = input.clone();
            let config =
                KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).ok_or(Error::InvalidConfig)?;
            let mut kernel = Base::new(&config);
            for param in &params {
                kernel.set_param(ParamId(param.id), param.value);
            }
            kernel.reset();
            let mut peaks = Vec::new();
            for first in (0..frames as usize).step_by(MAX_BLOCK_FRAMES) {
                let end = (first + MAX_BLOCK_FRAMES).min(frames as usize);
                let mut channels: Vec<_> = output
                    .iter_mut()
                    .map(|plane| &mut plane[first..end])
                    .collect();
                kernel.process(&mut channels);
                peaks.push(kernel.meter.read_and_reset());
            }
            let mut case = make_case(
                &format!(
                    "strip-{name}-{}",
                    match stimulus {
                        Stimulus::Impulse { .. } => "impulse",
                        Stimulus::Sweep => "sweep",
                        Stimulus::Levels => "levels",
                        _ => "noise",
                    }
                ),
                rate,
                &input,
                &output,
                Operation::Base,
            )?;
            case.parameters.clone_from(&params);
            case.peaks = peaks;
            case.stimulus = stimulus.describe();
            case.checks.push(Check::PeaksError { absolute: 2e-7 });
            if matches!(stimulus, Stimulus::Noise) {
                case.seed = Some(NOISE_SEED);
            }
            cases.push(case);
        }
    }
    Ok(())
}

fn gain(rate: SampleRate, width: Width, cases: &mut Vec<Case>) -> Result<(), Error> {
    let ramp = rate.hz() / 100;
    let frames = 4 * (ramp + 1);
    let input = vec![vec![1.0; frames as usize]; width.channels()];
    let mut output = input.clone();
    let mut stage = GainStage::new(rate, 0.0);
    let mut events = Vec::new();
    for (index, db) in [24.0, -6.0, f32::NEG_INFINITY, 0.0].into_iter().enumerate() {
        let first = u32::try_from(index).map_err(|_| Error::TooManyFrames)? * (ramp + 1);
        events.push(Event {
            frame: first,
            id: 1,
            value: db,
        });
        stage.set_gain_db(db);
        for n in first..=first + ramp {
            let value = stage.next_gain();
            for channel in &mut output {
                channel[n as usize] = value;
            }
        }
    }
    let mut case = make_case("gain-endpoints", rate, &input, &output, Operation::Gain)?;
    case.parameters.push(direct_parameter(1, "gain_db", 0.0));
    case.events = events;
    case.checks = vec![Check::ScaledMaximumError { scale: 2e-6 }];
    "Tolerance is 2e-6*max(1,abs(reference)), not the sum of its terms. Commands begin from each preceding settled target; off and the final ramp frame must match exactly.".clone_into(&mut case.note);
    "constant unity; targets +24, -6, -inf, 0 dB".clone_into(&mut case.stimulus);
    cases.push(case);
    Ok(())
}

fn polarity(rate: SampleRate, width: Width, cases: &mut Vec<Case>) -> Result<(), Error> {
    let input = if width == Width::Mono {
        vec![vec![0.25, -0.75, 0.0, 1.0]]
    } else {
        vec![vec![0.25, -0.75, 0.0, 1.0], vec![-0.5, 0.1, -1.0, 0.0]]
    };
    for side in 0..width.channels() {
        let mut output = input.clone();
        Polarity::Inverted.process(&mut output[side]);
        let mut case = make_case(
            &format!("polarity-side{side}"),
            rate,
            &input,
            &output,
            Operation::Polarity,
        )?;
        case.parameters.push(direct_parameter(
            1,
            "inverted_side",
            if side == 0 { 0.0 } else { 1.0 },
        ));
        case.checks = vec![Check::ExactSamples];
        cases.push(case);
    }
    Ok(())
}

#[allow(
    clippy::cast_precision_loss,
    reason = "all alignment frame counts are at most 960 and are exact in f32"
)]
fn alignment(rate: SampleRate, width: Width, cases: &mut Vec<Case>) -> Result<(), Error> {
    let maximum = rate.hz() / 100;
    for delay in [0, 1, 23, maximum] {
        let frames = 2 * maximum + delay + 2;
        let mut input = vec![vec![0.0; frames as usize]; width.channels()];
        for channel in &mut input {
            channel[0] = 1.0;
        }
        let mut output = input.clone();
        for channel in &mut output {
            let mut align = AlignmentDelay::new(rate, QUBIT_ALIGNMENT_MS);
            align.set_delay_samples(delay as usize);
            align.reset();
            align.process(channel);
        }
        let mut case = make_case(
            &format!("alignment-integer-{delay}"),
            rate,
            &input,
            &output,
            Operation::Alignment,
        )?;
        case.parameters
            .push(direct_parameter(1, "delay_samples", delay as f32));
        case.checks = vec![
            Check::ExactSamples,
            Check::PeakFrame {
                channel: 0,
                frame: delay,
            },
        ];
        cases.push(case);
    }
    let fade = rate.hz() / 200;
    let frames = maximum + 1 + 2 * fade;
    let mut input = vec![vec![1.0; frames as usize]; width.channels()];
    for channel in &mut input {
        channel[..maximum as usize].fill(-1.0);
    }
    let mut output = input.clone();
    for channel in &mut output {
        let mut align = AlignmentDelay::new(rate, QUBIT_ALIGNMENT_MS);
        for (n, sample) in channel.iter_mut().enumerate() {
            if n == (maximum + 1) as usize {
                align.set_delay_samples(maximum as usize);
            }
            if n == (maximum + 1 + fade / 2) as usize {
                align.set_delay_samples(0);
            }
            *sample = align.process_sample(*sample);
        }
    }
    let mut case = make_case(
        "alignment-crossfade-queued-return",
        rate,
        &input,
        &output,
        Operation::Alignment,
    )?;
    case.parameters
        .push(direct_parameter(1, "delay_samples", 0.0));
    case.events = vec![
        Event {
            frame: maximum + 1,
            id: 1,
            value: maximum as f32,
        },
        Event {
            frame: maximum + 1 + fade / 2,
            id: 1,
            value: 0.0,
        },
    ];
    "Fill -1 for maximum frames, one +1, request maximum, request zero halfway through the fade. The first fade completes before the queued return begins. Final fade samples and queue timing are exact.".clone_into(&mut case.note);
    cases.push(case);
    Ok(())
}

/// The delay of a bus: the alignment delay with a 680 ms ring.
fn bus_delay(rate: SampleRate, width: Width, cases: &mut Vec<Case>) -> Result<(), Error> {
    ring_delay(
        rate,
        width,
        MAX_BUS_DELAY_MS,
        ("bus-delay-integer", Operation::BusDelay),
        cases,
    )
}

/// The channel alignment delay of the PC engine, 0 to 340 ms, in its own
/// file: `base.cbor` keeps the 10 ms cases of the Qubit role unchanged.
pub(crate) fn render_channel_delay() -> Result<(String, Bundle), Error> {
    let mut cases = Vec::new();
    for rate in SampleRate::ALL {
        for width in Width::ALL {
            ring_delay(
                rate,
                width,
                MAX_ALIGNMENT_MS,
                ("channel-delay-integer", Operation::ChannelDelay),
                &mut cases,
            )?;
        }
    }
    Ok((
        "channel_delay".to_owned(),
        Bundle {
            version: 1,
            kind: 0,
            name: "Channel alignment delay, PC engine".to_owned(),
            spec: "spec/dsp/base.md".to_owned(),
            cases,
            audio: Vec::new(),
        },
    ))
}

/// The alignment delay with a ring of `max_ms`, as cases `name-{delay}` of
/// `operation`. An impulse lands at exactly the requested sample, also
/// after the ring wraps.
#[allow(
    clippy::cast_precision_loss,
    reason = "delay frame counts are at most 65 280 and are exact in f32"
)]
fn ring_delay(
    rate: SampleRate,
    width: Width,
    max_ms: f32,
    (name, operation): (&str, Operation),
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let maximum =
        u32::try_from(delay_samples(rate, max_ms, max_ms)).map_err(|_| Error::InvalidConfig)?;
    for delay in [0, 1, 23, maximum] {
        let frames = maximum + delay + 2;
        let mut input = vec![vec![0.0; frames as usize]; width.channels()];
        for channel in &mut input {
            channel[0] = 1.0;
            channel[(maximum + 1) as usize] = -0.5;
        }
        let mut output = input.clone();
        for channel in &mut output {
            let mut delay_line = AlignmentDelay::new(rate, max_ms);
            delay_line.set_delay_samples(delay as usize);
            delay_line.reset();
            delay_line.process(channel);
        }
        let mut case = make_case(&format!("{name}-{delay}"), rate, &input, &output, operation)?;
        case.parameters
            .push(direct_parameter(1, "delay_samples", delay as f32));
        case.checks = vec![
            Check::ExactSamples,
            Check::PeakFrame {
                channel: 0,
                frame: delay,
            },
        ];
        "A unit impulse at frame 0 and -0.5 after one ring length. Both land exactly at the delay; every other sample is zero.".clone_into(&mut case.note);
        cases.push(case);
    }
    Ok(())
}

/// Renders a stereo image from `mode` and `width` after reset, with events
/// `(frame, id, value)`: 1 = mode code, 2 = width 0..1.
fn render_image(
    rate: SampleRate,
    mode: StereoMode,
    width: f32,
    events: &[Event],
    input: &[Vec<f32>],
) -> Vec<Vec<f32>> {
    let mut image = StereoImage::new(rate);
    image.set_mode(mode);
    image.set_width(width);
    image.reset();
    let (mut left, mut right) = (input[0].clone(), input[1].clone());
    let mut start = 0;
    for end in events
        .iter()
        .map(|event| event.frame as usize)
        .chain([left.len()])
    {
        image.process(&mut left[start..end], &mut right[start..end]);
        for event in events.iter().filter(|event| event.frame as usize == end) {
            match event.id {
                1 => {
                    if let Some(mode) = StereoMode::from_number(event.value) {
                        image.set_mode(mode);
                    }
                }
                _ => image.set_width(event.value),
            }
        }
        start = end;
    }
    vec![left, right]
}

/// The stereo mode and width of a stereo channel: each mode, three widths,
/// a width ramp, and a mode crossfade with a queued request.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "mode codes and frame counts are small whole numbers"
)]
fn stereo_image(rate: SampleRate, cases: &mut Vec<Case>) -> Result<(), Error> {
    let fade = rate.hz() / 200;
    let ramp = rate.hz() / 50;
    let input = |frames: u32| vec![vec![0.5; frames as usize], vec![-0.25; frames as usize]];
    let mut add = |name: String,
                   mode: StereoMode,
                   width: f32,
                   events: Vec<Event>,
                   frames: u32,
                   tolerance: f32|
     -> Result<(), Error> {
        let input = input(frames);
        let output = render_image(rate, mode, width, &events, &input);
        let mut case = make_case(&name, rate, &input, &output, Operation::StereoImage)?;
        case.parameters = vec![
            direct_parameter(1, "mode", f32::from(mode.code())),
            direct_parameter(2, "width", width),
        ];
        case.events = events;
        case.checks = vec![Check::SampleError {
            absolute: tolerance,
            relative: 0.0,
        }];
        "Left 0.5, right -0.25. Mode codes: 0 L/R, 1 R/L, 2 mono, 3 L/L, 4 R/R, 5 M/S."
            .clone_into(&mut case.note);
        cases.push(case);
        Ok(())
    };
    for mode in StereoMode::ALL {
        add(
            format!("stereo-mode-{}", mode.code()),
            mode,
            1.0,
            Vec::new(),
            16,
            2e-7,
        )?;
    }
    for width in [0.0, 0.5, 1.0] {
        let percent = (width * 100.0) as u32;
        add(
            format!("stereo-width-{percent}"),
            StereoMode::LeftRight,
            width,
            Vec::new(),
            16,
            2e-6,
        )?;
    }
    add(
        "stereo-width-change".to_owned(),
        StereoMode::LeftRight,
        1.0,
        vec![Event {
            frame: 1,
            id: 2,
            value: 0.0,
        }],
        ramp + 4,
        2e-6,
    )?;
    add(
        "stereo-mode-change-queued".to_owned(),
        StereoMode::LeftRight,
        1.0,
        vec![
            Event {
                frame: 1,
                id: 1,
                value: f32::from(StereoMode::RightLeft.code()),
            },
            Event {
                frame: 1 + fade / 2,
                id: 1,
                value: f32::from(StereoMode::Mono.code()),
            },
        ],
        3 * fade,
        2e-6,
    )?;
    Ok(())
}

fn mute(rate: SampleRate, width: Width, cases: &mut Vec<Case>) -> Result<(), Error> {
    let fade = rate.hz() / 200;
    let frames = 3 * fade + 1;
    let input = vec![vec![1.0; frames as usize]; width.channels()];
    let mut output = input.clone();
    let mut stage = Mute::new(rate);
    let events = vec![
        Event {
            frame: 0,
            id: 1,
            value: 1.0,
        },
        Event {
            frame: fade,
            id: 1,
            value: 0.0,
        },
        Event {
            frame: fade + fade / 2,
            id: 1,
            value: 1.0,
        },
    ];
    for n in 0..frames {
        for event in events.iter().filter(|event| event.frame == n) {
            stage.set_muted(event.value != 0.0);
        }
        let value = stage.next_gain();
        for channel in &mut output {
            channel[n as usize] = value;
        }
    }
    let mut case = make_case(
        "mute-unmute-retarget",
        rate,
        &input,
        &output,
        Operation::Mute,
    )?;
    case.parameters.push(direct_parameter(1, "muted", 0.0));
    case.events = events;
    case.checks = vec![Check::SampleError {
        absolute: 2e-7,
        relative: 0.0,
    }];
    "One shared per-frame mute control; exact zeros and final ramp frames are mandatory."
        .clone_into(&mut case.note);
    cases.push(case);
    Ok(())
}

fn pan_send(rate: SampleRate, width: Width, cases: &mut Vec<Case>) -> Result<(), Error> {
    for position in [-1.0, -0.5, 0.0, 0.5, 1.0] {
        let input = Stimulus::Levels.render(rate, width, 16);
        let mut pan = Pan::new(rate);
        pan.set_position(position);
        pan.reset();
        let mut output = vec![vec![0.0; 16]; 2];
        for n in 0..16 {
            let gains = pan.next_gains(width);
            for side in 0..2 {
                output[side][n] =
                    input[if width == Width::Mono { 0 } else { side }][n] * gains[side];
            }
        }
        let mut case = make_case(
            &format!("pan-or-balance-{position}"),
            rate,
            &input,
            &output,
            Operation::Pan,
        )?;
        case.parameters
            .push(direct_parameter(1, "position", position));
        case.checks = vec![Check::SampleError {
            absolute: 2e-7,
            relative: 0.0,
        }];
        "Mono uses equal-power pan to stereo; stereo uses balance without crossfeed. Endpoint zeros and unity gains must match exactly.".clone_into(&mut case.note);
        cases.push(case);
        let destination = vec![vec![0.25; 16], vec![-0.125; 16]];
        let mut output = destination.clone();
        let mut send = Send::new(rate);
        send.gain.set_gain_db(-6.0);
        send.pan.set_position(position);
        send.reset();
        let (left, right) = output.split_at_mut(1);
        if width == Width::Mono {
            send.add_mono(&input[0], &mut left[0], &mut right[0]);
        } else {
            send.add_stereo(&input[0], &input[1], &mut left[0], &mut right[0]);
        }
        let mut case = make_case(
            &format!("send-minus6-position{position}"),
            rate,
            &input,
            &output,
            Operation::Send,
        )?;
        case.parameters = vec![
            direct_parameter(1, "gain_db", -6.0),
            direct_parameter(2, "position", position),
        ];
        case.destination = destination
            .iter()
            .map(|plane| Plane::pack(plane))
            .collect::<Result<_, _>>()?;
        "Add to the recorded initial destination, do not overwrite it. Multiply by gain before pan or balance.".clone_into(&mut case.note);
        cases.push(case);
    }
    // A live position ramp tests the once-per-frame clock and midpoint retarget.
    let ramp = rate.hz() / 50;
    let frames = 2 * ramp;
    let input = vec![vec![1.0; frames as usize]; width.channels()];
    let mut output = vec![vec![0.0; frames as usize]; 2];
    let events = vec![
        Event {
            frame: 0,
            id: 1,
            value: -1.0,
        },
        Event {
            frame: ramp / 2,
            id: 1,
            value: 1.0,
        },
    ];
    let mut pan = Pan::new(rate);
    for n in 0..frames {
        for event in events.iter().filter(|event| event.frame == n) {
            pan.set_position(event.value);
        }
        let gains = pan.next_gains(width);
        output[0][n as usize] = gains[0];
        output[1][n as usize] = gains[1];
    }
    let mut case = make_case(
        "position-ramp-retarget",
        rate,
        &input,
        &output,
        Operation::Pan,
    )?;
    case.parameters.push(direct_parameter(1, "position", 0.0));
    case.events = events;
    cases.push(case);
    Ok(())
}

fn meter(rate: SampleRate, width: Width, cases: &mut Vec<Case>) -> Result<(), Error> {
    let input = if width == Width::Mono {
        vec![vec![-1.25, 0.5]]
    } else {
        vec![vec![-0.75, 0.5], vec![0.2, -0.9]]
    };
    let mut meter = PeakMeter::new(width);
    meter.accumulate(&input.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let first = meter.read_and_reset();
    let second = meter.read_and_reset();
    meter.reset();
    let reset = meter.read_and_reset();
    let mut case = make_case(
        "sample-peak-read-twice-and-reset",
        rate,
        &input,
        &input,
        Operation::Meter,
    )?;
    case.peaks = vec![first, second, reset];
    case.checks = vec![Check::PeaksError { absolute: 2e-7 }];
    "Accumulate all input, read twice, reset, read again. Last two reads and mono right are exactly zero. Audio output is unchanged.".clone_into(&mut case.note);
    cases.push(case);
    Ok(())
}

fn ordered_sum(rate: SampleRate, cases: &mut Vec<Case>) -> Result<(), Error> {
    for order in [
        [16_777_216.0, 1.0, -16_777_216.0],
        [16_777_216.0, -16_777_216.0, 1.0],
    ] {
        let input: Vec<_> = order.into_iter().map(|value| vec![value]).collect();
        let mut output = vec![vec![0.0]];
        for source in &input {
            sum_into(source, 1.0, &mut output[0]);
        }
        let mut case = make_case(
            if order[1] > 0.0 {
                "ordered-sum-rounds-to0"
            } else {
                "ordered-sum-rounds-to1"
            },
            rate,
            &input,
            &output,
            Operation::Sum,
        )?;
        case.destination.push(Plane::pack(&[0.0])?);
        case.parameters
            .push(direct_parameter(1, "linear_gain", 1.0));
        case.checks = vec![];
        "Input planes are ordered source contributions, not audio sides. CPU output is exactly 0 or 1. Diagnostic for FPGA only: its fan-in and fixed-point accumulator budget are not agreed. Do not impose f32 rounding on RTL.".clone_into(&mut case.note);
        cases.push(case);
    }
    Ok(())
}
