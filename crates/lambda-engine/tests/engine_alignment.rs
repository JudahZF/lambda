//! Output alignment groups, compensation off for one FX, and sends padded
//! by the tap that they use, through the offline runner (architecture
//! section 5, "Alignment groups"). Impulses show where each path arrives.
//! The limiter has 72 frames of latency at 48 kHz; a block is 64 frames.
//! Every render is bit-identical for 1, 2 and 8 workers.

use std::num::NonZeroU16;
use std::time::Instant;

use lambda_dsp::{BusFormat, FxKind, ParamId, SampleRate, Width};
use lambda_engine::FxKinds;
use lambda_engine::cost::{BudgetPercent, Op, Policy, WorkerChoice, admit, calibrate};
use lambda_engine::exec::PoolConfig;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Layout, PlanConfig, Planar};
use lambda_model::{
    AlignmentGroup, AlignmentGroupId, Bus, BusId, BusPreset, BusProfile, BusSend, Channel,
    ChannelId, ClockSource, DirectTap, Edit, FxId, FxInstance, InputPatch, InsertSlot, IoChannel,
    KeySource, OutputPatch, OutputSource, ParamRef, ParamSet, ParamValue, PreFaderPoint, SendParam,
    Show, ShowId, SourceSide, StripRef, Tap,
};
use lambda_protocol::{GroupLatency, Limit, Request, Response, Transaction};

const BLOCK: u16 = 64;
const FRAMES: usize = BLOCK as usize;
const LIMITER: usize = 72;
/// The input frame of each impulse.
const IMPULSE: usize = 2 * FRAMES + 10;
/// Blocks of each render: the impulse and the longest path fit.
const BLOCKS: usize = 8;

/// A show at 48 kHz with mono channels on inputs 0, 1, … and mono buses.
struct Build {
    show: Show,
    inputs: u16,
}

impl Build {
    fn new() -> Self {
        Self {
            show: Show::new(
                ShowId::generate(),
                "Alignment",
                SampleRate::Hz48000,
                ClockSource::Tunnel,
            ),
            inputs: 0,
        }
    }

    fn channel(&mut self) -> ChannelId {
        let id = ChannelId::generate();
        self.show.channels.push(Channel::new(id, "Ch", Width::Mono));
        self.show.patch.inputs.push(InputPatch {
            channel: id,
            side: SourceSide::A,
            input: IoChannel(self.inputs),
        });
        self.inputs += 1;
        id
    }

    fn bus(&mut self) -> BusId {
        let id = BusId::generate();
        self.show
            .buses
            .push(Bus::new(id, BusPreset::Aux, Width::Mono, BusProfile::In32));
        id
    }

    fn send(&mut self, from: StripRef, to: BusId, tap: Tap) {
        let send = BusSend::new(to, tap);
        match from {
            StripRef::Channel(id) => self.show.channels.iter_mut().find(|ch| ch.id == id),
            StripRef::Bus(_) => None,
        }
        .map_or_else(
            || {
                let bus = (self.show.buses.iter_mut())
                    .find(|bus| StripRef::Bus(bus.id) == from)
                    .expect("bus");
                bus.sends.push(send);
            },
            |channel| channel.sends.push(send),
        );
    }

    /// A limiter in the first insert position of `strip`.
    fn limiter(&mut self, strip: StripRef, uncompensated: bool) -> FxId {
        let mut fx = FxInstance::new(FxId::generate(), FxKind::Limiter, Width::Mono);
        fx.uncompensated = uncompensated;
        let inserts = match strip {
            StripRef::Channel(id) => {
                &mut (self.show.channels.iter_mut())
                    .find(|ch| ch.id == id)
                    .expect("channel")
                    .inserts
            }
            StripRef::Bus(id) => {
                &mut (self.show.buses.iter_mut())
                    .find(|bus| bus.id == id)
                    .expect("bus")
                    .inserts
            }
        };
        inserts[0] = Some(fx.id);
        self.show.fx.push(fx.clone());
        fx.id
    }

    /// A gate (threshold −30 dB, range 80 dB, attack 0.05 ms, no hold) in
    /// the first insert position of bus `bus`, keyed from the pre-fader tap
    /// of channel `key`.
    fn keyed_gate(&mut self, bus: BusId, key: ChannelId) {
        let mut fx = FxInstance::new(FxId::generate(), FxKind::Gate, Width::Mono);
        for (id, value) in [(1, -30.0), (2, 80.0), (3, 0.05), (4, 0.0)] {
            fx.params.0.insert(ParamId(id), value);
        }
        fx.key = Some(KeySource {
            strip: StripRef::Channel(key),
            tap: DirectTap::PreFader,
        });
        let bus = (self.show.buses.iter_mut())
            .find(|b| b.id == bus)
            .expect("bus");
        bus.inserts[0] = Some(fx.id);
        self.show.fx.push(fx);
    }

    fn group(&mut self, name: &str, fixed_us: Option<u32>) -> AlignmentGroupId {
        let id = AlignmentGroupId::generate();
        self.show.patch.groups.push(AlignmentGroup {
            id,
            name: name.into(),
            fixed_us,
        });
        id
    }

    fn output(&mut self, source: OutputSource, output: u16, group: Option<AlignmentGroupId>) {
        self.show.patch.outputs.push(OutputPatch {
            group,
            ..OutputPatch::new(source, IoChannel(output))
        });
    }

    fn done(self) -> Show {
        self.show.validate().expect("valid show");
        self.show
    }
}

/// Impulses: 0.25 on input 0 and 0.125 on input 1, at [`IMPULSE`].
fn impulses(side: usize, frame: usize) -> f32 {
    match (side, frame) {
        (0, IMPULSE) => 0.25,
        (1, IMPULSE) => 0.125,
        _ => 0.0,
    }
}

/// A 0.4 sine at 220 Hz on every input.
fn sine(_: usize, frame: usize) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "frames stay below 2^24")]
    let t = frame as f32 / 48_000.0;
    0.4 * (std::f32::consts::TAU * 220.0 * t).sin()
}

/// What a render does before one block: a request, or a check of the
/// engine.
type Step<'a> = (usize, &'a dyn Fn(&mut Offline));

/// Renders `show` for `blocks` blocks of `input` with 1, 2 and 8 workers,
/// runs each step before its block, checks that the renders are the same
/// bit for bit, and returns the one-worker render.
fn render(
    show: &Show,
    outputs: u16,
    input: fn(usize, usize) -> f32,
    blocks: usize,
    steps: &[Step<'_>],
) -> Planar {
    let inputs = u16::try_from(show.channels.len()).unwrap_or(u16::MAX);
    let renders: Vec<Planar> = [1, 2, 8]
        .into_iter()
        .map(|workers| {
            let config = OfflineConfig {
                block: BlockFrames::new(BLOCK).unwrap(),
                io: IoChannels { inputs, outputs },
                workers: NonZeroU16::new(workers).unwrap(),
                fx: FxKinds::default(),
            };
            let mut offline = Offline::new(show.clone(), config).unwrap();
            let mut whole = Planar::new(usize::from(outputs), blocks * FRAMES);
            for block in 0..blocks {
                for (_, step) in steps.iter().filter(|(at, _)| *at == block) {
                    step(&mut offline);
                }
                let mut planar = Planar::new(usize::from(inputs), FRAMES);
                for side in 0..usize::from(inputs) {
                    for (i, sample) in planar.channel_mut(side).iter_mut().enumerate() {
                        *sample = input(side, block * FRAMES + i);
                    }
                }
                let out = offline.render(&planar);
                for side in 0..usize::from(outputs) {
                    whole.channel_mut(side)[block * FRAMES..(block + 1) * FRAMES]
                        .copy_from_slice(out.channel(side));
                }
            }
            whole
        })
        .collect();
    for render in &renders[1..] {
        for side in 0..usize::from(outputs) {
            let same = (render.channel(side).iter().zip(renders[0].channel(side)))
                .all(|(a, b)| a.to_bits() == b.to_bits());
            assert!(same, "output {side} is the same for 1, 2 and 8 workers");
        }
    }
    renders.into_iter().next().unwrap()
}

/// The frames of `output` that are not silent, from `from`.
fn sounds(render: &Planar, output: usize, from: usize) -> Vec<(usize, f32)> {
    (render.channel(output).iter().enumerate())
        .skip(from)
        .filter(|(_, sample)| sample.abs() > 1e-6)
        .map(|(frame, sample)| (frame, *sample))
        .collect()
}

/// The first frame of `output` that is not silent.
fn arrival(render: &Planar, output: usize) -> usize {
    sounds(render, output, 0)
        .first()
        .map(|(frame, _)| *frame)
        .expect("the output sounds")
}

/// Commits `edits` on `offline` as one transaction.
fn commit(offline: &mut Offline, edits: Vec<Edit>) {
    let response = offline.request(Request::Transaction(Transaction {
        base: offline.control().revision(),
        edits,
    }));
    assert!(matches!(response, Response::Accepted(_)), "{response:?}");
}

fn assert_close(found: f32, expected: f32) {
    assert!((found - expected).abs() < 1e-6, "{found} is not {expected}");
}

/// The output of the fast group arrives exactly the difference of the two
/// group latencies earlier than the slow group's output, and the outputs of
/// one group arrive on the same sample. The capabilities give each group's
/// latency; the declared latency is the largest.
#[test]
fn two_groups_align_inside_and_differ_by_their_latency() {
    let mut build = Build::new();
    let ch = build.channel();
    let main = build.bus();
    let wedge = build.bus();
    let ears = build.bus();
    for bus in [main, wedge, ears] {
        build.send(StripRef::Channel(ch), bus, Tap::PostFader);
    }
    build.limiter(StripRef::Bus(main), false);
    let house = build.group("House", None);
    let monitors = build.group("Monitors", None);
    build.output(OutputSource::Bus(main), 0, Some(house));
    build.output(OutputSource::Bus(wedge), 1, Some(monitors));
    build.output(OutputSource::Bus(ears), 2, Some(monitors));
    let show = build.done();

    let check = |offline: &mut Offline| {
        let capabilities = offline.control().capabilities();
        let latency = |group, latency| GroupLatency {
            group,
            latency,
            fixed: None,
            over: false,
        };
        assert_eq!(
            capabilities.groups,
            [
                latency(None, 64),
                latency(Some(house), 64 + 72),
                latency(Some(monitors), 64),
            ]
        );
        assert_eq!(capabilities.latency, 64 + 72);
    };
    let render = render(&show, 3, impulses, BLOCKS, &[(0, &check)]);
    assert_eq!(arrival(&render, 0), IMPULSE + FRAMES + LIMITER);
    assert_eq!(arrival(&render, 1), IMPULSE + FRAMES);
    assert_eq!(arrival(&render, 2), IMPULSE + FRAMES);
    assert_eq!(render.channel(1), render.channel(2));
}

/// A show with no group aligns every output to the slowest one, as before
/// groups: the same show with every output in the default group.
#[test]
fn without_groups_every_output_plays_at_the_declared_latency() {
    let mut build = Build::new();
    let ch = build.channel();
    let main = build.bus();
    let wedge = build.bus();
    for bus in [main, wedge] {
        build.send(StripRef::Channel(ch), bus, Tap::PostFader);
    }
    build.limiter(StripRef::Bus(main), false);
    build.output(OutputSource::Bus(main), 0, None);
    build.output(OutputSource::Bus(wedge), 1, None);
    let render = render(&build.done(), 2, impulses, BLOCKS, &[]);
    assert_eq!(arrival(&render, 0), IMPULSE + FRAMES + LIMITER);
    assert_eq!(arrival(&render, 1), IMPULSE + FRAMES + LIMITER);
}

/// A channel that reaches a bus directly and through a second bus with a
/// limiter arrives there once: both paths sum on the same sample.
#[test]
fn a_channel_through_two_paths_stays_aligned_at_a_bus() {
    let mut build = Build::new();
    let ch = build.channel();
    let main = build.bus();
    let limited = build.bus();
    build.send(StripRef::Channel(ch), main, Tap::PostFader);
    build.send(StripRef::Channel(ch), limited, Tap::PostFader);
    build.send(StripRef::Bus(limited), main, Tap::PostFader);
    build.limiter(StripRef::Bus(limited), false);
    build.output(OutputSource::Bus(main), 0, None);
    let render = render(&build.done(), 1, impulses, BLOCKS, &[]);
    let sounds = sounds(&render, 0, 0);
    assert_eq!(sounds.len(), 1, "{sounds:?}");
    assert_eq!(sounds[0].0, IMPULSE + FRAMES + LIMITER);
    assert_close(sounds[0].1, 0.5);
}

/// A monitor bus that takes its sends before the inserts is not padded for
/// a limiter on a sending channel; the main bus still is, also for the
/// channel without a limiter. A send tap change that moves the alignment
/// makes a new plan: after it the monitor bus plays the limited path.
#[test]
fn a_send_before_the_inserts_is_not_padded_for_them() {
    let mut build = Build::new();
    let limited = build.channel();
    let plain = build.channel();
    let main = build.bus();
    let monitor = build.bus();
    build.show.buses[1].pre_point = PreFaderPoint::BeforeInserts;
    for ch in [limited, plain] {
        build.send(StripRef::Channel(ch), main, Tap::PostFader);
        build.send(StripRef::Channel(ch), monitor, Tap::PreFader);
    }
    build.limiter(StripRef::Channel(limited), false);
    let monitors = build.group("Monitors", None);
    build.output(OutputSource::Bus(main), 0, None);
    build.output(OutputSource::Bus(monitor), 1, Some(monitors));
    let show = build.done();

    let render_before = render(&show, 2, impulses, BLOCKS, &[]);
    let main_sounds = sounds(&render_before, 0, 0);
    assert_eq!(main_sounds.len(), 1, "{main_sounds:?}");
    assert_eq!(main_sounds[0].0, IMPULSE + FRAMES + LIMITER);
    assert_close(main_sounds[0].1, 0.375);
    let monitor_sounds = sounds(&render_before, 1, 0);
    assert_eq!(monitor_sounds.len(), 1, "{monitor_sounds:?}");
    assert_eq!(monitor_sounds[0].0, IMPULSE + FRAMES);
    assert_close(monitor_sounds[0].1, 0.375);

    // The limited channel's send moves after the fader, so after its
    // inserts: a new plan pads the monitor bus for the limiter.
    let retap = |offline: &mut Offline| {
        let response = offline.request(Request::Set(vec![ParamSet {
            target: ParamRef::Send {
                from: StripRef::Channel(limited),
                to: monitor,
                param: SendParam::Tap,
            },
            value: ParamValue::Tap(Tap::PostFader),
            ramp: None,
        }]));
        assert!(matches!(response, Response::Committed(_)), "{response:?}");
        assert_eq!(
            offline.control().capabilities().groups[1].latency,
            64 + 72,
            "the monitor group plays the limited path"
        );
    };
    let shifted = 6;
    let render_after = render(&show, 2, shifted_impulses, BLOCKS + shifted, &[(0, &retap)]);
    let monitor_sounds = sounds(&render_after, 1, 0);
    assert_eq!(monitor_sounds.len(), 1, "{monitor_sounds:?}");
    assert_eq!(
        monitor_sounds[0].0,
        shifted * FRAMES + IMPULSE + FRAMES + LIMITER
    );
    assert_close(monitor_sounds[0].1, 0.375);
}

/// [`impulses`], six blocks later: after a new plan has installed.
fn shifted_impulses(side: usize, frame: usize) -> f32 {
    frame
        .checked_sub(6 * FRAMES)
        .map_or(0.0, |frame| impulses(side, frame))
}

/// A limiter with compensation off still delays its own channel by its
/// latency, but no other path is padded for it: its channel arrives 72
/// frames late against a channel without it, and the declared latency is
/// one block.
#[test]
fn an_uncompensated_limiter_arrives_late_and_pads_nothing() {
    let mut build = Build::new();
    let limited = build.channel();
    let plain = build.channel();
    let main = build.bus();
    for ch in [limited, plain] {
        build.send(StripRef::Channel(ch), main, Tap::PostFader);
    }
    build.limiter(StripRef::Channel(limited), true);
    build.output(OutputSource::Bus(main), 0, None);
    build.output(
        OutputSource::Direct {
            channel: plain,
            tap: lambda_model::DirectTap::PostFader,
        },
        1,
        None,
    );
    let show = build.done();
    let check = |offline: &mut Offline| {
        assert_eq!(offline.control().capabilities().latency, 64);
    };
    let render = render(&show, 2, impulses, BLOCKS, &[(0, &check)]);
    let main_sounds = sounds(&render, 0, 0);
    assert_eq!(main_sounds.len(), 2, "{main_sounds:?}");
    assert_eq!(main_sounds[0].0, IMPULSE + FRAMES);
    assert_close(main_sounds[0].1, 0.125);
    assert_eq!(main_sounds[1].0, IMPULSE + FRAMES + LIMITER);
    assert_close(main_sounds[1].1, 0.25);
    assert_eq!(arrival(&render, 1), IMPULSE + FRAMES);
}

/// A group with a fixed latency plays at it while its longest path is
/// inside it: an edit that adds a limiter there moves no other output of
/// the group, which stays bit-identical through the edit. Over the fixed
/// latency, the group plays at its longest path and reports "over".
#[test]
fn a_fixed_latency_holds_the_group_through_an_edit() {
    let mut build = Build::new();
    let ch = build.channel();
    let main = build.bus();
    let wedge = build.bus();
    for bus in [main, wedge] {
        build.send(StripRef::Channel(ch), bus, Tap::PostFader);
    }
    // 3 ms: 144 frames, one block and 80 frames of path.
    let house = build.group("House", Some(3_000));
    build.output(OutputSource::Bus(main), 0, Some(house));
    build.output(OutputSource::Bus(wedge), 1, Some(house));
    let show = build.done();

    let impulse = render(&show, 2, impulses, BLOCKS, &[]);
    assert_eq!(arrival(&impulse, 0), IMPULSE + 144);
    assert_eq!(arrival(&impulse, 1), IMPULSE + 144);

    let add_limiter = |offline: &mut Offline| {
        let fx = FxInstance::new(FxId::generate(), FxKind::Limiter, Width::Mono);
        commit(
            offline,
            vec![Edit::CreateFx {
                fx,
                slot: InsertSlot {
                    strip: StripRef::Bus(main),
                    index: 0,
                },
            }],
        );
        let capabilities = offline.control().capabilities();
        assert_eq!(
            capabilities.groups[1],
            GroupLatency {
                group: Some(house),
                latency: 144,
                fixed: Some(144),
                over: false,
            }
        );
    };
    let plain = render(&show, 2, sine, 3 * BLOCKS, &[]);
    let edited = render(&show, 2, sine, 3 * BLOCKS, &[(BLOCKS, &add_limiter)]);
    let same =
        (plain.channel(1).iter().zip(edited.channel(1))).all(|(a, b)| a.to_bits() == b.to_bits());
    assert!(same, "the wedge is bit-identical through the edit");
    assert_ne!(
        plain.channel(0),
        edited.channel(0),
        "the main bus fades for its new limiter"
    );

    // 2 ms is 96 frames: the limited path needs 136.
    let over = |offline: &mut Offline| {
        let fx = FxInstance::new(FxId::generate(), FxKind::Limiter, Width::Mono);
        commit(
            offline,
            vec![
                Edit::CreateFx {
                    fx,
                    slot: InsertSlot {
                        strip: StripRef::Bus(main),
                        index: 0,
                    },
                },
                Edit::SetGroupLatency {
                    group: Some(house),
                    fixed_us: Some(2_000),
                },
            ],
        );
        let capabilities = offline.control().capabilities();
        assert_eq!(
            capabilities.groups[1],
            GroupLatency {
                group: Some(house),
                latency: 64 + 72,
                fixed: Some(96),
                over: true,
            }
        );
        assert_eq!(capabilities.latency, 64 + 72);
    };
    render(&show, 2, sine, 1, &[(0, &over)]);
}

/// The input frame of the step of [`step`].
const STEP: usize = 5 * FRAMES + 10;

/// Input 0 holds 0.5; input 1 steps from 0 to 0.5 at [`STEP`].
fn step(side: usize, frame: usize) -> f32 {
    match side {
        0 => 0.5,
        _ if frame >= STEP => 0.5,
        _ => 0.0,
    }
}

/// The first frame of `output` from [`STEP`] that is over the level it has
/// at [`STEP`] (a closed gate).
fn opening(render: &Planar, output: usize) -> usize {
    let samples = render.channel(output);
    let closed = samples[STEP];
    assert!(closed.abs() < 0.01, "the gate is closed: {closed}");
    (STEP..samples.len())
        .find(|&frame| samples[frame].abs() > closed.abs() * 1.01)
        .expect("the gate opens")
}

/// Finding: a side-chain key aligns with the latency that the audio at the
/// instance really has, also when compensation is off upstream. Channel A
/// (input 0) has a limiter with compensation off and reaches bus D through
/// bus B. D's gate takes its key from the pre-fader tap of a clean channel
/// (input 1). D's audio arrives 72 frames late, so its key delay is 72
/// frames: the gate opens where the step of the key plays at the output,
/// one block and 72 frames after it enters, not 72 frames early.
#[test]
fn a_key_aligns_with_upstream_uncompensated_latency() {
    let mut build = Build::new();
    let a = build.channel();
    let key = build.channel();
    let b = build.bus();
    let d = build.bus();
    build.send(StripRef::Channel(a), b, Tap::PostFader);
    build.send(StripRef::Bus(b), d, Tap::PostFader);
    build.limiter(StripRef::Channel(a), true);
    build.keyed_gate(d, key);
    build.output(OutputSource::Bus(d), 0, None);
    let show = build.done();
    let check = |offline: &mut Offline| {
        assert_eq!(offline.control().capabilities().latency, 64);
        assert!(offline.control().capabilities().key_lags.is_empty());
    };
    let render = render(&show, 1, step, 10, &[(0, &check)]);
    assert_eq!(opening(&render, 0), STEP + FRAMES + LIMITER);
}

/// Finding: admission prices every compensation delay stage. One clean
/// channel feeds 64 mono outputs in a group fixed at 100 ms: each output
/// delays by 4 736 frames, ten 10 ms stages. The first stage is in its
/// source op; each of the nine others costs one bus input op (that op
/// measures one delay line per channel, with trim and polarity). On this
/// machine the median measured block time in the offline engine (one
/// worker) is under the schedule bound that admission computes from a
/// calibration.
#[test]
fn delay_stages_of_a_fixed_latency_are_priced() {
    let rate = SampleRate::Hz48000;
    let block = BlockFrames::new(BLOCK).unwrap();
    let mut build = Build::new();
    let ch = build.channel();
    let group = build.group("Slow", Some(100_000));
    for output in 0..64 {
        let source = OutputSource::Direct {
            channel: ch,
            tap: DirectTap::PostFader,
        };
        build.output(source, output, Some(group));
    }
    let show = build.done();
    let plan = PlanConfig {
        rate,
        block,
        io: IoChannels {
            inputs: 1,
            outputs: 64,
        },
    };
    let layout = Layout::new(&show, plan, FxKinds::default());
    let pool = PoolConfig {
        workers: NonZeroU16::new(1).unwrap(),
        realtime: None,
    };
    let model = calibrate(rate, block, pool).unwrap();
    let policy = Policy {
        pool: NonZeroU16::new(1).unwrap(),
        workers: WorkerChoice::All,
        budget: BudgetPercent::new(100).unwrap(),
    };
    // A debug build may not fit one block: then the bound is the budget
    // reason's need, the same schedule bound.
    let costs = layout.costs();
    let bound = match admit(&show, costs, &model, &plan, plan.io, &policy, false) {
        Ok(admission) => admission.bound_ns,
        Err(reasons) => {
            (reasons.iter())
                .find(|reason| reason.limit == Limit::DspBudget)
                .expect("only the budget can refuse it")
                .needed
        }
    };
    let config = OfflineConfig {
        block,
        io: plan.io,
        workers: NonZeroU16::new(1).unwrap(),
        fx: FxKinds::default(),
    };
    let mut offline = Offline::new(show, config).unwrap();
    let input: Vec<f32> = (0..FRAMES).map(|frame| sine(0, frame)).collect();
    let mut output = vec![vec![0.0; FRAMES]; 64];
    let mut times = Vec::new();
    for round in 0..600 {
        let mut outputs: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
        let start = Instant::now();
        offline.render_block(&[&input], &mut outputs);
        if round >= 100 {
            times.push(start.elapsed());
        }
    }
    times.sort_unstable();
    let median = u64::try_from(times[times.len() / 2].as_nanos()).unwrap();
    eprintln!("measured {median} ns per block, admitted {bound} ns");
    assert!(
        median <= bound,
        "measured {median} ns per block, admitted {bound} ns"
    );
    let stages: u32 = (layout.costs().iter().flatten())
        .flat_map(|task| &task.ops)
        .filter(|item| item.op == Op::BusInput(Width::Mono))
        .map(|item| item.count)
        .sum();
    assert_eq!(stages, 64 * 9, "nine extra stages per output");
}

/// Re-check: a pre-insert send and a post-insert send of one strip meet at
/// a later sum through two buses, and arrive there on the same sample. The
/// channel has a limiter; bus P takes its pre-fader sources before the
/// inserts, bus Q after them; both feed bus S, which pads P by the limiter.
#[test]
fn a_pre_insert_and_a_post_insert_send_meet_aligned() {
    let mut build = Build::new();
    let ch = build.channel();
    let p = build.bus();
    let q = build.bus();
    let s = build.bus();
    build.show.buses[0].pre_point = PreFaderPoint::BeforeInserts;
    build.send(StripRef::Channel(ch), p, Tap::PreFader);
    build.send(StripRef::Channel(ch), q, Tap::PostFader);
    build.send(StripRef::Bus(p), s, Tap::PostFader);
    build.send(StripRef::Bus(q), s, Tap::PostFader);
    build.limiter(StripRef::Channel(ch), false);
    build.output(OutputSource::Bus(s), 0, None);
    let render = render(&build.done(), 1, impulses, BLOCKS, &[]);
    let sounds = sounds(&render, 0, 0);
    assert_eq!(sounds.len(), 1, "{sounds:?}");
    assert_eq!(sounds[0].0, IMPULSE + FRAMES + LIMITER);
    assert_close(sounds[0].1, 0.5);
}

/// Re-check with a 5.1 bus: channel A (an uncompensated limiter) and
/// channel B feed a 5.1 bus with a compensated limiter, on outputs 0 to 5
/// in a group fixed at 3 ms (144 frames: one block and 80 of path); B also
/// has a direct output (output 6) in the default group. The bus plays B at
/// the fixed latency and A 72 frames later; the direct output plays at one
/// block. The capabilities give each group's latency.
#[test]
fn groups_and_compensation_off_on_a_surround_bus() {
    let mut build = Build::new();
    let a = build.channel();
    let b = build.channel();
    let surround = BusId::generate();
    build.show.buses.push(Bus::new(
        surround,
        BusPreset::Group,
        BusFormat::Surround51,
        BusProfile::In32,
    ));
    let limiter = FxInstance::new(FxId::generate(), FxKind::Limiter, Width::Stereo);
    build.show.buses[0].inserts[0] = Some(limiter.id);
    build.show.fx.push(limiter);
    for ch in [a, b] {
        build.send(StripRef::Channel(ch), surround, Tap::PostFader);
    }
    build.limiter(StripRef::Channel(a), true);
    let fixed = build.group("Surround", Some(3_000));
    build.output(OutputSource::Bus(surround), 0, Some(fixed));
    let direct = OutputSource::Direct {
        channel: b,
        tap: DirectTap::PostFader,
    };
    build.output(direct, 6, None);
    let show = build.done();
    let check = |offline: &mut Offline| {
        let capabilities = offline.control().capabilities();
        let latency = |group, latency, fixed| GroupLatency {
            group,
            latency,
            fixed,
            over: false,
        };
        assert_eq!(
            capabilities.groups,
            [
                latency(None, 64, None),
                latency(Some(fixed), 144, Some(144))
            ]
        );
    };
    let render = render(&show, 7, impulses, BLOCKS + 2, &[(0, &check)]);
    // Each frame where the bus sounds, with the sum of its six outputs.
    let mut bus: Vec<(usize, f32)> = Vec::new();
    for output in 0..6 {
        for (frame, sample) in sounds(&render, output, 0) {
            match bus.iter_mut().find(|(at, _)| *at == frame) {
                Some((_, sum)) => *sum += sample.abs(),
                None => bus.push((frame, sample.abs())),
            }
        }
    }
    bus.sort_by_key(|(frame, _)| *frame);
    let frames: Vec<usize> = bus.iter().map(|(frame, _)| *frame).collect();
    assert_eq!(frames, [IMPULSE + 144, IMPULSE + 144 + LIMITER], "{bus:?}");
    assert!(bus[0].1 < bus[1].1, "B (0.125) plays first, then A (0.25)");
    assert_eq!(arrival(&render, 6), IMPULSE + FRAMES);
}
