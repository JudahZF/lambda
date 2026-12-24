//! Runtime tests: the real-time rules, plan return, underruns and the
//! one-block latency.
//!
//! This module sets the allocator of the library test binary. It aborts the
//! process if a thread allocates or frees inside `assert_no_alloc`
//! (architecture section 4, rule 5). Outside a guard it is the system
//! allocator, so other tests of the crate are not affected.

use std::num::NonZeroU16;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::{Acquire, Release};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use lambda_dsp::{FxKind, SampleRate, Width};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ChannelParam, ClockSource,
    FxId, FxInstance, InputPatch, IoChannel, OutputPatch, OutputSource, ParamRef, ParamValue, Show,
    ShowId, SourceSide, Tap,
};

use super::{
    GainAt, INPUT_GAIN_RING, INPUT_GAINS_PER_BLOCK, InputGain, IoSide, PLAN_RING, RuntimeLink,
    Step, start,
};
use crate::exec::{PoolConfig, WorkerHooks};
use crate::plan::{
    BlockFrames, IoChannels, Layout, ParamRecord, ParamSlot, Plan, PlanConfig, PlanId,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const BLOCK: BlockFrames = match BlockFrames::new(64) {
    Some(block) => block,
    None => panic!("64 frames is a valid block"),
};

/// A ring for every channel of the plan.
const EVERY: IoChannels = IoChannels {
    inputs: u16::MAX,
    outputs: u16::MAX,
};
const FRAMES: usize = BLOCK.frames();

/// One planar block of the two I/O channels.
type Block = [[f32; FRAMES]; 2];

const SILENT: Block = [[0.0; FRAMES]; 2];

/// Late enough that every new path of the first plan has faded in.
const IMPULSE_BLOCK: usize = 200;
const IMPULSE_FRAME: usize = 5;

/// Guards each helper block against allocation.
struct NoAlloc;

impl WorkerHooks for NoAlloc {
    type Guard<'a> = ();

    fn start(&self, _worker: usize) {}

    fn block(&self, block: impl FnOnce()) {
        assert_no_alloc(block);
    }
}

/// A show that routes inputs 1 and 2 through one stereo channel and the
/// main bus to outputs 1 and 2, and the same show with a limiter on the
/// channel: a plan change between the two fades the channel (a held
/// install).
struct Fixture {
    show: Show,
    limited: Show,
    channel: ChannelId,
    config: PlanConfig,
}

impl Fixture {
    fn new() -> Self {
        let rate = SampleRate::Hz48000;
        let mut show = Show::new(ShowId::generate(), "runtime", rate, ClockSource::Tunnel);
        let main = BusId::generate();
        let channel = ChannelId::generate();
        let mut strip = Channel::new(channel, "in", Width::Stereo);
        strip.sends.push(BusSend::new(main, Tap::PostFader));
        // A 7.1.4 bus with a compressor: its panner, groups and fold run
        // in every plan.
        let surround = BusId::generate();
        strip.sends.push(BusSend::new(surround, Tap::PostFader));
        show.channels.push(strip);
        show.buses.push(Bus::new(
            main,
            BusPreset::Main,
            Width::Stereo,
            BusProfile::In32,
        ));
        let mut wide = Bus::new(
            surround,
            BusPreset::Group,
            lambda_model::BusFormat::Surround714,
            BusProfile::In32,
        );
        let compressor = FxInstance::new(FxId::generate(), FxKind::Compressor, Width::Stereo);
        wide.inserts[0] = Some(compressor.id);
        wide.sends.push(BusSend::new(main, Tap::PostFader));
        show.fx.push(compressor);
        show.buses.push(wide);
        show.patch.inputs.push(InputPatch {
            channel,
            side: SourceSide::A,
            input: IoChannel(0),
        });
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Bus(main),
            output: IoChannel(0),
            group: None,
        });
        show.validate().expect("the fixture show is valid");
        let mut limited = show.clone();
        let fx = FxInstance::new(FxId::generate(), FxKind::Limiter, Width::Stereo);
        limited.channels[0].inserts[0] = Some(fx.id);
        limited.fx.push(fx);
        limited.validate().expect("the limited show is valid");
        Self {
            show,
            limited,
            channel,
            config: PlanConfig {
                rate,
                block: BLOCK,
                io: IoChannels {
                    inputs: 2,
                    outputs: 2,
                },
            },
        }
    }

    fn plan(&self, id: u64, workers: usize, previous: Option<&Plan>) -> Arc<Plan> {
        self.plan_of(&self.show, id, workers, previous)
    }

    fn plan_of(&self, show: &Show, id: u64, workers: usize, previous: Option<&Plan>) -> Arc<Plan> {
        let layout = Layout::new(show, self.config, crate::FxKinds::ALL);
        Arc::new(Plan::build(
            PlanId(id),
            layout,
            show,
            workers,
            previous,
            None,
        ))
    }

    /// Parameter records for `plan`: real targets that the plan resolves,
    /// and one slot that no plan has (the lead must ignore it).
    fn records(&self, plan: &Plan, round: u32) -> Vec<ParamRecord> {
        let up = round.is_multiple_of(2);
        let targets = [
            (
                ChannelParam::Fader,
                ParamValue::Number(if up { 0.0 } else { -6.0 }),
            ),
            (
                ChannelParam::Pan,
                ParamValue::Number(if up { 20.0 } else { -20.0 }),
            ),
            (
                ChannelParam::Mute,
                ParamValue::Switch(round.is_multiple_of(7)),
            ),
            (
                ChannelParam::Azimuth,
                ParamValue::Number(if up { 120.0 } else { -45.0 }),
            ),
        ];
        targets
            .into_iter()
            .filter_map(|(param, value)| {
                let slot = plan.param_slot(&ParamRef::Channel(self.channel, param))?;
                Some(ParamRecord {
                    plan: plan.id(),
                    slot,
                    value,
                })
            })
            .chain([ParamRecord {
                plan: plan.id(),
                slot: ParamSlot(u32::MAX),
                value: ParamValue::Number(0.0),
            }])
            .collect()
    }

    fn latency(plan: &Plan) -> usize {
        usize::try_from(plan.latency()).expect("latency fits usize")
    }
}

fn pool(workers: u16) -> PoolConfig {
    PoolConfig {
        workers: NonZeroU16::new(workers).expect("at least one worker"),
        realtime: None,
    }
}

/// An impulse at `frame` on both channels.
fn impulse(frame: usize) -> Block {
    let mut block = SILENT;
    block[0][frame] = 1.0;
    block[1][frame] = 1.0;
    block
}

/// Runs one I/O call with `input` and returns what it played. The output
/// starts as non-silence, so a block of silence was written by the call.
fn cycle(io: &mut IoSide, input: &Block) -> Block {
    let mut output = [[1.0; FRAMES]; 2];
    assert_no_alloc(|| {
        let [left, right] = &mut output;
        io.process_planar(
            &[input[0].as_slice(), input[1].as_slice()],
            &mut [left.as_mut_slice(), right.as_mut_slice()],
        );
    });
    output
}

/// The index of the first non-zero output sample, counted from the start
/// of `blocks`, on any channel.
fn first_sound(blocks: &[Block]) -> Option<usize> {
    blocks.iter().enumerate().find_map(|(block, channels)| {
        (0..FRAMES)
            .find(|&frame| channels.iter().any(|channel| channel[frame] != 0.0))
            .map(|frame| block * FRAMES + frame)
    })
}

/// Architecture section 5: the engine adds one block of latency. Output
/// block N is played at the I/O call of input block N+1, plus the plan's
/// compensated path latency.
#[test]
fn output_block_n_plays_one_block_after_input_block_n() {
    let fixture = Fixture::new();
    let plan = fixture.plan(1, 1, None);
    let latency = Fixture::latency(&plan);
    let (_link, mut io, mut lead) = start(plan, EVERY, pool(1), ()).expect("runtime starts");

    let blocks = IMPULSE_BLOCK + 2 + latency / FRAMES + 1;
    let played: Vec<Block> = (0..blocks)
        .map(|block| {
            let input = if block == IMPULSE_BLOCK {
                impulse(IMPULSE_FRAME)
            } else {
                SILENT
            };
            let output = cycle(&mut io, &input);
            assert_eq!(assert_no_alloc(|| lead.step()), Step::Ran);
            output
        })
        .collect();

    assert_eq!(
        first_sound(&played),
        Some((IMPULSE_BLOCK + 1) * FRAMES + IMPULSE_FRAME + latency)
    );
}

/// `IoSide::process`: a missing block N−1 plays silence and counts one
/// underrun (none at the first call). When the lead catches up, the I/O
/// side drops the older block, so the latency is one block again.
#[test]
fn underrun_plays_silence_counts_once_and_keeps_latency() {
    let fixture = Fixture::new();
    let plan = fixture.plan(1, 1, None);
    let latency = Fixture::latency(&plan);
    let (link, mut io, mut lead) = start(plan, EVERY, pool(1), ()).expect("runtime starts");

    for _ in 0..IMPULSE_BLOCK {
        cycle(&mut io, &SILENT);
        assert_eq!(lead.step(), Step::Ran);
    }
    assert_eq!(link.counters().underruns, 0);

    // The lead misses the block of this call; the next call finds nothing.
    cycle(&mut io, &SILENT);
    let missed = cycle(&mut io, &impulse(IMPULSE_FRAME));
    assert_eq!(missed, SILENT);
    assert_eq!(link.counters().underruns, 1);

    // The lead catches up with both blocks.
    assert_eq!(lead.step(), Step::Ran);
    assert_eq!(lead.step(), Step::Ran);
    assert_eq!(lead.step(), Step::Idle);

    // The next call plays the impulse block, not the older silent one.
    let played: Vec<Block> = (0..2 + latency / FRAMES)
        .map(|_| {
            let output = cycle(&mut io, &SILENT);
            assert_eq!(lead.step(), Step::Ran);
            output
        })
        .collect();
    assert_eq!(first_sound(&played), Some(IMPULSE_FRAME + latency));
    assert_eq!(link.counters().underruns, 1);
}

/// `IoSide::process` tells the host whether it played a rendered block, so
/// that a host on protected Tunnel flows withholds every other block
/// (Tunnel AB-25): the first call, an underrun and a stopped runtime are
/// not rendered.
#[test]
fn process_reports_whether_the_block_was_rendered() {
    let fixture = Fixture::new();
    let (link, mut io, mut lead) =
        start(fixture.plan(1, 1, None), EVERY, pool(1), ()).expect("starts");
    let rendered = |io: &mut IoSide| {
        let mut output = SILENT;
        let [left, right] = &mut output;
        io.process_planar(
            &[SILENT[0].as_slice(), SILENT[1].as_slice()],
            &mut [left.as_mut_slice(), right.as_mut_slice()],
        )
    };
    assert!(!rendered(&mut io), "no block N-1 exists at the first call");
    assert_eq!(lead.step(), Step::Ran);
    assert!(rendered(&mut io));
    assert!(!rendered(&mut io), "the lead missed the block");
    assert_eq!(lead.step(), Step::Ran);
    assert_eq!(lead.step(), Step::Ran);
    assert!(rendered(&mut io));
    link.stop();
    assert!(!rendered(&mut io), "a stopped runtime plays silence");
}

/// Real-time rule 4: an old plan goes back to the control thread and is
/// dropped there. The lead takes a plan only while the return ring has room
/// for the plan that it replaces.
#[test]
fn returned_plans_are_dropped_on_the_control_side() {
    let fixture = Fixture::new();
    let first = fixture.plan(1, 1, None);
    let mut plans: Vec<Weak<Plan>> = vec![Arc::downgrade(&first)];
    let mut last = Arc::clone(&first);
    let (mut link, mut io, mut lead) = start(first, EVERY, pool(1), ()).expect("runtime starts");

    let send = |link: &mut RuntimeLink, last: &mut Arc<Plan>, id: u64| {
        let plan = fixture.plan(id, 1, Some(last));
        assert!(
            link.send_plan(Arc::clone(&plan)).is_ok(),
            "plan ring has room"
        );
        *last = plan;
    };
    for id in 2..=1 + PLAN_RING as u64 {
        send(&mut link, &mut last, id);
        plans.push(Arc::downgrade(&last));
    }

    // One block installs every plan. The lead neither frees nor drops a
    // plan (the allocator would abort).
    cycle(&mut io, &SILENT);
    assert_eq!(assert_no_alloc(|| lead.step()), Step::Ran);
    let full_id = 2 + PLAN_RING as u64;
    assert_eq!(link.installed(), PlanId(full_id - 1));
    for plan in &plans[..PLAN_RING] {
        assert_eq!(plan.strong_count(), 1, "only the return ring holds it");
    }

    // The return ring is full, so the next plan waits.
    send(&mut link, &mut last, full_id);
    cycle(&mut io, &SILENT);
    assert_eq!(assert_no_alloc(|| lead.step()), Step::Ran);
    assert_eq!(link.installed(), PlanId(full_id - 1));

    // The control thread drops them; then the waiting plan installs.
    assert_eq!(link.collect_returned(), PLAN_RING);
    assert!(
        plans[..PLAN_RING]
            .iter()
            .all(|plan| plan.strong_count() == 0)
    );
    cycle(&mut io, &SILENT);
    assert_eq!(assert_no_alloc(|| lead.step()), Step::Ran);
    assert_eq!(link.installed(), PlanId(full_id));
    assert_eq!(link.collect_returned(), 1);
}

/// A plan that changes a strip's structure waits until the strip has faded
/// down in the plan before it: 240 frames (5 ms at 48 kHz), so it installs
/// before the fifth block of 64. A plan queued behind it waits too and
/// installs after it, in order, after its own fade. The lead does not
/// allocate while it holds and installs.
#[test]
fn a_plan_that_changes_a_strip_waits_for_its_fade_and_keeps_the_order() {
    let fixture = Fixture::new();
    let first = fixture.plan(1, 1, None);
    let limited = fixture.plan_of(&fixture.limited, 2, 1, Some(&first));
    let plain = fixture.plan(3, 1, Some(&limited));
    let (mut link, mut io, mut lead) = start(first, EVERY, pool(1), ()).expect("runtime starts");
    cycle(&mut io, &SILENT);
    assert_eq!(assert_no_alloc(|| lead.step()), Step::Ran);
    assert!(link.send_plan(limited).is_ok() && link.send_plan(plain).is_ok());
    let mut installed = Vec::new();
    for _ in 0..10 {
        cycle(&mut io, &SILENT);
        assert_eq!(assert_no_alloc(|| lead.step()), Step::Ran);
        installed.push(link.installed().0);
    }
    assert_eq!(installed, [1, 1, 1, 1, 2, 2, 2, 2, 3, 3]);
    assert_eq!(link.collect_returned(), 2);
}

/// Real-time rules 1 and 4 under load: a simulated I/O thread and the lead
/// thread run 10 000 blocks while the control thread swaps plans (with
/// different worker counts, and a limiter that comes and goes, so that
/// installs wait for the strip fade) and sends parameter and input gain
/// records. Neither
/// real-time thread nor any pool helper allocates or frees. Every input
/// block runs or counts as an overrun, the last plan sent is installed, and
/// every plan is freed in the end.
#[test]
fn real_time_threads_do_not_allocate_under_plan_swaps_and_parameters() {
    const BLOCKS: usize = 10_000;
    const TAIL: usize = 1_000;
    const POOL: u16 = 3;

    let fixture = Fixture::new();
    let first = fixture.plan(1, usize::from(POOL), None);
    let mut plans: Vec<Weak<Plan>> = vec![Arc::downgrade(&first)];
    let mut last = Arc::clone(&first);
    let (mut link, mut io, lead) =
        start(first, EVERY, pool(POOL), NoAlloc).expect("runtime starts");

    let lead = thread::spawn(move || {
        let mut lead = lead;
        assert_no_alloc(|| lead.serve());
        lead
    });
    let progress = Arc::new(AtomicUsize::new(0));
    let io = {
        let progress = Arc::clone(&progress);
        thread::spawn(move || {
            let input = [[0.25; FRAMES]; 2];
            let mut output = SILENT;
            for block in 1..=BLOCKS {
                assert_no_alloc(|| {
                    let [left, right] = &mut output;
                    io.process_planar(
                        &[input[0].as_slice(), input[1].as_slice()],
                        &mut [left.as_mut_slice(), right.as_mut_slice()],
                    );
                });
                progress.store(block, Release);
                thread::sleep(Duration::from_micros(100));
            }
        })
    };

    let mut round: u32 = 0;
    while progress.load(Acquire) < BLOCKS - TAIL {
        round += 1;
        let workers = if round.is_multiple_of(2) {
            1
        } else {
            usize::from(POOL)
        };
        let show = if round.is_multiple_of(3) {
            &fixture.limited
        } else {
            &fixture.show
        };
        let plan = fixture.plan_of(show, u64::from(round) + 1, workers, Some(&last));
        if link.send_plan(Arc::clone(&plan)).is_ok() {
            plans.push(Arc::downgrade(&plan));
            last = plan;
        }
        for record in fixture.records(&last, round) {
            // A full ring drops the record; the next round sends new ones.
            let _ = link.send_param(record);
        }
        // Input gains: steps and ramps, at once, at a frame now or soon
        // (inside a block), and late; on both inputs and one that the
        // runtime does not have.
        let frame = link.counters().blocks * FRAMES as u64;
        for (input, at, ramp) in [
            (0, GainAt::Frame(frame + u64::from(round % 70)), 0),
            (1, GainAt::Next, round % 40),
            (1, GainAt::Frame(frame.saturating_sub(100)), 0),
            (9, GainAt::Next, 0),
        ] {
            let _ = link.send_input_gain(InputGain {
                input: IoChannel(input),
                gain: if round.is_multiple_of(2) { 0.5 } else { 1.0 },
                at,
                ramp,
            });
        }
        link.collect_returned();
        thread::sleep(Duration::from_millis(1));
    }
    io.join().expect("the I/O thread ran");

    let deadline = Instant::now() + Duration::from_secs(10);
    let drained = loop {
        let counters = link.counters();
        let done = counters.blocks + counters.overruns == BLOCKS as u64;
        if done || Instant::now() > deadline {
            break done;
        }
        thread::sleep(Duration::from_millis(1));
    };
    assert!(drained, "every input block runs or counts as an overrun");
    assert_eq!(link.installed(), last.id());
    assert!(plans.len() > 10, "the control thread swapped plans");

    link.stop();
    drop(lead.join().expect("the lead ran"));
    link.collect_returned();
    drop(last);
    assert!(
        plans.iter().all(|plan| plan.strong_count() == 0),
        "every plan is freed"
    );
}

/// Repeated sets to one slot may fill the ring between two blocks.
#[test]
fn a_burst_of_sets_stops_at_the_priced_record_limit() {
    let fixture = Fixture::new();
    let plan = fixture.plan(1, 1, None);
    let record = fixture.records(&plan, 0)[0];
    let limit = plan.record_limit();
    assert!(limit > 0 && limit < super::PARAM_RING);
    let (mut link, mut io, mut lead) = start(plan, EVERY, pool(1), ()).expect("runtime starts");
    for _ in 0..=limit {
        assert!(link.send_param(record).is_ok());
    }
    for remaining in [1, 0] {
        cycle(&mut io, &SILENT);
        assert_eq!(assert_no_alloc(|| lead.step()), Step::Ran);
        assert_eq!(assert_no_alloc(|| lead.step()), Step::Idle);
        assert_eq!(link.params.slots(), super::PARAM_RING - remaining);
    }
}

/// Review of plan F2, findings 3 and 12: a full ring of late records
/// takes [`INPUT_GAINS_PER_BLOCK`] blocks' worth per block, not more, with
/// no allocation; a record that is not finite or is outside ±72 dB never
/// reaches the audio, so the output stays finite.
#[test]
fn the_lead_takes_a_bounded_count_of_input_gains_per_block_and_drops_insane_ones() {
    let fixture = Fixture::new();
    let plan = fixture.plan(1, 1, None);
    let (mut link, mut io, mut lead) = start(plan, EVERY, pool(1), ()).expect("runtime starts");
    cycle(&mut io, &SILENT);
    assert_eq!(assert_no_alloc(|| lead.step()), Step::Ran);
    let insane = [f32::NAN, f32::INFINITY, 1.0e9, -1.0];
    for gain in insane {
        let record = InputGain {
            input: IoChannel(1),
            gain,
            at: GainAt::Next,
            ramp: 0,
        };
        assert!(link.send_input_gain(record).is_ok());
    }
    let late = INPUT_GAIN_RING - insane.len();
    for index in 0..late {
        let record = InputGain {
            input: IoChannel(u16::from(index % 2 == 0)),
            gain: 0.5,
            at: GainAt::Frame(0),
            ramp: 0,
        };
        assert!(link.send_input_gain(record).is_ok());
    }
    let mut counts = Vec::new();
    let mut played = Vec::new();
    for block in 0..6 {
        let input = if block == 0 { impulse(0) } else { SILENT };
        played.push(cycle(&mut io, &input));
        assert_eq!(assert_no_alloc(|| lead.step()), Step::Ran);
        counts.push(link.counters().late_gains);
    }
    let per_block = (INPUT_GAINS_PER_BLOCK - insane.len()) as u64;
    assert_eq!(counts[0], per_block, "the insane records count as nothing");
    assert_eq!(counts[1], per_block + INPUT_GAINS_PER_BLOCK as u64);
    assert_eq!(counts[5], late as u64, "the rest follow in later blocks");
    assert!(
        played
            .iter()
            .flatten()
            .flatten()
            .all(|sample| sample.is_finite())
    );
}

/// A clockless lead consumes and returns more plans than either ring can hold.
#[test]
fn parked_clockless_lead_installs_plans_and_returns_them() {
    let fixture = Fixture::new();
    let mut previous = fixture.plan(1, 1, None);
    let (mut link, io, lead) = start(
        Arc::clone(&previous),
        EVERY,
        PoolConfig {
            workers: NonZeroU16::MIN,
            realtime: None,
        },
        NoAlloc,
    )
    .unwrap();
    drop(io);
    let worker = thread::spawn(move || lead.run());
    let deadline = Instant::now() + Duration::from_secs(5);
    let total = 3 * PLAN_RING;
    let mut returned = 0;
    for index in 0..total {
        let next = fixture.plan(u64::try_from(index).unwrap() + 2, 1, Some(&previous));
        while link.send_plan(Arc::clone(&next)).is_err() {
            returned += link.collect_returned();
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        previous = next;
        returned += link.collect_returned();
    }
    while returned < total {
        returned += link.collect_returned();
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert_eq!(link.installed(), previous.id());
    assert_eq!(link.counters().blocks, 0);
    link.stop();
    worker.join().unwrap();
}
