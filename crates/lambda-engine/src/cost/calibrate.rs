//! Calibration: measures the real primitives and kernels on this machine.

use std::collections::HashMap;
use std::hint::{self, black_box};
use std::num::NonZeroU16;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::{AcqRel, Acquire};
use std::thread;
use std::time::{Duration, Instant};

use lambda_dsp::automix::{Group, Member, Mode};
use lambda_dsp::base::{
    AlignmentDelay, COMPENSATION_STAGE_MS, GainStage, MAX_ALIGNMENT_MS, MAX_BUS_DELAY_MS, Mute,
    Pan, PeakMeter, Polarity, Send, StereoImage, StereoMode, sum_into,
};
use lambda_dsp::generator::{Generator, GeneratorKind, MAX_LEVEL_DB, MIN_LEVEL_DB};
use lambda_dsp::preamp_model::PreampModel;
use lambda_dsp::{
    Fx, FxKind, KernelConfig, PARAM_RAMP_MS, ParamKind, SampleRate, Width, flush_subnormal,
};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, Show, ShowId, Tap,
};

use super::{CostModel, Op};
use crate::FxKinds;
use crate::exec::{Pool, PoolConfig, Program, RealTime, StartError, Task};
use crate::plan::{BlockFrames, IoChannels, Layout, ParamRecord, Plan, PlanConfig, PlanId};
use crate::runtime::{self, IoSide, Lead, PARAM_RING, RuntimeLink};

/// The passes over the whole table. The price of an op is the median of its
/// prices in the passes, so that a stall of the host during one pass (each
/// takes seconds) does not stay in the table.
const PASSES: usize = 3;
/// The blocks that one pass times for each op and setting.
const SAMPLE_BLOCKS: usize = 640;
/// The fewest rounds of one measurement, for a small block, whose ramps last
/// for many blocks.
const MIN_ROUNDS: usize = 16;
/// The blocks that one pass times for each worker count.
const POOL_BLOCKS: usize = 128;
/// The full parameter rings that one pass times for each worker count.
const RECORD_ROUNDS: usize = 64;
/// The longest sleep between two blocks of the pool.
const MAX_SLEEP: Duration = Duration::from_millis(1);
/// The barriers that one block runs to measure one of them.
const BARRIERS: usize = 16;

/// The longest parameter ramp in ms: that of the kernels.
const RAMP_MS: u16 = 20;
const _: () = assert!(PARAM_RAMP_MS <= 20.0, "a round must hold a whole ramp");

/// Measures every op at both widths, and at every pool size the wake, a
/// barrier and a parameter record.
///
/// Every control of an op moves at once, then the op runs until its ramps
/// have ended, and every one of those blocks is timed. The price is that of
/// the costliest block of the ramp ([`price`]): the block in which a ramp
/// ends can cost more than those before it. A choice setting of an FX has
/// its costliest value found. So parameter changes need no new admission.
/// Buffers are refilled outside the timed call, and every delay
/// ring and kernel has run over its memory once before a block is timed: a
/// first write to a page is a page fault, which the table does not price.
///
/// A source covers sends into a stereo bus and cue sums; a mono source a
/// send into a mono bus. A bus input covers the trim, polarity and delay
/// of a bus; a stereo image the mode and width of a stereo channel. An I/O
/// op covers patch copies. The generator keeps its costliest kind;
/// talkback is its two gain stages; an automix member is one member of a
/// two-member group, in its costlier mode. The pool sleeps before each block
/// that measures a wake, as it does between live blocks. One worker needs no
/// wake and no barrier.
///
/// Run only when the live engine is stopped. This takes seconds. Use a
/// release build for a production table. With real-time helpers, the caller
/// must first promote the measuring thread to at least their priority,
/// except on macOS: its time-constraint policy holds a thread to a
/// computation of half a period, and this thread computes without a pause,
/// so a promoted measuring thread is held back and measures costs that are
/// many times too high.
///
/// # Errors
///
/// The measuring pool did not start.
pub fn calibrate(
    rate: SampleRate,
    block: BlockFrames,
    pool: PoolConfig,
) -> Result<CostModel, StartError> {
    measure_table(rate, block, pool, PASSES, SAMPLE_BLOCKS, POOL_BLOCKS)
}

fn measure_table(
    rate: SampleRate,
    block: BlockFrames,
    config: PoolConfig,
    passes: usize,
    samples: usize,
    pool_blocks: usize,
) -> Result<CostModel, StartError> {
    let sampling = Sampling::new(rate, block, samples);
    let mut pool = Pool::start(config, (), Arc::new(JoinProgram::new(1, 1)))?;
    let mut ops: HashMap<Op, Vec<u64>> = HashMap::new();
    let workers = usize::from(config.workers.get());
    let (mut wakes, mut barriers) = (vec![Vec::new(); workers], vec![Vec::new(); workers]);
    let mut records = vec![Vec::new(); workers];
    let sleep = block_period(rate, block).min(MAX_SLEEP);
    for _ in 0..passes {
        for (op, ns) in measure_ops(rate, block, sampling) {
            ops.entry(op).or_default().push(ns);
        }
        // One engine at a time: each has its own pool.
        let counts = (1..=config.workers.get()).filter_map(NonZeroU16::new);
        for (count, records) in counts.zip(&mut records) {
            let mut lead = RecordWorkload::start(rate, count, config.realtime)?;
            records.push(lead.record_ns(RECORD_ROUNDS.min(samples), sleep));
        }
        for active in 2..=workers {
            let (wake, barrier) = measure_pool(&mut pool, active, pool_blocks, sleep);
            wakes[active - 1].push(wake);
            barriers[active - 1].push(barrier);
        }
    }
    let medians = |table: Vec<Vec<u64>>| table.into_iter().map(|mut ns| median(&mut ns));
    let ops = (ops.into_iter())
        .map(|(op, mut ns)| (op, median(&mut ns)))
        .collect();
    Ok(
        CostModel::measured(rate, block, ops, medians(barriers).collect())
            .with_lead(medians(wakes).collect(), medians(records).collect()),
    )
}

/// The price of every op in one pass.
fn measure_ops(rate: SampleRate, block: BlockFrames, sampling: Sampling) -> HashMap<Op, u64> {
    let mut ops = HashMap::new();
    for width in Width::ALL {
        ops.insert(
            Op::Strip(width),
            measure(&mut StripWorkload::new(rate, block, width), sampling),
        );
        ops.insert(
            Op::BusInput(width),
            measure(&mut BusInputWorkload::new(rate, block, width), sampling),
        );
        let [send, sum, mono] = [Mix::Send, Mix::Sum, Mix::Mono]
            .map(|mix| measure(&mut SourceWorkload::new(rate, block, width, mix), sampling));
        ops.insert(Op::Source(width), send.max(sum));
        ops.insert(Op::MonoSource(width), mono);
        let automix = [Mode::GainSharing, Mode::Nom].map(|mode| {
            measure(
                &mut AutomixWorkload::new(rate, block, width, mode),
                sampling,
            )
        });
        ops.insert(Op::Automix(width), automix.into_iter().max().unwrap_or(0));
        ops.insert(
            Op::PreampModel(width),
            PreampWorkload::costliest(rate, block, width, sampling),
        );
        for kind in FxKind::KERNELS {
            let Some(kernel) = KernelConfig::new(rate, width, block.frames()) else {
                unreachable!("BlockFrames guarantees a valid KernelConfig");
            };
            let Some(fx) = Fx::new(kind, &kernel) else {
                unreachable!("every kind in FxKind::KERNELS has a kernel");
            };
            let mut workload = FxWorkload {
                fx,
                width,
                independent_bands: false,
                choices: vec![0; kind.params().len()],
                signal: signal(block),
                audio: Audio::new(block),
            };
            workload.fill(rate);
            ops.insert(Op::Fx(kind, width), workload.costliest(sampling));
        }
    }
    ops.insert(
        Op::StereoImage,
        measure(&mut StereoImageWorkload::new(rate, block), sampling),
    );
    ops.insert(
        Op::IoChannel,
        measure(
            &mut IoWorkload {
                signal: signal(block),
                output: vec![0.0; block.frames()],
            },
            sampling,
        ),
    );
    let generator = GeneratorKind::ALL
        .map(|kind| measure(&mut GeneratorWorkload::new(rate, block, kind), sampling));
    ops.insert(Op::Generator, generator.into_iter().max().unwrap_or(0));
    ops.insert(
        Op::Talkback,
        measure(&mut TalkbackWorkload::new(rate, block), sampling),
    );
    ops
}

/// The time of one block.
fn block_period(rate: SampleRate, block: BlockFrames) -> Duration {
    Duration::from_secs(1) * u32::from(block.get()) / rate.hz()
}

/// The wake and one barrier of `active` workers ([`JoinProgram`]). The wake
/// is a block with one layer after a sleep of `sleep`: from the lead's call
/// until the last helper has come. A barrier is what each of [`BARRIERS`]
/// more layers adds.
fn measure_pool(
    pool: &mut Pool<JoinProgram>,
    active: usize,
    blocks: usize,
    sleep: Duration,
) -> (u64, u64) {
    let mut time = |layers: usize, sleep: Duration| {
        drop(pool.install(Arc::new(JoinProgram::new(active, layers))));
        let mut times: Vec<u64> = (0..blocks)
            .map(|_| {
                thread::sleep(sleep);
                let start = Instant::now();
                pool.run_block();
                elapsed_ns(start)
            })
            .collect();
        (p99(&mut times), median(&mut times))
    };
    let (wake, _) = time(1, sleep);
    let (_, awake) = time(1, Duration::ZERO);
    let (layers, _) = time(1 + BARRIERS, Duration::ZERO);
    let barriers = u64::try_from(BARRIERS).unwrap_or(u64::MAX);
    (wake, layers.saturating_sub(awake).div_ceil(barriers).max(1))
}

/// Layers with one task per worker. A task waits until every task of its
/// layer has started, so every worker must come to every layer. A block does
/// not have to wait for a helper that has no task, so a program with empty
/// layers would measure no wake.
struct JoinProgram {
    layers: Vec<usize>,
    /// The tasks of each layer that have started, over every block.
    started: Vec<AtomicUsize>,
}

impl JoinProgram {
    fn new(workers: usize, layers: usize) -> Self {
        Self {
            layers: vec![workers; layers],
            started: (0..layers).map(|_| AtomicUsize::new(0)).collect(),
        }
    }
}

impl Program for JoinProgram {
    fn layers(&self) -> &[usize] {
        &self.layers
    }

    fn workers(&self) -> usize {
        self.layers[0]
    }

    fn run(&self, task: Task) {
        let workers = self.workers();
        let started = &self.started[task.layer];
        let block = started.fetch_add(1, AcqRel) / workers;
        let mut spins = 0_u32;
        while started.load(Acquire) < (block + 1) * workers {
            // Without real-time priority a helper may need this core.
            spins += 1;
            if spins.is_multiple_of(1 << 12) {
                thread::yield_now();
            } else {
                hint::spin_loop();
            }
        }
    }
}

/// What a block costs more because the lead applied parameter records before
/// it: the time of the lead, and the time in which the other workers fetch
/// the state that it wrote from its cache. An engine of `workers` runs the
/// real path, [`Lead::step`]. Its show has more parameters than the ring
/// holds.
struct RecordWorkload {
    link: RuntimeLink,
    io: IoSide,
    lead: Lead,
    records: Vec<ParamRecord>,
}

impl RecordWorkload {
    /// The price of a record does not depend on the block size. A short block
    /// has the least DSP time beside it, and its ramps last for many blocks.
    const FRAMES: u16 = 16;

    fn start(
        rate: SampleRate,
        workers: NonZeroU16,
        realtime: Option<RealTime>,
    ) -> Result<Self, StartError> {
        let Some(block) = BlockFrames::new(Self::FRAMES) else {
            unreachable!("a valid block size");
        };
        let show = record_show(rate);
        let io = IoChannels {
            inputs: 0,
            outputs: 0,
        };
        let layout = Layout::new(&show, PlanConfig { rate, block, io }, FxKinds::ALL);
        let active = usize::from(workers.get());
        let plan = Arc::new(Plan::build(PlanId(1), layout, &show, active, None, None));
        let lookup = show.lookup();
        let records = (show.strips())
            .flat_map(|strip| lookup.strip_values(strip.strip_ref()))
            .filter_map(|(target, value)| {
                Some(ParamRecord {
                    plan: plan.id(),
                    slot: plan.param_slot(&target)?,
                    value: value.ok()?.0,
                })
            })
            .take(PARAM_RING)
            .collect();
        let (link, io, lead) = runtime::start(plan, io, PoolConfig { workers, realtime }, ())?;
        Ok(Self {
            link,
            io,
            lead,
            records,
        })
    }

    /// The time of one block after a sleep. A core that has slept starts
    /// with cold caches, as it does for a live block.
    fn step(&mut self, sleep: Duration) -> u64 {
        self.io.process_planar(&[], &mut []);
        thread::sleep(sleep);
        let start = Instant::now();
        black_box(self.lead.step());
        elapsed_ns(start)
    }

    /// The p99, for each record, of a block with a full ring less the next
    /// block, in which every ramp still moves. Another thread sends the
    /// records, as the control thread does. The first round is not timed: the
    /// first write to a page of a new engine is a page fault.
    fn record_ns(&mut self, rounds: usize, sleep: Duration) -> u64 {
        let mut times: Vec<u64> = (0..=rounds)
            .map(|_| {
                let (link, records) = (&mut self.link, &self.records);
                thread::scope(|scope| {
                    scope.spawn(move || {
                        for &record in records {
                            // The step before emptied the ring.
                            let _ = link.send_param(record);
                        }
                    });
                });
                let full = self.step(sleep);
                full.saturating_sub(self.step(sleep))
            })
            .skip(1)
            .collect();
        let count = u64::try_from(self.records.len()).unwrap_or(u64::MAX);
        p99(&mut times).div_ceil(count.max(1)).max(1)
    }
}

/// 64 channels with a send to each of 16 stereo buses. A send has the
/// costliest records: its state has its own memory, and four records write
/// all of it, where the many records of one insert write one block.
fn record_show(rate: SampleRate) -> Show {
    let mut show = Show::new(ShowId::generate(), "Records", rate, ClockSource::Tunnel);
    show.buses.extend((0..16).map(|_| {
        Bus::new(
            BusId::generate(),
            BusPreset::Aux,
            Width::Stereo,
            BusProfile::In64,
        )
    }));
    show.channels.extend((0..64).map(|_| {
        let mut channel = Channel::new(ChannelId::generate(), "Records", Width::Mono);
        (channel.sends).extend((show.buses.iter()).map(|bus| BusSend::new(bus.id, Tap::PreFader)));
        channel
    }));
    show
}

/// How often [`measure`] runs a workload.
#[derive(Clone, Copy)]
struct Sampling {
    /// The blocks of one round: from a move of every control until each ramp
    /// has ended, and one settled block.
    phases: usize,
    /// The rounds that are timed.
    rounds: usize,
}

impl Sampling {
    /// About `samples` timed blocks.
    fn new(rate: SampleRate, block: BlockFrames, samples: usize) -> Self {
        let ramp = Duration::from_millis(u64::from(RAMP_MS)).as_nanos();
        let blocks = ramp.div_ceil(block_period(rate, block).as_nanos().max(1));
        let phases = usize::try_from(blocks).unwrap_or(usize::MAX) + 1;
        Self {
            phases,
            rounds: (samples / phases).max(MIN_ROUNDS),
        }
    }
}

trait Workload {
    /// Moves every control to one end of its move (`alternate`) or the other.
    fn move_controls(&mut self, alternate: bool);
    /// Makes the input of the next block.
    fn refill(&mut self);
    fn run(&mut self);
}

/// The price of `workload` over whole ramps. Each round moves every control,
/// then runs until each ramp has ended.
fn measure(workload: &mut impl Workload, sampling: Sampling) -> u64 {
    let Sampling { phases, rounds } = sampling;
    let warmup = rounds.div_ceil(8);
    let mut times = vec![vec![0; rounds]; phases];
    for round in 0..warmup + rounds {
        workload.move_controls(round.is_multiple_of(2));
        for phase in &mut times {
            workload.refill();
            let start = Instant::now();
            workload.run();
            let time = elapsed_ns(start);
            if let Some(slot) = round.checked_sub(warmup) {
                phase[slot] = time;
            }
        }
    }
    price(&mut times)
}

/// The price of an op from the times of each block of its ramps: the
/// largest median of a phase, plus the p99 of how late a block is against
/// the median of its phase, over every phase. So each phase needs only the
/// samples of a median, and a rare late block still has its price.
fn price(phases: &mut [Vec<u64>]) -> u64 {
    let mut costliest = 0;
    let mut late = Vec::new();
    for times in phases {
        let typical = median(times);
        costliest = costliest.max(typical);
        late.extend(times.iter().map(|time| time.saturating_sub(typical)));
    }
    costliest + p99(&mut late)
}

fn median(times: &mut [u64]) -> u64 {
    if times.is_empty() {
        return 0;
    }
    let (_, value, _) = times.select_nth_unstable(times.len() / 2);
    *value
}

/// A model, mode or stage choice can change the cost of an FX. This sweeps
/// one choice parameter at a time and keeps its costliest value, so each
/// later sweep runs on the costliest setting found so far. It returns the
/// cost of that last setting, the largest it measured.
fn measure_fx(workload: &mut FxWorkload, sampling: Sampling) -> u64 {
    let mut largest = measure(workload, sampling);
    for (index, param) in workload.fx.kind().params().iter().enumerate() {
        let ParamKind::Choice(labels) = param.kind else {
            continue;
        };
        // Every choice starts at 0, and `largest` already holds that cost.
        let mut costliest = 0;
        for (value, _) in (0_u16..).zip(labels).skip(1) {
            workload.choices[index] = value;
            let cost = measure(workload, sampling);
            if cost > largest {
                largest = cost;
                costliest = value;
            }
        }
        workload.choices[index] = costliest;
    }
    largest
}

fn elapsed_ns(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos())
        .unwrap_or(u64::MAX)
        .max(1)
}

fn p99(times: &mut [u64]) -> u64 {
    if times.is_empty() {
        return 0;
    }
    // Nearest rank: ceil(0.99 * n), with a zero-based index.
    let index = times.len() - times.len() / 100 - 1;
    let (_, value, _) = times.select_nth_unstable(index);
    *value
}

fn signal(block: BlockFrames) -> Vec<f32> {
    (0..block.get())
        .map(|frame| {
            let phase = f32::from(frame);
            (phase * 0.37).sin() * 0.3 + (phase * 1.13).cos() * 0.2
        })
        .collect()
}

struct Audio {
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Audio {
    fn new(block: BlockFrames) -> Self {
        Self {
            left: vec![0.0; block.frames()],
            right: vec![0.0; block.frames()],
        }
    }

    fn refill(&mut self, signal: &[f32]) {
        self.left.copy_from_slice(black_box(signal));
        self.right.copy_from_slice(black_box(signal));
    }
}

struct FxWorkload {
    fx: Fx,
    width: Width,
    independent_bands: bool,
    /// The value of each choice parameter, by its place in the parameter
    /// list. Other entries are not used.
    choices: Vec<u16>,
    signal: Vec<f32>,
    audio: Audio,
}

impl FxWorkload {
    fn costliest(&mut self, sampling: Sampling) -> u64 {
        let cost = measure_fx(self, sampling);
        if self.fx.kind() != FxKind::GraphicEq {
            return cost;
        }
        // Equal gains share one amplitude calculation. A scene can
        // move every band independently, in any curve mode.
        self.independent_bands = true;
        self.choices.fill(0);
        cost.max(measure_fx(self, sampling))
    }

    /// Runs the kernel over 2.5 s of signal, longer than its longest delay
    /// line, before any block is timed. The first write to a page of new
    /// memory costs a page fault, which is not the cost of the kernel, and
    /// a long line would take such faults in more than 1% of the timed
    /// blocks.
    fn fill(&mut self, rate: SampleRate) {
        let frames = usize::try_from(rate.hz()).unwrap_or(usize::MAX) / 2 * 5;
        self.move_controls(false);
        for _ in 0..frames.div_ceil(self.signal.len()) {
            self.refill();
            self.run();
        }
    }
}

impl Workload for FxWorkload {
    fn move_controls(&mut self, alternate: bool) {
        for (param, &choice) in self.fx.kind().params().iter().zip(&self.choices) {
            let value = match param.kind {
                ParamKind::Choice(_) => f32::from(choice),
                ParamKind::Continuous if self.independent_bands && param.id.0 <= 31 => {
                    // Band IDs 1..=31 span 0.375 to 11.625 dB. Alternate
                    // boosts and cuts on adjacent bands and on each move.
                    let magnitude = f32::from(param.id.0) * 0.375;
                    if alternate == param.id.0.is_multiple_of(2) {
                        magnitude
                    } else {
                        -magnitude
                    }
                }
                ParamKind::Continuous if alternate && param.key != "mix_percent" => param.default,
                ParamKind::Continuous | ParamKind::Toggle => param.max,
            };
            self.fx.set_param(param.id, value);
        }
    }

    fn refill(&mut self) {
        self.audio.refill(&self.signal);
    }

    /// A kind that takes a key runs keyed from a stereo key, its costlier
    /// path: the multiband compressor then splits the key too.
    fn run(&mut self) {
        let mut channels = [
            self.audio.left.as_mut_slice(),
            self.audio.right.as_mut_slice(),
        ];
        let channels = black_box(&mut channels[..self.width.channels()]);
        if self.fx.kind().takes_key() {
            let key = [self.signal.as_slice(), self.signal.as_slice()];
            self.fx.process_keyed(channels, Some(black_box(&key)), None);
        } else {
            self.fx.process(channels);
        }
        black_box((
            &self.audio.left,
            &self.audio.right,
            self.fx.gain_reduction_db(),
        ));
    }
}

struct StripWorkload {
    width: Width,
    signal: Vec<f32>,
    audio: Audio,
    pre: Audio,
    post: Audio,
    /// The mute gain of each frame, for the sends before the mute.
    mute_gains: Vec<f32>,
    /// The trim gain, then the fader gain, of each frame.
    gains: Vec<f32>,
    /// The pan gains of each frame.
    pan_gains: Audio,
    trim: GainStage,
    mute: Mute,
    fader: GainStage,
    pan: Pan,
    delays: Vec<AlignmentDelay>,
    meters: [PeakMeter; 3],
}

impl StripWorkload {
    fn new(rate: SampleRate, block: BlockFrames, width: Width) -> Self {
        Self {
            width,
            signal: signal(block),
            audio: Audio::new(block),
            pre: Audio::new(block),
            post: Audio::new(block),
            mute_gains: vec![0.0; block.frames()],
            gains: vec![0.0; block.frames()],
            pan_gains: Audio::new(block),
            trim: GainStage::new(rate, -6.0),
            mute: Mute::new(rate),
            fader: GainStage::new(rate, -6.0),
            pan: Pan::new(rate),
            delays: delays(rate, width.channels(), MAX_ALIGNMENT_MS),
            meters: [
                PeakMeter::new(width),
                PeakMeter::new(width),
                PeakMeter::new(Width::Stereo),
            ],
        }
    }
}

impl Workload for StripWorkload {
    fn move_controls(&mut self, alternate: bool) {
        self.trim.set_gain_db(if alternate { -12.0 } else { -6.0 });
        self.fader.set_gain_db(if alternate { -12.0 } else { -6.0 });
        self.mute.set_muted(alternate);
        self.pan.set_position(if alternate { -0.5 } else { 0.5 });
        for delay in &mut self.delays {
            delay.set_delay_samples(if alternate {
                1
            } else {
                delay.max_delay_samples()
            });
        }
    }

    fn refill(&mut self) {
        self.audio.refill(&self.signal);
    }

    /// The stages of a strip task, each as its own pass over the block, as
    /// the plan runs them: the gains of a moving stage for every frame, then
    /// the samples.
    fn run(&mut self) {
        let channels = self.width.channels();
        self.meters[0]
            .accumulate(&[self.audio.left.as_slice(), self.audio.right.as_slice()][..channels]);
        self.trim.next_gains(&mut self.gains);
        let sides = [&mut self.audio.left, &mut self.audio.right];
        for (delay, side) in self.delays.iter_mut().zip(sides) {
            apply(side, &self.gains);
            Polarity::Inverted.process(side);
            delay.process(side);
        }
        self.pre.left.copy_from_slice(&self.audio.left);
        self.pre.right.copy_from_slice(&self.audio.right);
        self.meters[1]
            .accumulate(&[self.pre.left.as_slice(), self.pre.right.as_slice()][..channels]);
        self.mute.next_gains(&mut self.mute_gains);
        self.fader.next_gains(&mut self.gains);
        let sides = [&mut self.audio.left, &mut self.audio.right];
        for side in sides.into_iter().take(channels) {
            apply(side, &self.mute_gains);
            apply(side, &self.gains);
        }
        (self.pan).next_gains_block(
            self.width,
            &mut self.pan_gains.left,
            &mut self.pan_gains.right,
        );
        // A mono strip pans its one side to both outputs.
        let right = if self.width == Width::Mono {
            &self.audio.left
        } else {
            &self.audio.right
        };
        let panned = [
            (&self.audio.left, &mut self.post.left, &self.pan_gains.left),
            (right, &mut self.post.right, &self.pan_gains.right),
        ];
        for (side, post, gains) in panned {
            for ((post, sample), gain) in post.iter_mut().zip(side).zip(gains) {
                *post = flush_subnormal(sample * gain);
            }
        }
        self.meters[2].accumulate(&[&self.post.left, &self.post.right]);
        for meter in &mut self.meters {
            black_box(meter.read_and_reset());
        }
        black_box((
            &self.pre.left,
            &self.pre.right,
            &self.post.left,
            &self.post.right,
            &self.mute_gains,
        ));
    }
}

/// `channels` delays with a ring for `max_ms`. Each has run over its whole
/// ring once: the first write to a page of new memory costs a page fault,
/// which is not the cost of the delay, and with a long ring those faults
/// would be more than 1% of the timed blocks.
fn delays(rate: SampleRate, channels: usize, max_ms: f32) -> Vec<AlignmentDelay> {
    (0..channels)
        .map(|_| {
            let mut delay = AlignmentDelay::new(rate, max_ms);
            let mut silence = [0.0; 1024];
            for _ in 0..=delay.max_delay_samples() / silence.len() {
                delay.process(black_box(&mut silence));
            }
            delay
        })
        .collect()
}

/// `F(x * g)` on each sample, with the gain of its frame.
fn apply(samples: &mut [f32], gains: &[f32]) {
    for (sample, gain) in samples.iter_mut().zip(gains) {
        *sample = flush_subnormal(*sample * gain);
    }
}

/// A bus's trim, polarity and delay, with the 680 ms ring of a bus.
struct BusInputWorkload {
    signal: Vec<f32>,
    audio: Audio,
    /// The trim gain of each frame.
    gains: Vec<f32>,
    trim: GainStage,
    delays: Vec<AlignmentDelay>,
}

impl BusInputWorkload {
    fn new(rate: SampleRate, block: BlockFrames, width: Width) -> Self {
        Self {
            signal: signal(block),
            audio: Audio::new(block),
            gains: vec![0.0; block.frames()],
            trim: GainStage::new(rate, -6.0),
            delays: delays(rate, width.channels(), MAX_BUS_DELAY_MS),
        }
    }
}

impl Workload for BusInputWorkload {
    fn move_controls(&mut self, alternate: bool) {
        self.trim.set_gain_db(if alternate { -12.0 } else { -6.0 });
        for delay in &mut self.delays {
            delay.set_delay_samples(if alternate {
                1
            } else {
                delay.max_delay_samples()
            });
        }
    }

    fn refill(&mut self) {
        self.audio.refill(&self.signal);
    }

    fn run(&mut self) {
        self.trim.next_gains(&mut self.gains);
        let mut sides = [
            self.audio.left.as_mut_slice(),
            self.audio.right.as_mut_slice(),
        ];
        for (delay, side) in self.delays.iter_mut().zip(&mut sides) {
            apply(side, &self.gains);
            Polarity::Inverted.process(side);
            delay.process(side);
        }
        black_box((&self.audio.left, &self.audio.right));
    }
}

/// The stereo mode and width of a stereo channel. A move changes the mode (a
/// crossfade between two pairs) and ramps the width, to or from M/S at half
/// width.
struct StereoImageWorkload {
    signal: Vec<f32>,
    audio: Audio,
    image: StereoImage,
}

impl StereoImageWorkload {
    fn new(rate: SampleRate, block: BlockFrames) -> Self {
        let mut image = StereoImage::new(rate);
        image.set_mode(StereoMode::MidSide);
        image.set_width(0.5);
        image.reset();
        Self {
            signal: signal(block),
            audio: Audio::new(block),
            image,
        }
    }
}

impl Workload for StereoImageWorkload {
    fn move_controls(&mut self, alternate: bool) {
        self.image.set_mode(if alternate {
            StereoMode::Mono
        } else {
            StereoMode::MidSide
        });
        self.image.set_width(if alternate { 0.0 } else { 0.5 });
    }

    fn refill(&mut self) {
        self.audio.refill(&self.signal);
    }

    fn run(&mut self) {
        self.image
            .process(&mut self.audio.left, &mut self.audio.right);
        black_box((&self.audio.left, &self.audio.right));
    }
}

/// The preamp model of a channel in one model (its code), driven hard
/// with both valve stages on. A move ramps drive and output.
struct PreampWorkload {
    width: Width,
    signal: Vec<f32>,
    audio: Audio,
    preamp: PreampModel,
}

impl PreampWorkload {
    fn new(rate: SampleRate, block: BlockFrames, width: Width, model: f32) -> Self {
        let mut preamp = PreampModel::new(rate, width.channels());
        for (id, value) in [(1, model), (3, 24.0), (5, 2.0), (7, 1.0)] {
            preamp.set_param(id, value);
        }
        preamp.reset();
        Self {
            width,
            signal: signal(block),
            audio: Audio::new(block),
            preamp,
        }
    }
}

impl PreampWorkload {
    /// The cost of the costliest model at `width`, in ns.
    fn costliest(rate: SampleRate, block: BlockFrames, width: Width, sampling: Sampling) -> u64 {
        [1.0, 2.0, 3.0]
            .map(|model| measure(&mut Self::new(rate, block, width, model), sampling))
            .into_iter()
            .max()
            .unwrap_or(0)
    }
}

impl Workload for PreampWorkload {
    fn move_controls(&mut self, alternate: bool) {
        self.preamp.set_param(3, if alternate { 6.0 } else { 24.0 });
        self.preamp
            .set_param(10, if alternate { -6.0 } else { 0.0 });
    }

    fn refill(&mut self) {
        self.audio.refill(&self.signal);
    }

    fn run(&mut self) {
        match self.width {
            Width::Mono => self.preamp.process_mono(&mut self.audio.left),
            Width::Stereo => self
                .preamp
                .process_stereo(&mut self.audio.left, &mut self.audio.right),
        }
        black_box((&self.audio.left, &self.audio.right));
    }
}

/// What a [`SourceWorkload`] does with its delayed and gated source.
#[derive(Clone, Copy)]
enum Mix {
    /// A send into a stereo bus: its gain and its pan or balance.
    Send,
    /// A sum with fixed gains: a cue or an output source.
    Sum,
    /// A send into a mono bus: its gain, and the fold of a stereo source.
    Mono,
}

struct SourceWorkload {
    width: Width,
    mix: Mix,
    signal: Vec<f32>,
    audio: Audio,
    output: Audio,
    delays: Vec<AlignmentDelay>,
    send: Send,
    mute: Mute,
    /// The gate gain of each frame.
    gate: Vec<f32>,
    /// The sending strip's mute gain of each frame: a pre-fader tap takes it.
    strip_mute: Vec<f32>,
}

impl SourceWorkload {
    fn new(rate: SampleRate, block: BlockFrames, width: Width, mix: Mix) -> Self {
        Self {
            width,
            mix,
            signal: signal(block),
            audio: Audio::new(block),
            output: Audio::new(block),
            delays: delays(rate, width.channels(), COMPENSATION_STAGE_MS),
            send: Send::new(rate),
            mute: Mute::new(rate),
            gate: vec![0.0; block.frames()],
            strip_mute: (0..block.frames())
                .map(|frame| 1.0 / (1.0 + f32::from(u16::try_from(frame).unwrap_or(u16::MAX))))
                .collect(),
        }
    }
}

impl Workload for SourceWorkload {
    fn move_controls(&mut self, alternate: bool) {
        self.mute.set_muted(alternate);
        self.send
            .gain
            .set_gain_db(if alternate { -12.0 } else { -6.0 });
        self.send
            .pan
            .set_position(if alternate { -0.5 } else { 0.5 });
        for delay in &mut self.delays {
            delay.set_delay_samples(if alternate {
                1
            } else {
                delay.max_delay_samples()
            });
        }
    }

    fn refill(&mut self) {
        self.audio.refill(&self.signal);
        self.output.left.fill(0.0);
        self.output.right.fill(0.0);
    }

    fn run(&mut self) {
        let mut sides = [
            self.audio.left.as_mut_slice(),
            self.audio.right.as_mut_slice(),
        ];
        for (delay, side) in self.delays.iter_mut().zip(&mut sides) {
            // The worst case: a pre-fader tap during a strip mute ramp.
            apply(side, &self.strip_mute);
            delay.process(side);
        }
        // The send gate is stereo-linked, also when scratch holds mono.
        self.mute.next_gains(&mut self.gate);
        for side in &mut sides {
            apply(side, &self.gate);
        }
        match (self.mix, self.width) {
            (Mix::Send, Width::Mono) => self.send.add_mono(
                &self.audio.left,
                &mut self.output.left,
                &mut self.output.right,
            ),
            (Mix::Send, Width::Stereo) => self.send.add_stereo(
                &self.audio.left,
                &self.audio.right,
                &mut self.output.left,
                &mut self.output.right,
            ),
            (Mix::Mono, Width::Mono) => {
                (self.send.gain).add(&self.audio.left, &mut self.output.left);
            }
            (Mix::Mono, Width::Stereo) => {
                sum_into(&self.audio.right, 1.0, &mut self.audio.left);
                self.send.gain.process(&mut self.audio.left);
                sum_into(&self.audio.left, 0.5, &mut self.output.left);
            }
            (Mix::Sum, Width::Mono) => {
                sum_into(
                    &self.audio.left,
                    std::f32::consts::FRAC_1_SQRT_2,
                    &mut self.output.left,
                );
                sum_into(
                    &self.audio.left,
                    std::f32::consts::FRAC_1_SQRT_2,
                    &mut self.output.right,
                );
            }
            (Mix::Sum, Width::Stereo) => {
                sum_into(&self.audio.left, 1.0, &mut self.output.left);
                sum_into(&self.audio.right, 1.0, &mut self.output.right);
            }
        }
        black_box((&self.output.left, &self.output.right));
    }
}

/// One kind of the generator, on. A move steps the level and the frequency.
struct GeneratorWorkload {
    generator: Generator,
    output: Vec<f32>,
}

impl GeneratorWorkload {
    fn new(rate: SampleRate, block: BlockFrames, kind: GeneratorKind) -> Self {
        let mut generator = Generator::new(rate);
        generator.set_kind(kind);
        generator.set_on(true);
        generator.reset();
        Self {
            generator,
            output: vec![0.0; block.frames()],
        }
    }
}

impl Workload for GeneratorWorkload {
    fn move_controls(&mut self, alternate: bool) {
        self.generator.set_level_db(if alternate {
            MIN_LEVEL_DB
        } else {
            MAX_LEVEL_DB
        });
        self.generator
            .set_frequency(if alternate { 100.0 } else { 10_000.0 });
    }

    fn refill(&mut self) {}

    fn run(&mut self) {
        black_box(self.generator.render(&mut self.output));
        black_box(&self.output);
    }
}

/// Talkback: the input copied through the level and on stages. A move ramps
/// both.
struct TalkbackWorkload {
    signal: Vec<f32>,
    output: Vec<f32>,
    level: GainStage,
    on: Mute,
}

impl TalkbackWorkload {
    fn new(rate: SampleRate, block: BlockFrames) -> Self {
        Self {
            signal: signal(block),
            output: vec![0.0; block.frames()],
            level: GainStage::new(rate, 0.0),
            on: Mute::new(rate),
        }
    }
}

impl Workload for TalkbackWorkload {
    fn move_controls(&mut self, alternate: bool) {
        self.level.set_gain_db(if alternate { -12.0 } else { 0.0 });
        self.on.set_muted(alternate);
    }

    fn refill(&mut self) {}

    fn run(&mut self) {
        self.output.copy_from_slice(black_box(&self.signal));
        self.level.process(&mut self.output);
        self.on.process(&mut self.output);
        black_box(&self.output);
    }
}

/// One member of a two-member automix group in `mode`: its detector, the
/// group's pass over both members and its gain. The other member's
/// detector runs outside the timed call. A move changes the weight, the
/// chair and the participation.
struct AutomixWorkload {
    width: Width,
    signal: Vec<f32>,
    audio: Audio,
    members: [Member; 2],
    group: Group,
}

impl AutomixWorkload {
    fn new(rate: SampleRate, block: BlockFrames, width: Width, mode: Mode) -> Self {
        Self {
            width,
            signal: signal(block),
            audio: Audio::new(block),
            members: [Member::new(rate, 0.0, true), Member::new(rate, 0.0, true)],
            group: Group::new(rate, mode),
        }
    }
}

impl Workload for AutomixWorkload {
    fn move_controls(&mut self, alternate: bool) {
        let [member, other] = &mut self.members;
        member.set_weight_db(if alternate { 6.0 } else { 0.0 });
        member.set_active(!alternate);
        other.set_chair(alternate);
    }

    fn refill(&mut self) {
        self.audio.refill(&self.signal);
        self.members[1].detect(&[&self.signal], self.signal.len());
    }

    fn run(&mut self) {
        let frames = self.signal.len();
        let sides = [self.audio.left.as_slice(), self.audio.right.as_slice()];
        self.members[0].detect(black_box(&sides[..self.width.channels()]), frames);
        self.group.mix(&mut self.members, frames);
        let mut sides = [
            self.audio.left.as_mut_slice(),
            self.audio.right.as_mut_slice(),
        ];
        self.members[0].apply(&mut sides[..self.width.channels()], frames);
        black_box((&self.audio.left, &self.audio.right));
    }
}

struct IoWorkload {
    signal: Vec<f32>,
    output: Vec<f32>,
}

impl Workload for IoWorkload {
    fn move_controls(&mut self, _alternate: bool) {}

    fn refill(&mut self) {}

    fn run(&mut self) {
        self.output.copy_from_slice(black_box(&self.signal));
        black_box(&self.output);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Mutex;
    use std::thread::ThreadId;

    use lambda_protocol::BudgetBasis;

    use super::*;

    #[test]
    fn p99_uses_nearest_rank_without_rounding_down() {
        let mut times: Vec<_> = (1..=100).rev().collect();
        assert_eq!(p99(&mut times), 99);
        let mut times: Vec<_> = (1..=101).rev().collect();
        assert_eq!(p99(&mut times), 100);
        assert_eq!(p99(&mut [17]), 17);
    }

    /// The price of an op holds in its costliest block, wherever the ramp
    /// has it, and a rare late block of any phase is in it.
    #[test]
    fn the_price_is_that_of_the_costliest_phase_with_the_late_blocks() {
        let mut phases = vec![vec![10; 50], vec![30; 50], vec![20; 50]];
        assert_eq!(price(&mut phases), 30);
        phases[2][..2].fill(27);
        assert_eq!(price(&mut phases), 37);
    }

    /// The wake that admission adds to each block is the time until the last
    /// helper has come. So the program that measures it must not finish
    /// before every worker has run a task of every layer, on a pool that
    /// waits only for tasks too.
    #[test]
    fn every_worker_joins_every_measured_layer() {
        struct Seen {
            join: JoinProgram,
            threads: [Mutex<HashSet<ThreadId>>; 2],
        }
        impl Program for Seen {
            fn layers(&self) -> &[usize] {
                self.join.layers()
            }
            fn workers(&self) -> usize {
                self.join.workers()
            }
            fn run(&self, task: Task) {
                (self.threads[task.layer].lock().unwrap()).insert(thread::current().id());
                self.join.run(task);
            }
        }
        let config = PoolConfig {
            workers: NonZeroU16::new(3).unwrap(),
            realtime: None,
        };
        let seen = Arc::new(Seen {
            join: JoinProgram::new(3, 2),
            threads: Default::default(),
        });
        let mut pool = Pool::start(config, (), Arc::clone(&seen)).unwrap();
        for _ in 0..20 {
            pool.run_block();
            for threads in &seen.threads {
                assert_eq!(std::mem::take(&mut *threads.lock().unwrap()).len(), 3);
            }
        }
    }

    #[test]
    fn fast_calibration_runs_all_real_operations_and_round_trips() {
        #[derive(minicbor::Decode)]
        #[cbor(map)]
        struct StoredOps {
            #[n(5)]
            ops: Vec<(u8, u8, u16, u64)>,
        }

        let block = BlockFrames::new(16).unwrap();
        let config = PoolConfig {
            workers: NonZeroU16::new(2).unwrap(),
            realtime: None,
        };
        let model = measure_table(SampleRate::Hz48000, block, config, 1, 32, 4).unwrap();
        assert_eq!(model.basis(), BudgetBasis::Measured);
        for width in Width::ALL {
            assert!(model.op_ns(Op::Strip(width)) > 0);
            assert!(model.op_ns(Op::BusInput(width)) > 0);
            assert!(model.op_ns(Op::Source(width)) > 0);
            assert!(model.op_ns(Op::MonoSource(width)) > 0);
            assert!(model.op_ns(Op::Automix(width)) > 0);
            assert!(model.op_ns(Op::PreampModel(width)) > 0);
            for kind in FxKind::KERNELS {
                assert!(model.op_ns(Op::Fx(kind, width)) > 0);
            }
        }
        assert!(model.op_ns(Op::StereoImage) > 0);
        assert!(model.op_ns(Op::IoChannel) > 0);
        assert!(model.op_ns(Op::Generator) > 0);
        assert!(model.op_ns(Op::Talkback) > 0);
        assert_eq!(model.barrier_ns(1), 0);
        assert!(model.barrier_ns(2) > 0);
        assert!(model.wake_ns(2) > 0);
        assert!(model.records_ns(1, 1) > 0);
        assert!(model.records_ns(1, 2) > 0);
        // Positive fallback costs must not hide a missing measurement.
        let bytes = model.encode();
        let stored: StoredOps = minicbor::decode(&bytes).unwrap();
        assert_eq!(
            stored.ops.len(),
            Width::ALL.len() * (FxKind::KERNELS.len() + 6) + 4
        );
        assert_eq!(CostModel::decode(&bytes).unwrap(), model);
    }
}
