//! Several instances side by side, one signal per SIMD lane.
//!
//! A recursive filter or an envelope cannot use SIMD along time: each frame
//! needs the state of the frame before. The same kernel on other signals can
//! run beside it. [`process_batch`] takes the instances of many strips and
//! runs those of one kind together. Each lane does the operations of the
//! kernel, in its order, so each instance has the bits of [`Fx::process`].
//!
//! The state stays in the instances: a batch reads it before a block and
//! writes it back after. So parameters, meters, moves and a new plan do not
//! know about batches, and any instance can leave its batch for a block.

use super::{Fx, State, dynamics, eq};
use crate::Kernel;

/// The most lanes that run side by side. An instance takes one lane per
/// channel.
pub const LANES: usize = if cfg!(target_feature = "avx512f") {
    16
} else {
    8
};

/// The fewest lanes that run faster in a batch than one after the other.
/// Fewer than [`LANES`] still take the time of 4 or of all 8.
pub const FEWEST_LANES: usize = 3;

/// The frames that a batch holds at once.
pub(super) const CHUNK: usize = 64;

/// The samples of one frame, or one value per lane.
pub(super) type Frame<const L: usize> = [f32; L];

/// A chunk of `L` signals, frame after frame. Aligned to a cache line, so
/// that no frame of 4 or 8 lanes crosses one.
#[repr(align(64))]
pub(super) struct Block<const L: usize>([Frame<L>; CHUNK]);

impl<const L: usize> Block<L> {
    pub(super) const SILENT: Self = Self([[0.0; L]; CHUNK]);

    /// The first `frames` frames.
    pub(super) fn frames_mut(&mut self, frames: usize) -> &mut [Frame<L>] {
        &mut self.0[..frames]
    }
}

/// A kernel that can run in lanes.
pub(super) trait Batch: Kernel {
    /// True if [`Batch::run`] can run the next block of this instance: no
    /// parameter moves, and it is not cheaper alone.
    fn is_ready(&mut self) -> bool;

    /// One block of `kernels`, all of them ready, in `L` lanes. Each kernel
    /// has `W` channels: channel `c` of kernel `k` is lane `k * W + c` of
    /// `signals`. A lane past the last kernel is idle.
    fn run<const L: usize, const W: usize>(
        kernels: &mut [Option<&mut Self>],
        signals: &mut Signals<'_>,
    );
}

/// The signals of a batch, by lane.
pub(super) struct Signals<'a> {
    planes: [&'a mut [f32]; LANES],
    /// The lanes in use, from the first.
    count: usize,
}

impl Signals<'_> {
    /// Runs `process` over the signals, a chunk of frames at a time. An idle
    /// lane holds silence.
    #[inline]
    pub(super) fn chunks<const L: usize>(&mut self, mut process: impl FnMut(&mut [Frame<L>])) {
        let frames = self.planes[0].len();
        let mut block = Block::<L>::SILENT;
        for start in (0..frames).step_by(CHUNK) {
            let end = frames.min(start + CHUNK);
            let block = block.frames_mut(end - start);
            let mut planes = (self.planes.iter_mut())
                .take(self.count)
                .map(|plane| &mut plane[start..end]);
            let mut lanes: [&mut [f32]; L] =
                std::array::from_fn(|_| planes.next().unwrap_or_default());
            // The usual, full batch takes the SIMD transpose.
            let full = self.count == L;
            if full {
                transpose_in(&lanes, block);
            } else {
                block.fill([0.0; L]);
                for (l, plane) in lanes.iter().enumerate() {
                    for (frame, &sample) in block.iter_mut().zip(plane.iter()) {
                        frame[l] = sample;
                    }
                }
            }
            process(block);
            if full {
                transpose_out(block, &mut lanes);
            } else {
                for (l, plane) in lanes.iter_mut().enumerate() {
                    for (sample, frame) in plane.iter_mut().zip(&*block) {
                        *sample = frame[l];
                    }
                }
            }
        }
    }
}

/// Reads one plane per lane into `block`. One loop over slices of one
/// length: the compiler makes it a SIMD transpose.
#[inline]
fn transpose_in<const L: usize>(planes: &[&mut [f32]; L], block: &mut [Frame<L>]) {
    let frames = block.len();
    let planes: [&[f32]; L] = planes.each_ref().map(|plane| &plane[..frames]);
    for i in 0..frames {
        block[i] = planes.map(|plane| plane[i]);
    }
}

/// Writes `block` to one plane per lane.
#[inline]
fn transpose_out<const L: usize>(block: &[Frame<L>], planes: &mut [&mut [f32]; L]) {
    let frames = block.len();
    let mut planes = planes.each_mut().map(|plane| &mut plane[..frames]);
    for i in 0..frames {
        for (plane, &sample) in planes.iter_mut().zip(&block[i]) {
            plane[i] = sample;
        }
    }
}

/// The instances of one kind that wait for a full batch.
struct Queue<'a, K, const W: usize> {
    kernels: [Option<&'a mut K>; LANES],
    count: usize,
    signals: Signals<'a>,
}

impl<'a, K: Batch, const W: usize> Queue<'a, K, W> {
    fn new() -> Self {
        Self {
            kernels: [const { None }; LANES],
            count: 0,
            signals: Signals {
                planes: [(); LANES].map(|()| Default::default()),
                count: 0,
            },
        }
    }

    /// Adds an instance, and runs the batch once it is full. An instance
    /// that is not ready runs alone, now.
    fn push(&mut self, kernel: &'a mut K, mut channels: [&'a mut [f32]; W]) {
        if !kernel.is_ready() {
            kernel.process(&mut channels);
            return;
        }
        self.kernels[self.count] = Some(kernel);
        self.count += 1;
        for channel in channels {
            self.signals.planes[self.signals.count] = channel;
            self.signals.count += 1;
        }
        if self.signals.count + W > LANES {
            self.run();
        }
    }

    /// Runs the instances that wait.
    fn run(&mut self) {
        let kernels = &mut self.kernels[..self.count];
        match self.signals.count {
            0..FEWEST_LANES => {
                let planes = self.signals.planes.chunks_exact_mut(W);
                for (kernel, channels) in kernels.iter_mut().flatten().zip(planes) {
                    kernel.process(channels);
                }
            }
            FEWEST_LANES..=4 => K::run::<4, W>(kernels, &mut self.signals),
            _ => K::run::<LANES, W>(kernels, &mut self.signals),
        }
        self.count = 0;
        self.signals.count = 0;
    }
}

/// Processes one block of each instance in place, as [`Fx::process`] does,
/// with the same bits. Instances of one kind run side by side in lanes; the
/// others, and those with a moving parameter, run one after the other.
///
/// Each instance has `W` channels (1 or 2). The channels of every instance
/// have the same number of frames. The real-time rules of [`Kernel`] apply.
pub fn process_batch<'a, const W: usize>(
    instances: impl IntoIterator<Item = (&'a mut Fx, [&'a mut [f32]; W])>,
) {
    let mut eq_band = Queue::<eq::EqBand, W>::new();
    let mut eq4 = Queue::<eq::Eq4, W>::new();
    let mut eq8 = Queue::<eq::Eq8, W>::new();
    let mut eq12 = Queue::<eq::Eq12, W>::new();
    let mut hp_lp = Queue::<eq::HpLp, W>::new();
    let mut gate = Queue::<dynamics::Gate, W>::new();
    let mut compressor = Queue::<dynamics::Compressor, W>::new();
    for (fx, mut channels) in instances {
        if !batches(fx.kind()) {
            fx.process(&mut channels);
            continue;
        }
        match &mut fx.state {
            State::EqBand(kernel) => eq_band.push(kernel, channels),
            State::Eq4(kernel) => eq4.push(kernel, channels),
            State::Eq8(kernel) => eq8.push(kernel, channels),
            State::Eq12(kernel) => eq12.push(kernel, channels),
            State::HpLp(kernel) => hp_lp.push(kernel, channels),
            State::Gate(kernel) => gate.push(kernel, channels),
            State::Compressor(kernel) => compressor.push(kernel, channels),
            _ => {}
        }
    }
    eq_band.run();
    eq4.run();
    eq8.run();
    eq12.run();
    hp_lp.run();
    gate.run();
    compressor.run();
}

/// True if [`process_batch`] runs instances of `kind` side by side.
pub const fn batches(kind: crate::FxKind) -> bool {
    use crate::FxKind as Kind;
    matches!(
        kind,
        Kind::EqBand
            | Kind::Eq4
            | Kind::Eq8
            | Kind::Eq12
            | Kind::HpLp
            | Kind::Gate
            | Kind::Compressor
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FxKind, KernelConfig, MAX_BLOCK_FRAMES, MAX_METERS, ParamKind, SampleRate, Width};

    /// xorshift32.
    struct Random(u32);

    impl Random {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0
        }

        /// A value in `0..count`.
        fn below(&mut self, count: usize) -> usize {
            usize::try_from(self.next()).expect("32 bits") % count
        }

        /// A value in `0.0..1.0`.
        fn unit(&mut self) -> f32 {
            f32::from(u16::try_from(self.next() >> 16).expect("16 bits")) / 65_536.0
        }

        /// Sets one random parameter of `fx`.
        fn set(&mut self, fx: &mut Fx) {
            let params = fx.kind().params();
            let param = &params[self.below(params.len())];
            let value = match param.kind {
                ParamKind::Toggle => f32::from(u8::from(self.below(2) == 1)),
                ParamKind::Choice(labels) => {
                    f32::from(u16::try_from(self.below(labels.len())).expect("a choice"))
                }
                ParamKind::Continuous => match self.below(5) {
                    0 => param.min,
                    1 => param.max,
                    2 => param.default,
                    _ => param.min + (param.max - param.min) * self.unit(),
                },
            };
            fx.set_param(param.id, value);
        }

        /// A block of noise, silence, full scale, levels at the subnormal
        /// flush floor, or now and then a value that is no number.
        fn signal(&mut self, block: &mut [f32]) {
            let kind = self.below(40);
            for sample in block {
                let noise = self.unit() * 2.0 - 1.0;
                *sample = match kind {
                    0..12 => noise * 0.5,
                    12..20 => noise * 0.01,
                    20..26 => 0.0,
                    26..32 => noise.signum(),
                    32..39 => noise * 1e-19,
                    _ => [noise, f32::INFINITY, f32::NAN][self.below(3)],
                };
            }
        }
    }

    /// Runs `count` instances in batches of `W` channels each and alone,
    /// with other parameters, moves and signals in each, and compares every
    /// bit of the audio and the meters.
    fn compare<const W: usize>(kinds: &[FxKind], count: usize, seed: u32) {
        let mut random = Random(seed);
        let width = Width::ALL[W - 1];
        let config =
            KernelConfig::new(SampleRate::Hz48000, width, MAX_BLOCK_FRAMES).expect("a valid block");
        let mut alone: Vec<Fx> = (0..count)
            .map(|index| Fx::new(kinds[index % kinds.len()], &config).expect("a kernel kind"))
            .collect();
        let mut batch: Vec<Fx> = (0..count)
            .map(|index| Fx::new(kinds[index % kinds.len()], &config).expect("a kernel kind"))
            .collect();
        for (a, b) in alone.iter_mut().zip(&mut batch) {
            let start = random.next() | 1;
            for fx in [a, b] {
                let mut random = Random(start);
                (0..12).for_each(|_| random.set(fx));
                fx.reset();
            }
        }
        let bits = |samples: &[f32]| -> Vec<u32> {
            // Any NaN is the same: its payload has no meaning.
            (samples.iter())
                .map(|x| if x.is_nan() { u32::MAX } else { x.to_bits() })
                .collect()
        };
        let largest = [5, 64, 200][random.below(3)];
        for block in 0..150 {
            let frames = 1 + random.below(largest);
            let mut expected = vec![vec![[0.0_f32; 200]; W]; count];
            for channel in expected.iter_mut().flatten() {
                random.signal(&mut channel[..frames]);
            }
            let mut output = expected.clone();
            for (fx, channels) in alone.iter_mut().zip(&mut expected) {
                let mut channels: Vec<_> = channels.iter_mut().map(|c| &mut c[..frames]).collect();
                fx.process(&mut channels);
            }
            process_batch::<W>(batch.iter_mut().zip(&mut output).map(|(fx, channels)| {
                let mut channels = channels.iter_mut().map(|c| &mut c[..frames]);
                (fx, [(); W].map(|()| channels.next().expect("a channel")))
            }));
            for (index, (a, b)) in alone.iter().zip(&batch).enumerate() {
                let place = format!(
                    "{:?} {index} of {count}, seed {seed}, block {block}",
                    a.kind()
                );
                for (expected, output) in expected[index].iter().zip(&output[index]) {
                    assert_eq!(
                        bits(&output[..frames]),
                        bits(&expected[..frames]),
                        "{place}"
                    );
                }
                let [mut expected, mut output] = [[0.0_f32; MAX_METERS]; 2];
                a.meters(&mut expected);
                b.meters(&mut output);
                assert_eq!(bits(&output), bits(&expected), "meters of {place}");
                assert_eq!(
                    b.gain_reduction_db().to_bits(),
                    a.gain_reduction_db().to_bits(),
                    "gain reduction of {place}"
                );
            }
            // Most blocks have no move, so that most instances are settled.
            if random.below(12) == 0 {
                let (index, start) = (random.below(count), random.next() | 1);
                for fx in [&mut alone[index], &mut batch[index]] {
                    let mut random = Random(start);
                    (0..=random.below(3)).for_each(|_| random.set(fx));
                    if random.below(6) == 0 {
                        fx.reset();
                    }
                }
            }
        }
    }

    /// The contract of [`process_batch`]: the bits of each kernel alone, for
    /// every kind that it batches, any number of instances and block
    /// length, and while parameters move.
    #[test]
    fn a_batch_has_the_bits_of_each_instance_alone() {
        let kinds = FxKind::KERNELS.into_iter().filter(|&kind| batches(kind));
        for (seed, kind) in (1..).zip(kinds) {
            for count in 1..=9 {
                compare::<1>(&[kind], count, seed * 100 + 3);
                compare::<2>(&[kind], count, seed * 100 + 7);
            }
        }
        // Mixed kinds, one of them without a batch.
        let mixed = [
            FxKind::Eq4,
            FxKind::Gate,
            FxKind::Compressor,
            FxKind::Limiter,
        ];
        for seed in [11, 13, 17] {
            compare::<1>(&mixed, 24, seed);
            compare::<2>(&mixed, 24, seed);
        }
    }
}
