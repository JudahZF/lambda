//! Vector cases for the automixer. See `spec/dsp/automix.md`.

use lambda_dsp::SampleRate;
use lambda_dsp::automix::{DEFAULT_NOM_STEP_DB, DEFAULT_THRESHOLD_DB, Group, Member, Mode};

use crate::base::direct_parameter;
use crate::stimulus::sine;
use crate::{
    Error,
    data::{Bundle, Case, Check, Event, Operation, Parameter, Plane},
};

/// The kind code of the automix file: not an FX wire code.
pub(crate) const KIND: u16 = 258;

/// The block lengths of every case, repeated and cut at event frames.
const BLOCKS: [u32; 4] = [1, 31, 480, 512];

/// What one member hears at 48 kHz frames (doubled at 96 kHz).
#[derive(Clone, Copy)]
enum Signal {
    /// A sine of this frequency and peak level in dBFS from frame `from` to
    /// frame `to`, and the constant `rest` outside them.
    Sine {
        hz: u32,
        db: f32,
        from: u32,
        to: u32,
        rest: f32,
    },
    /// Noise of this peak level in dBFS, with this seed.
    Noise { db: f32, seed: u32 },
    /// A constant value: the reduction check needs an input with no zero.
    Constant(f32),
    /// Digital silence.
    Silence,
}

/// One member of a case: its sides, weight, participation, chair and
/// signal.
struct Voice {
    sides: u8,
    weight_db: f32,
    active: bool,
    chair: bool,
    signal: Signal,
}

/// One case: its mode, members, events (frame at 48 kHz, ID, value) and
/// length at 48 kHz.
struct Point {
    name: &'static str,
    mode: Mode,
    voices: Vec<Voice>,
    events: Vec<(u32, u16, f32)>,
    frames: u32,
}

const fn talk(hz: u32, db: f32) -> Voice {
    Voice {
        sides: 1,
        weight_db: 0.0,
        active: true,
        chair: false,
        signal: Signal::Sine {
            hz,
            db,
            from: 0,
            to: u32::MAX,
            rest: 0.0,
        },
    }
}

const fn constant(value: f32) -> Voice {
    Voice {
        signal: Signal::Constant(value),
        ..talk(0, 0.0)
    }
}

/// A gain-sharing case.
fn sharing(
    name: &'static str,
    voices: Vec<Voice>,
    events: Vec<(u32, u16, f32)>,
    frames: u32,
) -> Point {
    Point {
        name,
        mode: Mode::GainSharing,
        voices,
        events,
        frames,
    }
}

/// A NOM case.
fn nom(name: &'static str, voices: Vec<Voice>, events: Vec<(u32, u16, f32)>, frames: u32) -> Point {
    Point {
        name,
        mode: Mode::Nom,
        voices,
        events,
        frames,
    }
}

#[allow(clippy::too_many_lines, reason = "one short entry per case")]
fn points() -> Vec<Point> {
    let silent = || Voice {
        signal: Signal::Silence,
        ..talk(0, 0.0)
    };
    vec![
        sharing("one_member", vec![talk(440, -20.0)], vec![], 4_800),
        sharing(
            "two_equal",
            vec![constant(0.1), constant(0.1)],
            vec![],
            9_600,
        ),
        sharing(
            "one_talks",
            vec![
                talk(300, -20.0),
                Voice {
                    signal: Signal::Noise {
                        db: -70.0,
                        seed: 0x6175_746F,
                    },
                    ..talk(0, 0.0)
                },
            ],
            vec![],
            4_800,
        ),
        sharing(
            "silence_then_talk",
            vec![
                Voice {
                    signal: Signal::Sine {
                        hz: 500,
                        db: -20.0,
                        from: 2_400,
                        to: u32::MAX,
                        rest: 0.0,
                    },
                    ..silent()
                },
                silent(),
                silent(),
            ],
            vec![],
            7_200,
        ),
        sharing(
            "weights",
            vec![
                Voice {
                    weight_db: 6.0,
                    ..talk(440, -20.0)
                },
                talk(440, -20.0),
            ],
            vec![(3_600, 30, -6.0)],
            7_200,
        ),
        sharing(
            "leave_and_return",
            vec![talk(300, -20.0), talk(450, -20.0), talk(700, -26.0)],
            vec![(2_400, 51, 0.0), (4_800, 51, 1.0)],
            7_200,
        ),
        sharing(
            "stereo_member",
            vec![
                talk(300, -20.0),
                Voice {
                    sides: 2,
                    ..talk(450, -26.0)
                },
            ],
            vec![],
            4_800,
        ),
        sharing(
            "group_off",
            vec![talk(300, -20.0), talk(450, -20.0)],
            vec![(2_400, 50, 0.0), (2_400, 51, 0.0)],
            4_800,
        ),
        nom(
            "nom_two_open",
            vec![constant(0.1), constant(0.1)],
            vec![],
            9_600,
        ),
        nom(
            "nom_one_talks",
            vec![talk(300, -20.0), talk(450, -50.0)],
            vec![],
            9_600,
        ),
        nom(
            "nom_last_mic",
            vec![
                Voice {
                    signal: Signal::Sine {
                        hz: 300,
                        db: -20.0,
                        from: 0,
                        to: 2_400,
                        rest: 0.001,
                    },
                    ..talk(0, 0.0)
                },
                constant(0.001),
            ],
            vec![],
            40_800,
        ),
        nom(
            "nom_chair",
            vec![
                constant(0.1),
                Voice {
                    chair: true,
                    ..constant(0.1)
                },
            ],
            vec![(4_800, 51, 0.0)],
            9_600,
        ),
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
        "automix".to_owned(),
        Bundle {
            version: 1,
            kind: KIND,
            name: "Automixer".to_owned(),
            spec: "spec/dsp/automix.md".to_owned(),
            cases,
            audio: Vec::new(),
        },
    ))
}

/// The input sides of one member: a stereo member's right side is the
/// left side at −3 dB with its sign inverted.
fn sides(rate: SampleRate, voice: &Voice, frames: u32) -> Vec<Vec<f32>> {
    let scale = rate.hz() / 48_000;
    let left: Vec<f32> = match voice.signal {
        Signal::Sine {
            hz,
            db,
            from,
            to,
            rest,
        } => {
            let peak = lambda_dsp::db_to_gain(db);
            (0..frames)
                .map(|n| {
                    if n < from * scale || n >= to.saturating_mul(scale) {
                        return rest;
                    }
                    // Integer phase reduction, as the other stimuli do.
                    let turns = (u64::from(n) * u64::from(hz)) % u64::from(rate.hz());
                    #[allow(
                        clippy::cast_precision_loss,
                        reason = "the phase is below the u32 sample rate"
                    )]
                    let turns = turns as f64 / f64::from(rate.hz());
                    peak * sine(turns)
                })
                .collect()
        }
        Signal::Noise { db, seed } => {
            let peak = lambda_dsp::db_to_gain(db);
            let mut state = seed;
            (0..frames)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    #[allow(
                        clippy::cast_possible_truncation,
                        reason = "the 24-bit integer and power-of-two scale are exact in f32"
                    )]
                    let unit = (f64::from(state >> 8) / 8_388_608.0 - 1.0) as f32;
                    unit * peak
                })
                .collect()
        }
        Signal::Constant(value) => vec![value; frames as usize],
        Signal::Silence => vec![0.0; frames as usize],
    };
    let mut planes = vec![left];
    if voice.sides == 2 {
        let right = planes[0].iter().map(|&s| -s * 0.707_106_77).collect();
        planes.push(right);
    }
    planes
}

fn parameters(point: &Point) -> Vec<Parameter> {
    let count = u8::try_from(point.voices.len()).unwrap_or(u8::MAX);
    let mode = match point.mode {
        Mode::GainSharing => 0.0,
        Mode::Nom => 1.0,
    };
    let mut params = vec![
        direct_parameter(1, "members", f32::from(count)),
        direct_parameter(2, "mode", mode),
        direct_parameter(3, "threshold_db", DEFAULT_THRESHOLD_DB),
        direct_parameter(4, "nom_step_db", DEFAULT_NOM_STEP_DB),
    ];
    for (i, voice) in (0_u16..).zip(&point.voices) {
        params.push(direct_parameter(
            10 + i,
            &format!("width_{i}"),
            f32::from(voice.sides),
        ));
    }
    for (i, voice) in (0_u16..).zip(&point.voices) {
        params.push(direct_parameter(
            30 + i,
            &format!("weight_{i}"),
            voice.weight_db,
        ));
    }
    for (i, voice) in (0_u16..).zip(&point.voices) {
        params.push(direct_parameter(
            50 + i,
            &format!("active_{i}"),
            if voice.active { 1.0 } else { 0.0 },
        ));
    }
    for (i, voice) in (0_u16..).zip(&point.voices) {
        params.push(direct_parameter(
            70 + i,
            &format!("chair_{i}"),
            if voice.chair { 1.0 } else { 0.0 },
        ));
    }
    params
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
    let inputs: Vec<Vec<Vec<f32>>> = (point.voices.iter())
        .map(|voice| sides(rate, voice, frames))
        .collect();
    let (outputs, blocks) = process(rate, point, &inputs, &events, frames);
    let input: Vec<Plane> = (inputs.iter().flatten())
        .map(|plane| Plane::pack(plane))
        .collect::<Result<_, _>>()?;
    let expected: Vec<Plane> = (outputs.iter().flatten())
        .map(|plane| Plane::pack(plane))
        .collect::<Result<_, _>>()?;
    let width = u8::try_from(input.len()).map_err(|_| Error::InvalidConfig)?;
    let mut checks = vec![
        Check::SampleError {
            absolute: 1e-6,
            relative: 1e-5,
        },
        Check::FinitePeak {
            exclusive_limit: 4.0,
        },
    ];
    let target = match point.name {
        "two_equal" => Some(6.020_6),
        "nom_two_open" => Some(3.0),
        _ => None,
    };
    if let Some(target_db) = target {
        let window = 4_800 * scale;
        checks.push(Check::ReductionDb {
            first_frame: frames - window,
            frames: window,
            target_db,
            tolerance_db: 0.01,
        });
    }
    Ok(Case {
        name: point.name.to_owned(),
        rate_hz: rate.hz(),
        input_width: width,
        output_width: width,
        frames,
        parameters: parameters(point),
        events,
        input,
        expected,
        checks,
        stimulus:
            "Sines from portable libm, fixed-seed noise, constants and silence, one per member; \
                   a stereo member's right side is its left side at -3 dB, inverted."
                .to_owned(),
        seed: None,
        blocks,
        reductions_db: Vec::new(),
        peaks: Vec::new(),
        note: "Input and output planes are the members' sides in member order. Each member \
               starts with its listed weight and participation settled, a silent detector and a \
               closed gate; events set weight_i (ID 30 + i), active_i (ID 50 + i) or chair_i \
               (ID 70 + i) before their frame."
            .to_owned(),
        latency_frames: 0,
        destination: Vec::new(),
        operation: Operation::Automix,
        expected_first_frame: 0,
    })
}

/// Runs the members of `point` over `frames` of `inputs` in the listed
/// blocks, cut at the events: the detector pass of every member, the
/// group's pass, then the gain pass. Returns the outputs (the members' sides) and the
/// block lengths.
fn process(
    rate: SampleRate,
    point: &Point,
    inputs: &[Vec<Vec<f32>>],
    events: &[Event],
    frames: u32,
) -> (Vec<Vec<Vec<f32>>>, Vec<u32>) {
    let mut members: Vec<Member> = (point.voices.iter())
        .map(|voice| {
            let mut member = Member::new(rate, voice.weight_db, voice.active);
            member.set_chair(voice.chair);
            member
        })
        .collect();
    let mut outputs = inputs.to_vec();
    let mut group = Group::new(rate, point.mode);
    let mut blocks = Vec::new();
    let mut first = 0_u32;
    let mut pattern = BLOCKS.iter().cycle();
    while first < frames {
        for event in events.iter().filter(|event| event.frame == first) {
            let member = usize::from(event.id % 10);
            if let Some(member) = members.get_mut(member) {
                if event.id >= 70 {
                    member.set_chair(event.value >= 0.5);
                } else if event.id >= 50 {
                    member.set_active(event.value >= 0.5);
                } else {
                    member.set_weight_db(event.value);
                }
            }
        }
        let next_event = (events.iter())
            .map(|event| event.frame)
            .filter(|&frame| frame > first)
            .min()
            .unwrap_or(frames);
        let length = pattern.next().copied().unwrap_or(1);
        let end = (first + length).min(frames).min(next_event);
        let span = first as usize..end as usize;
        for (member, planes) in members.iter_mut().zip(&outputs) {
            let sides: Vec<&[f32]> = planes.iter().map(|plane| &plane[span.clone()]).collect();
            member.detect(&sides, span.len());
        }
        group.mix(&mut members, span.len());
        for (member, planes) in members.iter_mut().zip(&mut outputs) {
            let mut sides: Vec<&mut [f32]> = (planes.iter_mut())
                .map(|plane| &mut plane[span.clone()])
                .collect();
            member.apply(&mut sides, span.len());
        }
        blocks.push(end - first);
        first = end;
    }
    (outputs, blocks)
}
