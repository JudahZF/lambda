//! Compiler tests: layering, latency compensation, widths, carry-over and
//! determinism. Plans run on an `exec::Pool`, as in the engine.

use std::num::NonZeroU16;
use std::sync::Arc;
use std::time::Duration;

use assert_no_alloc::assert_no_alloc;
use lambda_dsp::{FxKind, FxLatency, ParamId, SampleRate, Width};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, CueId, DirectTap,
    FxId, FxInstance, InputPatch, IoChannel, KeySource, OutputPatch, OutputSource, ParamRef, Show,
    ShowId, Solo, SourceSide, StripRef, Tap,
};

use super::layout::Job;
use super::*;
use crate::cost::{
    Admission, BudgetPercent, CostModel, Op, OpCount, Policy, WorkerChoice, admit_layout,
};
use crate::exec::{Pool, PoolConfig, Program};

const FRAMES: u16 = 64;

fn plan_config(inputs: u16, outputs: u16) -> PlanConfig {
    PlanConfig {
        rate: SampleRate::Hz48000,
        block: BlockFrames::new(FRAMES).expect("valid block"),
        io: IoChannels { inputs, outputs },
    }
}

fn compile(
    id: u64,
    show: &Show,
    config: PlanConfig,
    workers: usize,
    previous: Option<&Plan>,
) -> Plan {
    show.validate().expect("valid show");
    Plan::build(
        PlanId(id),
        Layout::new(show, config, crate::FxKinds::ALL),
        show,
        workers,
        previous,
        None,
    )
}

fn new_show() -> Show {
    Show::new(
        ShowId::generate(),
        "test",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    )
}

/// Adds a channel fed by `input` (and the next input if stereo).
fn add_channel(show: &mut Show, width: Width, input: u16) -> StripRef {
    let id = ChannelId::generate();
    show.channels.push(Channel::new(id, "ch", width));
    show.patch.inputs.push(InputPatch {
        channel: id,
        side: SourceSide::A,
        input: IoChannel(input),
    });
    StripRef::Channel(id)
}

/// Adds a bus, patched to `output` if given.
fn add_bus(show: &mut Show, width: Width, output: Option<u16>) -> BusId {
    let id = BusId::generate();
    show.buses
        .push(Bus::new(id, BusPreset::Group, width, BusProfile::In256));
    if let Some(output) = output {
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Bus(id),
            output: IoChannel(output),
            group: None,
        });
    }
    id
}

/// The sends and inserts of a strip, and its width.
fn parts(show: &mut Show, strip: StripRef) -> (&mut Vec<BusSend>, &mut Vec<Option<FxId>>, Width) {
    match strip {
        StripRef::Channel(id) => {
            let ch = show
                .channels
                .iter_mut()
                .find(|ch| ch.id == id)
                .expect("channel");
            (&mut ch.sends, &mut ch.inserts, ch.width)
        }
        StripRef::Bus(id) => {
            let bus = show.buses.iter_mut().find(|bus| bus.id == id).expect("bus");
            (&mut bus.sends, &mut bus.inserts, bus.format.kernel_width())
        }
    }
}

fn add_send(show: &mut Show, from: StripRef, to: BusId, tap: Tap, level_db: f32, pan: f32) {
    let send = BusSend {
        level_db,
        pan,
        ..BusSend::new(to, tap)
    };
    parts(show, from).0.push(send);
}

/// Puts a new FX instance of `kind` in the first free insert of `strip`.
fn add_fx(show: &mut Show, strip: StripRef, kind: FxKind, params: &[(u16, f32)]) -> FxId {
    let id = FxId::generate();
    let (_, inserts, width) = parts(show, strip);
    *inserts
        .iter_mut()
        .find(|slot| slot.is_none())
        .expect("free insert") = Some(id);
    let mut instance = FxInstance::new(id, kind, width);
    for &(param, value) in params {
        instance.params.0.insert(ParamId(param), value);
    }
    show.fx.push(instance);
    id
}

/// Ten mono and three stereo channels with the inserts of [`CHAIN`], and
/// one mono channel with other inserts, all into one stereo bus. Every
/// channel has its own values.
fn chain_show() -> (Show, Vec<[FxId; 4]>) {
    let mut show = new_show();
    let main = add_bus(&mut show, Width::Stereo, Some(0));
    let mut fx = Vec::new();
    for index in 0..14_u16 {
        let width = if index < 11 {
            Width::Mono
        } else {
            Width::Stereo
        };
        let strip = add_channel(&mut show, width, index % 8);
        add_send(&mut show, strip, main, Tap::PostFader, -6.0, 0.0);
        let own = f32::from(index);
        if index == 5 {
            add_fx(&mut show, strip, FxKind::Eq4, &[(19, 6.0)]);
            continue;
        }
        let values: [&[(u16, f32)]; 4] = [
            &[(2, own % 2.0), (3, 60.0 + 10.0 * own)],
            &[(1, -40.0 + own), (2, 20.0 + own), (4, 5.0)],
            &[(19, own - 4.0), (35, 3.0), (51, own * 0.5 - 2.0)],
            &[(1, -40.0 + own), (2, 2.0 + own), (6, 3.0)],
        ];
        let mut ids = CHAIN.iter().zip(values);
        fx.push([(); 4].map(|()| {
            let (&kind, values) = ids.next().expect("four kinds");
            add_fx(&mut show, strip, kind, values)
        }));
    }
    (show, fx)
}

const CHAIN: [FxKind; 4] = [FxKind::HpLp, FxKind::Gate, FxKind::Eq4, FxKind::Compressor];

/// Runs plans on a pool, one block at a time.
struct Rig {
    pool: Pool<Plan>,
    plan: Arc<Plan>,
}

impl Rig {
    fn new(plan: Plan, workers: u16) -> Self {
        let plan = Arc::new(plan);
        let config = PoolConfig {
            workers: NonZeroU16::new(workers).expect("at least one worker"),
            realtime: None,
        };
        let pool = Pool::start(config, (), Arc::clone(&plan)).expect("pool starts");
        Self { pool, plan }
    }

    fn block(&mut self, input: &Planar) -> Planar {
        *self.plan.input_mut() = input.clone();
        assert_no_alloc(|| self.pool.run_block());
        self.plan.output().clone()
    }

    /// Installs `next` as the lead does.
    fn switch(&mut self, next: Plan) {
        next.install(&self.plan);
        let next = Arc::new(next);
        drop(self.pool.install(Arc::clone(&next)));
        self.plan = next;
    }
}

/// The bits of every sample, for exact comparison.
fn bits(blocks: &[Planar]) -> Vec<u32> {
    blocks
        .iter()
        .flat_map(|block| block.iter().flatten().map(|sample| sample.to_bits()))
        .collect()
}

/// The admission budget and the runtime deadline use this period.
#[test]
fn period_is_block_over_rate() {
    let config = PlanConfig {
        rate: SampleRate::Hz48000,
        block: BlockFrames::new(64).expect("valid block"),
        io: IoChannels {
            inputs: 0,
            outputs: 0,
        },
    };
    assert_eq!(config.period(), Duration::from_nanos(1_333_333));
    assert!(BlockFrames::new(0).is_none());
    assert!(BlockFrames::new(1025).is_none());
}

/// Layer 0 holds batches of 8 channels; then one layer per bus depth
/// (group -> main -> matrix), whatever the show order of the buses. A bus
/// that no other bus waits for (the aux, the unused bus) runs beside the main
/// bus. The output tasks are last, with no cue
/// task when no output plays the cue bus. The costs end with the output
/// assembly. A bus gathers its sources in show order: channels, then buses.
/// Each strip comes after its sources and its key strips.
#[test]
fn layers_follow_bus_depth() {
    let mut show = new_show();
    let channels: Vec<StripRef> = (0..9)
        .map(|i| add_channel(&mut show, Width::Mono, i))
        .collect();
    // Show order: matrix, main, group, aux, unused.
    let matrix = add_bus(&mut show, Width::Mono, Some(2));
    let main = add_bus(&mut show, Width::Stereo, Some(0));
    let group = add_bus(&mut show, Width::Stereo, None);
    let aux = add_bus(&mut show, Width::Mono, None);
    let unused = add_bus(&mut show, Width::Stereo, None);
    add_send(
        &mut show,
        StripRef::Bus(main),
        matrix,
        Tap::PostFader,
        0.0,
        0.0,
    );
    add_send(
        &mut show,
        StripRef::Bus(group),
        main,
        Tap::PostFader,
        0.0,
        0.0,
    );
    for &channel in &channels[..4] {
        add_send(&mut show, channel, group, Tap::PostFader, 0.0, 0.0);
    }
    for &channel in &channels[5..] {
        add_send(&mut show, channel, main, Tap::PostFader, 0.0, 0.0);
    }
    add_send(&mut show, channels[0], aux, Tap::PreFader, 0.0, 0.0);
    show.validate().expect("valid show");

    let layout = Layout::new(&show, plan_config(9, 3), crate::FxKinds::ALL);
    // Strip indices: channels 0..9, matrix 9, main 10, group 11, aux 12,
    // unused 13.
    assert_eq!(
        layout.layers,
        [
            vec![Job::Channels(0..8), Job::Channels(8..9)],
            vec![Job::Bus(11)],
            vec![Job::Bus(10), Job::Bus(12), Job::Bus(13)],
            vec![Job::Bus(9)],
            vec![Job::Outputs(0..2)],
        ]
    );
    let costs: Vec<usize> = layout.costs().iter().map(Vec::len).collect();
    assert_eq!(costs, [2, 1, 3, 1, 1, 1]);
    let main_sources: Vec<usize> = layout.sources[layout.strips[10].sources.clone()]
        .iter()
        .map(|source| source.from)
        .collect();
    assert_eq!(main_sources, [5, 6, 7, 8, 11]);
    assert!(layout.costs()[2][0].ops.contains(&OpCount {
        op: Op::Source(Width::Mono),
        count: 4,
    }));

    let assert_order = |layout: &Layout| {
        let layer = |strip: usize| {
            (layout.layers.iter())
                .position(|jobs| {
                    jobs.iter().any(|job| match job {
                        Job::Channels(channels) => channels.contains(&strip),
                        Job::Bus(bus) => *bus == strip,
                        _ => false,
                    })
                })
                .expect("every strip has a task")
        };
        for source in &layout.sources {
            assert!(layer(source.from) < layer(source.to), "{source:?}");
        }
        for key in &layout.keys {
            assert!(layer(key.from) < layer(key.strip), "{key:?}");
        }
    };
    assert_order(&layout);
    // A channel keyed from a bus holds that bus before it.
    let gate = add_fx(&mut show, channels[8], FxKind::Gate, &[]);
    let keyed = show
        .fx
        .iter_mut()
        .find(|fx| fx.id == gate)
        .expect("the gate");
    keyed.key = Some(lambda_model::KeySource {
        strip: StripRef::Bus(unused),
        tap: DirectTap::PostFader,
    });
    show.validate().expect("valid show");
    let layout = Layout::new(&show, plan_config(9, 3), crate::FxKinds::ALL);
    assert_eq!(layout.keys.len(), 1);
    assert_order(&layout);
}

/// An impulse through a channel with a 2x-saturation insert (32 frames of
/// latency) and through a channel without one reaches the bus at the same
/// sample. The declared path latency is 32 frames.
#[test]
fn compensation_aligns_bus_sources() {
    let mut show = new_show();
    let saturated = add_channel(&mut show, Width::Mono, 0);
    let direct = add_channel(&mut show, Width::Mono, 0);
    let bus = add_bus(&mut show, Width::Mono, Some(0));
    // Mix 0%: the kernel output is the input delayed by its latency.
    add_fx(&mut show, saturated, FxKind::ToneSaturation, &[(5, 0.0)]);
    add_send(&mut show, saturated, bus, Tap::PostFader, 0.0, 0.0);
    add_send(&mut show, direct, bus, Tap::PostFader, 0.0, 0.0);

    let plan = compile(1, &show, plan_config(1, 1), 1, None);
    assert_eq!(plan.latency(), 32);
    let mut rig = Rig::new(plan, 1);
    let frames = usize::from(FRAMES);
    let mut input = Planar::new(1, frames);
    input.channel_mut(0)[3] = 0.5;
    let first = rig.block(&input);
    let output = first.channel(0);
    for (frame, sample) in output.iter().enumerate() {
        if frame == 35 {
            assert!((sample - 1.0).abs() < 1e-5, "aligned sum {sample}");
        } else {
            assert!(sample.abs() < 1e-6, "frame {frame}: {sample}");
        }
    }
}

/// A bus that takes its pre-fader sources before the inserts gets the
/// signal before an EQ boost, and it is aligned with a post-fader source
/// that has 32 frames of insert latency. The sending strips keep the
/// pre-insert tap buffer that direct outputs use. A tap change to the
/// post-fader tap dips to the shorter delay and stays aligned.
#[test]
fn a_pre_insert_point_takes_sources_before_the_inserts_aligned() {
    let mut show = new_show();
    let boosted = add_channel(&mut show, Width::Mono, 0);
    let saturated = add_channel(&mut show, Width::Mono, 1);
    let bus = add_bus(&mut show, Width::Mono, Some(0));
    show.buses[0].pre_point = lambda_model::PreFaderPoint::BeforeInserts;
    add_fx(&mut show, boosted, FxKind::EqBand, &[(3, 6.0)]);
    // Mix 0%: the kernel output is the input delayed by its latency.
    add_fx(&mut show, saturated, FxKind::ToneSaturation, &[(5, 0.0)]);
    add_send(&mut show, boosted, bus, Tap::PreFader, 0.0, 0.0);
    add_send(&mut show, saturated, bus, Tap::PostFader, 0.0, 0.0);

    let layout = Layout::new(&show, plan_config(2, 1), crate::FxKinds::ALL);
    // Every source keeps the buffer: a send may change its tap.
    assert!(layout.strips[0].pre_insert && layout.strips[1].pre_insert);
    let delays: Vec<_> = (layout.sources.iter())
        .map(|source| (source.delay, source.pre_delay))
        .collect();
    assert_eq!(delays, [(32, 32), (0, 32)]);
    assert_eq!(layout.latency(), 32);
    let mut rig = Rig::new(Plan::build(PlanId(1), layout, &show, 1, None, None), 1);
    let frames = usize::from(FRAMES);
    let mut input = Planar::new(2, frames);
    input.channel_mut(0)[3] = 0.5;
    input.channel_mut(1)[3] = 0.25;
    let output = rig.block(&input);
    for (frame, sample) in output.channel(0).iter().enumerate() {
        let expected = if frame == 35 { 0.75 } else { 0.0 };
        assert!((sample - expected).abs() < 1e-6, "frame {frame}: {sample}");
    }

    // The post-fader tap has the EQ: its first sample differs from the
    // pre-insert impulse, at the same aligned frame.
    let slot = rig
        .plan
        .param_slot(&lambda_model::ParamRef::Send {
            from: boosted,
            to: bus,
            param: lambda_model::SendParam::Tap,
        })
        .expect("a tap slot");
    rig.plan
        .apply(slot, lambda_model::ParamValue::Tap(Tap::PostFader));
    for _ in 0..8 {
        rig.block(&Planar::new(2, frames));
    }
    let output = rig.block(&input);
    let first = output.channel(0).iter().position(|s| s.abs() > 1e-6);
    assert_eq!(first, Some(35));
    assert!((output.channel(0)[35] - 0.75).abs() > 1e-3, "the EQ acts");
}

/// Bus trim and polarity act on the sum, and the bus delay moves it by
/// whole samples, uncompensated. A new delay is a parameter set on the
/// running plan (no recompile): after the 5 ms crossfade an impulse lands
/// at the new delay.
#[test]
fn bus_trim_polarity_and_delay_give_the_specified_samples() {
    use lambda_model::{BusParam, ParamRef, ParamValue};

    let mut show = new_show();
    let mono = add_channel(&mut show, Width::Mono, 0);
    let stereo = add_channel(&mut show, Width::Stereo, 1);
    let mono_bus = add_bus(&mut show, Width::Mono, Some(0));
    let stereo_bus = add_bus(&mut show, Width::Stereo, Some(1));
    add_send(&mut show, mono, mono_bus, Tap::PostFader, 0.0, 0.0);
    add_send(&mut show, stereo, stereo_bus, Tap::PostFader, 0.0, 0.0);
    let bus = &mut show.buses[0];
    bus.trim_db = 6.0;
    bus.invert[0] = true;
    bus.delay_ms = 1.0;
    show.buses[1].invert[1] = true;

    let plan = compile(1, &show, plan_config(3, 3), 1, None);
    assert_eq!(plan.latency(), 0, "the bus delay is not compensated");
    let slot = plan
        .param_slot(&ParamRef::Bus(mono_bus, BusParam::Delay))
        .expect("the bus delay is a parameter");
    let mut rig = Rig::new(plan, 1);
    let frames = usize::from(FRAMES);
    let mut impulse = Planar::new(3, frames);
    impulse.channel_mut(0)[3] = 0.25;
    impulse.channel_mut(1)[3] = 0.25;
    impulse.channel_mut(2)[3] = 0.25;
    let first = rig.block(&impulse);
    let trimmed = -0.25 * lambda_dsp::db_to_gain(6.0);
    for (frame, sample) in first.channel(0).iter().enumerate() {
        let expected = if frame == 3 + 48 { trimmed } else { 0.0 };
        assert!((sample - expected).abs() < 1e-6, "frame {frame}: {sample}");
    }
    assert_eq!(first.channel(1)[3].to_bits(), 0.25_f32.to_bits());
    assert_eq!(first.channel(2)[3].to_bits(), (-0.25_f32).to_bits());

    rig.plan.apply(slot, ParamValue::Number(0.5));
    for _ in 0..6 {
        rig.block(&Planar::new(3, frames));
    }
    let moved = rig.block(&impulse);
    let peak = moved
        .channel(0)
        .iter()
        .position(|sample| sample.abs() > 1e-6);
    assert_eq!(peak, Some(3 + 24));
    assert!((moved.channel(0)[27] - trimmed).abs() < 1e-6);
}

/// A stereo channel into a mono bus adds (left + right) / 2. A mono channel
/// into a stereo bus: post-fader follows the channel pan; pre-fader uses
/// the send pan.
#[test]
fn widths_convert_between_mono_and_stereo() {
    let mut show = new_show();
    let stereo = add_channel(&mut show, Width::Stereo, 0);
    let mono = add_channel(&mut show, Width::Mono, 2);
    let mono_bus = add_bus(&mut show, Width::Mono, Some(0));
    let post_bus = add_bus(&mut show, Width::Stereo, Some(1));
    let pre_bus = add_bus(&mut show, Width::Stereo, Some(3));
    show.channels[1].pan = 100.0;
    add_send(&mut show, stereo, mono_bus, Tap::PostFader, 0.0, 0.0);
    add_send(&mut show, mono, post_bus, Tap::PostFader, 0.0, 0.0);
    add_send(&mut show, mono, pre_bus, Tap::PreFader, 0.0, -100.0);

    let mut rig = Rig::new(compile(1, &show, plan_config(3, 5), 1, None), 1);
    let mut input = Planar::new(3, usize::from(FRAMES));
    for (channel, level) in input.iter_mut().zip([0.5, 0.25, 0.5]) {
        channel.fill(level);
    }
    let output = rig.block(&input);
    let first: Vec<f32> = output.iter().map(|channel| channel[0]).collect();
    assert_eq!(first, [0.375, 0.0, 0.5, 0.5, 0.0]);
    assert!(
        output
            .iter()
            .all(|channel| channel.iter().all(|s| s.to_bits() == channel[0].to_bits()))
    );
}

/// A recompile that adds an unrelated bus keeps the state of a delay
/// insert: the echo of an impulse sent before the recompile still sounds,
/// bit for bit. Without carry-over the echo is lost.
#[test]
fn carry_over_keeps_fx_state() {
    let mut before = new_show();
    let channel = add_channel(&mut before, Width::Mono, 0);
    let main = add_bus(&mut before, Width::Mono, Some(0));
    // A 5 ms (240 frame) echo.
    add_fx(&mut before, channel, FxKind::Delay, &[(1, 5.0)]);
    add_send(&mut before, channel, main, Tap::PostFader, 0.0, 0.0);
    let mut after = before.clone();
    add_bus(&mut after, Width::Stereo, None);

    let frames = usize::from(FRAMES);
    let mut impulse = Planar::new(1, frames);
    impulse.channel_mut(0)[0] = 0.5;
    let silence = Planar::new(1, frames);
    let config = plan_config(1, 1);
    let render = |switch: Option<bool>| -> Vec<Planar> {
        let mut rig = Rig::new(compile(1, &before, config, 1, None), 1);
        let mut blocks = vec![rig.block(&impulse)];
        if let Some(carry) = switch {
            let previous = carry.then_some(&*rig.plan);
            let next = compile(2, &after, config, 1, previous);
            rig.switch(next);
        }
        blocks.extend((1..8).map(|_| rig.block(&silence)));
        blocks
    };

    let reference = render(None);
    assert!(
        bits(&reference[3..])
            .iter()
            .any(|&b| f32::from_bits(b) != 0.0)
    );
    assert_eq!(bits(&render(Some(true))), bits(&reference));
    assert!(
        bits(&render(Some(false))[1..])
            .iter()
            .all(|&b| f32::from_bits(b) == 0.0)
    );
}

/// A mixer-shaped show: 20 channels in three batches, inserts with and
/// without latency, two bus depths, mono and stereo buses, and solos.
/// Returns the show and its input channel count.
fn mixer_show() -> (Show, u16) {
    let mut show = new_show();
    let group_a = add_bus(&mut show, Width::Stereo, Some(5));
    let group_b = add_bus(&mut show, Width::Mono, None);
    let fx_return = add_bus(&mut show, Width::Stereo, None);
    let main = add_bus(&mut show, Width::Stereo, Some(0));
    let matrix = add_bus(&mut show, Width::Mono, Some(2));
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Cue(CueId::A),
        output: IoChannel(3),
        group: None,
    });
    add_fx(&mut show, StripRef::Bus(fx_return), FxKind::Reverb, &[]);
    add_fx(&mut show, StripRef::Bus(main), FxKind::Compressor, &[]);
    add_fx(
        &mut show,
        StripRef::Bus(group_b),
        FxKind::ToneSaturation,
        &[(1, 12.0)],
    );
    let mut input = 0;
    for i in 0_u8..20 {
        let width = if i % 3 == 0 {
            Width::Stereo
        } else {
            Width::Mono
        };
        let channel = add_channel(&mut show, width, input);
        input += if width == Width::Stereo { 2 } else { 1 };
        let pan = f32::from(i) * 10.0 - 100.0;
        if i % 2 == 0 {
            add_fx(&mut show, channel, FxKind::Compressor, &[]);
            add_send(&mut show, channel, group_a, Tap::PostFader, -3.0, pan);
        }
        if i % 3 == 0 {
            add_fx(&mut show, channel, FxKind::Eq4, &[]);
            add_send(&mut show, channel, group_b, Tap::PreFader, -6.0, 0.0);
        }
        if i % 5 == 0 {
            add_fx(&mut show, channel, FxKind::ToneSaturation, &[(1, 12.0)]);
        }
        if i % 4 == 1 {
            add_send(&mut show, channel, main, Tap::PostFader, 0.0, -pan);
        }
        add_send(&mut show, channel, fx_return, Tap::PreFader, -10.0, pan);
    }
    show.channels[1].solo = Solo::Pfl;
    show.channels[2].solo = Solo::Afl;
    for group in [group_a, group_b, fx_return] {
        add_send(
            &mut show,
            StripRef::Bus(group),
            main,
            Tap::PostFader,
            0.0,
            0.0,
        );
    }
    add_send(
        &mut show,
        StripRef::Bus(main),
        matrix,
        Tap::PostFader,
        -2.0,
        0.0,
    );
    add_send(
        &mut show,
        StripRef::Bus(group_b),
        matrix,
        Tap::PreFader,
        -4.0,
        0.0,
    );
    for (tap, output) in [
        (DirectTap::PreInsert, 7),
        (DirectTap::PreFader, 9),
        (DirectTap::PostFader, 11),
    ] {
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Direct {
                channel: show.channels[0].id,
                tap,
            },
            output: IoChannel(output),
            group: None,
        });
    }
    (show, input)
}

/// A bus with at least 8 sources that are ready one layer early adds them
/// in a task of their own, beside the buses that feed it. The sum keeps the
/// source order, channels and then buses, for any worker count: with these
/// levels another order rounds to another sample.
#[test]
fn a_bus_adds_its_channels_while_its_returns_run() {
    let mut show = new_show();
    let channels: Vec<StripRef> = (0..9)
        .map(|i| add_channel(&mut show, Width::Stereo, 2 * i))
        .collect();
    let main = add_bus(&mut show, Width::Stereo, Some(0));
    let fx_return = add_bus(&mut show, Width::Stereo, None);
    for &channel in &channels {
        add_send(&mut show, channel, main, Tap::PostFader, 0.0, 0.0);
    }
    let post = Tap::PostFader;
    add_send(&mut show, channels[8], fx_return, post, 0.0, 0.0);
    add_send(&mut show, StripRef::Bus(fx_return), main, post, 0.0, 0.0);
    show.validate().expect("valid show");

    let config = plan_config(18, 2);
    let layout = Layout::new(&show, config, crate::FxKinds::ALL);
    // Strip indices: channels 0..9, main 9, the return 10.
    let mut beside = layout.layers[1].clone();
    beside.sort_by_key(|job| matches!(job, Job::Gather(_)));
    assert_eq!(beside, [Job::Bus(10), Job::Gather(9)]);
    assert_eq!(layout.layers[2], [Job::Bus(9)]);

    let levels = [3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 1e8_f32];
    let mut input = Planar::new(18, usize::from(FRAMES));
    for (channel, side) in input.iter_mut().enumerate() {
        side.fill(levels[channel / 2]);
    }
    let sum = |sources: &mut dyn Iterator<Item = f32>| sources.fold(0.0, |sum, x| sum + x);
    let in_order = sum(&mut levels.into_iter().chain([1e8]));
    let return_first = sum(&mut [1e8].into_iter().chain(levels));
    assert_ne!(in_order.to_bits(), return_first.to_bits());
    for workers in [1_u16, 4] {
        let plan = compile(1, &show, config, usize::from(workers), None);
        let mut rig = Rig::new(plan, workers);
        for _ in 0..20 {
            let output = rig.block(&input);
            assert!(
                output
                    .iter()
                    .flatten()
                    .all(|x| x.to_bits() == in_order.to_bits())
            );
        }
    }
}

/// Admits `layout` as the control side does: with batches where they fit.
fn admit(
    show: &Show,
    layout: &mut Layout,
    model: &CostModel,
    pool: u16,
    workers: WorkerChoice,
) -> Admission {
    let policy = Policy {
        pool: NonZeroU16::new(pool).expect("a worker"),
        workers,
        budget: BudgetPercent::DEFAULT,
    };
    let io = layout.config().io;
    admit_batched(show, layout, model, io, policy.into(), true, None).expect("the show fits")
}

/// A plan for `workers` with batches.
fn compile_batched(
    id: u64,
    show: &Show,
    config: PlanConfig,
    workers: u16,
    previous: Option<&Plan>,
) -> Plan {
    let mut layout = Layout::new(show, config, crate::FxKinds::ALL);
    let free = CostModel::free(config.rate, config.block);
    let admission = admit(show, &mut layout, &free, workers, WorkerChoice::All);
    Plan::build(PlanId(id), layout, show, admission.workers, previous, None)
}

/// The batches of the first layer, in channel order.
fn batches(layout: &Layout) -> Vec<Vec<usize>> {
    let mut batches: Vec<Vec<usize>> = (layout.layers[0].iter())
        .filter_map(|job| match job {
            Job::Batch(channels) => Some(channels.clone()),
            _ => None,
        })
        .collect();
    batches.sort();
    batches
}

/// Channels with the same inserts share batches of up to 8 signals, whatever
/// stands between them. More workers get smaller ones for the end of the
/// layer. The work stays the same, and the costs follow the tasks.
#[test]
fn channels_with_the_same_inserts_share_batches() {
    let (show, _) = chain_show();
    let config = plan_config(8, 2);
    let free = CostModel::free(config.rate, config.block);
    let alone = Layout::new(&show, config, crate::FxKinds::ALL);
    let ops = |layout: &Layout| -> u32 {
        (layout.costs()[0].iter().flat_map(|task| &task.ops))
            .map(|op| op.count)
            .sum()
    };
    let mono = [vec![0, 1, 2, 3], vec![4, 6, 7, 8]];
    let stereo = vec![11, 12, 13];
    for (workers, expected) in [
        (1, vec![mono.concat(), stereo.clone()]),
        (2, [&mono[..], &[stereo]].concat()),
    ] {
        let mut layout = Layout::new(&show, config, crate::FxKinds::ALL);
        admit(&show, &mut layout, &free, workers, WorkerChoice::All);
        assert_eq!(batches(&layout), expected, "{workers} workers");
        // Two mono channels are too few for a batch.
        let mut rest: Vec<usize> = (layout.layers[0].iter())
            .filter_map(|job| match job {
                Job::Channels(channels) => Some(channels.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        rest.sort_unstable();
        assert_eq!(rest, [5, 9, 10]);
        assert_eq!(ops(&layout), ops(&alone), "the same work");
        let tasks = |layout: &Layout| layout.costs().iter().map(Vec::len).collect::<Vec<_>>();
        let jobs: Vec<usize> = layout.layers.iter().map(Vec::len).collect();
        assert_eq!(tasks(&layout)[..jobs.len()], jobs);
    }
}

/// A batch never decides admission: near the budget the show keeps its
/// worker count and its bound, and its channels run alone.
#[test]
fn batches_go_where_the_budget_has_no_room_for_them() {
    let (show, _) = chain_show();
    let config = plan_config(8, 2);
    let budget = config.period().as_nanos() * u128::from(BudgetPercent::DEFAULT.get()) / 100;
    let budget = u64::try_from(budget).expect("a block period");
    let layout = || Layout::new(&show, config, crate::FxKinds::ALL);
    // Only strips have a price. Then 6 workers run the first layer in the
    // time of 3 channels, and in that of 4 with batches.
    let strips = |ns: u64| {
        let ops = (layout().costs().iter().flatten())
            .flat_map(|task| task.ops.iter())
            .map(|count| match count.op {
                Op::Strip(_) => (count.op, ns),
                op => (op, 0),
            })
            .collect();
        CostModel::measured(config.rate, config.block, ops, vec![0; 6])
    };
    let mut seen = [false; 2];
    for ns in (budget / 10..budget / 3).step_by(1_000) {
        let model = strips(ns);
        let policy = Policy {
            pool: NonZeroU16::new(6).expect("six workers"),
            workers: WorkerChoice::All,
            budget: BudgetPercent::DEFAULT,
        };
        let mut alone = layout();
        let expected = admit_layout(
            &show,
            &mut alone,
            &model,
            config.io,
            policy.into(),
            true,
            None,
        );
        let mut batched = layout();
        let admitted = admit_batched(
            &show,
            &mut batched,
            &model,
            config.io,
            policy.into(),
            true,
            None,
        );
        assert_eq!(admitted, expected, "a batch changes admission at {ns} ns");
        if admitted.is_ok() {
            let has_batches = !batches(&batched).is_empty();
            seen[usize::from(has_batches)] = true;
            // The layout that runs fits the budget by itself.
            admit_layout(
                &show,
                &mut batched,
                &model,
                config.io,
                policy.into(),
                true,
                None,
            )
            .expect("the layout that runs fits");
        } else {
            assert!(batches(&batched).is_empty());
        }
    }
    assert_eq!(seen, [true; 2], "both sides of the limit");
}

/// A batch changes neither the audio nor the meters: plans with batches give
/// those of a plan with none, for any worker count, while parameters and
/// bypasses move, an instance has a key, a cue bus plays a key, and a new
/// plan takes over.
#[test]
fn a_batch_has_the_audio_and_meters_of_channels_alone() {
    let (mut show, fx) = chain_show();
    // The key of its own strip leaves the channel in the first layer.
    let strip = StripRef::Channel(show.channels[2].id);
    let keyed = show.fx.iter_mut().find(|instance| instance.id == fx[2][3]);
    keyed.expect("a compressor").key = Some(KeySource {
        strip,
        tap: DirectTap::PreInsert,
    });
    show.patch
        .outputs
        .push(OutputPatch::new(OutputSource::Cue(CueId::A), IoChannel(2)));
    let config = plan_config(8, 4);
    let every: Vec<FxId> = fx.iter().flatten().copied().collect();
    let render = |workers: Option<u16>| {
        let compile = |id: u64, previous: Option<&Plan>| match workers {
            Some(workers) => compile_batched(id, &show, config, workers, previous),
            None => compile(id, &show, config, 1, previous),
        };
        let mut rig = Rig::new(compile(1, None), workers.unwrap_or(1));
        let mut state = 0x2545_F491_u32;
        let mut blocks = Vec::new();
        let mut meters = Vec::new();
        for block in 0..400_u16 {
            if block == 250 {
                rig.switch(compile(2, Some(&rig.plan)));
            }
            let [_, gate, eq, _] = fx[usize::from(block / 7) % fx.len()];
            let number = |value: u16| ParamValue::Number(f32::from(value));
            let change = match block % 21 {
                4 => Some((ParamRef::Fx(eq, ParamId(19)), number(block % 13))),
                11 => Some((ParamRef::Fx(gate, ParamId(2)), number(block % 80))),
                17 => {
                    let id = every[usize::from(block) % every.len()];
                    let bypass = ParamValue::Switch(block % 2 == 0);
                    Some((ParamRef::FxBypass(id), bypass))
                }
                _ => None,
            };
            if let Some((param, value)) = change {
                let slot = rig.plan.param_slot(&param).expect("a slot");
                rig.plan.apply(slot, value);
            }
            let details = if block % 3 == 0 { &[][..] } else { &every };
            rig.plan.meters().request(details, false);
            let heard = (100..200).contains(&block).then_some(fx[0][1]);
            rig.plan.request_listen(heard, CueId::A);
            rig.plan.latch_taps(false);
            let mut input = Planar::new(8, usize::from(FRAMES));
            for sample in input.iter_mut().flatten() {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let unit = f32::from(u16::try_from(state >> 16).unwrap_or(0)) / 32768.0 - 1.0;
                // Loud and quiet stretches, for the gates.
                *sample = if block % 40 < 25 { unit } else { unit * 1e-3 };
            }
            blocks.push(rig.block(&input));
            meters.push((
                rig.plan.meters().read_all(),
                rig.plan.meters().read_fx(&every),
            ));
        }
        (bits(&blocks), meters)
    };
    let (alone, alone_meters) = render(None);
    assert!(alone.iter().any(|&b| f32::from_bits(b) != 0.0));
    for workers in [1, 2, 3, 4, 6] {
        let (batched, batched_meters) = render(Some(workers));
        assert!(batched == alone, "{workers} workers: another audio");
        assert_eq!(batched_meters, alone_meters, "{workers} workers");
    }
}

/// A mixer-shaped show gives bit-identical output for 1, 2 and 8 workers.
#[test]
fn output_is_bit_identical_for_any_worker_count() {
    let (show, input) = mixer_show();
    let config = plan_config(input, 13);
    let frames = usize::from(FRAMES);
    let mut state = 0x2545_F491_u32;
    let blocks: Vec<Planar> = (0..6)
        .map(|_| {
            let mut block = Planar::new(usize::from(input), frames);
            for (channel, side) in block.iter_mut().zip(1_u16..) {
                for sample in channel {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    let unit = f32::from(u16::try_from(state >> 16).unwrap_or(0)) / 32768.0 - 1.0;
                    *sample = unit / f32::from(side);
                }
            }
            block
        })
        .collect();
    let render = |workers: u16| -> Vec<u32> {
        let plan = compile(1, &show, config, usize::from(workers), None);
        assert!(plan.layers().len() >= 4, "batches, two bus depths, cue");
        let mut rig = Rig::new(plan, workers);
        let output: Vec<Planar> = blocks.iter().map(|block| rig.block(block)).collect();
        bits(&output)
    };

    let one = render(1);
    assert!(one.iter().any(|&b| f32::from_bits(b) != 0.0));
    assert_eq!(render(2), one);
    assert_eq!(render(8), one);
}

/// Every output plays at the declared latency. An impulse through a bus
/// with a 2x-saturation insert (32 frames) and through a bus without one
/// reaches both bus outputs and the cue output (idle source, then a PFL
/// solo) at the same sample. Output and cue delay history survives an
/// unrelated edit.
#[test]
fn every_output_plays_at_the_declared_latency() {
    let mut show = new_show();
    let channel = add_channel(&mut show, Width::Mono, 0);
    let delayed = add_bus(&mut show, Width::Mono, Some(0));
    let fast = add_bus(&mut show, Width::Mono, Some(1));
    add_fx(
        &mut show,
        StripRef::Bus(delayed),
        FxKind::ToneSaturation,
        &[(5, 0.0)],
    );
    for bus in [delayed, fast] {
        add_send(&mut show, channel, bus, Tap::PostFader, 0.0, 0.0);
    }
    show.cue.idle = lambda_model::CueSource::Bus(fast);
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Cue(CueId::A),
        output: IoChannel(2),
        group: None,
    });
    let config = plan_config(1, 4);
    let mut rig = Rig::new(compile(1, &show, config, 2, None), 2);
    assert_eq!(rig.plan.latency(), 32);
    let frames = usize::from(FRAMES);
    let silence = Planar::new(1, frames);
    let mut impulse = Planar::new(1, frames);
    impulse.channel_mut(0)[0] = 0.5;
    let arrivals = |output: &Planar| -> Vec<Option<usize>> {
        output
            .iter()
            .map(|side| side.iter().position(|sample| sample.abs() > 1e-6))
            .collect()
    };
    let output = rig.block(&impulse);
    assert_eq!(arrivals(&output), [Some(32); 4]);
    assert!(output.iter().all(|side| (side[32] - 0.5).abs() < 1e-6));

    // An impulse in the last frame is still in every 32-frame delay at install.
    impulse.fill(0.0);
    impulse.channel_mut(0)[63] = 0.25;
    rig.block(&impulse);
    add_bus(&mut show, Width::Mono, None);
    rig.switch(compile(2, &show, config, 2, Some(&rig.plan)));
    let output = rig.block(&silence);
    assert_eq!(arrivals(&output), [Some(31); 4]);
    assert!(output.iter().all(|side| (side[31] - 0.25).abs() < 1e-6));

    // A solo replaces the idle source (after its 5 ms crossfade) and has
    // the same latency.
    let solo = rig.plan.param_slot(&lambda_model::ParamRef::Solo(channel));
    rig.plan.apply(
        solo.expect("solo slot"),
        lambda_model::ParamValue::Solo(Solo::Pfl),
    );
    for _ in 0..5 {
        rig.block(&silence);
    }
    impulse.fill(0.0);
    impulse.channel_mut(0)[0] = 0.5;
    let output = rig.block(&impulse);
    assert_eq!(arrivals(&output), [Some(32); 4]);
    assert!(output.iter().all(|side| (side[32] - 0.5).abs() < 1e-6));

    // In its own alignment group, the fast bus plays at its own latency;
    // the default group keeps the delayed bus and the cue bus at 32.
    rig.plan.apply(
        solo.expect("solo slot"),
        lambda_model::ParamValue::Solo(Solo::Off),
    );
    let group = lambda_model::AlignmentGroupId::generate();
    show.apply(&[
        lambda_model::Edit::AddAlignmentGroup(lambda_model::AlignmentGroup {
            id: group,
            name: "Fast".into(),
            fixed_us: None,
        }),
        lambda_model::Edit::SetOutputGroup {
            output: IoChannel(1),
            group: Some(group),
        },
    ])
    .expect("group edits");
    rig.switch(compile(3, &show, config, 2, Some(&rig.plan)));
    let latencies: Vec<_> = (rig.plan.group_latencies(0).iter())
        .map(|group| (group.group, group.latency))
        .collect();
    assert_eq!(latencies, [(None, 64 + 32), (Some(group), 64)]);
    assert_eq!(rig.plan.latency(), 32);
    // The fast bus's output delay changes its stage count: the strip fades
    // up after the install (5 ms, under 5 blocks).
    for _ in 0..8 {
        rig.block(&silence);
    }
    let output = rig.block(&impulse);
    assert_eq!(arrivals(&output), [Some(32), Some(0), Some(32), Some(32)]);
    assert!((output.channel(1)[0] - 0.5).abs() < 1e-6);
}

/// Any strip can be soloed, so an output of the cue bus makes the declared
/// latency cover every strip, also one that feeds no output.
#[test]
fn a_cue_output_makes_latency_cover_every_strip() {
    let mut show = new_show();
    let channel = add_channel(&mut show, Width::Mono, 0);
    let main = add_bus(&mut show, Width::Mono, Some(0));
    add_send(&mut show, channel, main, Tap::PostFader, 0.0, 0.0);
    let unrouted = add_channel(&mut show, Width::Mono, 0);
    add_fx(&mut show, unrouted, FxKind::ToneSaturation, &[]);
    let config = plan_config(1, 3);
    assert_eq!(Layout::new(&show, config, crate::FxKinds::ALL).latency(), 0);
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Cue(CueId::A),
        output: IoChannel(1),
        group: None,
    });
    let layout = Layout::new(&show, config, crate::FxKinds::ALL);
    assert_eq!(layout.latency(), 32);
    assert_eq!(layout.outputs[0].delay, 32);
}

/// Bus input meters read the sum before inserts, and mono-bus AFL matches its output.
#[test]
fn bus_input_meters_and_mono_afl_use_the_bus_signal() {
    let mut show = new_show();
    let channel = add_channel(&mut show, Width::Mono, 0);
    let bus = add_bus(&mut show, Width::Mono, Some(0));
    add_send(&mut show, channel, bus, Tap::PostFader, 0.0, 0.0);
    show.buses[0].solo = Solo::Afl;
    show.buses[0].pan = 100.0;
    show.buses[0].fader_db = -6.0;
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Cue(CueId::A),
        output: IoChannel(1),
        group: None,
    });
    let mut rig = Rig::new(compile(1, &show, plan_config(1, 3), 1, None), 1);
    let mut input = Planar::new(1, usize::from(FRAMES));
    input.fill(0.5);
    let output = rig.block(&input);
    assert_eq!(output.channel(1), output.channel(0));
    assert_eq!(output.channel(2), output.channel(0));
    let meters = rig.plan.meters().read(&[StripRef::Bus(bus)]);
    assert!((meters[0].input[0] - lambda_dsp::gain_to_db(0.5)).abs() < 1e-5);
    assert!((meters[0].post_fader[0] - meters[0].input[0] + 6.0).abs() < 1e-5);
}

/// Structural installs must not restart an active or settled FX target ramp.
#[test]
fn carried_fx_targets_do_not_restart_smoothing() {
    let mut before = new_show();
    let channel = add_channel(&mut before, Width::Mono, 0);
    let main = add_bus(&mut before, Width::Mono, Some(0));
    add_send(&mut before, channel, main, Tap::PostFader, 0.0, 0.0);
    let fx = add_fx(&mut before, channel, FxKind::Eq4, &[]);
    let target = lambda_model::ParamRef::Fx(fx, ParamId(2 * 16 + 3));
    let set = lambda_model::ParamSet {
        target,
        value: lambda_model::ParamValue::Number(12.0),
        ramp: None,
    };
    let mut after = before.clone();
    after.apply_sets(&[set]).unwrap();
    add_bus(&mut after, Width::Mono, None);
    let config = plan_config(1, 1);
    let render = |swap: bool| {
        let mut rig = Rig::new(compile(1, &before, config, 1, None), 1);
        rig.plan
            .apply(rig.plan.param_slot(&target).unwrap(), set.value);
        let mut input = Planar::new(1, usize::from(FRAMES));
        for (i, sample) in input.channel_mut(0).iter_mut().enumerate() {
            *sample = if i % 4 == 0 { 0.5 } else { 0.0 };
        }
        let mut output = vec![rig.block(&input)];
        if swap {
            rig.switch(compile(2, &after, config, 1, Some(&rig.plan)));
        }
        output.extend((0..20).map(|_| rig.block(&input)));
        bits(&output)
    };
    assert_eq!(render(true), render(false));
}

/// Bypass keeps effect history current and preserves a latency kernel's dry history.
#[test]
fn bypass_advances_both_paths_without_replaying_audio_or_emptying_latency() {
    for rate in [SampleRate::Hz48000, SampleRate::Hz96000] {
        for width in [Width::Mono, Width::Stereo] {
            let mut instance = FxInstance::new(FxId::generate(), FxKind::Delay, width);
            instance.params.0.insert(ParamId(1), 1000.0);
            instance.params.0.insert(ParamId(2), 0.0);
            instance.params.0.insert(ParamId(4), 50.0);
            let mut insert =
                super::state::Insert::new(rate, 64, &instance, instance.width.into(), false);
            let mut signal = Planar::new(width.channels(), 64);
            signal.fill(0.5);
            insert.process(&mut signal, None, None);
            insert.set_bypass(true);
            for _ in 0..(rate.hz() * 3 / 64) {
                signal.fill(0.0);
                insert.process(&mut signal, None, None);
            }
            insert.set_bypass(false);
            for _ in 0..(rate.hz() * 2 / 64) {
                signal.fill(0.0);
                insert.process(&mut signal, None, None);
                assert!(signal.iter().flatten().all(|&sample| sample == 0.0));
            }

            let mut instance = FxInstance::new(FxId::generate(), FxKind::ToneSaturation, width);
            let mix = instance
                .kind
                .params()
                .iter()
                .find(|param| param.key == "mix_percent")
                .unwrap()
                .id;
            instance.params.0.insert(mix, 0.0);
            let mut insert =
                super::state::Insert::new(rate, 64, &instance, instance.width.into(), false);
            for _ in 0..100 {
                signal.fill(0.5);
                insert.process(&mut signal, None, None);
            }
            for bypass in [true, false, true] {
                insert.set_bypass(bypass);
                signal.fill(0.5);
                insert.process(&mut signal, None, None);
                assert!(
                    signal
                        .iter()
                        .flatten()
                        .all(|&sample| (sample - 0.5).abs() < 1e-6)
                );
            }
        }
    }
}

/// The bypass law of `spec/dsp/base.md` ("Insert bypass"), bit for bit: a
/// toggle crossfades over the 10 ms gain ramp, frame `k` is
/// `F(wet * g + dry * (1 - g))` with `g` the linear ramp value, and from
/// frame `N` the output is the dry path. Wet and dry come from two inserts
/// that never toggle.
#[test]
fn a_bypass_toggle_crossfades_linearly_over_the_gain_ramp() {
    for (rate, ramp) in [(SampleRate::Hz48000, 480_usize), (SampleRate::Hz96000, 960)] {
        let mut instance = FxInstance::new(FxId::generate(), FxKind::Eq4, Width::Mono);
        let gain = (instance.kind.params().iter())
            .find(|param| param.key == "band2_gain_db")
            .unwrap()
            .id;
        instance.params.0.insert(gain, 6.0);
        let mut toggled =
            super::state::Insert::new(rate, 64, &instance, instance.width.into(), false);
        let mut wet = super::state::Insert::new(rate, 64, &instance, instance.width.into(), false);
        instance.bypass = true;
        let mut dry = super::state::Insert::new(rate, 64, &instance, instance.width.into(), false);
        for block in 0..ramp / 64 + 2 {
            if block == 1 {
                toggled.set_bypass(true);
            }
            let mut signals = [0; 3].map(|_| Planar::new(1, 64));
            for signal in &mut signals {
                for (i, sample) in signal.channel_mut(0).iter_mut().enumerate() {
                    #[allow(clippy::cast_precision_loss, reason = "small frame counts")]
                    let t = (block * 64 + i) as f32 / 1000.0;
                    *sample = 0.5 * (t * std::f32::consts::TAU).sin();
                }
            }
            let [out, wet_out, dry_out] = &mut signals;
            toggled.process(out, None, None);
            wet.process(wet_out, None, None);
            dry.process(dry_out, None, None);
            let frames = out
                .channel(0)
                .iter()
                .zip(wet_out.channel(0))
                .zip(dry_out.channel(0));
            for (i, ((&out, &wet), &dry)) in frames.enumerate() {
                // Frame k after the toggle, from 1 (the spec's ramp rule).
                let k = (block * 64 + i + 1).saturating_sub(64);
                let expected = match k {
                    0 => wet,
                    k if k < ramp => {
                        #[allow(
                            clippy::cast_possible_truncation,
                            clippy::cast_precision_loss,
                            reason = "the spec rounds the f64 ramp to f32"
                        )]
                        let g = (1.0 - k as f64 / ramp as f64) as f32;
                        lambda_dsp::flush_subnormal(wet * g + dry * (1.0 - g))
                    }
                    _ => dry,
                };
                assert_eq!(out.to_bits(), expected.to_bits(), "{rate:?} frame {k}");
            }
        }
    }
}

/// Direct taps align with bus outputs, retain channel width, and ignore pan.
/// Pre-insert reads after the input stage; only post-fader follows mute/fader.
#[test]
fn channel_direct_taps_have_their_signal_and_the_declared_latency() {
    for muted in [false, true] {
        let mut show = new_show();
        let channel = add_channel(&mut show, Width::Mono, 0);
        let bus = add_bus(&mut show, Width::Mono, Some(0));
        add_send(&mut show, channel, bus, Tap::PreFader, 0.0, 0.0);
        add_fx(&mut show, channel, FxKind::ToneSaturation, &[(5, 0.0)]);
        add_fx(&mut show, channel, FxKind::EqBand, &[(3, 6.0)]);
        let ch = &mut show.channels[0];
        ch.trim_db = 6.0;
        ch.invert[0] = true;
        ch.align_ms = 0.25;
        ch.fader_db = -6.0;
        ch.pan = 100.0;
        ch.mute = muted;
        for (tap, output) in DirectTap::ALL.into_iter().zip(1..) {
            show.patch.outputs.push(OutputPatch {
                source: OutputSource::Direct {
                    channel: ch.id,
                    tap,
                },
                output: IoChannel(output),
                group: None,
            });
        }
        // A second channel without a pre-insert output keeps no extra buffer.
        add_channel(&mut show, Width::Stereo, 1);
        let config = plan_config(3, 5);
        let layout = Layout::new(&show, config, crate::FxKinds::ALL);
        assert_eq!(layout.latency(), 32, "alignment is not compensated");
        assert_eq!(
            layout
                .outputs
                .iter()
                .map(|o| o.channels)
                .collect::<Vec<_>>(),
            [1; 4]
        );
        assert_eq!(
            layout.outputs.iter().map(|o| o.delay).collect::<Vec<_>>(),
            [0, 32, 0, 0]
        );
        assert_eq!(
            layout.costs()[0][0]
                .ops
                .iter()
                .find(|op| op.op == Op::IoChannel)
                .unwrap()
                .count,
            4
        );
        assert!(layout.strips[0].pre_insert);
        assert!(!layout.strips[1].pre_insert);
        let mut rig = Rig::new(Plan::build(PlanId(1), layout, &show, 2, None, None), 2);
        let mut impulse = Planar::new(3, usize::from(FRAMES));
        impulse.channel_mut(0)[0] = 0.5;
        let output = rig.block(&impulse);
        for side in output.iter().take(3).skip(usize::from(muted)) {
            assert_eq!(side.iter().position(|sample| sample.abs() > 1e-6), Some(44));
        }
        if muted {
            assert!(
                output.channel(0).iter().all(|sample| *sample == 0.0),
                "the mute stops the pre-fader send, not the direct outputs"
            );
        } else {
            assert_eq!(
                output.channel(0),
                output.channel(2),
                "bus and pre-fader see the inserts"
            );
        }
        let pre_insert = output.channel(1);
        let expected = -0.5 * lambda_dsp::db_to_gain(6.0);
        assert!((pre_insert[44] - expected).abs() < 1e-6);
        assert!(
            pre_insert
                .iter()
                .enumerate()
                .all(|(i, sample)| i == 44 || *sample == 0.0)
        );
        assert_ne!(pre_insert[44].to_bits(), output.channel(2)[44].to_bits());
        let gain = if muted {
            0.0
        } else {
            lambda_dsp::db_to_gain(-6.0)
        };
        for (post, pre) in output.channel(3).iter().zip(output.channel(2)) {
            assert!((*post - *pre * gain).abs() < 1e-6);
        }
        assert!(
            output.channel(4).iter().all(|sample| *sample == 0.0),
            "mono direct outputs write only one channel"
        );
        show.patch.outputs.remove(0);
        assert_eq!(
            Layout::new(&show, config, crate::FxKinds::ALL).latency(),
            32,
            "a direct output alone sets the longest path"
        );
    }
}

/// Output delay history carries only for the same channel, tap and destination.
#[test]
fn direct_output_compensation_carries_by_channel_tap_and_destination() {
    let mut show = new_show();
    let channel = add_channel(&mut show, Width::Stereo, 0);
    let StripRef::Channel(id) = channel else {
        unreachable!()
    };
    let bus = add_bus(&mut show, Width::Mono, Some(6));
    add_fx(
        &mut show,
        StripRef::Bus(bus),
        FxKind::ToneSaturation,
        &[(5, 0.0)],
    );
    add_fx(&mut show, channel, FxKind::EqBand, &[(3, 6.0)]);
    show.channels[0].pan = 100.0;
    for (tap, output) in DirectTap::ALL.into_iter().zip([0, 2, 4]) {
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Direct { channel: id, tap },
            output: IoChannel(output),
            group: None,
        });
    }
    let config = plan_config(2, 7);
    let mut rig = Rig::new(compile(1, &show, config, 2, None), 2);
    let mut input = Planar::new(2, usize::from(FRAMES));
    input.channel_mut(0)[63] = 0.5;
    input.channel_mut(1)[63] = -0.25;
    rig.block(&input);
    add_bus(&mut show, Width::Mono, None);
    rig.switch(compile(2, &show, config, 2, Some(&rig.plan)));
    input.fill(0.0);
    let output = rig.block(&input);
    assert!((output.channel(0)[31] - 0.5).abs() < 1e-6);
    assert!((output.channel(1)[31] + 0.25).abs() < 1e-6);
    assert_eq!(output.channel(2), output.channel(4));
    assert_eq!(
        output.channel(3),
        output.channel(5),
        "stereo direct outputs ignore balance"
    );
    assert!(output.channel(3)[31].abs() > 0.1);
    input.channel_mut(0)[63] = 0.5;
    rig.block(&input);
    show.patch.outputs[1].source = OutputSource::Direct {
        channel: id,
        tap: DirectTap::PostFader,
    };
    rig.switch(compile(3, &show, config, 2, Some(&rig.plan)));
    input.fill(0.0);
    let output = rig.block(&input);
    assert!(
        output.channel(0)[..32].iter().all(|sample| *sample == 0.0),
        "a changed tap starts with fresh compensation history"
    );
    assert!(
        output.channel(2)[31].abs() > 0.1,
        "unchanged taps keep their history"
    );
}

/// Spec: a rack is each contiguous run of plug-ins that run on one strip.
/// Empty positions do not split a run; another FX kind does. Each rack adds
/// one block plus its reserve to the strip latency, sits in its strip's
/// layer, and has one worker segment per run of one platform. Without the
/// Plugin kind, plug-ins are placeholders and make no rack.
#[test]
fn racks_are_contiguous_plugin_runs_with_one_block_plus_reserve() {
    use lambda_model::{PluginPlatform, PluginRef};

    let plugin = |show: &mut Show, platform, reserve| {
        let reference = PluginRef {
            class_id: "C1".into(),
            name: "P".into(),
            platform,
            ..PluginRef::default()
        };
        let mut fx = FxInstance::plugin(FxId::generate(), Width::Mono, reference);
        fx.plugin.as_mut().unwrap().reserve = reserve;
        let id = fx.id;
        show.fx.push(fx);
        Some(id)
    };
    let mut show = new_show();
    add_channel(&mut show, Width::Mono, 0);
    let bus = add_bus(&mut show, Width::Mono, Some(0));
    let eq = FxInstance::new(FxId::generate(), FxKind::Eq4, Width::Mono);
    let eq_id = eq.id;
    show.fx.push(eq);
    show.channels[0].inserts[0] = plugin(&mut show, PluginPlatform::Native, 3);
    show.channels[0].inserts[2] = plugin(&mut show, PluginPlatform::Windows, 4);
    show.channels[0].inserts[3] = Some(eq_id);
    show.channels[0]
        .sends
        .push(BusSend::new(bus, Tap::PreFader));
    let bus_plugin = plugin(&mut show, PluginPlatform::Native, 0);
    show.buses[0].inserts[0] = bus_plugin;
    show.validate().expect("valid");

    let layout = Layout::new(&show, plan_config(1, 1), crate::FxKinds::ALL);
    let shape: Vec<_> = (layout.racks.iter())
        .map(|rack| {
            (
                rack.strip,
                rack.ids.len(),
                rack.reserve,
                rack.segments(),
                rack.layer,
            )
        })
        .collect();
    assert_eq!(shape, [(0, 2, 7, 2, 0), (1, 1, 0, 1, 1)]);
    assert_eq!(layout.strips[0].latency, u32::from(FRAMES) + 7);
    assert_eq!(layout.latency(), 2 * u32::from(FRAMES) + 7);

    let placeholders = crate::FxKinds::ALL.with(FxKind::Plugin, false);
    let layout = Layout::new(&show, plan_config(1, 1), placeholders);
    assert!(layout.racks.is_empty());
    assert_eq!(layout.latency(), 0);
}

/// Spec: the compiler treats the position of a disabled FX as empty. The
/// layout has the cost and latency of the same show without the instance,
/// the plan renders the same bits, and the instance has no parameter slot.
/// Enabled, the instance has its latency again.
#[test]
fn a_disabled_fx_is_an_empty_position() {
    let build = |limiter: Option<bool>| {
        let mut show = new_show();
        let channel = add_channel(&mut show, Width::Mono, 0);
        let bus = add_bus(&mut show, Width::Mono, Some(0));
        add_send(&mut show, channel, bus, Tap::PostFader, 0.0, 0.0);
        let limiter = limiter.map(|disabled| {
            let id = add_fx(&mut show, channel, FxKind::Limiter, &[]);
            show.fx.last_mut().expect("the limiter").disabled = disabled;
            id
        });
        add_fx(&mut show, channel, FxKind::Eq4, &[]);
        show.validate().expect("valid");
        (show, limiter)
    };
    let (disabled, limiter) = build(Some(true));
    let (without, _) = build(None);
    let (enabled, _) = build(Some(false));
    let config = plan_config(1, 1);
    let layout = |show: &Show| Layout::new(show, config, crate::FxKinds::ALL);
    assert_eq!(layout(&disabled).costs(), layout(&without).costs());
    assert_eq!(layout(&disabled).latency(), 0);
    assert_eq!(
        layout(&enabled).latency(),
        FxKind::Limiter.latency(SampleRate::Hz48000)
    );

    let limiter = limiter.expect("the limiter");
    let plan = compile(1, &disabled, config, 1, None);
    assert_eq!(
        plan.param_slot(&lambda_model::ParamRef::FxBypass(limiter)),
        None
    );
    let mut input = Planar::new(1, usize::from(FRAMES));
    for (i, sample) in input.iter_mut().flatten().enumerate() {
        *sample = f32::from(u8::try_from(i % 17).unwrap()) / 20.0 - 0.4;
    }
    let mut rigs = [disabled, without].map(|show| Rig::new(compile(1, &show, config, 1, None), 1));
    let renders = rigs
        .each_mut()
        .map(|rig| (0..4).map(|_| rig.block(&input)).collect::<Vec<_>>());
    assert_eq!(bits(&renders[0]), bits(&renders[1]));
}

/// Spec (architecture 5.1): a disabled insert between two plug-ins does
/// not split their rack, whatever its kind. A disabled plug-in stays in the
/// rack as a slot that is off, with its reserve (decision 2); another
/// disabled kind is an empty position. A run whose plug-ins are all
/// disabled is no rack.
#[test]
fn a_disabled_insert_between_two_plugins_does_not_split_their_rack() {
    use lambda_model::{PluginPlatform, PluginRef};

    for middle in [FxKind::Plugin, FxKind::Eq4] {
        let mut show = new_show();
        add_channel(&mut show, Width::Mono, 0);
        let mut ids = Vec::new();
        for (index, kind) in [FxKind::Plugin, middle, FxKind::Plugin]
            .into_iter()
            .enumerate()
        {
            let mut fx = if kind == FxKind::Plugin {
                let reference = PluginRef {
                    class_id: "C1".into(),
                    name: "P".into(),
                    platform: PluginPlatform::Native,
                    ..PluginRef::default()
                };
                FxInstance::plugin(FxId::generate(), Width::Mono, reference)
            } else {
                FxInstance::new(FxId::generate(), kind, Width::Mono)
            };
            if let Some(plugin) = fx.plugin.as_mut() {
                plugin.reserve = 1 << index;
            }
            fx.disabled = index == 1;
            show.channels[0].inserts[index] = Some(fx.id);
            ids.push(fx.id);
            show.fx.push(fx);
        }
        show.validate().expect("valid");
        let layout = |show: &Show| Layout::new(show, plan_config(1, 1), crate::FxKinds::ALL);
        let racks: Vec<_> = (layout(&show).racks.iter())
            .map(|rack| (rack.ids.clone(), rack.off.clone(), rack.reserve))
            .collect();
        let expected = if middle == FxKind::Plugin {
            (ids.clone(), vec![false, true, false], 1 + 2 + 4)
        } else {
            (vec![ids[0], ids[2]], vec![false, false], 1 + 4)
        };
        assert_eq!(racks, [expected], "{middle:?}");

        for fx in &mut show.fx {
            fx.disabled = true;
        }
        let all = layout(&show);
        assert!(all.racks.is_empty(), "{middle:?}: no rack");
        assert_eq!(all.latency(), 0, "{middle:?}");
    }
}

/// Re-check (architecture 5.1 and section 5, "Compensation off"): in a
/// rack with an enabled plug-in and a disabled one (a slot that is off),
/// alignment leaves out the reserve of each uncompensated plug-in, the
/// disabled one included, and the rack's block only when both are
/// uncompensated. An enable or a disable moves no latency.
#[test]
fn compensation_off_in_a_rack_with_a_disabled_plugin() {
    use lambda_model::{PluginPlatform, PluginRef};

    let block = u32::from(FRAMES);
    // (A uncompensated, B uncompensated) → aligned latency; A has reserve
    // 4, B reserve 2; the real latency is always one block and 6.
    for (a_off, b_off, aligned) in [
        (true, false, block + 2),
        (false, true, block + 4),
        (true, true, 0),
        (false, false, block + 6),
    ] {
        for b_disabled in [true, false] {
            let mut show = new_show();
            add_channel(&mut show, Width::Mono, 0);
            for (index, (reserve, uncompensated)) in
                [(4, a_off), (2, b_off)].into_iter().enumerate()
            {
                let reference = PluginRef {
                    class_id: "C1".into(),
                    name: "P".into(),
                    platform: PluginPlatform::Native,
                    ..PluginRef::default()
                };
                let mut fx = FxInstance::plugin(FxId::generate(), Width::Mono, reference);
                fx.plugin.as_mut().unwrap().reserve = reserve;
                fx.uncompensated = uncompensated;
                fx.disabled = index == 1 && b_disabled;
                show.channels[0].inserts[index] = Some(fx.id);
                show.fx.push(fx);
            }
            show.validate().expect("valid");
            let layout = Layout::new(&show, plan_config(1, 1), crate::FxKinds::ALL);
            let strip = &layout.strips[0];
            let case = (a_off, b_off, b_disabled);
            assert_eq!(strip.latency, block + 6, "{case:?}");
            assert_eq!(strip.aligned, aligned, "{case:?}");
        }
    }
}

/// Meter slots (architecture section 5.2, "Metered taps"): a stereo tap
/// keeps its sides apart in its ring, a mono tap writes its signal on both
/// sides, a slot whose tap the plan lacks pushes silence of the same length
/// and does not stop the others, and a full ring drops whole blocks and
/// counts their frames. Each block's header holds the request's mark, the
/// width that the task copied (0: silence) and the frame count.
#[test]
fn meter_slots_copy_stereo_and_read_silence_for_a_missing_tap() {
    use lambda_protocol::{MeterTap, SpectrumTap};

    let mut show = new_show();
    let stereo = add_channel(&mut show, Width::Stereo, 0);
    let mono = add_channel(&mut show, Width::Mono, 2);
    let mut rig = Rig::new(compile(1, &show, plan_config(3, 0), 1, None), 1);
    let source = |strip| {
        let tap = SpectrumTap::Strip(strip, MeterTap::Input);
        MeterSource::Tap(rig.plan.tap_source(tap).expect("the plan has the strip"))
    };
    let (first, third) = (source(stereo), source(mono));
    rig.plan.request_meter(0, first, 7);
    rig.plan.request_meter(1, MeterSource::Silent, 5);
    rig.plan.request_meter(2, third, 9);
    let (mut tx, mut rx) = meter_rings();
    let mut input = Planar::new(3, usize::from(FRAMES));
    for (channel, value) in [0.25, -0.5, 0.75].into_iter().enumerate() {
        input.channel_mut(channel).fill(value);
    }
    let block = |rig: &mut Rig, tx: &mut MeterTx| {
        assert!(rig.plan.latch_taps(true));
        rig.block(&input);
        rig.plan.push_taps(&mut [], tx);
    };
    for _ in 0..3 {
        block(&mut rig, &mut tx);
    }
    let frames = 3 * usize::from(FRAMES);
    let mut read = |slot: usize| -> (Vec<[u32; METER_HEADER]>, Vec<f32>) {
        let consumer = rx.ring(slot).expect("a meter slot");
        let chunk = consumer.read_chunk(consumer.slots()).expect("whole blocks");
        let (a, b) = chunk.as_slices();
        let samples = [a, b].concat();
        chunk.commit_all();
        let (mut headers, mut frames) = (Vec::new(), Vec::new());
        let mut rest = &samples[..];
        while let Some((header, after)) = rest.split_first_chunk::<METER_HEADER>() {
            let header = header.map(f32::to_bits);
            let (block, after) = after.split_at(2 * header[2] as usize);
            headers.push(header);
            frames.extend_from_slice(block);
            rest = after;
        }
        (headers, frames)
    };
    let block_frames = u32::from(FRAMES);
    let pairs = |samples: &[f32]| {
        samples
            .chunks_exact(2)
            .map(|p| (p[0], p[1]))
            .collect::<Vec<_>>()
    };
    let (headers, samples) = read(0);
    assert_eq!(headers, vec![[7, 2, block_frames]; 3]);
    assert_eq!(
        pairs(&samples),
        vec![(0.25, -0.5); frames],
        "stereo sides apart"
    );
    let (headers, samples) = read(1);
    assert_eq!(headers, vec![[5, 0, block_frames]; 3]);
    assert_eq!(
        pairs(&samples),
        vec![(0.0, 0.0); frames],
        "a missing tap is silence"
    );
    let (headers, samples) = read(2);
    assert_eq!(headers, vec![[9, 1, block_frames]; 3]);
    assert_eq!(
        pairs(&samples),
        vec![(0.75, 0.75); frames],
        "mono on both sides"
    );
    assert!(read(3).0.is_empty(), "an idle slot pushes nothing");

    let room = METER_RING / (METER_HEADER + 2 * usize::from(FRAMES));
    for _ in 0..room + 5 {
        block(&mut rig, &mut tx);
    }
    assert_eq!(rx.dropped(0), 5 * u64::from(FRAMES));
    assert_eq!(rx.dropped(3), 0);
}

/// An insert's spectrum taps (architecture section 5.2): a slot that reads
/// a built-in insert gets the signal just before it and just after it. A
/// graphic EQ at -6 dB of output on a steady level reads that level on its
/// input side and half of it on its output side.
#[test]
fn an_insert_tap_reads_the_signal_before_and_after_the_insert() {
    use lambda_protocol::{FxSide, SpectrumTap};

    let mut show = new_show();
    let strip = add_channel(&mut show, Width::Mono, 0);
    let output = FxKind::GraphicEq
        .params()
        .iter()
        .find(|desc| desc.key == "output_db");
    let output = output.expect("the graphic EQ has an output").id.0;
    let eq = add_fx(&mut show, strip, FxKind::GraphicEq, &[(output, -6.020_6)]);
    let mut rig = Rig::new(compile(1, &show, plan_config(1, 0), 1, None), 1);
    let source = |side| {
        let tap = SpectrumTap::Fx(eq, side);
        MeterSource::Tap(rig.plan.tap_source(tap).expect("the plan runs the insert"))
    };
    let (before, after) = (source(FxSide::Input), source(FxSide::Output));
    rig.plan.request_meter(0, before, 1);
    rig.plan.request_meter(1, after, 2);
    let (mut tx, mut rx) = meter_rings();
    let mut input = Planar::new(1, usize::from(FRAMES));
    input.channel_mut(0).fill(0.5);
    // The output gain settles from its ramp in the first blocks.
    for _ in 0..64 {
        assert!(rig.plan.latch_taps(true));
        rig.block(&input);
        rig.plan.push_taps(&mut [], &mut tx);
    }
    let mut last = |slot: usize| -> f32 {
        let consumer = rx.ring(slot).expect("a meter slot");
        let chunk = consumer.read_chunk(consumer.slots()).expect("whole blocks");
        let (a, b) = chunk.as_slices();
        let samples = [a, b].concat();
        chunk.commit_all();
        *samples.last().expect("a block")
    };
    assert!((last(0) - 0.5).abs() < 1e-4, "the level into the insert");
    assert!((last(1) - 0.25).abs() < 1e-3, "the level out of it: half");
}

/// A plug-in on a surround bus is a placeholder (decision 8): no rack runs
/// it and the plan reports it as not running; the same plug-in on a stereo
/// bus has a rack. A native FX on the surround bus runs one kernel per
/// channel group and is priced per group.
#[test]
fn a_plugin_on_a_surround_bus_is_a_placeholder() {
    for (format, racks) in [
        (lambda_dsp::BusFormat::Stereo, 1),
        (lambda_dsp::BusFormat::Surround51, 0),
    ] {
        let mut show = new_show();
        let bus = BusId::generate();
        let mut wide = Bus::new(bus, BusPreset::Group, format, BusProfile::In32);
        let plugin = FxInstance::plugin(
            FxId::generate(),
            format.kernel_width(),
            crate::rack::fake::fake_catalog()[0].clone(),
        );
        let eq = FxInstance::new(FxId::generate(), FxKind::Eq4, format.kernel_width());
        wide.inserts[0] = Some(plugin.id);
        wide.inserts[1] = Some(eq.id);
        let plugin_id = plugin.id;
        show.fx.extend([plugin, eq]);
        show.buses.push(wide);
        show.validate().expect("valid show");
        let layout = Layout::new(&show, plan_config(2, 6), crate::FxKinds::ALL);
        assert_eq!(layout.racks.len(), racks, "{format:?}");
        let plan = compile(1, &show, plan_config(2, 6), 1, None);
        assert_eq!(plan.runs_plugin(plugin_id), racks == 1, "{format:?}");
        let eq_ops: u32 = (layout.costs().iter().flatten())
            .flat_map(|task| &task.ops)
            .filter(|item| matches!(item.op, Op::Fx(FxKind::Eq4, _)))
            .map(|item| item.count)
            .sum();
        // 5.1: L R, C, LFE, Ls Rs.
        let groups = if format.is_surround() { 4 } else { 1 };
        assert_eq!(eq_ops, groups, "{format:?}");
    }
}

/// A 100 Hz sine at 0.5 on input 0 and a 150 Hz sine at 0.5 on input 1,
/// block `block` of them.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "test frame counts are small; samples are f32"
)]
fn sines(block: usize) -> Planar {
    let frames = usize::from(FRAMES);
    let mut input = Planar::new(2, frames);
    for (channel, hz) in [100.0, 150.0].into_iter().enumerate() {
        for (frame, sample) in input.channel_mut(channel).iter_mut().enumerate() {
            let n = (block * frames + frame) as f64;
            *sample = (0.5 * (std::f64::consts::TAU * hz * n / 48_000.0).sin()) as f32;
        }
    }
    input
}

/// The largest sample-to-sample step of `output` over 60 blocks of
/// [`sines`], with `change` called before every tenth block from block 10
/// (0, 1, ...). The sines move at most 0.0099 per frame; a cut at frame
/// 640 or later steps by up to 0.5.
fn largest_step(rig: &mut Rig, output: usize, mut change: impl FnMut(&Plan, usize)) -> f32 {
    let mut last: Option<f32> = None;
    let mut largest = 0.0_f32;
    for block in 0..60 {
        if block >= 10 && block % 10 == 0 {
            change(&rig.plan, block / 10 - 1);
        }
        rig.plan.latch_taps(false);
        for &sample in rig.block(&sines(block)).channel(output) {
            if let Some(last) = last {
                largest = largest.max((sample - last).abs());
            }
            last = Some(sample);
        }
    }
    largest
}

/// A mono channel on input 0 into a mono bus on output 0, with input 1
/// patched to source B of the channel if `b` is true.
fn sine_strip(b: bool) -> (Show, StripRef) {
    let mut show = new_show();
    let channel = add_channel(&mut show, Width::Mono, 0);
    if b && let StripRef::Channel(id) = channel {
        show.patch.inputs.push(InputPatch {
            channel: id,
            side: SourceSide::B,
            input: IoChannel(1),
        });
    }
    let bus = add_bus(&mut show, Width::Mono, Some(0));
    add_send(&mut show, channel, bus, Tap::PostFader, 0.0, 0.0);
    (show, channel)
}

/// Spec ("Engine switches"): a source change crossfades the old input into
/// the new one over 5 ms, between two patched sides and to and from an
/// unpatched (silent) side, so no step exceeds the sines' own by more
/// than the fade's 0.5 / 240.
#[test]
fn a_source_change_crossfades_the_inputs() {
    use lambda_model::{ChannelParam, ParamRef, ParamValue};
    for b in [true, false] {
        let (show, channel) = sine_strip(b);
        let StripRef::Channel(id) = channel else {
            unreachable!()
        };
        let mut rig = Rig::new(compile(1, &show, plan_config(2, 1), 1, None), 1);
        let slot = (rig
            .plan
            .param_slot(&ParamRef::Channel(id, ChannelParam::Source)))
        .expect("a source slot");
        let step = largest_step(&mut rig, 0, |plan, change| {
            let side = [SourceSide::B, SourceSide::A][change % 2];
            plan.apply(slot, ParamValue::Source(side));
        });
        assert!(step < 0.0099 + 0.5 / 240.0 + 1e-4, "B patched {b}: {step}");
    }
}

/// Spec ("Engine switches"): a polarity change crossfades through zero
/// over 5 ms.
#[test]
fn a_polarity_change_crossfades_through_zero() {
    use lambda_model::{ChannelParam, ParamRef, ParamValue};
    let (show, channel) = sine_strip(false);
    let StripRef::Channel(id) = channel else {
        unreachable!()
    };
    let mut rig = Rig::new(compile(1, &show, plan_config(2, 1), 1, None), 1);
    let slot = (rig
        .plan
        .param_slot(&ParamRef::Channel(id, ChannelParam::InvertLeft)))
    .expect("an invert slot");
    let step = largest_step(&mut rig, 0, |plan, change| {
        plan.apply(slot, ParamValue::Switch(change % 2 == 0));
    });
    assert!(step < 0.0066 + 1.0 / 240.0 + 1e-4, "{step}");
}

/// A channel with a compressor on input 0, a second channel on input 1
/// into a bus that is the cue idle source, and the cue bus on output 0.
fn cue_show() -> (Show, StripRef, FxId) {
    let mut show = new_show();
    let soloed = add_channel(&mut show, Width::Mono, 0);
    let fx = add_fx(&mut show, soloed, FxKind::Compressor, &[]);
    let idle = add_channel(&mut show, Width::Mono, 1);
    let bus = add_bus(&mut show, Width::Mono, None);
    add_send(&mut show, idle, bus, Tap::PostFader, 0.0, 0.0);
    show.cue.idle = lambda_model::CueSource::Bus(bus);
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Cue(CueId::A),
        output: IoChannel(0),
        group: None,
    });
    (show, soloed, fx)
}

/// Spec ("Engine switches"): solo on (from the idle source), PFL to AFL,
/// AFL to PFL and solo off (back to the idle source) fade on the cue bus.
#[test]
fn solo_changes_fade_on_the_cue_bus() {
    use lambda_model::{ParamRef, ParamValue};
    let (show, soloed, _) = cue_show();
    let mut rig = Rig::new(compile(1, &show, plan_config(2, 2), 1, None), 1);
    let slot = rig
        .plan
        .param_slot(&ParamRef::Solo(soloed))
        .expect("a solo slot");
    let step = largest_step(&mut rig, 0, |plan, change| {
        let solo = [Solo::Pfl, Solo::Afl, Solo::Pfl, Solo::Off, Solo::Afl][change];
        plan.apply(slot, ParamValue::Solo(solo));
    });
    assert!(step < 0.0099 + 2.0 * 0.5 / 240.0 + 1e-4, "{step}");
}

/// Spec ("Engine switches"): key listen crossfades with the idle source
/// when it starts and when it ends.
#[test]
fn key_listen_crossfades_in_and_out() {
    let (show, _, fx) = cue_show();
    let mut rig = Rig::new(compile(1, &show, plan_config(2, 2), 1, None), 1);
    let step = largest_step(&mut rig, 0, |plan, change| {
        plan.request_listen((change % 2 == 0).then_some(fx), CueId::A);
    });
    assert!(step < 0.0099 + 2.0 * 0.5 / 240.0 + 1e-4, "{step}");
}

/// Spec (`spec/dsp/automix.md`): two members of an automix group with the
/// same input each get -6 dB; when one talks, it takes the gain and the
/// gains still add up to 1. The pre-fader taps (monitor sends, PFL,
/// pre-fader direct outputs) take the signal before the automix gain, so
/// a monitor mix does not pump. A limiter on one member gives the other an
/// alignment pad of the limiter's latency, so both reach the automix at
/// the same latency.
#[test]
fn automix_members_share_one_open_microphone() {
    use lambda_model::{AutomixGroup, AutomixGroupId, AutomixMember};
    let mut show = new_show();
    let members = [
        add_channel(&mut show, Width::Mono, 0),
        add_channel(&mut show, Width::Mono, 1),
    ];
    add_fx(&mut show, members[1], FxKind::Limiter, &[]);
    let mut group = AutomixGroup::new(AutomixGroupId::generate(), "Panel");
    for (strip, output) in members.into_iter().zip(0..) {
        let StripRef::Channel(channel) = strip else {
            unreachable!("members are channels");
        };
        group.members.push(AutomixMember::new(channel));
        for (tap, output) in [
            (DirectTap::PostFader, output),
            (DirectTap::PreFader, output + 2),
        ] {
            show.patch.outputs.push(OutputPatch {
                source: OutputSource::Direct { channel, tap },
                output: IoChannel(output),
                group: None,
            });
        }
    }
    show.automix.push(group);
    show.validate().expect("valid show");
    let layout = Layout::new(&show, plan_config(2, 4), crate::FxKinds::ALL);
    let limiter = FxKind::Limiter.latency(SampleRate::Hz48000);
    assert!(limiter > 0);
    assert_eq!(layout.automix[0].pads, [limiter, 0]);
    assert_eq!(layout.strips[0].latency, limiter);

    let plan = Plan::build(PlanId(1), layout, &show, 2, None, None);
    let mut rig = Rig::new(plan, 2);
    let gains = |rig: &mut Rig, levels: [f32; 2], blocks: usize| {
        let mut input = Planar::new(2, usize::from(FRAMES));
        for (channel, level) in input.iter_mut().zip(levels) {
            channel.fill(level);
        }
        let mut output = Planar::new(4, usize::from(FRAMES));
        for _ in 0..blocks {
            output = rig.block(&input);
        }
        [0, 1, 2, 3].map(|out| output.channel(out)[usize::from(FRAMES) - 1] / levels[out % 2])
    };
    let equal = gains(&mut rig, [0.1, 0.1], 100);
    for gain in &equal[..2] {
        assert!(
            (lambda_dsp::gain_to_db(*gain) + 6.0206).abs() < 0.01,
            "{equal:?}"
        );
    }
    assert_eq!(equal[2..], [1.0, 1.0], "the monitor taps are outside");
    let talk = gains(&mut rig, [0.1, 0.001], 400);
    assert!((talk[0] + talk[1] - 1.0).abs() < 1e-4, "{talk:?}");
    assert!(talk[0] > 0.98, "the talker takes the gain: {talk:?}");
}

/// A tie line copies its input to its output bit for bit, in the same
/// block: it is outside output compensation, also in a group that plays
/// at a fixed latency of 5 ms.
#[test]
fn a_tie_line_passes_its_input_bit_exact_with_no_delay() {
    let mut show = new_show();
    add_bus(&mut show, Width::Mono, Some(0));
    show.patch.default_fixed_us = Some(5_000);
    show.patch.outputs.push(OutputPatch::new(
        OutputSource::Tie(IoChannel(1)),
        IoChannel(1),
    ));
    let plan = compile(1, &show, plan_config(2, 2), 2, None);
    assert!(plan.group_latencies(0)[0].latency > u32::from(FRAMES));
    let mut rig = Rig::new(plan, 2);
    let mut input = Planar::new(2, usize::from(FRAMES));
    for (n, sample) in (0u32..).zip(input.channel_mut(1).iter_mut()) {
        // Values with every mantissa bit in use, and a subnormal.
        *sample = f32::from_bits(0x3f2a_aaab ^ (n * 0x0001_0203));
    }
    input.channel_mut(1)[7] = f32::from_bits(1);
    let output = rig.block(&input);
    let bits = |samples: &[f32]| samples.iter().map(|s| s.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(output.channel(1)), bits(input.channel(1)));
}

/// Two channels (inputs 0 and 1) with Cue A on outputs 0 and 1 and Cue B
/// on outputs 2 and 3.
fn two_cue_show() -> (Show, [StripRef; 2]) {
    let mut show = new_show();
    let strips = [0, 1].map(|input| add_channel(&mut show, Width::Mono, input));
    for (cue, output) in [(CueId::A, 0), (CueId::B, 2)] {
        show.patch
            .outputs
            .push(OutputPatch::new(OutputSource::Cue(cue), IoChannel(output)));
    }
    (show, strips)
}

/// Spec ("Engine signal widths", cue buses): two operators solo different
/// strips on Cue A and Cue B; each cue output carries its own solo only.
#[test]
fn each_cue_bus_carries_only_its_own_solos() {
    let (mut show, [kick, vox]) = two_cue_show();
    show.channels[0].solo = Solo::Pfl;
    show.channels[1].solo_b = Solo::Pfl;
    let mut rig = Rig::new(compile(1, &show, plan_config(2, 4), 2, None), 2);
    let mut input = Planar::new(2, usize::from(FRAMES));
    input.channel_mut(0).fill(0.25);
    input.channel_mut(1).fill(-0.5);
    let output = rig.block(&input);
    for side in 0..2 {
        assert!(
            output
                .channel(side)
                .iter()
                .all(|s| s.to_bits() == 0.25_f32.to_bits()),
            "Cue A plays {kick:?}"
        );
        assert!(
            output
                .channel(2 + side)
                .iter()
                .all(|s| s.to_bits() == (-0.5_f32).to_bits()),
            "Cue B plays {vox:?}"
        );
    }
}

/// Architecture ("Cue buses"): a cue bus that no output plays is not in
/// the plan: Cue B's solos, monitor values and external input add no
/// task, no slot and no cost.
#[test]
fn an_unused_cue_b_costs_nothing() {
    use lambda_model::ParamRef;
    let (mut show, [kick, _]) = two_cue_show();
    show.patch
        .outputs
        .retain(|output| output.source != OutputSource::Cue(CueId::B));
    let before = Layout::new(&show, plan_config(2, 4), crate::FxKinds::ALL);
    show.cue_b.external = Some(IoChannel(0));
    show.cue_b.delay_ms = 100.0;
    show.channels[0].solo_b = Solo::Pfl;
    let after = Layout::new(&show, plan_config(2, 4), crate::FxKinds::ALL);
    assert_eq!(after.costs(), before.costs());
    assert_eq!(after.layers, before.layers);
    assert!(!after.slots.contains_key(&ParamRef::SoloB(kick)));
    assert!(after.cues[CueId::B.index()].is_none());
}

/// Spec ("Engine signal widths", output delay): the cue output delay
/// delays the cue bus by the set time in whole samples, after a 5 ms
/// crossfade of its taps.
#[test]
fn the_cue_output_delay_delays_by_the_set_time() {
    use lambda_model::{CueParam, ParamRef, ParamValue};
    let (mut show, _) = two_cue_show();
    show.channels[0].solo = Solo::Pfl;
    let mut rig = Rig::new(compile(1, &show, plan_config(2, 4), 1, None), 1);
    let slot = (rig.plan)
        .param_slot(&ParamRef::Cue(CueParam::Delay))
        .expect("a delay slot");
    // 10 ms at 48 kHz: 480 frames.
    rig.plan.apply(slot, ParamValue::Number(10.0));
    let frames = usize::from(FRAMES);
    let mut heard = Vec::new();
    for block in 0..30 {
        let mut input = Planar::new(2, frames);
        // One click on the first frame of block 10, after the crossfade.
        if block == 10 {
            input.channel_mut(0)[0] = 1.0;
        }
        heard.extend_from_slice(rig.block(&input).channel(0));
    }
    let at = heard.iter().position(|s| *s != 0.0).expect("the click");
    assert_eq!(at, 10 * frames + 480);
}

/// Spec ("Engine switches", idle source): a change of a cue bus's idle
/// source crossfades: the old source fades out before the new plan
/// installs (the lead's handover), and the new one fades in.
#[test]
fn a_change_of_the_idle_source_crossfades() {
    let mut show = new_show();
    let buses = [0, 1].map(|input| {
        let channel = add_channel(&mut show, Width::Mono, input);
        let bus = add_bus(&mut show, Width::Mono, None);
        add_send(&mut show, channel, bus, Tap::PostFader, 0.0, 0.0);
        bus
    });
    show.cue.idle = lambda_model::CueSource::Bus(buses[0]);
    show.patch
        .outputs
        .push(OutputPatch::new(OutputSource::Cue(CueId::A), IoChannel(0)));
    let config = plan_config(2, 2);
    let mut rig = Rig::new(compile(1, &show, config, 1, None), 1);
    let (mut last, mut largest) = (None::<f32>, 0.0_f32);
    let mut pending: Option<(Plan, u32)> = None;
    for block in 0..60_usize {
        if block == 10 {
            show.cue.idle = lambda_model::CueSource::Bus(buses[1]);
            let plan = compile(2, &show, config, 1, Some(&rig.plan));
            let frames = plan
                .hold_frames(&rig.plan)
                .expect("the idle change hands over");
            plan.prepare(&rig.plan);
            pending = Some((plan, frames));
        }
        if let Some((_, frames)) = &pending
            && *frames == 0
            && let Some((plan, _)) = pending.take()
        {
            rig.switch(plan);
        }
        for &sample in rig.block(&sines(block)).channel(0) {
            if let Some(last) = last {
                largest = largest.max((sample - last).abs());
            }
            last = Some(sample);
        }
        if let Some((_, frames)) = &mut pending {
            *frames = frames.saturating_sub(u32::from(FRAMES));
        }
    }
    assert!(pending.is_none(), "the plan installed");
    assert!(largest < 0.0099 + 2.0 * 0.5 / 240.0 + 1e-4, "{largest}");
}

/// Architecture ("Cue buses", key listen): each cue bus has its own key
/// listen, so two clients on two cue buses listen at the same time, each
/// on its own output.
#[test]
fn each_cue_bus_has_its_own_key_listen() {
    let (mut show, strips) = two_cue_show();
    let fx = strips.map(|strip| add_fx(&mut show, strip, FxKind::Compressor, &[]));
    let mut rig = Rig::new(compile(1, &show, plan_config(2, 4), 2, None), 2);
    rig.plan.request_listen(Some(fx[0]), CueId::A);
    rig.plan.request_listen(Some(fx[1]), CueId::B);
    let mut peaks = [0.0_f32; 2];
    for block in 0..20 {
        rig.plan.latch_taps(false);
        let output = rig.block(&sines(block));
        for (peak, side) in peaks.iter_mut().zip([0, 2]) {
            let block_peak = output
                .channel(side)
                .iter()
                .fold(0.0_f32, |a, s| a.max(s.abs()));
            *peak = peak.max(block_peak);
        }
    }
    assert!(peaks.iter().all(|peak| *peak > 0.1), "{peaks:?}");
}

/// A NOM group of three mono members on inputs 0 to 2, and its channels.
fn nom_show() -> (Show, [lambda_model::ChannelId; 3]) {
    use lambda_model::{AutomixGroup, AutomixGroupId, AutomixMember, AutomixMode};
    let mut show = new_show();
    let channels = [0, 1, 2].map(|input| match add_channel(&mut show, Width::Mono, input) {
        StripRef::Channel(id) => id,
        StripRef::Bus(_) => unreachable!("a channel"),
    });
    let mut group = AutomixGroup::new(AutomixGroupId::generate(), "Panel");
    group.mode = AutomixMode::Nom;
    group.members = channels.iter().map(|&ch| AutomixMember::new(ch)).collect();
    show.automix.push(group);
    (show, channels)
}

/// Runs `blocks` blocks with member `talker` at 0.1 and the others silent
/// (no talker: all silent), then returns the members that the meters read
/// as open since the last read.
fn nom_open(rig: &mut Rig, talker: Option<usize>, blocks: usize) -> Vec<StripRef> {
    let mut input = Planar::new(3, usize::from(FRAMES));
    if let Some(talker) = talker {
        input.channel_mut(talker).fill(0.1);
    }
    for _ in 0..blocks {
        rig.block(&input);
    }
    (rig.plan.meters().read_all().into_iter())
        .filter(|meters| meters.automix_open)
        .map(|meters| meters.strip)
        .collect()
}

/// The member that opened last stays open when all go quiet, and the last
/// microphone moves with its member through a plan change: removing it
/// (each member in turn) leaves no gate held open, and the audio runs on.
/// The first version kept the last microphone as an index of the old
/// member list and indexed out of it.
#[test]
fn removing_the_last_nom_microphone_clears_it() {
    for removed in 0..3 {
        let (mut show, channels) = nom_show();
        let mut rig = Rig::new(compile(1, &show, plan_config(3, 0), 1, None), 1);
        nom_open(&mut rig, Some(removed), 50);
        // 0.5 s hold and 0.2 s close: only the last microphone stays open.
        let open = nom_open(&mut rig, None, 600);
        assert_eq!(open, [StripRef::Channel(channels[removed])], "last mic");
        show.automix[0].members.remove(removed);
        let next = compile(2, &show, plan_config(3, 0), 1, Some(&rig.plan));
        rig.switch(next);
        assert_eq!(nom_open(&mut rig, None, 20), [], "no member held open");
    }
}

/// A reorder of the members keeps the last microphone on its channel.
#[test]
fn reordering_nom_members_keeps_the_last_microphone() {
    let (mut show, channels) = nom_show();
    let mut rig = Rig::new(compile(1, &show, plan_config(3, 0), 1, None), 1);
    nom_open(&mut rig, Some(2), 50);
    nom_open(&mut rig, None, 600);
    show.automix[0].members.reverse();
    let next = compile(2, &show, plan_config(3, 0), 1, Some(&rig.plan));
    rig.switch(next);
    let open = nom_open(&mut rig, None, 20);
    assert_eq!(open, [StripRef::Channel(channels[2])]);
}

/// A new strip takes the value that its plan installs in place of the
/// show's (a glide or a hold, [`Layout::set_value`]): the install applies
/// that slot, though it skips the slots of new objects that hold their
/// show value.
#[test]
fn a_new_strip_takes_an_installed_value_that_is_not_the_show_value() {
    use lambda_model::{ChannelParam, ParamRef, ParamValue};

    let mut show = new_show();
    add_channel(&mut show, Width::Mono, 0);
    let config = plan_config(2, 1);
    let mut rig = Rig::new(compile(1, &show, config, 1, None), 1);
    let StripRef::Channel(id) = add_channel(&mut show, Width::Mono, 1) else {
        unreachable!("a channel")
    };
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Direct {
            channel: id,
            tap: DirectTap::PostFader,
        },
        output: IoChannel(0),
        group: None,
    });
    show.validate().expect("valid show");
    let mut layout = Layout::new(&show, config, crate::FxKinds::ALL);
    let fader = ParamRef::Channel(id, ChannelParam::Fader);
    layout.set_value(&fader, ParamValue::Number(-20.0));
    rig.switch(Plan::build(
        PlanId(2),
        layout,
        &show,
        1,
        Some(&rig.plan),
        None,
    ));
    let mut input = Planar::new(2, usize::from(FRAMES));
    input.channel_mut(1).fill(1.0);
    let output = (0..40).map(|_| rig.block(&input)).last().expect("blocks");
    let level = output.channel(0)[usize::from(FRAMES) - 1];
    assert!((level - 0.1).abs() < 1e-4, "{level}");
}

/// Turns the preamp model of `strip` on (a dual-stage valve) with In off:
/// the stage is then exactly its 15-frame delay.
fn preamp_on_in_off(show: &mut Show, strip: StripRef) {
    let StripRef::Channel(id) = strip else {
        panic!("a channel");
    };
    let channel = show
        .channels
        .iter_mut()
        .find(|ch| ch.id == id)
        .expect("channel");
    channel.preamp.0.insert(ParamId(1), 1.0);
    channel.preamp.0.insert(ParamId(2), 0.0);
}

/// A channel's preamp model is its input latency: the channel's taps are
/// 15 frames later, the compiler aligns a dry channel on the same bus to
/// it, and the declared latency grows by it.
#[test]
fn a_preamp_model_is_input_latency_that_alignment_compensates() {
    let mut show = new_show();
    let coloured = add_channel(&mut show, Width::Mono, 0);
    let dry = add_channel(&mut show, Width::Mono, 0);
    let bus = add_bus(&mut show, Width::Mono, Some(0));
    preamp_on_in_off(&mut show, coloured);
    add_send(&mut show, coloured, bus, Tap::PostFader, 0.0, 0.0);
    add_send(&mut show, dry, bus, Tap::PostFader, 0.0, 0.0);

    let layout = Layout::new(&show, plan_config(1, 1), crate::FxKinds::ALL);
    assert_eq!(
        (layout.strips[0].input_latency, layout.strips[0].latency),
        (15, 15)
    );
    assert_eq!(layout.latency(), 15);
    let mut rig = Rig::new(Plan::build(PlanId(1), layout, &show, 1, None, None), 1);
    let mut input = Planar::new(1, usize::from(FRAMES));
    input.channel_mut(0)[3] = 0.5;
    let output = rig.block(&input);
    for (frame, sample) in output.channel(0).iter().enumerate() {
        let expected = if frame == 18 { 1.0 } else { 0.0 };
        assert!((sample - expected).abs() < 1e-6, "frame {frame}: {sample}");
    }
}

/// A new plan that turns a channel's preamp model on carries the strip
/// and keeps the stage that it built: after the strip's fade an impulse
/// lands 15 frames later; a plan that turns it off drops the stage and the
/// latency.
#[test]
fn a_plan_that_turns_the_preamp_model_on_or_off_swaps_the_stage() {
    let mut show = new_show();
    let strip = add_channel(&mut show, Width::Mono, 0);
    let bus = add_bus(&mut show, Width::Mono, Some(0));
    add_send(&mut show, strip, bus, Tap::PostFader, 0.0, 0.0);
    let config = plan_config(1, 1);
    let frames = usize::from(FRAMES);
    let silence = Planar::new(1, frames);
    let mut impulse = Planar::new(1, frames);
    impulse.channel_mut(0)[3] = 0.5;
    let arrival = |rig: &mut Rig| {
        for _ in 0..64 {
            rig.block(&silence);
        }
        let output = rig.block(&impulse);
        output
            .channel(0)
            .iter()
            .position(|sample| sample.abs() > 1e-6)
    };
    let mut rig = Rig::new(compile(1, &show, config, 1, None), 1);
    assert_eq!(arrival(&mut rig), Some(3));

    preamp_on_in_off(&mut show, strip);
    let on = compile(2, &show, config, 1, Some(&rig.plan));
    rig.switch(on);
    assert_eq!(arrival(&mut rig), Some(18), "the stage delays by 15 frames");

    show.channels[0].preamp.0.clear();
    let off = compile(3, &show, config, 1, Some(&rig.plan));
    rig.switch(off);
    assert_eq!(arrival(&mut rig), Some(3));
}
