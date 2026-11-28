//! Vector cases for the preamp model. See `spec/dsp/preamp_model.md`.

use lambda_dsp::preamp_model::{PARAMS, PreampModel};
use lambda_dsp::{SampleRate, Width};

use crate::{
    Error,
    data::{Bundle, Case, Check, Event, Operation, Plane, parameters, validate_parameters},
    stimulus::Stimulus,
};

/// The kind code of the preamp model file: not an FX wire code.
pub(crate) const KIND: u16 = 259;

/// The block lengths of every case, repeated and cut at event frames.
const BLOCKS: [u32; 4] = [1, 31, 480, 512];

/// One case: a name, its parameter changes before reset, its events
/// (frame at 48 kHz, ID, value), its stimulus, its length at 48 kHz and
/// whether the output is an exact delay of the input.
struct Point {
    name: String,
    changes: Vec<(u16, f32)>,
    events: Vec<(u32, u16, f32)>,
    stimulus: Stimulus,
    frames: u32,
    exact: bool,
}

const SINE: Stimulus = Stimulus::Sine {
    frequency_hz: 1000,
    amplitude: 0.25,
};

/// Each model, each stage and voice choice, with a name.
fn settings() -> Vec<(String, Vec<(u16, f32)>)> {
    let mut all = Vec::new();
    for (one, two, hi) in [
        (0_u8, 0_u8, 0_u8),
        (1, 0, 0),
        (0, 1, 0),
        (0, 2, 0),
        (1, 1, 1),
        (0, 2, 1),
    ] {
        all.push((
            format!("dual-valve-{one}-{two}-hi{hi}"),
            vec![
                (1, 1.0),
                (4, f32::from(one)),
                (5, f32::from(two)),
                (7, f32::from(hi)),
            ],
        ));
    }
    for voice in 0..6_u8 {
        all.push((
            format!("tube-stage-voice-{voice}"),
            vec![(1, 2.0), (8, f32::from(voice))],
        ));
    }
    all.push(("transformer".to_owned(), vec![(1, 3.0)]));
    all
}

fn points() -> Vec<Point> {
    let mut points = Vec::new();
    for (name, changes) in settings() {
        points.push(Point {
            name: format!("{name}-sine"),
            changes: changes.clone(),
            events: Vec::new(),
            stimulus: SINE,
            frames: 1_024,
            exact: false,
        });
        let mut impulse = changes;
        impulse.push((3, 0.0));
        points.push(Point {
            name: format!("{name}-impulse"),
            changes: impulse,
            events: Vec::new(),
            stimulus: Stimulus::Impulse {
                amplitude: 1e-4,
                side: 0,
            },
            frames: 64,
            exact: false,
        });
    }
    let controls = vec![
        (1, 1.0),
        (3, 24.0),
        (5, 2.0),
        (6, 80.0),
        (7, 1.0),
        (9, -6.0),
        (10, -12.0),
    ];
    points.push(Point {
        name: "dual-valve-controls-sweep".to_owned(),
        changes: controls,
        events: Vec::new(),
        stimulus: Stimulus::Sweep,
        frames: 2_400,
        exact: false,
    });
    points.push(Point {
        name: "transformer-controls-sweep".to_owned(),
        changes: vec![(1, 3.0), (3, 30.0), (9, 6.0), (10, -12.0)],
        events: Vec::new(),
        stimulus: Stimulus::Sweep,
        frames: 2_400,
        exact: false,
    });
    points.push(Point {
        name: "in-off".to_owned(),
        changes: vec![(1, 1.0), (2, 0.0), (3, 30.0)],
        events: Vec::new(),
        stimulus: Stimulus::Sweep,
        frames: 1_024,
        exact: true,
    });
    points.push(Point {
        name: "model-off".to_owned(),
        changes: vec![(1, 0.0), (3, 30.0)],
        events: Vec::new(),
        stimulus: Stimulus::Sweep,
        frames: 1_024,
        exact: true,
    });
    points.push(Point {
        name: "model-crossfade-queued".to_owned(),
        changes: vec![(1, 1.0)],
        events: vec![(256, 1, 3.0), (512, 1, 2.0), (600, 8, 5.0)],
        stimulus: SINE,
        frames: 3_200,
        exact: false,
    });
    points.push(Point {
        name: "switch-and-ramp-changes".to_owned(),
        changes: vec![(1, 1.0)],
        events: vec![
            (64, 5, 1.0),
            (64, 3, 20.0),
            (600, 7, 1.0),
            (600, 6, 0.0),
            (1_200, 2, 0.0),
            (1_800, 2, 1.0),
            (1_800, 9, 6.0),
            (1_800, 10, -6.0),
        ],
        stimulus: SINE,
        frames: 2_880,
        exact: false,
    });
    points
}

pub(crate) fn render() -> Result<(String, Bundle), Error> {
    let mut cases = Vec::new();
    for rate in SampleRate::ALL {
        for width in Width::ALL {
            for point in points() {
                cases.push(case(rate, width, &point)?);
            }
        }
    }
    Ok((
        "preamp_model".to_owned(),
        Bundle {
            version: 1,
            kind: KIND,
            name: "Preamp model".to_owned(),
            spec: "spec/dsp/preamp_model.md".to_owned(),
            cases,
            audio: Vec::new(),
        },
    ))
}

fn case(rate: SampleRate, width: Width, point: &Point) -> Result<Case, Error> {
    let scale = rate.hz() / 48_000;
    let frames = point.frames * scale;
    let events: Vec<Event> = (point.events.iter())
        .map(|&(frame, id, value)| Event {
            frame: frame * scale,
            id,
            value,
        })
        .collect();
    let params = parameters(&PARAMS, &point.changes);
    validate_parameters(&PARAMS, &params, &events)?;
    let mut preamp = PreampModel::new(rate, width.channels());
    for param in &params {
        preamp.set_param(param.id, param.value);
    }
    preamp.reset();
    let input = point.stimulus.render(rate, width, frames);
    let mut output = input.clone();
    let mut blocks = Vec::new();
    let mut first = 0_u32;
    let mut pattern = BLOCKS.iter().cycle();
    while first < frames {
        for event in events.iter().filter(|event| event.frame == first) {
            preamp.set_param(event.id, event.value);
        }
        let next_event = (events.iter())
            .map(|event| event.frame)
            .filter(|&frame| frame > first)
            .min()
            .unwrap_or(frames);
        let length = pattern.next().copied().unwrap_or(1);
        let end = (first + length).min(frames).min(next_event);
        let range = first as usize..end as usize;
        match output.as_mut_slice() {
            [left, right] => preamp.process_stereo(&mut left[range.clone()], &mut right[range]),
            [mono] => preamp.process_mono(&mut mono[range]),
            _ => return Err(Error::InvalidConfig),
        }
        blocks.push(end - first);
        first = end;
    }
    let checks = if point.exact {
        vec![Check::ExactSamples]
    } else if matches!(point.stimulus, Stimulus::Impulse { .. }) {
        vec![
            Check::PeakFrame {
                channel: 0,
                frame: PreampModel::LATENCY,
            },
            Check::SampleError {
                absolute: 2e-7,
                relative: 2e-3,
            },
        ]
    } else {
        vec![
            Check::SampleError {
                absolute: 1e-4,
                relative: 2e-3,
            },
            Check::RmsError {
                absolute: 2e-5,
                relative: 2e-3,
            },
            Check::FinitePeak {
                exclusive_limit: 64.0,
            },
        ]
    };
    let width_channels = u8::try_from(width.channels()).map_err(|_| Error::InvalidConfig)?;
    Ok(Case {
        name: point.name.clone(),
        rate_hz: rate.hz(),
        input_width: width_channels,
        output_width: width_channels,
        frames,
        parameters: params,
        events,
        input: input
            .iter()
            .map(|plane| Plane::pack(plane))
            .collect::<Result<_, _>>()?,
        expected: output
            .iter()
            .map(|plane| Plane::pack(plane))
            .collect::<Result<_, _>>()?,
        checks,
        stimulus: point.stimulus.describe(),
        seed: None,
        blocks,
        reductions_db: Vec::new(),
        peaks: Vec::new(),
        note: "A new stage, every listed parameter in table order, then reset. Events occur \
               before the indexed frame. Stereo sides share every ramp and crossfade."
            .to_owned(),
        latency_frames: PreampModel::LATENCY,
        destination: Vec::new(),
        operation: Operation::PreampModel,
        expected_first_frame: 0,
    })
}
