//! Calibration: measures the real primitives and kernels on this machine.

use std::collections::HashMap;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use lambda_dsp::automix::{Group, Member, Mode};
use lambda_dsp::base::{
    AlignmentDelay, COMPENSATION_STAGE_MS, GainStage, MAX_ALIGNMENT_MS, MAX_BUS_DELAY_MS, Mute,
    Pan, PeakMeter, Polarity, Send, StereoImage, StereoMode, sum_into,
};
use lambda_dsp::generator::{Generator, GeneratorKind, MAX_LEVEL_DB, MIN_LEVEL_DB};
use lambda_dsp::preamp_model::PreampModel;
use lambda_dsp::{Fx, FxKind, KernelConfig, ParamKind, SampleRate, Width, flush_subnormal};

use super::{CostModel, Op};
use crate::exec::{Pool, PoolConfig, Program, StartError, Task};
use crate::plan::BlockFrames;

const WARMUP_BLOCKS: usize = 64;
const SAMPLE_BLOCKS: usize = 1_024;

/// Measures every op at both widths, and a barrier at every pool size.
/// Keeps the larger p99 of settled controls and moving controls, and for an
/// FX its costliest choice setting found, so parameter changes need no new
/// admission. Buffers are refilled outside the timed call.
///
/// A source covers sends, bus inputs and cue sums. A bus input covers the
/// trim, polarity and delay of a bus; a stereo image the mode and width of
/// a stereo channel. An I/O op covers patch copies. The generator keeps its
/// costliest kind; talkback is its two gain stages; an automix member is
/// one member of a two-member group, in its costlier mode. Barrier samples include pool wake and completion costs; this is
/// conservative for a layer barrier. One worker needs no barrier.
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
    measure_table(rate, block, pool, WARMUP_BLOCKS, SAMPLE_BLOCKS)
}

fn measure_table(
    rate: SampleRate,
    block: BlockFrames,
    config: PoolConfig,
    warmup: usize,
    samples: usize,
) -> Result<CostModel, StartError> {
    let mut pool = Pool::start(config, (), Arc::new(BarrierProgram { workers: 1 }))?;
    let mut ops = HashMap::new();
    for width in Width::ALL {
        ops.insert(
            Op::Strip(width),
            measure(&mut StripWorkload::new(rate, block, width), warmup, samples),
        );
        ops.insert(
            Op::BusInput(width),
            measure(
                &mut BusInputWorkload::new(rate, block, width),
                warmup,
                samples,
            ),
        );
        let send = measure(
            &mut SourceWorkload::new(rate, block, width, true),
            warmup,
            samples,
        );
        let sum = measure(
            &mut SourceWorkload::new(rate, block, width, false),
            warmup,
            samples,
        );
        ops.insert(Op::Source(width), send.max(sum));
        let automix = [Mode::GainSharing, Mode::Nom].map(|mode| {
            measure(
                &mut AutomixWorkload::new(rate, block, width, mode),
                warmup,
                samples,
            )
        });
        ops.insert(Op::Automix(width), automix.into_iter().max().unwrap_or(0));
        ops.insert(
            Op::PreampModel(width),
            PreampWorkload::costliest(rate, block, width, warmup, samples),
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
                choices: vec![0; kind.params().len()],
                signal: signal(block),
                audio: Audio::new(block),
            };
            ops.insert(
                Op::Fx(kind, width),
                measure_fx(&mut workload, warmup, samples),
            );
        }
    }
    ops.insert(
        Op::StereoImage,
        measure(&mut StereoImageWorkload::new(rate, block), warmup, samples),
    );
    ops.insert(
        Op::IoChannel,
        measure(
            &mut IoWorkload {
                signal: signal(block),
                output: vec![0.0; block.frames()],
            },
            warmup,
            samples,
        ),
    );
    let generator = GeneratorKind::ALL.map(|kind| {
        measure(
            &mut GeneratorWorkload::new(rate, block, kind),
            warmup,
            samples,
        )
    });
    ops.insert(Op::Generator, generator.into_iter().max().unwrap_or(0));
    ops.insert(
        Op::Talkback,
        measure(&mut TalkbackWorkload::new(rate, block), warmup, samples),
    );
    let mut barriers = vec![0];
    let mut times = vec![0; samples];
    for workers in 2..=usize::from(config.workers.get()) {
        drop(pool.install(Arc::new(BarrierProgram { workers })));
        for _ in 0..warmup {
            pool.run_block();
        }
        for time in &mut times {
            let start = Instant::now();
            pool.run_block();
            *time = elapsed_ns(start);
        }
        barriers.push(p99(&mut times));
    }
    Ok(CostModel::measured(rate, block, ops, barriers))
}

struct BarrierProgram {
    workers: usize,
}

impl Program for BarrierProgram {
    fn layers(&self) -> &[usize] {
        &[0, 0]
    }

    fn workers(&self) -> usize {
        self.workers
    }

    fn run(&self, _task: Task) {}
}

trait Workload {
    fn prepare(&mut self, index: usize, moving: bool);
    fn run(&mut self);
}

fn measure(workload: &mut impl Workload, warmup: usize, samples: usize) -> u64 {
    let mut times = vec![0; samples];
    let mut largest = 0;
    for moving in [false, true] {
        for index in 0..warmup {
            workload.prepare(index, moving);
            workload.run();
        }
        for (index, time) in times.iter_mut().enumerate() {
            workload.prepare(index, moving);
            let start = Instant::now();
            workload.run();
            *time = elapsed_ns(start);
        }
        largest = largest.max(p99(&mut times));
    }
    largest
}

/// A model, mode or stage choice can change the cost of an FX. This sweeps
/// one choice parameter at a time and keeps its costliest value, so each
/// later sweep runs on the costliest setting found so far. It returns the
/// cost of that last setting, the largest it measured.
fn measure_fx(workload: &mut FxWorkload, warmup: usize, samples: usize) -> u64 {
    let mut largest = measure(workload, warmup, samples);
    for (index, param) in workload.fx.kind().params().iter().enumerate() {
        let ParamKind::Choice(labels) = param.kind else {
            continue;
        };
        // Every choice starts at 0, and `largest` already holds that cost.
        let mut costliest = 0;
        for (value, _) in (0_u16..).zip(labels).skip(1) {
            workload.choices[index] = value;
            let cost = measure(workload, warmup, samples);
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
    /// The value of each choice parameter, by its place in the parameter
    /// list. Other entries are not used.
    choices: Vec<u16>,
    signal: Vec<f32>,
    audio: Audio,
}

impl Workload for FxWorkload {
    fn prepare(&mut self, index: usize, moving: bool) {
        self.audio.refill(&self.signal);
        for (param, &choice) in self.fx.kind().params().iter().zip(&self.choices) {
            let value = match param.kind {
                ParamKind::Choice(_) => f32::from(choice),
                ParamKind::Continuous
                    if moving && index.is_multiple_of(2) && param.key != "mix_percent" =>
                {
                    param.default
                }
                ParamKind::Continuous | ParamKind::Toggle => param.max,
            };
            self.fx.set_param(param.id, value);
        }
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
            trim: GainStage::new(rate, -6.0),
            mute: Mute::new(rate),
            fader: GainStage::new(rate, -6.0),
            pan: Pan::new(rate),
            delays: (0..width.channels())
                .map(|_| AlignmentDelay::new(rate, MAX_ALIGNMENT_MS))
                .collect(),
            meters: [
                PeakMeter::new(width),
                PeakMeter::new(width),
                PeakMeter::new(Width::Stereo),
            ],
        }
    }
}

impl Workload for StripWorkload {
    fn prepare(&mut self, index: usize, moving: bool) {
        self.audio.refill(&self.signal);
        let alternate = moving && index.is_multiple_of(2);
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

    fn run(&mut self) {
        self.meters[0].accumulate(
            &[self.audio.left.as_slice(), self.audio.right.as_slice()][..self.width.channels()],
        );
        for (left, right) in self.audio.left.iter_mut().zip(&mut self.audio.right) {
            let gain = self.trim.next_gain();
            *left *= gain;
            if self.width == Width::Stereo {
                *right *= gain;
            }
        }
        let mut sides = [
            self.audio.left.as_mut_slice(),
            self.audio.right.as_mut_slice(),
        ];
        for (delay, side) in self.delays.iter_mut().zip(&mut sides) {
            Polarity::Inverted.process(side);
            delay.process(side);
        }
        self.pre.left.copy_from_slice(&self.audio.left);
        if self.width == Width::Stereo {
            self.pre.right.copy_from_slice(&self.audio.right);
        }
        self.meters[1].accumulate(
            &[self.pre.left.as_slice(), self.pre.right.as_slice()][..self.width.channels()],
        );
        for ((((&left, &right), post_left), post_right), mute_gain) in self
            .audio
            .left
            .iter()
            .zip(&self.audio.right)
            .zip(&mut self.post.left)
            .zip(&mut self.post.right)
            .zip(&mut self.mute_gains)
        {
            *mute_gain = self.mute.next_gain();
            let gain = *mute_gain * self.fader.next_gain();
            let [left_gain, right_gain] = self.pan.next_gains(self.width);
            *post_left = left * gain * left_gain;
            *post_right = if self.width == Width::Mono {
                left
            } else {
                right
            } * gain
                * right_gain;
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

/// A bus's trim, polarity and delay, with the 680 ms ring of a bus.
struct BusInputWorkload {
    width: Width,
    signal: Vec<f32>,
    audio: Audio,
    trim: GainStage,
    delays: Vec<AlignmentDelay>,
}

impl BusInputWorkload {
    fn new(rate: SampleRate, block: BlockFrames, width: Width) -> Self {
        Self {
            width,
            signal: signal(block),
            audio: Audio::new(block),
            trim: GainStage::new(rate, -6.0),
            delays: (0..width.channels())
                .map(|_| AlignmentDelay::new(rate, MAX_BUS_DELAY_MS))
                .collect(),
        }
    }
}

impl Workload for BusInputWorkload {
    fn prepare(&mut self, index: usize, moving: bool) {
        self.audio.refill(&self.signal);
        let alternate = moving && index.is_multiple_of(2);
        self.trim.set_gain_db(if alternate { -12.0 } else { -6.0 });
        for delay in &mut self.delays {
            delay.set_delay_samples(if alternate {
                1
            } else {
                delay.max_delay_samples()
            });
        }
    }

    fn run(&mut self) {
        let stereo = self.width == Width::Stereo;
        for (left, right) in self.audio.left.iter_mut().zip(&mut self.audio.right) {
            let gain = self.trim.next_gain();
            *left = flush_subnormal(*left * gain);
            if stereo {
                *right = flush_subnormal(*right * gain);
            }
        }
        let mut sides = [
            self.audio.left.as_mut_slice(),
            self.audio.right.as_mut_slice(),
        ];
        for (delay, side) in self.delays.iter_mut().zip(&mut sides) {
            Polarity::Inverted.process(side);
            delay.process(side);
        }
        black_box((&self.audio.left, &self.audio.right));
    }
}

/// The stereo mode and width of a stereo channel. Moving controls change
/// the mode (a crossfade between two pairs) and ramp the width every block;
/// settled controls run M/S at half width.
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
    fn prepare(&mut self, index: usize, moving: bool) {
        self.audio.refill(&self.signal);
        if moving {
            let alternate = index.is_multiple_of(2);
            self.image.set_mode(if alternate {
                StereoMode::Mono
            } else {
                StereoMode::MidSide
            });
            self.image.set_width(if alternate { 0.0 } else { 0.5 });
        }
    }

    fn run(&mut self) {
        self.image
            .process(&mut self.audio.left, &mut self.audio.right);
        black_box((&self.audio.left, &self.audio.right));
    }
}

/// The preamp model of a channel in one model (its code), driven hard
/// with both valve stages on. Moving: drive and output ramp every block.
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
    fn costliest(
        rate: SampleRate,
        block: BlockFrames,
        width: Width,
        warmup: usize,
        samples: usize,
    ) -> u64 {
        [1.0, 2.0, 3.0]
            .map(|model| measure(&mut Self::new(rate, block, width, model), warmup, samples))
            .into_iter()
            .max()
            .unwrap_or(0)
    }
}

impl Workload for PreampWorkload {
    fn prepare(&mut self, index: usize, moving: bool) {
        self.audio.refill(&self.signal);
        if moving {
            let alternate = index.is_multiple_of(2);
            self.preamp.set_param(3, if alternate { 6.0 } else { 24.0 });
            self.preamp
                .set_param(10, if alternate { -6.0 } else { 0.0 });
        }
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

struct SourceWorkload {
    width: Width,
    use_send: bool,
    signal: Vec<f32>,
    audio: Audio,
    output: Audio,
    delays: Vec<AlignmentDelay>,
    send: Send,
    mute: Mute,
    /// The sending strip's mute gain of each frame: a pre-fader tap takes it.
    strip_mute: Vec<f32>,
}

impl SourceWorkload {
    fn new(rate: SampleRate, block: BlockFrames, width: Width, use_send: bool) -> Self {
        Self {
            width,
            use_send,
            signal: signal(block),
            audio: Audio::new(block),
            output: Audio::new(block),
            delays: (0..width.channels())
                .map(|_| AlignmentDelay::new(rate, COMPENSATION_STAGE_MS))
                .collect(),
            send: Send::new(rate),
            mute: Mute::new(rate),
            strip_mute: (0..block.frames())
                .map(|frame| 1.0 / (1.0 + f32::from(u16::try_from(frame).unwrap_or(u16::MAX))))
                .collect(),
        }
    }
}

impl Workload for SourceWorkload {
    fn prepare(&mut self, index: usize, moving: bool) {
        self.audio.refill(&self.signal);
        self.output.left.fill(0.0);
        self.output.right.fill(0.0);
        let alternate = moving && index.is_multiple_of(2);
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

    fn run(&mut self) {
        let mut sides = [
            self.audio.left.as_mut_slice(),
            self.audio.right.as_mut_slice(),
        ];
        for (delay, side) in self.delays.iter_mut().zip(&mut sides) {
            // The worst case: a pre-fader tap during a strip mute ramp.
            for (sample, gain) in side.iter_mut().zip(&self.strip_mute) {
                *sample = flush_subnormal(*sample * gain);
            }
            delay.process(side);
        }
        // The send gate is stereo-linked, also when scratch holds mono.
        for (left, right) in self.audio.left.iter_mut().zip(&mut self.audio.right) {
            let gain = self.mute.next_gain();
            *left = flush_subnormal(*left * gain);
            *right = flush_subnormal(*right * gain);
        }
        match (self.use_send, self.width) {
            (true, Width::Mono) => self.send.add_mono(
                &self.audio.left,
                &mut self.output.left,
                &mut self.output.right,
            ),
            (true, Width::Stereo) => self.send.add_stereo(
                &self.audio.left,
                &self.audio.right,
                &mut self.output.left,
                &mut self.output.right,
            ),
            (false, Width::Mono) => {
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
            (false, Width::Stereo) => {
                sum_into(&self.audio.left, 1.0, &mut self.output.left);
                sum_into(&self.audio.right, 1.0, &mut self.output.right);
            }
        }
        black_box((&self.output.left, &self.output.right));
    }
}

/// One kind of the generator, on. Moving controls step the level and the
/// frequency every other block.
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
    fn prepare(&mut self, index: usize, moving: bool) {
        let alternate = moving && index.is_multiple_of(2);
        self.generator.set_level_db(if alternate {
            MIN_LEVEL_DB
        } else {
            MAX_LEVEL_DB
        });
        self.generator
            .set_frequency(if alternate { 100.0 } else { 10_000.0 });
    }

    fn run(&mut self) {
        black_box(self.generator.render(&mut self.output));
        black_box(&self.output);
    }
}

/// Talkback: the input copied through the level and on stages. Moving
/// controls ramp both every other block.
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
    fn prepare(&mut self, index: usize, moving: bool) {
        let alternate = moving && index.is_multiple_of(2);
        self.level.set_gain_db(if alternate { -12.0 } else { 0.0 });
        self.on.set_muted(alternate);
    }

    fn run(&mut self) {
        self.output.copy_from_slice(black_box(&self.signal));
        self.level.process(&mut self.output);
        self.on.process(&mut self.output);
        black_box(&self.output);
    }
}

/// One member of a two-member automix group in `mode`: its detector, the
/// group's pass over both members and its gain. The other member's
/// detector runs outside the timed call. Moving: the weight, the chair and
/// the participation change every other block.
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
    fn prepare(&mut self, index: usize, moving: bool) {
        self.audio.refill(&self.signal);
        let alternate = moving && index.is_multiple_of(2);
        let [member, other] = &mut self.members;
        member.set_weight_db(if alternate { 6.0 } else { 0.0 });
        member.set_active(!alternate);
        other.set_chair(alternate);
        other.detect(&[&self.signal], self.signal.len());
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
    fn prepare(&mut self, _index: usize, _moving: bool) {}

    fn run(&mut self) {
        self.output.copy_from_slice(black_box(&self.signal));
        black_box(&self.output);
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;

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
        let model = measure_table(SampleRate::Hz48000, block, config, 4, 32).unwrap();
        assert_eq!(model.basis(), BudgetBasis::Measured);
        for width in Width::ALL {
            assert!(model.op_ns(Op::Strip(width)) > 0);
            assert!(model.op_ns(Op::BusInput(width)) > 0);
            assert!(model.op_ns(Op::Source(width)) > 0);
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
        // Positive fallback costs must not hide a missing measurement.
        let bytes = model.encode();
        let stored: StoredOps = minicbor::decode(&bytes).unwrap();
        assert_eq!(
            stored.ops.len(),
            Width::ALL.len() * (FxKind::KERNELS.len() + 5) + 4
        );
        assert_eq!(CostModel::decode(&bytes).unwrap(), model);
    }
}
