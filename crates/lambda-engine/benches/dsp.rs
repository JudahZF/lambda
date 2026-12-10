//! DSP benchmarks and the bit-exactness fingerprint.
//!
//! ```sh
//! nix develop -c cargo bench -p lambda-engine --bench dsp -- kernels      # every kernel
//! nix develop -c cargo bench -p lambda-engine --bench dsp -- kernels EQ   # kernels by name
//! nix develop -c cargo bench -p lambda-engine --bench dsp -- show         # a large show
//! nix develop -c cargo bench -p lambda-engine --bench dsp -- calibrate    # admission costs
//! nix develop -c cargo bench -p lambda-engine --bench dsp -- fingerprint  # output hashes
//! ```
//!
//! Each line is tab-separated, so two runs compare with `diff` or `paste`.
//!
//! - `kernels` and `show` print medians: they measure the code, not the
//!   scheduler. Pin the run to a core (`taskset -c 2`) for stable numbers.
//!   `kernels` runs each kernel settled (`Default`, `Working`) and in the
//!   two states that admission prices (`Moving`, `Restarted`).
//! - `calibrate` prints the p99 table that admission uses on this machine.
//! - `fingerprint` hashes every output bit of every kernel, and of the
//!   show, over seeded random parameters, parameter moves, block sizes and
//!   signals. An optimisation that must not change the audio prints the
//!   same lines before and after. The hashes hold for one machine and libm
//!   only: do not store them.

#![allow(clippy::disallowed_macros, reason = "a benchmark prints its results")]

use std::hint::black_box;
use std::num::NonZeroU16;
use std::time::Instant;

use lambda_dsp::preamp_model::{self, PreampModel};
use lambda_dsp::{Fx, FxKind, KernelConfig, MAX_BLOCK_FRAMES, ParamDesc, ParamKind, SampleRate};
use lambda_dsp::{MAX_METERS, Taper, Width};
use lambda_engine::FxKinds;
use lambda_engine::cost::{BudgetPercent, CostModel, Op, Policy, WorkerChoice, admit, calibrate};
use lambda_engine::exec::PoolConfig;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Layout, PlanConfig};
use lambda_model::{
    Bus, BusId, BusParam, BusPreset, BusProfile, BusSend, Channel, ChannelId, ChannelParam,
    ChannelTemplate, ClockSource, Edit, FxId, FxInstance, InputPatch, InsertSlot, IoChannel,
    OutputPatch, OutputSource, ParamRef, ParamSet, ParamValue, ParamValues, SendParam, Show,
    ShowId, SourceSide, Strip, StripRef, Tap, TemplateFx, TemplateId,
};
use lambda_protocol::{Request, Response};

const RATE: SampleRate = SampleRate::Hz48000;
const FRAMES: usize = 64;
const WARMUP_BLOCKS: usize = 512;
const TIMED_BLOCKS: usize = 4_096;
/// The stimulus repeats after this many blocks.
const SIGNAL_BLOCKS: usize = 64;

fn main() {
    let mut arguments = std::env::args()
        .skip(1)
        .filter(|argument| !argument.starts_with('-'));
    let mode = arguments.next();
    let names: Vec<String> = arguments.collect();
    match mode.as_deref() {
        Some("kernels") => kernels(&names),
        Some("show") => show(),
        Some("calibrate") => admission(),
        Some("fingerprint") => fingerprint(&names),
        None => {
            kernels(&names);
            show();
        }
        Some(other) => {
            eprintln!("unknown mode {other}: use kernels, show, calibrate or fingerprint");
            std::process::exit(2);
        }
    }
}

/// True if `names` asks for `name`: every name with no names, else a name
/// that contains one of them, whatever the case.
fn wanted(name: &str, names: &[String]) -> bool {
    let name = name.to_lowercase();
    names.is_empty() || names.iter().any(|n| name.contains(&n.to_lowercase()))
}

/// xorshift32: the seeded source of every random choice here.
struct Random(u32);

impl Random {
    fn new(seed: u32) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    /// A value in `0.0..1.0`.
    fn unit(&mut self) -> f32 {
        f32::from(u16::try_from(self.next() >> 16).unwrap_or(0)) / 65_536.0
    }

    /// A value in `0..count`; 0 for a count of 0.
    fn below(&mut self, count: usize) -> usize {
        usize::try_from(self.next()).unwrap_or(0) % count.max(1)
    }

    /// A value in `-1.0..1.0`.
    fn bipolar(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
}

/// Programme-like noise at about −18 dBFS RMS with peaks near −6 dBFS: a
/// low-passed xorshift under a slow swell, so dynamics kernels cross their
/// thresholds and filters see every frequency.
fn stimulus(seed: u32, frames: usize) -> Vec<f32> {
    let mut random = Random::new(seed);
    let mut low = 0.0_f32;
    (0..frames)
        .map(|frame| {
            let white = random.bipolar();
            low += 0.2 * (white - low);
            let phase = f32::from(u16::try_from(frame % 9_600).unwrap_or(0)) / 9_600.0;
            let swell = 0.6 + 0.4 * (phase * std::f32::consts::TAU).sin();
            (0.35 * white + 0.9 * low) * 0.4 * swell
        })
        .collect()
}

fn median(times: &mut [u64]) -> u64 {
    times.sort_unstable();
    times[times.len() / 2]
}

fn elapsed_ns(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// Settings that make a kernel work: a dynamics kind below its threshold
/// does less than one that acts. A key that a kind does not have is
/// ignored.
const WORKING: &[(&str, f32)] = &[
    ("threshold_db", -30.0),
    ("upper_threshold_db", -24.0),
    ("lower_threshold_db", -40.0),
    ("drive_db", 12.0),
    ("band1_gain_db", 4.0),
    ("band2_gain_db", -3.0),
    ("band3_gain_db", 2.5),
    ("band4_gain_db", -2.0),
    ("band5_gain_db", 1.5),
    ("band6_gain_db", -4.0),
    ("band7_gain_db", 3.0),
    ("band8_gain_db", -1.5),
    ("gain_db", 3.0),
    ("mix_percent", 50.0),
    ("feedback_percent", 40.0),
];

/// The [`WORKING`] value of `param`, in its range. Every band of a graphic
/// EQ (`gain_<band>_db`) gets a gain, alternately up and down.
fn working_value(param: &ParamDesc) -> Option<f32> {
    let graphic = (param.key.starts_with("gain_") && param.key != "gain_db").then(|| {
        if param.id.0.is_multiple_of(2) {
            3.0
        } else {
            -2.0
        }
    });
    WORKING
        .iter()
        .find(|(name, _)| *name == param.key)
        .map(|&(_, value)| value)
        .or(graphic)
        .map(|value| value.clamp(param.min, param.max))
}

/// How a kernel's parameters stand in a timed run.
#[derive(Clone, Copy, Debug)]
enum Scenario {
    /// The catalogue defaults, settled.
    Default,
    /// The [`WORKING`] values, settled: the load of a show in use.
    Working,
    /// Every continuous parameter but the mix alternates between its
    /// default and its maximum on each block, as the calibration moves
    /// them: the costliest block that admission must cover.
    Moving,
    /// Every parameter is set to its maximum (a choice to its first value)
    /// again on each block, as the calibration's settled pass sets them. A
    /// set restarts a kernel's ramps, also to an equal value, so this is a
    /// ramp that goes nowhere. Admission takes the larger of this and
    /// [`Scenario::Moving`], over every choice.
    Restarted,
}

impl Scenario {
    const ALL: [Self; 4] = [Self::Default, Self::Working, Self::Moving, Self::Restarted];

    /// Sets the parameters of block `block`. A settled scenario sets them
    /// before the first block only: a set restarts a kernel's ramp, also to
    /// an equal value, and the engine sends only changed values.
    fn prepare(self, fx: &mut Fx, block: usize) {
        for param in fx.kind().params() {
            let value = match self {
                Self::Default => None,
                Self::Working => working_value(param).filter(|_| block == 0),
                Self::Moving => (param.kind == ParamKind::Continuous && param.key != "mix_percent")
                    .then(|| {
                        if block.is_multiple_of(2) {
                            param.default
                        } else {
                            param.max
                        }
                    }),
                Self::Restarted => Some(match param.kind {
                    ParamKind::Choice(_) => 0.0,
                    ParamKind::Continuous | ParamKind::Toggle => param.max,
                }),
            };
            if let Some(value) = value {
                fx.set_param(param.id, value);
            }
        }
    }
}

/// Every kernel at both widths and in every [`Scenario`]: the median time
/// of one block of [`FRAMES`] frames at 48 kHz.
fn kernels(names: &[String]) {
    println!("kernel\twidth\tscenario\tmedian_ns\tns_per_frame");
    let left = stimulus(0x9e37_79b9, FRAMES * SIGNAL_BLOCKS);
    let right = stimulus(0x7f4a_7c15, FRAMES * SIGNAL_BLOCKS);
    for kind in FxKind::KERNELS
        .into_iter()
        .filter(|k| wanted(k.name(), names))
    {
        for width in Width::ALL {
            for scenario in Scenario::ALL {
                let config = KernelConfig::new(RATE, width, FRAMES).expect("a valid block");
                let mut fx = Fx::new(kind, &config).expect("a kernel kind");
                let mut audio = [vec![0.0_f32; FRAMES], vec![0.0_f32; FRAMES]];
                let mut times = vec![0_u64; TIMED_BLOCKS];
                for block in 0..WARMUP_BLOCKS + TIMED_BLOCKS {
                    let at = (block % SIGNAL_BLOCKS) * FRAMES;
                    audio[0].copy_from_slice(&left[at..at + FRAMES]);
                    audio[1].copy_from_slice(&right[at..at + FRAMES]);
                    scenario.prepare(&mut fx, block);
                    let [first, second] = &mut audio;
                    let mut channels = [first.as_mut_slice(), second.as_mut_slice()];
                    let channels = black_box(&mut channels[..width.channels()]);
                    let start = Instant::now();
                    fx.process(channels);
                    let time = elapsed_ns(start);
                    black_box(&audio);
                    if let Some(slot) = block.checked_sub(WARMUP_BLOCKS) {
                        times[slot] = time;
                    }
                }
                let median = median(&mut times);
                #[allow(clippy::cast_precision_loss, reason = "a printed ratio")]
                let per_frame = median as f64 / FRAMES as f64;
                println!(
                    "{}\t{width:?}\t{scenario:?}\t{median}\t{per_frame:.2}",
                    kind.name()
                );
            }
        }
    }
    if wanted(PREAMP, names) {
        preamp_times(&left, &right);
    }
}

/// The name of the preamp model stage of a channel in the output. It is
/// not an FX kind.
const PREAMP: &str = "Preamp model";

/// The preamp model at both widths, each model driven hard, as the
/// calibration sets it: the median time of one block.
fn preamp_times(left: &[f32], right: &[f32]) {
    for width in Width::ALL {
        for (model, label) in [(1.0, "Model1"), (2.0, "Model2"), (3.0, "Model3")] {
            let mut preamp = PreampModel::new(RATE, width.channels());
            for (id, value) in [(1, model), (3, 24.0), (5, 2.0), (7, 1.0)] {
                preamp.set_param(id, value);
            }
            preamp.reset();
            let mut audio = [vec![0.0_f32; FRAMES], vec![0.0_f32; FRAMES]];
            let mut times = vec![0_u64; TIMED_BLOCKS];
            for block in 0..WARMUP_BLOCKS + TIMED_BLOCKS {
                let at = (block % SIGNAL_BLOCKS) * FRAMES;
                audio[0].copy_from_slice(&left[at..at + FRAMES]);
                audio[1].copy_from_slice(&right[at..at + FRAMES]);
                let [first, second] = black_box(&mut audio);
                let start = Instant::now();
                match width {
                    Width::Mono => preamp.process_mono(first),
                    Width::Stereo => preamp.process_stereo(first, second),
                }
                let time = elapsed_ns(start);
                black_box(&audio);
                if let Some(slot) = block.checked_sub(WARMUP_BLOCKS) {
                    times[slot] = time;
                }
            }
            let median = median(&mut times);
            #[allow(clippy::cast_precision_loss, reason = "a printed ratio")]
            let per_frame = median as f64 / FRAMES as f64;
            println!("{PREAMP}\t{width:?}\t{label}\t{median}\t{per_frame:.2}");
        }
    }
}

const MONO_CHANNELS: u16 = 44;
const STEREO_CHANNELS: u16 = 8;
const AUXES: u16 = 8;

fn working_params(kind: FxKind) -> ParamValues {
    ParamValues(
        kind.params()
            .iter()
            .filter_map(|param| working_value(param).map(|value| (param.id, value)))
            .collect(),
    )
}

/// A bus with the largest fan-in.
fn bus(preset: BusPreset, width: Width) -> Bus {
    Bus::new(BusId::generate(), preset, width, BusProfile::In64)
}

/// The inserts of a festival channel: a filter, a gate, a 4-band EQ and a
/// compressor at their [`WORKING`] values, or none.
fn channel_template(inserts: bool) -> ChannelTemplate {
    let kinds = [FxKind::HpLp, FxKind::Gate, FxKind::Eq4, FxKind::Compressor];
    ChannelTemplate {
        id: TemplateId::generate(),
        name: "Working".into(),
        inserts: (kinds.iter().filter(|_| inserts))
            .map(|&kind| {
                Some(TemplateFx {
                    kind,
                    params: working_params(kind),
                    bypass: false,
                    disabled: false,
                    uncompensated: false,
                })
            })
            .collect(),
    }
}

fn bus_fx(bus: BusId, index: u8, kind: FxKind) -> Edit {
    let mut fx = FxInstance::new(FxId::generate(), kind, Width::Stereo);
    fx.params = working_params(kind);
    if let Some(mix) = kind.params().iter().find(|p| p.key == "mix_percent")
        && matches!(kind, FxKind::Reverb | FxKind::Delay)
    {
        fx.params.0.insert(mix.id, 100.0);
    }
    Edit::CreateFx {
        fx,
        slot: InsertSlot {
            strip: StripRef::Bus(bus),
            index,
        },
    }
}

/// A large live show: 44 mono and 8 stereo channels (a main bus takes 64
/// source channels), each with a post-fader send to the main bus and to a
/// reverb and a delay return, and a pre-fader send to each of 8 monitor
/// mixes. With `inserts`, each channel has a filter, a gate, a 4-band EQ
/// and a compressor that all act, and the main bus a graphic EQ and a
/// limiter; without, the show has only its two returns' effects, so its
/// time is that of the engine's own strips, sends, sums and meters.
fn festival(inserts: bool) -> (Show, IoChannels) {
    let mut show = Show::new(ShowId::generate(), "Festival", RATE, ClockSource::Tunnel);
    let mut edits = Vec::new();
    let main = bus(BusPreset::Main, Width::Stereo);
    let main_id = main.id;
    let to_main = BusSend::new(main_id, Tap::PostFader);
    let mut buses = vec![main];
    let mut sends = vec![to_main];
    let mut outputs = vec![OutputPatch {
        source: OutputSource::Bus(main_id),
        output: IoChannel(0),
        group: None,
    }];
    for index in 0..AUXES {
        let aux = bus(BusPreset::Aux, Width::Mono);
        sends.push(BusSend {
            level_db: -6.0,
            ..BusSend::new(aux.id, Tap::PreFader)
        });
        outputs.push(OutputPatch {
            source: OutputSource::Bus(aux.id),
            output: IoChannel(2 + index),
            group: None,
        });
        buses.push(aux);
    }
    let mut returns = Vec::new();
    for kind in [FxKind::Reverb, FxKind::Delay] {
        let mut fx_return = bus(BusPreset::FxReturn, Width::Stereo);
        fx_return.sends.push(to_main);
        sends.push(BusSend {
            level_db: -10.0,
            ..BusSend::new(fx_return.id, Tap::PostFader)
        });
        returns.push(bus_fx(fx_return.id, 0, kind));
        buses.push(fx_return);
    }
    edits.extend(
        (0_u32..)
            .zip(buses)
            .map(|(at, bus)| Edit::AddBus { bus, at }),
    );
    let template = channel_template(inserts);
    let mut input = 0_u16;
    for index in 0..MONO_CHANNELS + STEREO_CHANNELS {
        let width = if index < MONO_CHANNELS {
            Width::Mono
        } else {
            Width::Stereo
        };
        let mut channel = Channel::new(ChannelId::generate(), format!("Ch {}", index + 1), width);
        channel.fader_db = -3.0;
        channel.pan = f32::from(index % 9) * 20.0 - 80.0;
        channel.sends.clone_from(&sends);
        let patch = Edit::PatchInput(InputPatch {
            channel: channel.id,
            side: SourceSide::A,
            input: IoChannel(input),
        });
        input += u16::try_from(width.channels()).unwrap_or(1);
        let added = template
            .edits(channel, u32::from(index), FxId::generate)
            .expect("the template fits a channel");
        edits.extend(added);
        edits.push(patch);
    }
    edits.extend(returns);
    if inserts {
        edits.push(bus_fx(main_id, 0, FxKind::GraphicEq));
        edits.push(bus_fx(main_id, 1, FxKind::Limiter));
    }
    edits.extend(outputs.into_iter().map(Edit::PatchOutput));
    show.apply(&edits).expect("the benchmark show is valid");
    let io = IoChannels {
        inputs: input,
        outputs: 2 + AUXES,
    };
    (show, io)
}

/// One input plane per engine input, [`SIGNAL_BLOCKS`] blocks long.
fn show_inputs(io: IoChannels) -> Vec<Vec<f32>> {
    (0..io.inputs)
        .map(|input| {
            let seed = 0x9e37_79b9 ^ (u32::from(input) + 1).wrapping_mul(2_654_435_761);
            stimulus(seed, FRAMES * SIGNAL_BLOCKS)
        })
        .collect()
}

fn offline(show: &Show, io: IoChannels, workers: u16) -> Offline {
    let config = OfflineConfig {
        block: BlockFrames::new(u16::try_from(FRAMES).unwrap_or(64)).expect("a valid block"),
        io,
        workers: NonZeroU16::new(workers).expect("a worker"),
        fx: FxKinds::default(),
    };
    Offline::new(show.clone(), config).expect("the show starts")
}

/// The festival show with and without its inserts, rendered offline with 1
/// worker and with 6: the median time of one block, and how many times
/// faster than real time that is.
fn show() {
    println!("show\tworkers\tmedian_ns\ttimes_real_time");
    for (name, inserts) in [("festival", true), ("festival, no inserts", false)] {
        let (show, io) = festival(inserts);
        let inputs = show_inputs(io);
        for workers in [1_u16, 6] {
            let mut offline = offline(&show, io, workers);
            let mut output = vec![vec![0.0_f32; FRAMES]; usize::from(io.outputs)];
            let mut times = vec![0_u64; TIMED_BLOCKS];
            for block in 0..WARMUP_BLOCKS + TIMED_BLOCKS {
                let at = (block % SIGNAL_BLOCKS) * FRAMES;
                let input: Vec<&[f32]> =
                    inputs.iter().map(|plane| &plane[at..at + FRAMES]).collect();
                let mut slices: Vec<&mut [f32]> =
                    output.iter_mut().map(Vec::as_mut_slice).collect();
                let start = Instant::now();
                offline.render_block(&input, &mut slices);
                let time = elapsed_ns(start);
                black_box(&output);
                if let Some(slot) = block.checked_sub(WARMUP_BLOCKS) {
                    times[slot] = time;
                }
                drop(offline.take_messages());
            }
            let median = median(&mut times);
            let period_ns = FRAMES as u64 * 1_000_000_000 / u64::from(RATE.hz());
            #[allow(clippy::cast_precision_loss, reason = "a printed ratio")]
            let speed = period_ns as f64 / median as f64;
            println!("{name}\t{workers}\t{median}\t{speed:.1}");
        }
    }
}

/// The admission table of this machine at 48 kHz and [`FRAMES`] frames:
/// the p99 time of each op, as `calibrate` measures it.
fn admission() {
    let block = BlockFrames::new(u16::try_from(FRAMES).unwrap_or(64)).expect("a valid block");
    let pool = PoolConfig {
        workers: NonZeroU16::MIN,
        realtime: None,
    };
    let costs = calibrate(RATE, block, pool).expect("a pool of one worker starts");
    println!("op\twidth\tp99_ns");
    for width in Width::ALL {
        for (name, op) in [
            ("strip", Op::Strip(width)),
            ("bus input", Op::BusInput(width)),
            ("source", Op::Source(width)),
            ("mono source", Op::MonoSource(width)),
            ("automix", Op::Automix(width)),
            ("preamp model", Op::PreampModel(width)),
        ] {
            println!("{name}\t{width:?}\t{}", costs.op_ns(op));
        }
    }
    for (name, op) in [
        ("stereo image", Op::StereoImage),
        ("io channel", Op::IoChannel),
        ("generator", Op::Generator),
        ("talkback", Op::Talkback),
    ] {
        println!("{name}\t-\t{}", costs.op_ns(op));
    }
    for kind in FxKind::KERNELS {
        for width in Width::ALL {
            println!(
                "{}\t{width:?}\t{}",
                kind.name(),
                costs.op_ns(Op::Fx(kind, width))
            );
        }
    }
    admitted(&costs, block);
}

/// What admission makes of the festival show with the table `costs`: the
/// price of each kind of op, summed over the show, then the schedule bound
/// against the budget at each pool size. The bound, not the measured block
/// time, decides how large a show this machine runs.
fn admitted(costs: &CostModel, block: BlockFrames) {
    let (show, io) = festival(true);
    let plan = PlanConfig {
        rate: RATE,
        block,
        io,
    };
    let layout = Layout::new(&show, plan, FxKinds::default());
    let mut prices: Vec<(&str, u64)> = Vec::new();
    for count in layout.costs().iter().flatten().flat_map(|task| &task.ops) {
        let name = match count.op {
            Op::Strip(_) => "strips",
            Op::BusInput(_) => "bus inputs",
            Op::StereoImage => "stereo images",
            Op::Fx(..) => "fx",
            Op::Source(_) | Op::MonoSource(_) => "sources",
            Op::IoChannel => "io channels",
            Op::Generator | Op::Talkback => "signals",
            Op::Automix(_) => "automix",
            Op::PreampModel(_) => "preamp models",
            Op::Wide(..) => "surround",
        };
        let price = costs.op_ns(count.op) * u64::from(count.count);
        match prices.iter_mut().find(|(known, _)| *known == name) {
            Some((_, sum)) => *sum += price,
            None => prices.push((name, price)),
        }
    }
    println!("festival admission\tns");
    for (name, price) in prices {
        println!("{name}\t{price}");
    }
    for pool in [1_u16, 2, 4, 6] {
        let policy = Policy {
            pool: NonZeroU16::new(pool).expect("a worker"),
            workers: WorkerChoice::All,
            budget: BudgetPercent::DEFAULT,
        };
        match admit(&show, layout.costs(), costs, &plan, io, &policy, true) {
            Ok(admission) => println!(
                "bound, {pool} workers\t{}\tfits the budget of {}",
                admission.bound_ns, admission.budget_ns
            ),
            Err(reasons) => {
                for reason in reasons {
                    println!(
                        "bound, {pool} workers\t{}\tover the budget of {}",
                        reason.needed, reason.available
                    );
                }
            }
        }
    }
}

/// FNV-1a over 32-bit words.
struct Hash(u64);

impl Hash {
    const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn word(&mut self, word: u32) {
        for byte in word.to_le_bytes() {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn samples(&mut self, samples: &[f32]) {
        for sample in samples {
            self.word(sample.to_bits());
        }
    }
}

/// A random value of `param`: often an end of its range or its default,
/// else a point between, on its step grid if it has one.
fn random_value(param: &ParamDesc, random: &mut Random) -> f32 {
    match param.kind {
        ParamKind::Toggle => f32::from(u8::from(random.next() & 1 == 1)),
        ParamKind::Choice(labels) => {
            f32::from(u16::try_from(random.below(labels.len())).unwrap_or(0))
        }
        ParamKind::Continuous => {
            // A range that starts at "off" (−inf dB) is sampled over 60 dB.
            let low = if param.min.is_finite() {
                param.min
            } else {
                param.max - 60.0
            };
            let value = match random.below(10) {
                0 => return param.min,
                1 => return param.max,
                2 => return param.default,
                _ if param.taper == Taper::Log && low > 0.0 => {
                    low * (param.max / low).powf(random.unit())
                }
                _ => low + (param.max - low) * random.unit(),
            };
            let value = match param.step {
                Some(step) if step > 0.0 => low + ((value - low) / step).round() * step,
                _ => value,
            };
            value.clamp(low, param.max)
        }
    }
}

/// A signal of `frames` in sections of random length and kind: noise,
/// sines, silence, impulses, full scale, and levels at the subnormal flush
/// floor.
fn awkward_signal(random: &mut Random, frames: usize) -> Vec<f32> {
    let mut signal = Vec::with_capacity(frames);
    let mut low = 0.0_f32;
    while signal.len() < frames {
        let length = (1 + random.below(6_000)).min(frames - signal.len());
        let kind = random.below(9);
        let level = [1.0, 0.5, 0.1, 0.01, 1e-4][random.below(5)];
        let step = 0.001 + random.unit() * 2.0;
        for frame in 0..length {
            let white = random.bipolar();
            low += 0.15 * (white - low);
            #[allow(clippy::cast_precision_loss, reason = "a phase of a test signal")]
            let phase = frame as f32 * step;
            signal.push(match kind {
                0 | 1 => white * level,
                2 => low * level * 3.0,
                3 => phase.sin() * level,
                4 => 0.0,
                5 => f32::from(u8::from(frame == 0)) * level,
                6 => white.signum(),
                7 => white * 1e-19,
                _ => (phase.sin() * 0.7 + white * 0.3) * level,
            });
        }
    }
    signal
}

const FINGERPRINT_RUNS: u32 = 24;
const FINGERPRINT_FRAMES: usize = 72_000;

/// One seeded run of one kernel: random parameters, then blocks of random
/// lengths with parameter moves and resets between them, and for a keyed
/// kind sometimes an external key and a key listen. Returns the hash of
/// every output sample, listen sample, gain reduction and meter value.
fn fingerprint_run(kind: FxKind, rate: SampleRate, width: Width, run: u32) -> u64 {
    let seed = (u32::from(u16::from(kind)) * 0x0100_0193)
        ^ (rate.hz() << 4)
        ^ (u32::try_from(width.channels()).unwrap_or(1) << 28)
        ^ run.wrapping_mul(0x9e37_79b9);
    let mut random = Random::new(seed);
    let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("a valid block");
    let mut fx = Fx::new(kind, &config).expect("a kernel kind");
    let params = kind.params();
    // Run 0 keeps the defaults; the others start from random values.
    if run > 0 {
        for param in params {
            if random.below(3) > 0 {
                fx.set_param(param.id, random_value(param, &mut random));
            }
        }
        if random.below(2) == 0 {
            fx.reset();
        }
    }
    let mut planes: Vec<Vec<f32>> = (0..4)
        .map(|_| awkward_signal(&mut random, FINGERPRINT_FRAMES))
        .collect();
    let key_planes = planes.split_off(2);
    let mut listen = [
        vec![0.0_f32; MAX_BLOCK_FRAMES],
        vec![0.0_f32; MAX_BLOCK_FRAMES],
    ];
    // How often a block is followed by a parameter move: never, sometimes,
    // or always.
    let moves = [0, 12, 100][random.below(3)];
    let largest = [8, 64, 256, MAX_BLOCK_FRAMES][random.below(4)];
    let keyed = kind.takes_key() && random.below(2) == 0;
    let key_channels = 1 + random.below(2);
    let mut hash = Hash::new();
    let mut meters = [0.0_f32; MAX_METERS];
    let mut at = 0;
    while at < FINGERPRINT_FRAMES {
        let frames = (1 + random.below(largest)).min(FINGERPRINT_FRAMES - at);
        let [first, second] = planes.as_mut_slice() else {
            unreachable!("two audio planes")
        };
        let mut channels = [&mut first[at..at + frames], &mut second[at..at + frames]];
        let channels = &mut channels[..width.channels()];
        if keyed {
            let key = [
                &key_planes[0][at..at + frames],
                &key_planes[1][at..at + frames],
            ];
            let [listen_left, listen_right] = &mut listen;
            let mut heard = [&mut listen_left[..frames], &mut listen_right[..frames]];
            let listens = random.below(2) == 0;
            fx.process_keyed(
                channels,
                Some(&key[..key_channels]),
                listens.then_some(&mut heard[..]),
            );
            if listens {
                hash.samples(&listen[0][..frames]);
                hash.samples(&listen[1][..frames]);
            }
        } else {
            fx.process(channels);
        }
        for channel in channels.iter() {
            hash.samples(channel);
        }
        hash.word(fx.gain_reduction_db().to_bits());
        fx.meters(&mut meters);
        hash.samples(&meters);
        at += frames;
        if random.below(100) < moves {
            for _ in 0..=random.below(3) {
                let param = &params[random.below(params.len())];
                fx.set_param(param.id, random_value(param, &mut random));
            }
        }
        if random.below(400) == 0 {
            fx.reset();
        }
    }
    hash.0
}

/// One seeded run of the preamp model of a channel, as [`fingerprint_run`]:
/// random parameters, blocks of random lengths, moves and resets.
fn fingerprint_preamp(rate: SampleRate, width: Width, run: u32) -> u64 {
    let seed = 0x7065_616d
        ^ (rate.hz() << 4)
        ^ (u32::try_from(width.channels()).unwrap_or(1) << 28)
        ^ run.wrapping_mul(0x9e37_79b9);
    let mut random = Random::new(seed);
    let mut preamp = PreampModel::new(rate, width.channels());
    let params = &preamp_model::PARAMS;
    // The engine runs the stage only while its model is on: start there.
    preamp.set_param(1, f32::from(u8::try_from(1 + run % 3).unwrap_or(1)));
    for param in params.iter().skip(1) {
        if run > 0 && random.below(3) > 0 {
            preamp.set_param(param.id.0, random_value(param, &mut random));
        }
    }
    preamp.reset();
    let mut left = awkward_signal(&mut random, FINGERPRINT_FRAMES);
    let mut right = awkward_signal(&mut random, FINGERPRINT_FRAMES);
    let moves = [0, 12, 100][random.below(3)];
    let largest = [8, 64, 256, MAX_BLOCK_FRAMES][random.below(4)];
    let mut hash = Hash::new();
    let mut at = 0;
    while at < FINGERPRINT_FRAMES {
        let frames = (1 + random.below(largest)).min(FINGERPRINT_FRAMES - at);
        let (first, second) = (&mut left[at..at + frames], &mut right[at..at + frames]);
        match width {
            Width::Mono => preamp.process_mono(first),
            Width::Stereo => {
                preamp.process_stereo(first, second);
                hash.samples(second);
            }
        }
        hash.samples(first);
        at += frames;
        if random.below(100) < moves {
            let param = &params[random.below(params.len())];
            preamp.set_param(param.id.0, random_value(param, &mut random));
        }
        if random.below(400) == 0 {
            preamp.reset();
        }
    }
    hash.0
}

/// A random set of a fader, pan, mute or insert parameter of `channel`.
fn strip_move(show: &Show, channel: &Channel, random: &mut Random) -> (ParamRef, ParamValue) {
    match random.below(4) {
        0 => (
            ParamRef::Channel(channel.id, ChannelParam::Fader),
            ParamValue::Number(-30.0 + 36.0 * random.unit()),
        ),
        1 => (
            ParamRef::Channel(channel.id, ChannelParam::Pan),
            ParamValue::Number(random.bipolar() * 100.0),
        ),
        2 => (
            ParamRef::Channel(channel.id, ChannelParam::Mute),
            ParamValue::Switch(random.below(2) == 0),
        ),
        _ => {
            let id = channel.inserts()[random.below(4)].expect("an insert");
            let params = show.fx(id).expect("an instance").kind.params();
            let param = &params[random.below(params.len())];
            (
                ParamRef::Fx(id, param.id),
                ParamValue::Number(random_value(param, random)),
            )
        }
    }
}

/// A random set of the mix around `channel`: its trim, alignment,
/// polarity or stereo image, a send's level, pan, switch or tap, an
/// insert's bypass, or the fader, trim, delay, pan or mute of a bus.
fn mix_move(show: &Show, channel: &Channel, random: &mut Random) -> (ParamRef, ParamValue) {
    let number = ParamValue::Number;
    let send = channel.sends[random.below(channel.sends.len())].bus;
    let to_send = |param| ParamRef::Send {
        from: StripRef::Channel(channel.id),
        to: send,
        param,
    };
    let bus = show.buses[random.below(show.buses.len())].id;
    match random.below(16) {
        0 => (
            ParamRef::Channel(channel.id, ChannelParam::Trim),
            number(random.bipolar() * 12.0),
        ),
        1 => (
            ParamRef::Channel(channel.id, ChannelParam::Align),
            number(random.unit() * 20.0),
        ),
        2 => (
            ParamRef::Channel(channel.id, ChannelParam::InvertLeft),
            ParamValue::Switch(random.below(2) == 0),
        ),
        3 if channel.width == Width::Stereo => (
            ParamRef::Channel(channel.id, ChannelParam::StereoWidth),
            number(random.unit() * 100.0),
        ),
        4 if channel.width == Width::Stereo => (
            ParamRef::Channel(channel.id, ChannelParam::StereoMode),
            number(f32::from(u8::try_from(random.below(6)).unwrap_or(0))),
        ),
        3..=6 => (
            to_send(SendParam::Level),
            number(-40.0 + 46.0 * random.unit()),
        ),
        7 | 8 => (to_send(SendParam::Pan), number(random.bipolar() * 100.0)),
        9 => (
            to_send(SendParam::On),
            ParamValue::Switch(random.below(3) > 0),
        ),
        10 => {
            let tap = [Tap::PreFader, Tap::PostFader][random.below(2)];
            (to_send(SendParam::Tap), ParamValue::Tap(tap))
        }
        11 => {
            let id = channel.inserts()[random.below(4)].expect("an insert");
            (
                ParamRef::FxBypass(id),
                ParamValue::Switch(random.below(2) == 0),
            )
        }
        12 => (
            ParamRef::Bus(bus, BusParam::Fader),
            number(-20.0 + 26.0 * random.unit()),
        ),
        13 => (
            ParamRef::Bus(bus, BusParam::Delay),
            number(random.unit() * 50.0),
        ),
        14 => (
            ParamRef::Bus(bus, BusParam::Pan),
            number(random.bipolar() * 100.0),
        ),
        _ => (
            ParamRef::Bus(bus, BusParam::Mute),
            ParamValue::Switch(random.below(4) == 0),
        ),
    }
}

/// The hash of the festival show's outputs over 3 s, rendered with
/// `workers`, while parameters move: one set every seventh block from
/// [`strip_move`], or with `mix` one set on every block from [`mix_move`]
/// or [`strip_move`]. The hash also holds whether the engine took each set.
fn fingerprint_show(workers: u16, mix: bool) -> u64 {
    let (show, io) = festival(true);
    let inputs = show_inputs(io);
    let mut offline = offline(&show, io, workers);
    let mut random = Random::new(0x5bd1_e995);
    let mut output = vec![vec![0.0_f32; FRAMES]; usize::from(io.outputs)];
    let mut hash = Hash::new();
    for block in 0..2_250 {
        if mix || block % 7 == 3 {
            let channel = &show.channels[random.below(show.channels.len())];
            let (target, value) = if mix && random.below(4) > 0 {
                mix_move(&show, channel, &mut random)
            } else {
                strip_move(&show, channel, &mut random)
            };
            let set = ParamSet {
                target,
                value,
                ramp: None,
            };
            let response = offline.request(Request::Set(vec![set]));
            hash.word(u32::from(matches!(response, Response::Committed(_))));
        }
        let at = (block % SIGNAL_BLOCKS) * FRAMES;
        let input: Vec<&[f32]> = inputs.iter().map(|plane| &plane[at..at + FRAMES]).collect();
        let mut slices: Vec<&mut [f32]> = output.iter_mut().map(Vec::as_mut_slice).collect();
        offline.render_block(&input, &mut slices);
        for plane in &output {
            hash.samples(plane);
        }
        drop(offline.take_messages());
    }
    hash.0
}

/// One line per kernel, rate, width and run, then the preamp model, then
/// the show with strip moves and with mix moves, each with 1 worker and
/// with 6 (which must be equal). With names, only those kernels and no
/// show.
fn fingerprint(names: &[String]) {
    for kind in FxKind::KERNELS
        .into_iter()
        .filter(|k| wanted(k.name(), names))
    {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                for run in 0..FINGERPRINT_RUNS {
                    let hash = fingerprint_run(kind, rate, width, run);
                    println!(
                        "{}\t{}\t{width:?}\t{run}\t{hash:016x}",
                        kind.name(),
                        rate.hz()
                    );
                }
            }
        }
    }
    if wanted(PREAMP, names) {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                for run in 0..FINGERPRINT_RUNS {
                    let hash = fingerprint_preamp(rate, width, run);
                    println!("{PREAMP}\t{}\t{width:?}\t{run}\t{hash:016x}", rate.hz());
                }
            }
        }
    }
    if names.is_empty() {
        for (name, mix) in [("festival", false), ("festival, mix moves", true)] {
            for workers in [1, 6] {
                println!("{name}\t{workers}\t{:016x}", fingerprint_show(workers, mix));
            }
        }
    }
}
