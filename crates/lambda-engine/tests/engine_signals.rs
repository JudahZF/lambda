//! Offline renders of the signal generator and talkback
//! (`spec/dsp/generator.md`): where they enter a bus, their level, their
//! safety rules, the dim of the cue bus, determinism and admission.

#![allow(clippy::float_cmp, reason = "the expected samples are exact")]

use std::num::NonZeroU16;

use lambda_dsp::{FxKind, ParamId, SampleRate, Width};
use lambda_engine::cost::Op;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Layout, PlanConfig, Planar};
use lambda_model::{
    Bus, BusId, BusParam, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, CueId,
    CueSource, Edit, FxId, FxInstance, GeneratorParam, InputPatch, IoChannel, OutputPatch,
    OutputSource, ParamRef, ParamSet, ParamValue, Show, ShowId, Signal, SourceSide, TalkbackParam,
    Tap,
};
use lambda_protocol::{Request, Response, Transaction};

const BLOCK: u16 = 64;
/// The frames of the 5 ms mute ramp and the 10 ms gain ramp at 48 kHz.
const MUTE_RAMP: usize = 240;
const GAIN_RAMP: usize = 480;
const GEN_ON: ParamRef = ParamRef::Generator(GeneratorParam::On);
const TALK_ON: ParamRef = ParamRef::Talkback(TalkbackParam::On);

fn new_show() -> Show {
    Show::new(
        ShowId::generate(),
        "signals",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    )
}

/// Adds a bus on `output` (and the next output if stereo).
fn add_bus(show: &mut Show, width: Width, output: u16) -> BusId {
    let id = BusId::generate();
    show.buses
        .push(Bus::new(id, BusPreset::Aux, width, BusProfile::In32));
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Bus(id),
        output: IoChannel(output),
        group: None,
    });
    id
}

/// Adds a mono channel on `input` with a post-fader send to `to`.
fn add_channel(show: &mut Show, input: u16, to: BusId) -> ChannelId {
    let mut channel = Channel::new(ChannelId::generate(), "ch", Width::Mono);
    channel.sends.push(BusSend::new(to, Tap::PostFader));
    let id = channel.id;
    show.channels.push(channel);
    show.patch.inputs.push(InputPatch {
        channel: id,
        side: SourceSide::A,
        input: IoChannel(input),
    });
    id
}

fn offline_with(show: &Show, inputs: u16, outputs: u16, workers: u16, block: u16) -> Offline {
    show.validate().expect("a valid show");
    let config = OfflineConfig {
        fx: lambda_engine::FxKinds::default(),
        block: BlockFrames::new(block).expect("a valid block size"),
        io: IoChannels { inputs, outputs },
        workers: NonZeroU16::new(workers).expect("at least one worker"),
    };
    Offline::new(show.clone(), config).expect("the show starts")
}

fn offline(show: &Show, inputs: u16, outputs: u16) -> Offline {
    offline_with(show, inputs, outputs, 2, BLOCK)
}

fn sets(engine: &mut Offline, sets: &[(ParamRef, ParamValue)]) {
    let sets = sets
        .iter()
        .map(|&(target, value)| ParamSet {
            target,
            value,
            ramp: None,
        })
        .collect();
    let response = engine.request(Request::Set(sets));
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
}

fn transact(engine: &mut Offline, edits: Vec<Edit>) {
    let base = engine.control().revision();
    let response = engine.request(Request::Transaction(Transaction { base, edits }));
    assert!(matches!(response, Response::Accepted(_)), "{response:?}");
}

/// The generator at `kind` and `level_db`, on.
fn tone(engine: &mut Offline, kind: f32, level_db: f32) {
    sets(
        engine,
        &[
            (
                ParamRef::Generator(GeneratorParam::Kind),
                ParamValue::Number(kind),
            ),
            (
                ParamRef::Generator(GeneratorParam::Level),
                ParamValue::Number(level_db),
            ),
            (GEN_ON, ParamValue::Switch(true)),
        ],
    );
}

fn peak(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0, |peak, sample| peak.max(sample.abs()))
}

fn bits(planar: &Planar) -> Vec<Vec<u32>> {
    planar
        .iter()
        .map(|side| side.iter().map(|s| s.to_bits()).collect())
        .collect()
}

/// A 1 kHz sine at −20 dBFS into a mono bus with a +6 dB bell at 1 kHz and
/// its fader at −12 dB reaches the bus's output at −26 dBFS: it passes the
/// bus's inserts and fader.
#[test]
fn the_generator_passes_the_bus_processing_to_its_output() {
    let mut show = new_show();
    let bus = add_bus(&mut show, Width::Mono, 0);
    let eq = FxId::generate();
    let mut fx = FxInstance::new(eq, FxKind::EqBand, Width::Mono);
    fx.params.0.insert(ParamId(3), 6.0);
    show.buses[0].inserts[0] = Some(eq);
    show.fx.push(fx);
    show.buses[0].fader_db = -12.0;
    show.generator.buses = vec![bus];
    let mut engine = offline(&show, 1, 1);
    tone(&mut engine, 0.0, -20.0);
    let output = engine.render(&Planar::new(1, 24_000));
    let measured = 20.0 * peak(&output.channel(0)[12_000..]).log10();
    assert!((measured + 26.0).abs() < 0.05, "{measured} dBFS");
}

/// Into a stereo bus the generator plays on both sides at the same level.
#[test]
fn a_stereo_bus_gets_the_generator_on_both_sides() {
    let mut show = new_show();
    let bus = add_bus(&mut show, Width::Stereo, 0);
    show.generator.buses = vec![bus];
    let mut engine = offline(&show, 1, 2);
    tone(&mut engine, 2.0, -20.0);
    let output = engine.render(&Planar::new(1, 4_096));
    assert_eq!(output.channel(0), output.channel(1));
    assert!(peak(output.channel(0)) > 0.05);
}

/// Off reaches exact silence at the end of the 5 ms mute ramp.
#[test]
fn off_is_exact_silence_after_the_ramp() {
    let mut show = new_show();
    let bus = add_bus(&mut show, Width::Mono, 0);
    show.generator.buses = vec![bus];
    let mut engine = offline(&show, 1, 1);
    tone(&mut engine, 1.0, -20.0);
    let on = engine.render(&Planar::new(1, 4_096));
    assert!(peak(&on.channel(0)[1_024..]) > 0.05);
    sets(&mut engine, &[(GEN_ON, ParamValue::Switch(false))]);
    let off = engine.render(&Planar::new(1, 4_096));
    // One block of engine latency, then the ramp.
    let silent = usize::from(BLOCK) + MUTE_RAMP;
    assert!(peak(&off.channel(0)[..silent - 1]) > 0.0);
    assert!(off.channel(0)[silent..].iter().all(|&x| x == 0.0));
}

/// The generator and talkback into two buses with channels: the output is
/// bit-identical for 1, 2 and 8 workers, and for 64- and 256-frame blocks
/// once the one block of latency is taken off.
#[test]
fn renders_are_bit_identical_for_worker_counts_and_block_sizes() {
    let mut show = new_show();
    let a = add_bus(&mut show, Width::Stereo, 0);
    let b = add_bus(&mut show, Width::Mono, 2);
    for input in 0..10 {
        add_channel(&mut show, input, if input % 2 == 0 { a } else { b });
    }
    show.generator.buses = vec![a, b];
    show.talkback.input = Some(IoChannel(10));
    show.talkback.buses = vec![b];
    let mut input = Planar::new(11, 8_192);
    for (index, side) in (0u16..).zip(input.iter_mut()) {
        for (frame, sample) in (0u16..).zip(side.iter_mut()) {
            *sample = f32::from((frame + 13 * index) % 89) / 256.0 - 0.17;
        }
    }
    let render = |workers, block| {
        let mut engine = offline_with(&show, 11, 3, workers, block);
        tone(&mut engine, 2.0, -24.0);
        sets(&mut engine, &[(TALK_ON, ParamValue::Switch(true))]);
        engine.render(&input)
    };
    let reference = render(1, BLOCK);
    for workers in [2, 8] {
        assert_eq!(bits(&render(workers, BLOCK)), bits(&reference), "{workers}");
    }
    let large = render(2, 256);
    for (small, large) in reference.iter().zip(large.iter()) {
        let small = &small[usize::from(BLOCK)..8_192 - 256 + usize::from(BLOCK)];
        let large = &large[256..];
        assert!(
            small
                .iter()
                .zip(large)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
    }
}

/// A new plan during a tone (a channel added and talkback given a
/// destination) keeps the generator's phase: the output is the same, bit
/// for bit, as a render with no new plan.
#[test]
fn a_plan_swap_during_a_tone_has_no_step() {
    let mut show = new_show();
    let bus = add_bus(&mut show, Width::Mono, 0);
    let other = add_bus(&mut show, Width::Mono, 1);
    show.generator.buses = vec![bus];
    show.talkback.input = Some(IoChannel(0));
    let start = |show: &Show| {
        let mut engine = offline(show, 1, 2);
        tone(&mut engine, 0.0, -20.0);
        engine
    };
    let mut steady = start(&show);
    let mut swapped = start(&show);
    let before = (
        steady.render(&Planar::new(1, 4_800)),
        swapped.render(&Planar::new(1, 4_800)),
    );
    assert_eq!(bits(&before.0), bits(&before.1));
    let channel = Channel::new(ChannelId::generate(), "new", Width::Mono);
    transact(
        &mut swapped,
        vec![
            Edit::AddChannel { channel, at: 0 },
            Edit::SetSignalBus {
                signal: Signal::Talkback,
                bus: other,
                on: true,
            },
        ],
    );
    let after = swapped.render(&Planar::new(1, 4_800));
    let reference = steady.render(&Planar::new(1, 4_800));
    assert_eq!(bits(&after)[0], bits(&reference)[0]);
    assert!(peak(after.channel(0)) > 0.09);
}

/// Talkback from input 2 reaches its destination bus at unity after the
/// on ramp, and no other bus or output.
#[test]
fn talkback_reaches_its_destinations_and_nowhere_else() {
    let mut show = new_show();
    let to = add_bus(&mut show, Width::Mono, 0);
    let other = add_bus(&mut show, Width::Mono, 1);
    add_channel(&mut show, 0, other);
    show.talkback.input = Some(IoChannel(2));
    show.talkback.buses = vec![to];
    let mut engine = offline(&show, 3, 3);
    sets(&mut engine, &[(TALK_ON, ParamValue::Switch(true))]);
    let mut input = Planar::new(3, 4_096);
    for (frame, sample) in (0u16..).zip(input.channel_mut(2).iter_mut()) {
        *sample = f32::from(frame % 50) / 100.0 - 0.25;
    }
    let output = engine.render(&input);
    let block = usize::from(BLOCK);
    let talk = &output.channel(0)[block + MUTE_RAMP..];
    assert_eq!(talk, &input.channel(2)[MUTE_RAMP..4_096 - block]);
    assert!(output.channel(1).iter().all(|&x| x == 0.0));
    assert!(output.channel(2).iter().all(|&x| x == 0.0));
}

/// While talkback is on with its dim option, the cue bus plays at its dim
/// level (−20 dB); without the option it does not dim.
#[test]
fn talkback_dims_the_cue_bus_when_the_option_is_set() {
    let mut show = new_show();
    let main = add_bus(&mut show, Width::Mono, 0);
    add_channel(&mut show, 0, main);
    show.cue.idle = CueSource::Bus(main);
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Cue(CueId::A),
        output: IoChannel(1),
        group: None,
    });
    show.talkback.input = Some(IoChannel(1));
    show.talkback.buses = vec![main];
    let input = || {
        let mut input = Planar::new(2, 4_096);
        input.channel_mut(0).fill(0.5);
        input
    };
    let cue_level = |dim: bool| {
        let mut show = show.clone();
        show.talkback.dim_cue = dim;
        let mut engine = offline(&show, 2, 3);
        engine.render(&input());
        sets(&mut engine, &[(TALK_ON, ParamValue::Switch(true))]);
        let output = engine.render(&input());
        assert!(!engine.control().show().cue.dim, "the Dim switch stays off");
        output.channel(1)[usize::from(BLOCK) + GAIN_RAMP]
    };
    assert_eq!(cue_level(false), 0.5);
    let dimmed = cue_level(true);
    assert!((dimmed - 0.05).abs() < 1e-6, "{dimmed}");
}

/// A show that holds both on switches starts with both off: power-on never
/// plays a tone or opens talkback, and the running show says so.
#[test]
fn a_show_with_both_on_starts_silent() {
    let mut show = new_show();
    let bus = add_bus(&mut show, Width::Mono, 0);
    show.generator.buses = vec![bus];
    show.generator.on = true;
    show.talkback.input = Some(IoChannel(0));
    show.talkback.buses = vec![bus];
    show.talkback.on = true;
    let mut engine = offline(&show, 1, 1);
    assert!(!engine.control().show().generator.on);
    assert!(!engine.control().show().talkback.on);
    let mut input = Planar::new(1, 4_096);
    input.fill(0.5);
    let output = engine.render(&input);
    assert!(output.channel(0).iter().all(|&x| x == 0.0));
}

/// Admission prices the generator and talkback in the signals task, and
/// one mono source per destination bus; a show without them has none of
/// these ops.
#[test]
fn admission_counts_the_signal_ops() {
    let config = PlanConfig {
        rate: SampleRate::Hz48000,
        block: BlockFrames::new(BLOCK).expect("a valid block size"),
        io: IoChannels {
            inputs: 4,
            outputs: 4,
        },
    };
    let count = |show: &Show, op: Op| -> u32 {
        Layout::new(show, config, lambda_engine::FxKinds::default())
            .costs()
            .iter()
            .flatten()
            .flat_map(|task| &task.ops)
            .filter(|item| item.op == op)
            .map(|item| item.count)
            .sum()
    };
    let mut show = new_show();
    let a = add_bus(&mut show, Width::Stereo, 0);
    let b = add_bus(&mut show, Width::Mono, 2);
    assert_eq!(count(&show, Op::Generator), 0);
    assert_eq!(count(&show, Op::Talkback), 0);
    // The output task of the mono bus.
    let outputs = count(&show, Op::Source(Width::Mono));
    show.generator.buses = vec![a, b];
    show.talkback.buses = vec![b];
    // Talkback without an input does not run.
    assert_eq!(count(&show, Op::Talkback), 0);
    assert_eq!(count(&show, Op::Source(Width::Mono)), outputs + 2);
    show.talkback.input = Some(IoChannel(3));
    assert_eq!(count(&show, Op::Generator), 1);
    assert_eq!(count(&show, Op::Talkback), 1);
    assert_eq!(count(&show, Op::Source(Width::Mono)), outputs + 3);
    // An input that the backend does not have reads silence: no talkback.
    show.talkback.input = Some(IoChannel(4));
    assert_eq!(count(&show, Op::Talkback), 0);
}

/// The generator passes its destination's mute: a muted bus stops it with
/// the 5 ms mute ramp.
#[test]
fn a_muted_destination_stops_the_generator() {
    let mut show = new_show();
    let bus = add_bus(&mut show, Width::Mono, 0);
    show.generator.buses = vec![bus];
    let mut engine = offline(&show, 1, 1);
    tone(&mut engine, 0.0, -20.0);
    engine.render(&Planar::new(1, 2_048));
    sets(
        &mut engine,
        &[(ParamRef::Bus(bus, BusParam::Mute), ParamValue::Switch(true))],
    );
    let output = engine.render(&Planar::new(1, 2_048));
    assert!(
        output.channel(0)[usize::from(BLOCK) + MUTE_RAMP..]
            .iter()
            .all(|&x| x == 0.0)
    );
}
