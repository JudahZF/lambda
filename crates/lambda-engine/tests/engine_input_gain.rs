//! Gain compensation in the offline engine (plan F2, architecture 8.10):
//! an input gain record applies at its exact frame, before every channel
//! that reads the input, stays through plan swaps, and counts when late.
//! A record of one input does not hold another input's records; a gain
//! that is not sane never reaches the audio; due records that wait fold
//! into one.

use std::num::NonZeroU16;

use lambda_dsp::{SampleRate, Width};
use lambda_engine::FxKinds;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_engine::runtime::{GainAt, InputGain};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, Edit, InputPatch,
    IoChannel, OutputPatch, OutputSource, Show, ShowId, SourceSide, Tap,
};
use lambda_protocol::{Request, Response, Revision, Transaction};

const FRAMES: usize = 32;
const BLOCKS: usize = 12;
/// The frame of the step: inside block 3, not at its start.
const STEP: usize = 100;

/// −6 dB, the compensation of a +6 dB analogue step.
fn minus_six() -> f32 {
    10.0_f32.powf(-6.0 / 20.0)
}

/// Input 1 feeds channels A and B (an input split), input 2 feeds channel
/// C. Each channel goes pre-fader at unity through its own bus to its own
/// output: A to 1, B to 2, C to 3. So each output is its input, one block
/// late, bit for bit.
fn show() -> Show {
    let mut show = Show::new(
        ShowId::generate(),
        "Split",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    for (index, input) in [0, 0, 1].into_iter().enumerate() {
        let bus = Bus::new(
            BusId::generate(),
            BusPreset::Aux,
            Width::Mono,
            BusProfile::In32,
        );
        let mut channel = Channel::new(ChannelId::generate(), format!("In {index}"), Width::Mono);
        channel.sends.push(BusSend::new(bus.id, Tap::PreFader));
        show.patch.inputs.push(InputPatch {
            channel: channel.id,
            side: SourceSide::A,
            input: IoChannel(input),
        });
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Bus(bus.id),
            output: IoChannel(u16::try_from(index).unwrap()),
            group: None,
        });
        show.channels.push(channel);
        show.buses.push(bus);
    }
    show.validate().unwrap();
    show
}

fn engine(workers: u16) -> Offline {
    let runner = Offline::new(
        show(),
        OfflineConfig {
            block: BlockFrames::new(32).unwrap(),
            io: IoChannels {
                inputs: 2,
                outputs: 3,
            },
            workers: NonZeroU16::new(workers).unwrap(),
            fx: FxKinds::default(),
        },
    )
    .unwrap();
    assert_eq!(runner.control().latency(), 32, "one block, nothing more");
    runner
}

/// A signal with no zero sample, different on each input.
fn input(frames: usize) -> Planar {
    let mut input = Planar::new(2, frames);
    for (index, channel) in input.iter_mut().enumerate() {
        for (frame, sample) in channel.iter_mut().enumerate() {
            let step = u16::try_from((frame * 7 + index * 3) % 29).unwrap();
            *sample = (f32::from(step) + 1.0) / 64.0;
        }
    }
    input
}

/// The output samples of `output` as bits, one block early: output frame
/// `n` is input frame `n`.
fn aligned(render: &Planar, output: usize) -> Vec<u32> {
    render.channel(output)[FRAMES..]
        .iter()
        .map(|sample| sample.to_bits())
        .collect()
}

fn gain(gain: f32, at: GainAt, ramp: u32) -> InputGain {
    InputGain {
        input: IoChannel(0),
        gain,
        at,
        ramp,
    }
}

/// A +6 dB step reported for frame N gives exactly −6 dB on input 1 from
/// frame N: frame N−1 is unchanged, frame N is changed, on both channels
/// that read the input. Input 2 is untouched. The render is bit-identical
/// with 1, 2 and 8 workers, and no record is late.
#[test]
fn a_step_applies_from_its_exact_frame_on_every_channel_of_the_input() {
    let signal = input(FRAMES * BLOCKS);
    let mut renders = Vec::new();
    for workers in [1, 2, 8] {
        let mut runner = engine(workers);
        let step = u64::try_from(STEP).unwrap();
        runner
            .control_mut()
            .set_input_gain(gain(minus_six(), GainAt::Frame(step), 0))
            .unwrap();
        let render = runner.render(&signal);
        let source = signal.channel(0);
        for output in [0, 1] {
            let samples = aligned(&render, output);
            for (frame, &bits) in samples.iter().enumerate() {
                let want = if frame < STEP {
                    source[frame]
                } else {
                    source[frame] * minus_six()
                };
                assert_eq!(bits, want.to_bits(), "output {output}, frame {frame}");
            }
            assert_eq!(samples[STEP - 1], source[STEP - 1].to_bits());
            assert_ne!(samples[STEP], source[STEP].to_bits());
        }
        let untouched: Vec<u32> = signal.channel(1)[..FRAMES * (BLOCKS - 1)]
            .iter()
            .map(|sample| sample.to_bits())
            .collect();
        assert_eq!(aligned(&render, 2), untouched);
        assert_eq!(runner.control().runtime_counters().late_gains, 0);
        renders.push(
            (0..3)
                .flat_map(|output| aligned(&render, output))
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(renders[0], renders[1]);
    assert_eq!(renders[0], renders[2]);
}

/// The analogue step itself: the input rises by +6 dB at frame N and the
/// reported compensation is −6 dB from frame N. The channel's output does
/// not change level: each sample equals the signal before the step,
/// within the rounding of two f32 products (4 ulp).
#[test]
fn a_matching_analogue_step_leaves_the_channel_level_unchanged() {
    let mut runner = engine(1);
    let plain = input(FRAMES * BLOCKS);
    let mut stepped = plain.clone();
    let rise = 10.0_f32.powf(6.0 / 20.0);
    for sample in &mut stepped.channel_mut(0)[STEP..] {
        *sample *= rise;
    }
    runner
        .control_mut()
        .set_input_gain(gain(
            minus_six(),
            GainAt::Frame(u64::try_from(STEP).unwrap()),
            0,
        ))
        .unwrap();
    let render = runner.render(&stepped);
    for output in [0, 1] {
        let samples = &render.channel(output)[FRAMES..];
        for (frame, (&out, &want)) in samples.iter().zip(plain.channel(0)).enumerate() {
            let error = (out - want).abs() / want.abs();
            assert!(
                error <= 4.0 * f32::EPSILON,
                "output {output}, frame {frame}: {out} against {want}"
            );
        }
    }
}

/// A record for a frame that the lead has already taken applies from the
/// first frame of the next block, and counts as late with its lateness in
/// frames.
#[test]
fn a_late_record_applies_from_the_next_block_and_is_counted() {
    let mut runner = engine(1);
    let signal = input(FRAMES * BLOCKS);
    let first = runner.render(&slice(&signal, 0, 5));
    runner
        .control_mut()
        .set_input_gain(gain(minus_six(), GainAt::Frame(10), 0))
        .unwrap();
    let second = runner.render(&slice(&signal, 5, BLOCKS));
    let counters = runner.control().runtime_counters();
    assert_eq!(counters.late_gains, 1);
    assert_eq!(counters.late_frames, 5 * 32 - 10);
    // Output block k holds input block k − 1: input frame 160 is the first
    // frame of the second render's second block.
    let source = signal.channel(0);
    assert_eq!(first.channel(0)[FRAMES..], source[..4 * FRAMES]);
    let out = second.channel(0);
    assert_eq!(out[FRAMES - 1].to_bits(), source[5 * FRAMES - 1].to_bits());
    assert_eq!(
        out[FRAMES].to_bits(),
        (source[5 * FRAMES] * minus_six()).to_bits()
    );
}

/// A gain belongs to the input, not to a plan: after a structural commit
/// (a new channel, so a new plan), the input keeps its gain. A clear back
/// to unity ramps and ends at the signal, bit for bit.
#[test]
fn a_gain_survives_a_plan_swap_and_a_clear_ramps_back_to_unity() {
    let mut runner = engine(2);
    let signal = input(FRAMES * BLOCKS);
    runner
        .control_mut()
        .set_input_gain(gain(minus_six(), GainAt::Frame(0), 0))
        .unwrap();
    runner.render(&slice(&signal, 0, 2));
    let before = runner.control().runtime_counters().installed;
    let added = Channel::new(ChannelId::generate(), "New", Width::Mono);
    let response = runner.request(Request::Transaction(Transaction {
        base: Revision(0),
        edits: vec![Edit::AddChannel {
            channel: added,
            at: 3,
        }],
    }));
    assert!(
        matches!(response, Response::Accepted(_) | Response::Committed(_)),
        "{response:?}"
    );
    let swapped = runner.render(&slice(&signal, 2, 6));
    assert_ne!(runner.control().runtime_counters().installed, before);
    let source = signal.channel(0);
    for (index, &out) in swapped.channel(0)[FRAMES..].iter().enumerate() {
        let frame = 2 * FRAMES + index;
        assert_eq!(out.to_bits(), (source[frame] * minus_six()).to_bits());
    }

    runner
        .control_mut()
        .set_input_gain(gain(1.0, GainAt::Next, 48))
        .unwrap();
    let cleared = runner.render(&slice(&signal, 6, BLOCKS));
    let out = &cleared.channel(0)[FRAMES..];
    let ramp: Vec<f32> = (0..48)
        .map(|index| out[index] / source[6 * FRAMES + index])
        .collect();
    assert!(ramp.windows(2).all(|pair| pair[1] >= pair[0] - 1e-6));
    assert!(ramp[0] > minus_six() && ramp[46] < 1.0);
    for (index, &sample) in out.iter().enumerate().skip(48) {
        assert_eq!(sample.to_bits(), source[6 * FRAMES + index].to_bits());
    }
}

/// Blocks `from..to` of `signal`.
fn slice(signal: &Planar, from: usize, to: usize) -> Planar {
    let mut part = Planar::new(signal.channels(), (to - from) * FRAMES);
    for (source, destination) in signal.iter().zip(part.iter_mut()) {
        destination.copy_from_slice(&source[from * FRAMES..to * FRAMES]);
    }
    part
}

/// Review of plan F2, finding 7: input 1 has a record 1.9 s ahead; a
/// record of input 2 for frame 64, sent after it, applies at frame 64,
/// and a clear of input 2 (from the next block) is not held either.
#[test]
fn a_record_far_ahead_on_one_input_does_not_hold_another_input() {
    let mut runner = engine(1);
    let signal = input(FRAMES * BLOCKS);
    let far = GainAt::Frame(91_200);
    runner
        .control_mut()
        .set_input_gain(gain(0.5, far, 0))
        .unwrap();
    let second = |gain, at| InputGain {
        input: IoChannel(1),
        gain,
        at,
        ramp: 0,
    };
    runner
        .control_mut()
        .set_input_gain(second(minus_six(), GainAt::Frame(64)))
        .unwrap();
    let render = runner.render(&slice(&signal, 0, 4));
    runner
        .control_mut()
        .set_input_gain(second(1.0, GainAt::Next))
        .unwrap();
    let after = runner.render(&slice(&signal, 4, 6));
    let source = signal.channel(1);
    let out = aligned(&render, 2);
    for frame in 0..3 * FRAMES {
        let want = if frame < 64 {
            source[frame]
        } else {
            source[frame] * minus_six()
        };
        assert_eq!(out[frame], want.to_bits(), "frame {frame}");
    }
    assert_eq!(
        aligned(&render, 0),
        signal.channel(0)[..3 * FRAMES]
            .iter()
            .map(|sample| sample.to_bits())
            .collect::<Vec<_>>(),
        "input 1 waits for its frame"
    );
    // Input frame 4 · 32 is output frame 32 of the second render.
    let out = &after.channel(2)[FRAMES..];
    assert_eq!(out[0].to_bits(), source[4 * FRAMES].to_bits());
}

/// Review of plan F2, finding 3: a gain that is not finite or is outside
/// ±72 dB is refused and changes nothing; ±72 dB itself is taken.
#[test]
fn a_gain_that_is_not_finite_or_out_of_range_is_refused() {
    let mut runner = engine(1);
    let signal = input(FRAMES * 4);
    for wrong in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -1.0, 1.0e5] {
        let refused = runner
            .control_mut()
            .set_input_gain(gain(wrong, GainAt::Next, 0));
        assert!(refused.is_err(), "{wrong} is refused");
    }
    let render = runner.render(&signal);
    assert_eq!(
        aligned(&render, 0),
        signal.channel(0)[..3 * FRAMES]
            .iter()
            .map(|sample| sample.to_bits())
            .collect::<Vec<_>>()
    );
    let edge = 10.0_f32.powf(lambda_engine::runtime::MAX_INPUT_GAIN_DB / 20.0);
    let control = runner.control_mut();
    assert!(control.set_input_gain(gain(edge, GainAt::Next, 0)).is_ok());
    assert!(
        control
            .set_input_gain(gain(1.0 / edge, GainAt::Next, 0))
            .is_ok()
    );
}

/// Review of plan F2, finding 12: 300 due records of input 1 at once.
/// 256 fill the ring; the 44 that wait fold into the last one, which
/// holds the input's whole offset, and count as late. The lead takes 64
/// records per block, so the last record applies at block 4.
#[test]
fn due_records_that_wait_fold_into_the_last_one_and_the_lead_takes_64_per_block() {
    let mut runner = engine(1);
    let signal = input(FRAMES * 8);
    for index in 0..300_u16 {
        let level = if index == 299 { minus_six() } else { 0.25 };
        runner
            .control_mut()
            .set_input_gain(gain(level, GainAt::Next, 0))
            .unwrap();
    }
    let render = runner.render(&signal);
    let source = signal.channel(0);
    for (frame, bits) in aligned(&render, 0).into_iter().enumerate() {
        let level = if frame < 4 * FRAMES {
            0.25
        } else {
            minus_six()
        };
        assert_eq!(bits, (source[frame] * level).to_bits(), "frame {frame}");
    }
    assert_eq!(runner.control().runtime_counters().late_gains, 43);
}
