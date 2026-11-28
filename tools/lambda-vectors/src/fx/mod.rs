//! Named parameter points from the DSP specifications.
//!
//! The kinds from wire code 13 on keep their points, checks and extra
//! cases in one submodule per spec family.

mod amp_cab;
mod character;
mod dynamics_extra;
mod enhancer;
mod eq_extra;
mod gated_reverb;
mod limiter;
mod modulation;
mod multiband;
mod pitch;
mod vocal;

use lambda_dsp::{Fx, FxKind, KernelConfig, MAX_BLOCK_FRAMES, SampleRate, Width};

use crate::{
    Error,
    data::{Bundle, Case, Check, Event, Plane, parameters, validate_parameters},
    stimulus::{NOISE_SEED, Stimulus},
};

struct Point {
    name: &'static str,
    changes: Vec<(u16, f32)>,
}

#[derive(Default)]
struct Schedule {
    events: Vec<Event>,
    expected_first_frame: u32,
}

pub(crate) fn render(kind: FxKind) -> Result<(String, Bundle), Error> {
    let (name, spec) = match kind {
        FxKind::EqBand => ("eq_band", "eq.md"),
        FxKind::HpLp => ("hp_lp", "eq.md"),
        FxKind::Eq4 => ("eq4", "eq.md"),
        FxKind::Eq8 => ("eq8", "eq.md"),
        FxKind::Eq12 => ("eq12", "eq.md"),
        FxKind::Compressor => ("compressor", "dynamics.md"),
        FxKind::Gate => ("gate", "dynamics.md"),
        FxKind::Expander => ("expander", "dynamics.md"),
        FxKind::DeEsser => ("deesser", "deesser.md"),
        FxKind::ToneSaturation => ("tone_saturation", "saturation.md"),
        FxKind::Reverb => ("reverb", "reverb.md"),
        FxKind::Delay => ("delay", "delay.md"),
        FxKind::Plugin => return Err(Error::NoKernel),
        FxKind::GraphicEq => ("graphic_eq", "graphic_eq.md"),
        FxKind::ConsoleEq => ("console_eq", "console_eq.md"),
        FxKind::DualExpander => ("dual_expander", "dynamics.md"),
        FxKind::CharacterCompressor => ("character_compressor", "character.md"),
        FxKind::DynamicEq => ("dynamic_eq", "multiband.md"),
        FxKind::Multiband => ("multiband", "multiband.md"),
        FxKind::Chorus => ("chorus", "modulation.md"),
        FxKind::Flanger => ("flanger", "modulation.md"),
        FxKind::Phaser => ("phaser", "modulation.md"),
        FxKind::PitchShift => ("pitch_shift", "pitch.md"),
        FxKind::Rotary => ("rotary", "rotary.md"),
        FxKind::GatedReverb => ("gated_reverb", "gated_reverb.md"),
        FxKind::TransientShaper => ("transient_shaper", "enhancer.md"),
        FxKind::BassEnhancer => ("bass_enhancer", "enhancer.md"),
        FxKind::Limiter => ("limiter", "limiter.md"),
        FxKind::VocalTuner => ("vocal_tuner", "vocal_tuner.md"),
        FxKind::Harmoniser => ("harmoniser", "harmoniser.md"),
        FxKind::AmpCab => ("amp_cab", "amp_cab.md"),
    };
    let mut cases = Vec::new();
    for rate in SampleRate::ALL {
        let scale = rate.hz() / 48_000;
        for width in Width::ALL {
            for (index, point) in points(kind).iter().enumerate() {
                let stimuli = [
                    Stimulus::Impulse {
                        amplitude: 0.5,
                        side: 0,
                    },
                    Stimulus::Sine {
                        frequency_hz: 1000,
                        amplitude: 0.1,
                    },
                    Stimulus::Levels,
                    Stimulus::Noise,
                    Stimulus::Sweep,
                ];
                for (stimulus_index, stimulus) in stimuli.into_iter().enumerate() {
                    // Every kind gets all stimulus families. Extra points stay short.
                    if index > 0 && stimulus_index > 1 {
                        continue;
                    }
                    let frames = if kind == FxKind::Reverb {
                        2048 * scale
                    } else {
                        512 * scale
                    };
                    let mut case = render_case(kind, rate, width, point, stimulus, frames)?;
                    if matches!(stimulus, Stimulus::Noise) {
                        case.seed = Some(NOISE_SEED);
                    }
                    cases.push(case);
                }
            }
            special_cases(kind, rate, width, &mut cases)?;
            automation_case(kind, rate, width, &mut cases)?;
        }
    }
    Ok((
        name.to_owned(),
        Bundle {
            version: 1,
            kind: u16::from(kind),
            name: kind.name().to_owned(),
            spec: format!("spec/dsp/{spec}"),
            cases,
            audio: Vec::new(),
        },
    ))
}

#[allow(
    clippy::too_many_lines,
    reason = "one auditable table of named spec points"
)]
fn points(kind: FxKind) -> Vec<Point> {
    let definitions: Vec<(&str, Vec<(u16, f32)>)> = match kind {
        FxKind::EqBand => vec![
            (
                "bell_1khz_plus12",
                vec![(1, 0.0), (2, 1000.0), (3, 12.0), (4, 0.707)],
            ),
            (
                "low_shelf_1khz_plus12",
                vec![(1, 1.0), (2, 1000.0), (3, 12.0), (4, 0.707)],
            ),
            (
                "high_shelf_1khz_minus12",
                vec![(1, 2.0), (2, 1000.0), (3, -12.0), (4, 0.707)],
            ),
        ],
        FxKind::HpLp => vec![
            ("hp_12_1khz", vec![(1, 0.0), (2, 0.0), (3, 1000.0)]),
            ("hp_24_1khz", vec![(1, 0.0), (2, 1.0), (3, 1000.0)]),
            ("lp_12_1khz", vec![(1, 1.0), (2, 0.0), (3, 1000.0)]),
            ("lp_24_1khz", vec![(1, 1.0), (2, 1.0), (3, 1000.0)]),
        ],
        FxKind::Eq4 | FxKind::Eq8 => {
            let count = if kind == FxKind::Eq4 { 4_u16 } else { 8 };
            let mut series = Vec::new();
            for i in 0..count {
                let base = 16 * (i + 1);
                series.extend([
                    (base + 1, f32::from(i % 3)),
                    (base + 2, 60.0 * 2.0_f32.powi(i32::from(i))),
                    (base + 3, if i % 2 == 0 { 6.0 } else { -6.0 }),
                    (base + 4, 1.5),
                ]);
            }
            vec![("numbered_series", series), ("flat_defaults", vec![])]
        }
        FxKind::Eq12 => {
            let mut series = Vec::new();
            for i in 0..12_u16 {
                let base = 16 * (i + 1);
                series.extend([
                    (base + 1, f32::from(i % 3)),
                    (base + 2, 40.0 * 2.0_f32.powf(0.75 * f32::from(i))),
                    (base + 3, if i % 2 == 0 { 6.0 } else { -6.0 }),
                    (base + 4, 1.5),
                ]);
            }
            vec![
                ("numbered_series", series),
                (
                    "cuts",
                    vec![
                        (17, 3.0),
                        (18, 80.0),
                        (193, 4.0),
                        (194, 12_000.0),
                        (196, 2.0),
                    ],
                ),
                ("flat_defaults", vec![]),
            ]
        }
        FxKind::Compressor => vec![
            (
                "hard_knee",
                vec![(1, -20.0), (2, 4.0), (3, 2.0), (4, 100.0), (5, 0.0)],
            ),
            (
                "soft_knee",
                vec![(1, -20.0), (2, 4.0), (3, 2.0), (4, 100.0), (5, 6.0)],
            ),
            (
                "parallel_makeup",
                vec![(1, -20.0), (2, 4.0), (5, 0.0), (6, 6.0), (7, 50.0)],
            ),
            (
                "rms_hard_knee",
                vec![
                    (1, -20.0),
                    (2, 4.0),
                    (3, 2.0),
                    (4, 100.0),
                    (5, 0.0),
                    (10, 1.0),
                ],
            ),
            (
                "slow_opto",
                vec![
                    (1, -20.0),
                    (2, 4.0),
                    (3, 2.0),
                    (4, 100.0),
                    (5, 0.0),
                    (10, 2.0),
                ],
            ),
            (
                "punch",
                vec![
                    (1, -20.0),
                    (2, 4.0),
                    (3, 2.0),
                    (4, 100.0),
                    (5, 0.0),
                    (10, 3.0),
                ],
            ),
        ],
        FxKind::Gate => vec![
            (
                "hold_5ms",
                vec![
                    (1, -30.0),
                    (2, 48.0),
                    (3, 0.05),
                    (4, 5.0),
                    (5, 5.0),
                    (6, 6.0),
                ],
            ),
            (
                "opening_closure",
                vec![
                    (1, -30.0),
                    (2, 20.0),
                    (3, 2.0),
                    (4, 0.0),
                    (5, 100.0),
                    (6, 0.0),
                ],
            ),
            (
                "key_low_pass_200hz",
                vec![
                    (1, -30.0),
                    (2, 20.0),
                    (3, 2.0),
                    (4, 0.0),
                    (5, 100.0),
                    (6, 0.0),
                    (7, 2.0),
                    (8, 200.0),
                ],
            ),
            (
                "key_band_pass_1khz",
                vec![
                    (1, -30.0),
                    (2, 20.0),
                    (3, 2.0),
                    (4, 0.0),
                    (5, 100.0),
                    (6, 0.0),
                    (7, 3.0),
                    (8, 1000.0),
                ],
            ),
        ],
        FxKind::Expander => vec![
            (
                "slope_2_range20",
                vec![(1, -40.0), (2, 2.0), (3, 20.0), (4, 2.0), (5, 100.0)],
            ),
            (
                "slope_4_range20",
                vec![(1, -40.0), (2, 4.0), (3, 20.0), (4, 2.0), (5, 100.0)],
            ),
        ],
        FxKind::DeEsser => vec![
            (
                "centre_6500_threshold_minus18",
                vec![(1, 6500.0), (2, -18.0), (3, 12.0), (4, 2.0)],
            ),
            ("amount_zero", vec![(3, 0.0)]),
        ],
        FxKind::ToneSaturation => vec![
            ("flat_drive0", vec![]),
            (
                "flat_drive24_output12_mix37",
                vec![(1, 24.0), (4, 12.0), (5, 37.0)],
            ),
            (
                "tone_plus12_minus12_drive12",
                vec![(1, 12.0), (2, 12.0), (3, -12.0)],
            ),
            (
                "dual_drive12_stage_two12",
                vec![(1, 12.0), (6, 1.0), (7, 12.0)],
            ),
        ],
        FxKind::Reverb => vec![
            ("room", vec![(1, 0.0), (2, 0.0)]),
            ("hall", vec![(1, 1.0), (2, 0.0)]),
            ("plate", vec![(1, 2.0), (2, 0.0)]),
        ],
        FxKind::Plugin => Vec::new(),
        FxKind::GraphicEq | FxKind::ConsoleEq => eq_extra::points(kind),
        FxKind::DualExpander => dynamics_extra::points(kind),
        FxKind::CharacterCompressor => character::points(kind),
        FxKind::DynamicEq | FxKind::Multiband => multiband::points(kind),
        FxKind::Chorus | FxKind::Flanger | FxKind::Phaser => modulation::points(kind),
        FxKind::PitchShift | FxKind::Rotary => pitch::points(kind),
        FxKind::GatedReverb => gated_reverb::points(kind),
        FxKind::TransientShaper | FxKind::BassEnhancer => enhancer::points(kind),
        FxKind::Limiter => limiter::points(),
        FxKind::VocalTuner | FxKind::Harmoniser => vocal::points(kind),
        FxKind::AmpCab => amp_cab::points(),
        FxKind::Delay => vec![
            (
                "integer_1ms",
                vec![(1, 1.0), (2, 0.0), (3, 20000.0), (8, 0.0)],
            ),
            (
                "fractional_1_01ms",
                vec![(1, 1.01), (2, 0.0), (3, 20000.0), (8, 0.0)],
            ),
            (
                "nine_repeats",
                vec![(1, 1.0), (2, 50.0), (3, 20000.0), (8, 0.0)],
            ),
            (
                "bucket_brigade_5ms",
                vec![
                    (1, 5.0),
                    (2, 50.0),
                    (3, 20000.0),
                    (8, 0.0),
                    (10, 1.0),
                    (11, 50.0),
                    (12, 1.0),
                ],
            ),
            (
                "tape_5ms",
                vec![
                    (1, 5.0),
                    (2, 50.0),
                    (3, 20000.0),
                    (8, 0.0),
                    (10, 2.0),
                    (11, 50.0),
                    (12, 1.0),
                ],
            ),
        ],
    };
    definitions
        .into_iter()
        .map(|(name, changes)| Point { name, changes })
        .collect()
}

fn checks(kind: FxKind, changes: &[(u16, f32)]) -> Vec<Check> {
    match kind {
        FxKind::Eq4 | FxKind::Eq8 | FxKind::Eq12 if changes.is_empty() => {
            vec![Check::SampleError {
                absolute: 2e-6,
                relative: 0.0,
            }]
        }
        FxKind::EqBand
        | FxKind::HpLp
        | FxKind::Eq4
        | FxKind::Eq8
        | FxKind::Eq12
        | FxKind::Plugin => Vec::new(),
        FxKind::Compressor | FxKind::Gate | FxKind::Expander => vec![
            Check::SampleError {
                absolute: 1e-5,
                relative: 2e-3,
            },
            Check::MeterDb { tolerance_db: 0.05 },
        ],
        FxKind::DeEsser => vec![
            Check::SampleError {
                absolute: 2e-4,
                relative: 0.0,
            },
            Check::MeterDb { tolerance_db: 0.1 },
        ],
        FxKind::ToneSaturation => {
            let param = |id| {
                changes
                    .iter()
                    .find_map(|&(key, value)| (key == id).then_some(value))
                    .unwrap_or(0.0)
            };
            // Stage two adds its small-signal drive gain when it is in.
            let stage_two_db = if param(6) >= 1.0 {
                changes
                    .iter()
                    .find_map(|&(key, value)| (key == 7).then_some(value))
                    .unwrap_or(kind.params()[6].default)
            } else {
                0.0
            };
            // The product of independent shelf maxima is a conservative upper bound.
            let max_gain_db =
                param(1) + param(4) + param(2).max(0.0) + param(3).max(0.0) + stage_two_db;
            let q_gain = lambda_dsp::db_to_gain(max_gain_db) / 8_388_608.0;
            vec![
                Check::SampleError {
                    absolute: 2e-5 + q_gain,
                    relative: 2e-3,
                },
                Check::RmsError {
                    absolute: 5e-6 + q_gain,
                    relative: 2e-3,
                },
            ]
        }
        FxKind::Reverb => vec![
            Check::SampleError {
                absolute: 2e-4,
                relative: 2e-3,
            },
            Check::RelativeRmsError { limit: 0.005 },
        ],
        // The analog characters add saturation, an f64 bell and tape
        // modulation, so they get a relative bound.
        FxKind::Delay if changes.iter().any(|&(id, value)| id == 10 && value != 0.0) => vec![
            Check::SampleError {
                absolute: 2e-5,
                relative: 2e-3,
            },
            Check::RelativeRmsError { limit: 0.005 },
            Check::ZeroReferenceError { absolute: 1e-7 },
        ],
        FxKind::Delay => vec![
            Check::SampleError {
                absolute: 2e-6,
                relative: 0.0,
            },
            Check::ZeroReferenceError { absolute: 1e-7 },
        ],
        FxKind::GraphicEq | FxKind::ConsoleEq => eq_extra::checks(kind, changes),
        FxKind::DualExpander => dynamics_extra::checks(kind, changes),
        FxKind::CharacterCompressor => character::checks(kind, changes),
        FxKind::DynamicEq | FxKind::Multiband => multiband::checks(kind, changes),
        FxKind::Chorus | FxKind::Flanger | FxKind::Phaser => modulation::checks(kind, changes),
        FxKind::PitchShift | FxKind::Rotary => pitch::checks(kind, changes),
        FxKind::GatedReverb => gated_reverb::checks(kind, changes),
        FxKind::TransientShaper | FxKind::BassEnhancer => enhancer::checks(kind, changes),
        FxKind::Limiter => limiter::checks(changes),
        FxKind::VocalTuner | FxKind::Harmoniser => vocal::checks(kind, changes),
        FxKind::AmpCab => amp_cab::checks(changes),
    }
}

fn render_case(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    point: &Point,
    stimulus: Stimulus,
    frames: u32,
) -> Result<Case, Error> {
    let input = stimulus.render(rate, width, frames);
    let mut case = render_input(kind, rate, width, point, Schedule::default(), &input)?;
    case.name = format!(
        "{}-{}",
        point.name,
        match stimulus {
            Stimulus::Impulse { .. } => "impulse",
            Stimulus::Sine { .. } => "sine",
            Stimulus::Sweep => "sweep",
            Stimulus::Levels => "levels",
            Stimulus::Noise => "noise",
            Stimulus::Constant(_) => "constant",
        }
    );
    case.stimulus = stimulus.describe();
    if matches!(kind, FxKind::Eq4 | FxKind::Eq8 | FxKind::Eq12)
        && matches!(stimulus, Stimulus::Impulse { .. })
        && !point.changes.is_empty()
    {
        case.checks.push(Check::SampleError {
            absolute: 2e-5,
            relative: 2e-5,
        });
    }
    Ok(case)
}

fn render_input(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    point: &Point,
    schedule: Schedule,
    input: &[Vec<f32>],
) -> Result<Case, Error> {
    let Schedule {
        events,
        expected_first_frame,
    } = schedule;
    let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).ok_or(Error::InvalidConfig)?;
    let params = parameters(kind.params(), &point.changes);
    validate_parameters(kind.params(), &params, &events)?;
    let mut kernel = Fx::new(kind, &config).ok_or(Error::NoKernel)?;
    for param in &params {
        kernel.set_param(lambda_dsp::ParamId(param.id), param.value);
    }
    kernel.reset();
    let frames = u32::try_from(input[0].len()).map_err(|_| Error::TooManyFrames)?;
    let mut output = input.to_owned();
    let mut blocks = Vec::new();
    let mut reductions = Vec::new();
    let mut first = 0_u32;
    while first < frames {
        for event in events.iter().filter(|event| event.frame == first) {
            kernel.set_param(lambda_dsp::ParamId(event.id), event.value);
        }
        let next_event = events
            .iter()
            .filter(|event| event.frame > first)
            .map(|event| event.frame)
            .min()
            .unwrap_or(frames);
        let end = (first + 1024).min(frames).min(next_event);
        let mut channels: Vec<_> = output
            .iter_mut()
            .map(|channel| &mut channel[first as usize..end as usize])
            .collect();
        kernel.process(&mut channels);
        blocks.push(end - first);
        reductions.push(kernel.gain_reduction_db());
        first = end;
    }
    Ok(Case {
        name: point.name.to_owned(),
        rate_hz: rate.hz(),
        input_width: if width == Width::Mono { 1 } else { 2 },
        output_width: if width == Width::Mono { 1 } else { 2 },
        frames,
        parameters: params,
        events,
        input: input
            .iter()
            .map(|plane| Plane::pack(plane))
            .collect::<Result<_, _>>()?,
        expected: output
            .iter()
            .map(|plane| Plane::pack(&plane[expected_first_frame as usize..]))
            .collect::<Result<_, _>>()?,
        checks: checks(kind, &point.changes),
        stimulus: String::new(),
        seed: None,
        blocks,
        reductions_db: reductions,
        peaks: Vec::new(),
        note: if matches!(kind, FxKind::EqBand | FxKind::HpLp) {
            "Reset at settled targets. Short zero-state traces are diagnostic only; no FPGA transient residual bound is imposed. Named warmed-up sine cases carry response checks.".to_owned()
        } else {
            "Reset at all listed targets before frame 0.".to_owned()
        },
        latency_frames: kernel.latency(),
        destination: Vec::new(),
        operation: crate::data::Operation::Fx,
        expected_first_frame,
    })
}

fn special_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    match kind {
        FxKind::EqBand | FxKind::HpLp => eq_cases(kind, rate, width, cases),
        FxKind::Eq4 | FxKind::Eq8 | FxKind::Eq12 => flat_cases(kind, rate, width, cases),
        FxKind::Compressor | FxKind::Gate | FxKind::Expander => {
            dynamics_cases(kind, rate, width, cases)
        }
        FxKind::DeEsser => deesser_cases(kind, rate, width, cases),
        FxKind::ToneSaturation => saturation_cases(kind, rate, width, cases),
        FxKind::Reverb => reverb_cases(kind, rate, width, cases),
        FxKind::Delay => delay_cases(kind, rate, width, cases),
        FxKind::Plugin => Err(Error::NoKernel),
        FxKind::GraphicEq | FxKind::ConsoleEq => eq_extra::special_cases(kind, rate, width, cases),
        FxKind::DualExpander => dynamics_extra::special_cases(kind, rate, width, cases),
        FxKind::CharacterCompressor => character::special_cases(kind, rate, width, cases),
        FxKind::DynamicEq | FxKind::Multiband => multiband::special_cases(kind, rate, width, cases),
        FxKind::Chorus | FxKind::Flanger | FxKind::Phaser => {
            modulation::special_cases(kind, rate, width, cases)
        }
        FxKind::PitchShift | FxKind::Rotary => pitch::special_cases(kind, rate, width, cases),
        FxKind::GatedReverb => gated_reverb::special_cases(kind, rate, width, cases),
        FxKind::TransientShaper | FxKind::BassEnhancer => {
            enhancer::special_cases(kind, rate, width, cases)
        }
        FxKind::Limiter => limiter::special_cases(rate, width, cases),
        FxKind::VocalTuner | FxKind::Harmoniser => vocal::special_cases(kind, rate, width, cases),
        FxKind::AmpCab => amp_cab::special_cases(rate, width, cases),
    }
}

fn eq_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    for point in points(kind) {
        let mut case = render_case(
            kind,
            rate,
            width,
            &point,
            Stimulus::Sine {
                frequency_hz: 1000,
                amplitude: 0.1,
            },
            2 * rate.hz(),
        )?;
        case.name = format!("{}-settled_response", point.name);
        case.checks.push(Check::ResponseDb {
            frequency_hz: 1000.0,
            first_frame: rate.hz(),
            frames: rate.hz(),
            tolerance_db: 0.05,
        });
        "All targets settled by reset; discard 1 s of signal warm-up and measure the next 1 s. No EQ parameter-change vectors before Qubit schedule agreement.".clone_into(&mut case.note);
        cases.push(case);
    }
    if kind == FxKind::EqBand {
        let point = Point {
            name: "bell_20hz_plus18_q10",
            changes: vec![(1, 0.0), (2, 20.0), (3, 18.0), (4, 10.0)],
        };
        let stimulus = Stimulus::Sine {
            frequency_hz: 20,
            amplitude: 0.1,
        };
        let input = stimulus.render(rate, width, 9 * rate.hz());
        let schedule = Schedule {
            events: Vec::new(),
            expected_first_frame: 8 * rate.hz(),
        };
        let mut case = render_input(kind, rate, width, &point, schedule, &input)?;
        case.stimulus = stimulus.describe();
        case.checks.push(Check::ResponseDb {
            frequency_hz: 20.0,
            first_frame: 8 * rate.hz(),
            frames: rate.hz(),
            tolerance_db: 0.05,
        });
        "Reset at targets; discard 8 s and measure the next 1 s, as required for the slow high-Q bell.".clone_into(&mut case.note);
        cases.push(case);
    }
    Ok(())
}

fn flat_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let point = Point {
        name: "flat_transparency",
        changes: vec![],
    };
    let mut case = render_case(
        kind,
        rate,
        width,
        &point,
        Stimulus::Sine {
            frequency_hz: 1000,
            amplitude: 0.1,
        },
        4096,
    )?;
    case.checks = vec![Check::SampleError {
        absolute: 2e-6,
        relative: 0.0,
    }];
    cases.push(case);
    Ok(())
}

fn deesser_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let point = &points(kind)[0];
    let mut case = render_case(
        kind,
        rate,
        width,
        point,
        Stimulus::Sine {
            frequency_hz: 6500,
            amplitude: 0.5,
        },
        rate.hz() + 4096,
    )?;
    "centre_6500-steady_curve".clone_into(&mut case.name);
    case.checks.push(Check::ResponseDb {
        frequency_hz: 6500.0,
        first_frame: rate.hz(),
        frames: 4096,
        tolerance_db: 0.5,
    });
    "Includes startup; measure the last 4096 frames after 1 s warm-up.".clone_into(&mut case.note);
    cases.push(case);
    for (attack, release) in [(0.1, 5.0), (1.0, 80.0), (50.0, 1000.0)] {
        let point = Point {
            name: "waveform_step",
            changes: vec![
                (1, 6500.0),
                (2, -18.0),
                (3, 12.0),
                (4, 2.0),
                (5, attack),
                (6, release),
            ],
        };
        let mut input = Stimulus::Sine {
            frequency_hz: 6500,
            amplitude: 0.5,
        }
        .render(rate, width, rate.hz() / 2);
        for channel in &mut input {
            for (n, sample) in channel.iter_mut().enumerate() {
                if n < (rate.hz() / 10) as usize || n >= (3 * rate.hz() / 10) as usize {
                    *sample *= 0.02;
                }
            }
        }
        let mut case = render_input(kind, rate, width, &point, Schedule::default(), &input)?;
        case.name = format!("waveform_step-a{attack}-r{release}");
        "6500 Hz sine; peak 0.01 -> 0.5 at 100 ms -> 0.01 at 300 ms; includes startup"
            .clone_into(&mut case.stimulus);
        cases.push(case);
    }
    Ok(())
}

fn saturation_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    for mix in [0.0, 100.0] {
        let point = Point {
            name: "latency32",
            changes: vec![(5, mix)],
        };
        let mut case = render_case(
            kind,
            rate,
            width,
            &point,
            Stimulus::Impulse {
                amplitude: 1e-4,
                side: 0,
            },
            128,
        )?;
        case.name = format!("latency32-mix{mix}");
        case.checks.push(Check::PeakFrame {
            channel: 0,
            frame: 32,
        });
        if width == Width::Stereo {
            case.checks.push(Check::SilentChannel { channel: 1 });
        }
        cases.push(case);
    }
    for drive in [0.0, 12.0, 24.0] {
        let point = Point {
            name: "distortion_1khz",
            changes: vec![(1, drive)],
        };
        let mut case = render_case(
            kind,
            rate,
            width,
            &point,
            Stimulus::Sine {
                frequency_hz: 1000,
                amplitude: 0.125,
            },
            4096 + rate.hz() / 10,
        )?;
        case.name = format!("distortion_1khz-drive{drive}");
        // Fundamental and audible odd harmonics, after the exact specified warm-up.
        for frequency in [1000.0, 3000.0, 5000.0, 7000.0] {
            case.checks.push(Check::ResponseDb {
                frequency_hz: frequency,
                first_frame: 4096,
                frames: rate.hz() / 10,
                tolerance_db: 0.5,
            });
        }
        cases.push(case);
    }
    dual_stage_cases(kind, rate, width, cases)
}

/// The dual-stage preamp: the same latency, and even harmonics.
fn dual_stage_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let point = Point {
        name: "latency32",
        changes: vec![(6, 1.0)],
    };
    let mut case = render_case(
        kind,
        rate,
        width,
        &point,
        Stimulus::Impulse {
            amplitude: 1e-4,
            side: 0,
        },
        128,
    )?;
    "latency32-dual".clone_into(&mut case.name);
    case.checks.push(Check::PeakFrame {
        channel: 0,
        frame: 32,
    });
    if width == Width::Stereo {
        case.checks.push(Check::SilentChannel { channel: 1 });
    }
    cases.push(case);

    let point = Point {
        name: "distortion_1khz",
        changes: vec![(1, 12.0), (6, 1.0), (7, 12.0)],
    };
    let mut case = render_case(
        kind,
        rate,
        width,
        &point,
        Stimulus::Sine {
            frequency_hz: 1000,
            amplitude: 0.125,
        },
        4096 + rate.hz() / 10,
    )?;
    "distortion_1khz-dual-drive12-stage_two12".clone_into(&mut case.name);
    // The fundamental and the first even and odd harmonics.
    for frequency in [1000.0, 2000.0, 3000.0, 4000.0] {
        case.checks.push(Check::ResponseDb {
            frequency_hz: frequency,
            first_frame: 4096,
            frames: rate.hz() / 10,
            tolerance_db: 0.5,
        });
    }
    cases.push(case);
    Ok(())
}

fn reverb_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let point = Point {
        name: "maximum_decay_noise_burst",
        changes: vec![(1, 1.0), (2, 200.0), (3, 10000.0), (6, 50.0), (8, 0.0)],
    };
    let mut case = render_case(kind, rate, width, &point, Stimulus::Noise, rate.hz() / 2)?;
    case.seed = Some(NOISE_SEED);
    "Short seeded burst and 0.5 s tail, not the separate 20 s sustained-noise stability test or 10 s RT60 measurement.".clone_into(&mut case.note);
    case.checks.push(Check::FinitePeak {
        exclusive_limit: 8.0,
    });
    cases.push(case);
    // The appended modes and controls get an impulse only, to keep the file small.
    let appended = [
        ("classic", vec![(1, 3.0), (2, 0.0)]),
        ("ambience", vec![(1, 4.0), (2, 0.0)]),
        (
            "hall_cuts",
            vec![(1, 1.0), (2, 0.0), (9, 200.0), (10, 4000.0)],
        ),
        ("hall_early", vec![(1, 1.0), (2, 0.0), (11, 60.0)]),
        (
            "hall_bass_decay",
            vec![(1, 1.0), (2, 0.0), (8, 0.0), (12, 2.0)],
        ),
    ];
    for (name, changes) in appended {
        let point = Point { name, changes };
        let mut case = render_case(
            kind,
            rate,
            width,
            &point,
            Stimulus::Impulse {
                amplitude: 0.5,
                side: 0,
            },
            2048 * (rate.hz() / 48_000),
        )?;
        case.name = format!("{name}-impulse");
        cases.push(case);
    }
    Ok(())
}

fn delay_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    for time in [350.0, 2000.0] {
        let point = Point {
            name: "integer_time",
            changes: vec![(1, time), (2, 0.0), (3, 20000.0), (8, 0.0)],
        };
        let delay = if time > 1000.0 {
            2 * rate.hz()
        } else {
            35 * rate.hz() / 100
        };
        for side in 0..width.channels() {
            let mut case = render_case(
                kind,
                rate,
                width,
                &point,
                Stimulus::Impulse {
                    amplitude: 1.0,
                    side,
                },
                delay + 2,
            )?;
            case.name = format!("integer_time-{time}ms-side{side}");
            case.checks = vec![
                Check::SampleError {
                    absolute: 1e-6,
                    relative: 0.0,
                },
                Check::ZeroReferenceError { absolute: 1e-7 },
                Check::PeakFrame {
                    channel: u8::from(side != 0),
                    frame: delay,
                },
            ];
            cases.push(case);
        }
    }
    let point = Point {
        name: "ping_pong",
        changes: vec![(1, 1.0), (2, 50.0), (3, 20000.0), (8, 0.0), (9, 1.0)],
    };
    for side in 0..width.channels() {
        let mut case = render_case(
            kind,
            rate,
            width,
            &point,
            Stimulus::Impulse {
                amplitude: 1.0,
                side,
            },
            rate.hz() / 200,
        )?;
        case.name = format!("ping_pong-side{side}");
        case.checks = vec![
            Check::SampleError {
                absolute: 1e-6,
                relative: 0.0,
            },
            Check::ZeroReferenceError { absolute: 1e-7 },
        ];
        cases.push(case);
    }
    Ok(())
}

fn dynamics_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let point = &points(kind)[usize::from(kind == FxKind::Gate)];
    let levels: &[f32] = match kind {
        FxKind::Compressor => &[-30.0, -20.0, -10.0],
        FxKind::Gate => &[-20.0, -40.0, -60.0],
        _ => &[-30.0, -40.0, -50.0],
    };
    for &level in levels {
        let frames = 12 * rate.hz() / 10 + 64;
        let mut case = render_case(
            kind,
            rate,
            width,
            point,
            Stimulus::Constant(lambda_dsp::db_to_gain(level)),
            frames,
        )?;
        case.name = format!("{}-static-{level}dbfs", point.name);
        let target = match kind {
            FxKind::Compressor if level > -20.0 => (level + 20.0) * 0.75,
            FxKind::Gate if level < -30.0 => 20.0,
            FxKind::Expander if level < -40.0 => (-40.0 - level).min(20.0),
            _ => 0.0,
        };
        case.checks.push(Check::ReductionDb {
            first_frame: frames - 64,
            frames: 64,
            target_db: target,
            tolerance_db: 0.2,
        });
        "Signed constant samples; includes reset startup and 12*max(attack,release) warm-up. Stereo right is opposite polarity at half amplitude.".clone_into(&mut case.note);
        cases.push(case);
    }
    let frames = 3 * rate.hz();
    let high = lambda_dsp::db_to_gain(-10.0);
    let low = lambda_dsp::db_to_gain(if kind == FxKind::Expander {
        -70.0
    } else {
        -40.0
    });
    let mut input = vec![vec![0.0; frames as usize]; width.channels()];
    for (side, channel) in input.iter_mut().enumerate() {
        for (n, sample) in channel.iter_mut().enumerate() {
            let value = if n < rate.hz() as usize || n >= (2 * rate.hz()) as usize {
                low
            } else {
                high
            };
            *sample = if side == 0 { value } else { -0.5 * value };
        }
    }
    let mut case = render_input(kind, rate, width, point, Schedule::default(), &input)?;
    case.name = format!("{}-attack_release", point.name);
    "signed constant low -> high at 1 s -> low at 2 s".clone_into(&mut case.stimulus);
    let reduction = if kind == FxKind::Compressor {
        7.5
    } else {
        20.0
    };
    case.checks.extend([
        Check::TimeConstant {
            first_frame: rate.hz(),
            crossing_db: if kind == FxKind::Compressor {
                reduction * (1.0 - std::f32::consts::E.recip())
            } else {
                reduction / std::f32::consts::E
            },
            rising: kind == FxKind::Compressor,
            expected_frames: rate.hz() / 500,
            fraction_tolerance: 0.1,
        },
        Check::TimeConstant {
            first_frame: 2 * rate.hz(),
            crossing_db: if kind == FxKind::Compressor {
                reduction / std::f32::consts::E
            } else {
                reduction * (1.0 - std::f32::consts::E.recip())
            },
            rising: kind != FxKind::Compressor,
            expected_frames: rate.hz() / 10,
            fraction_tolerance: 0.1,
        },
    ]);
    cases.push(case);
    match kind {
        FxKind::Compressor => compressor_type_cases(kind, rate, width, cases),
        FxKind::Gate => gate_key_cases(kind, rate, width, cases),
        _ => Ok(()),
    }
}

/// Settled curves of the added compressor types, and their release after a
/// short and a long burst.
fn compressor_type_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    for point in &points(kind)[3..] {
        // The reduction only rises from reset: attack and the 10 ms mean
        // square set the warm-up.
        let frames = rate.hz() / 4 + 64;
        let mut case = render_case(
            kind,
            rate,
            width,
            point,
            Stimulus::Constant(lambda_dsp::db_to_gain(-10.0)),
            frames,
        )?;
        case.name = format!("{}-static--10dbfs", point.name);
        case.checks.push(Check::ReductionDb {
            first_frame: frames - 64,
            frames: 64,
            target_db: 7.5,
            tolerance_db: 0.2,
        });
        "Signed constant samples; includes reset startup. The reduction rises from reset, so 250 ms is above 12*max(attack, 10 ms)."
            .clone_into(&mut case.note);
        cases.push(case);
    }
    // Mono only: the point cases cover the stereo link of each type.
    if width == Width::Stereo {
        return Ok(());
    }
    // -40 dBFS, a 20 ms burst at -10 dBFS at 50 ms, -40 dBFS, a 500 ms burst
    // at 300 ms, then -40 dBFS from 800 ms to 1.1 s.
    let edges = [
        rate.hz() / 20,
        7 * rate.hz() / 100,
        3 * rate.hz() / 10,
        8 * rate.hz() / 10,
    ];
    let frames = 11 * rate.hz() / 10;
    let high = lambda_dsp::db_to_gain(-10.0);
    let low = lambda_dsp::db_to_gain(-40.0);
    let input: Vec<f32> = (0..frames)
        .map(|n| {
            let burst = (edges[0]..edges[1]).contains(&n) || (edges[2]..edges[3]).contains(&n);
            if burst { high } else { low }
        })
        .collect();
    let input = vec![input];
    for (name, kind_index) in [("slow_opto", 2.0), ("punch", 3.0)] {
        let point = Point {
            name,
            changes: vec![
                (1, -20.0),
                (2, 4.0),
                (3, 0.5),
                (4, 100.0),
                (5, 0.0),
                (10, kind_index),
            ],
        };
        let mut case = render_input(kind, rate, width, &point, Schedule::default(), &input)?;
        case.name = format!("{name}-program_release");
        "constant -40 dBFS; -10 dBFS from 50 to 70 ms and from 300 to 800 ms"
            .clone_into(&mut case.stimulus);
        if name == "punch" {
            let e = std::f32::consts::E.recip();
            // Short burst: the fast stage (release / 4). Long burst: the memory (release).
            case.checks.extend([
                Check::TimeConstant {
                    first_frame: edges[1],
                    crossing_db: 7.5 * e,
                    rising: false,
                    expected_frames: rate.hz() / 40,
                    fraction_tolerance: 0.1,
                },
                Check::TimeConstant {
                    first_frame: edges[3],
                    crossing_db: 7.5 * e,
                    rising: false,
                    expected_frames: rate.hz() / 10,
                    fraction_tolerance: 0.1,
                },
            ]);
        }
        cases.push(case);
    }
    Ok(())
}

/// Gate key filter cases: a high-pass key keeps a low sine gated and opens
/// for a high one.
fn gate_key_cases(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let point = Point {
        name: "key_high_pass_1khz",
        changes: vec![
            (1, -30.0),
            (2, 20.0),
            (3, 2.0),
            (4, 0.0),
            (5, 100.0),
            (6, 0.0),
            (7, 1.0),
            (8, 1000.0),
        ],
    };
    for frequency_hz in [100, 5000] {
        let stimulus = Stimulus::Sine {
            frequency_hz,
            amplitude: 0.1,
        };
        let mut case = render_case(kind, rate, width, &point, stimulus, rate.hz() / 8)?;
        case.name = format!("key_high_pass_1khz-sine{frequency_hz}");
        cases.push(case);
    }
    Ok(())
}

struct AutomationPoint {
    initial: Vec<(u16, f32)>,
    first_targets: Vec<(u16, f32)>,
    retargets: Vec<(u16, f32)>,
    stimulus: Stimulus,
}

fn automation_points(kind: FxKind) -> Option<AutomationPoint> {
    let (initial, first_targets, retargets, stimulus) = match kind {
        FxKind::EqBand
        | FxKind::HpLp
        | FxKind::Eq4
        | FxKind::Eq8
        | FxKind::Eq12
        | FxKind::Plugin => return None,
        FxKind::GraphicEq | FxKind::ConsoleEq => return eq_extra::automation(kind),
        FxKind::DualExpander => return dynamics_extra::automation(kind),
        FxKind::CharacterCompressor => return character::automation(kind),
        FxKind::DynamicEq | FxKind::Multiband => return multiband::automation(kind),
        FxKind::Chorus | FxKind::Flanger | FxKind::Phaser => return modulation::automation(kind),
        FxKind::PitchShift | FxKind::Rotary => return pitch::automation(kind),
        FxKind::GatedReverb => return gated_reverb::automation(kind),
        FxKind::TransientShaper | FxKind::BassEnhancer => return enhancer::automation(kind),
        FxKind::Limiter => return Some(limiter::automation()),
        FxKind::VocalTuner | FxKind::Harmoniser => return vocal::automation(kind),
        FxKind::AmpCab => return Some(amp_cab::automation()),

        FxKind::Compressor => (
            vec![],
            vec![(1, -20.0), (2, 4.0), (5, 0.0)],
            vec![(1, -30.0), (7, 50.0)],
            Stimulus::Levels,
        ),
        FxKind::Gate => (
            vec![],
            vec![(1, -30.0), (2, 48.0), (4, 5.0), (6, 6.0)],
            vec![(2, 20.0), (4, 0.0)],
            Stimulus::Levels,
        ),
        FxKind::Expander => (
            vec![],
            vec![(1, -40.0), (2, 2.0), (3, 20.0)],
            vec![(2, 4.0), (3, 10.0)],
            Stimulus::Levels,
        ),
        FxKind::DeEsser => (
            vec![],
            vec![
                (1, 16000.0),
                (4, 12.0),
                (2, -40.0),
                (3, 24.0),
                (5, 50.0),
                (6, 5.0),
            ],
            vec![(1, 2000.0), (4, 0.25)],
            Stimulus::Sine {
                frequency_hz: 6500,
                amplitude: 0.5,
            },
        ),
        FxKind::ToneSaturation => (
            vec![],
            vec![(1, 24.0), (2, 12.0), (3, -12.0), (4, -6.0), (5, 37.0)],
            vec![],
            Stimulus::Sine {
                frequency_hz: 1730,
                amplitude: 0.5,
            },
        ),
        FxKind::Reverb => (
            vec![],
            vec![(3, 2700.0), (8, 75.0), (6, 120.0)],
            vec![],
            Stimulus::Noise,
        ),
        FxKind::Delay => (
            vec![(1, 10.0), (2, 0.0), (3, 20000.0), (8, 0.0)],
            vec![(1, 20.0), (2, 50.0), (3, 3000.0), (8, 500.0), (9, 1.0)],
            vec![(1, 15.0), (3, 20000.0), (8, 0.0)],
            Stimulus::Sweep,
        ),
    };
    Some(AutomationPoint {
        initial,
        first_targets,
        retargets,
        stimulus,
    })
}

fn automation_case(
    kind: FxKind,
    rate: SampleRate,
    width: Width,
    cases: &mut Vec<Case>,
) -> Result<(), Error> {
    let Some(AutomationPoint {
        initial,
        first_targets,
        retargets,
        stimulus,
    }) = automation_points(kind)
    else {
        return Ok(());
    };
    let first = if kind == FxKind::Delay {
        rate.hz() / 20
    } else {
        0
    };
    let half_ramp = rate.hz() / 100;
    let events = first_targets
        .into_iter()
        .map(|(id, value)| Event {
            frame: first,
            id,
            value,
        })
        .chain(retargets.into_iter().map(|(id, value)| Event {
            frame: first + half_ramp,
            id,
            value,
        }))
        .collect();
    let point = Point {
        name: "automation",
        changes: initial,
    };
    let frames = first + 4096 * rate.hz() / 48_000;
    let mut input = stimulus.render(rate, width, frames);
    if kind == FxKind::ToneSaturation && width == Width::Stereo {
        input[1].fill(0.0);
    }
    let schedule = Schedule {
        events,
        expected_first_frame: 0,
    };
    let mut case = render_input(kind, rate, width, &point, schedule, &input)?;
    case.stimulus = stimulus.describe();
    "Configure and reset the initial targets. Apply the indexed live commands without reset; any retarget occurs at half the 20 ms ramp. Blocks are cut at commands.".clone_into(&mut case.note);
    if kind == FxKind::ToneSaturation {
        case.checks = checks(kind, &[(1, 24.0), (2, 12.0), (3, 0.0), (4, 0.0)]);
        if width == Width::Stereo {
            case.checks.push(Check::SilentChannel { channel: 1 });
        }
    }
    if kind == FxKind::Delay {
        case.checks = vec![Check::SampleError {
            absolute: 1e-7,
            relative: 0.0,
        }];
    }
    if matches!(stimulus, Stimulus::Noise) {
        case.seed = Some(NOISE_SEED);
    }
    cases.push(case);
    Ok(())
}
