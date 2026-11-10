//! Vector cases for the signal generator. See `spec/dsp/generator.md`.

use lambda_dsp::SampleRate;
use lambda_dsp::generator::{Generator, MAX_LEVEL_DB, NOISE_SEED};

use crate::{
    Error,
    data::{Bundle, Case, Check, Event, Operation, Plane, parameters, validate_parameters},
};

/// The kind code of the generator file: not an FX wire code.
pub(crate) const KIND: u16 = 256;

/// The block lengths of every case, repeated and cut at event frames.
const BLOCKS: [u32; 4] = [1, 31, 480, 512];

/// One case: a name, its initial parameter changes, its events (frame, ID,
/// value at 48 kHz frames; doubled at 96 kHz) and its length at 48 kHz.
struct Point {
    name: &'static str,
    changes: Vec<(u16, f32)>,
    events: Vec<(u32, u16, f32)>,
    frames: u32,
    noise: bool,
}

fn points() -> Vec<Point> {
    vec![
        Point {
            name: "sine_1k",
            changes: vec![(4, 1.0)],
            events: vec![],
            frames: 4_800,
            noise: false,
        },
        Point {
            name: "sine_steps",
            changes: vec![(2, 100.0), (4, 1.0)],
            events: vec![
                (2_400, 2, 10_000.0),
                (3_600, 3, -40.0),
                (4_800, 2, 20.0),
                (6_000, 4, 0.0),
            ],
            frames: 7_200,
            noise: false,
        },
        Point {
            name: "white",
            changes: vec![(1, 1.0), (4, 1.0)],
            events: vec![],
            frames: 8_192,
            noise: true,
        },
        Point {
            name: "pink",
            changes: vec![(1, 2.0), (4, 1.0)],
            events: vec![],
            frames: 8_192,
            noise: true,
        },
        Point {
            name: "pink_top_level",
            changes: vec![(1, 2.0), (3, MAX_LEVEL_DB), (4, 1.0)],
            events: vec![],
            frames: 8_192,
            noise: true,
        },
        Point {
            name: "kind_changes",
            changes: vec![(4, 1.0)],
            events: vec![(1_200, 1, 2.0), (2_400, 1, 1.0), (3_600, 4, 0.0)],
            frames: 4_800,
            noise: true,
        },
    ]
}

pub(crate) fn render() -> Result<(String, Bundle), Error> {
    let mut cases = Vec::new();
    for rate in SampleRate::ALL {
        for point in points() {
            cases.push(case(rate, &point)?);
        }
    }
    Ok((
        "generator".to_owned(),
        Bundle {
            version: 1,
            kind: KIND,
            name: "Signal generator".to_owned(),
            spec: "spec/dsp/generator.md".to_owned(),
            cases,
            audio: Vec::new(),
        },
    ))
}

fn case(rate: SampleRate, point: &Point) -> Result<Case, Error> {
    let scale = rate.hz() / 48_000;
    let frames = point.frames * scale;
    let events: Vec<Event> = (point.events.iter())
        .map(|&(frame, id, value)| Event {
            frame: frame * scale,
            id,
            value,
        })
        .collect();
    let params = parameters(Generator::PARAMS, &point.changes);
    validate_parameters(Generator::PARAMS, &params, &events)?;
    let mut generator = Generator::new(rate);
    for param in &params {
        generator.set_param(lambda_dsp::ParamId(param.id), param.value);
    }
    let mut output = vec![0.0; frames as usize];
    let mut blocks = Vec::new();
    let mut first = 0_u32;
    let mut pattern = BLOCKS.iter().cycle();
    while first < frames {
        for event in events.iter().filter(|event| event.frame == first) {
            generator.set_param(lambda_dsp::ParamId(event.id), event.value);
        }
        let next_event = (events.iter())
            .map(|event| event.frame)
            .filter(|&frame| frame > first)
            .min()
            .unwrap_or(frames);
        let length = pattern.next().copied().unwrap_or(1);
        let end = (first + length).min(frames).min(next_event);
        generator.render(&mut output[first as usize..end as usize]);
        blocks.push(end - first);
        first = end;
    }
    Ok(Case {
        name: point.name.to_owned(),
        rate_hz: rate.hz(),
        input_width: 0,
        output_width: 1,
        frames,
        parameters: params,
        events,
        input: Vec::new(),
        expected: vec![Plane::pack(&output)?],
        checks: vec![
            Check::SampleError {
                absolute: 1e-6,
                relative: 0.0,
            },
            Check::ZeroReferenceError { absolute: 0.0 },
            Check::FinitePeak {
                exclusive_limit: 1.0,
            },
        ],
        stimulus: "none: the generator has no input".to_owned(),
        seed: point.noise.then_some(NOISE_SEED),
        blocks,
        reductions_db: Vec::new(),
        peaks: Vec::new(),
        note: "A new generator, then every listed parameter in table order before frame 0, \
               with no reset: the level and on ramps start at frame 0. A silent block writes \
               zeros here."
            .to_owned(),
        latency_frames: 0,
        destination: Vec::new(),
        operation: Operation::Generator,
        expected_first_frame: 0,
    })
}
