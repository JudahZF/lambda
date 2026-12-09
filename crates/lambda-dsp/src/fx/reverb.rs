//! The eight-line feedback delay network reverb. See `spec/dsp/reverb.md`.
//!
//! The delay rings, all-pass diffusers and FDN core are shared with the
//! gated reverb (`gated_reverb.rs`).

use lambda_catalogue::fx::reverb::HIGH_CUT_OFF_HZ;

use super::delay::one_pole;
use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, Width,
    flush_subnormal,
};

pub(crate) const LINES: usize = 8;
pub(crate) const DIFFUSERS: usize = 3;
pub(crate) const RIGHT_DIFFUSION_SCALE: f64 = 1.113;
/// The most frames of one [`Fdn::run`]. It is below the shortest line
/// delay of every mode: 126 frames (Ambience at 50% size and 48 kHz, less
/// the modulation depth).
pub(crate) const SEGMENT: usize = 32;
/// Frames between absorption designs. One segment holds them all.
const COEFFICIENT_INTERVAL: u8 = 32;
const MAX_REFERENCE_ABSORPTION_POLE: f64 = 0.99;
const INV_SQRT_8: f32 = std::f32::consts::FRAC_1_SQRT_2 * 0.5;
const INPUT_GAIN: f32 = 0.5;
const MODULATION_MS: f64 = 0.1;
const PHASE_SEEDS: [u32; LINES] = [
    0x243f_6a88,
    0x85a3_08d3,
    0x1319_8a2e,
    0x0370_7344,
    0xa409_3822,
    0x299f_31d0,
    0x082e_fa98,
    0xec4e_6c89,
];
const MODULATION_HZ: [f64; LINES] = [0.071, 0.083, 0.097, 0.113, 0.127, 0.139, 0.157, 0.173];
const LEFT_OUTPUT_SIGNS: [f32; LINES] = [1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0];
const RIGHT_OUTPUT_SIGNS: [f32; LINES] = [1.0, 1.0, 1.0, 1.0, -1.0, -1.0, -1.0, -1.0];
/// Early reflection taps of the Ambience mode: base frames at 48 kHz.
const EARLY_FRAMES: [f64; LINES] = [149.0, 251.0, 379.0, 509.0, 661.0, 829.0, 1013.0, 1231.0];
const EARLY_LEFT_GAINS: [f32; LINES] = [0.17, -0.145, 0.125, -0.105, 0.09, -0.075, 0.065, -0.055];
const EARLY_RIGHT_GAINS: [f32; LINES] = [0.17, 0.145, -0.125, -0.105, 0.09, 0.075, -0.065, -0.055];
/// The FDN output gain of the Ambience mode. Early reflections carry most
/// of its energy.
const AMBIENCE_LATE_GAIN: f32 = 0.35;
/// The low cut at 0 Hz is off; the filter then rests at this corner.
const LOW_CUT_REST_HZ: f64 = 20.0;
/// The crossover of the bass decay shelf in each FDN line, in Hz.
const BASS_CROSSOVER_HZ: f64 = 200.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Room,
    Hall,
    /// Shown as `Plate 140`.
    Plate,
    /// Shown as `Hall 224`.
    Classic,
    Ambience,
}

impl Mode {
    fn from_param(value: f32) -> Option<Self> {
        match value {
            0.0 => Some(Self::Room),
            1.0 => Some(Self::Hall),
            2.0 => Some(Self::Plate),
            3.0 => Some(Self::Classic),
            4.0 => Some(Self::Ambience),
            _ => None,
        }
    }

    /// The FDN line delays: base frames at 48 kHz.
    pub(crate) fn line_frames(self) -> [f64; LINES] {
        match self {
            Self::Room => [
                1013.0, 1213.0, 1429.0, 1637.0, 1889.0, 2099.0, 2357.0, 2633.0,
            ],
            Self::Hall => [
                1789.0, 2081.0, 2543.0, 2957.0, 3449.0, 3821.0, 4297.0, 4871.0,
            ],
            Self::Plate => [541.0, 659.0, 859.0, 947.0, 1151.0, 1409.0, 1493.0, 1789.0],
            Self::Classic => [
                1327.0, 1607.0, 1949.0, 2243.0, 2617.0, 3019.0, 3407.0, 3881.0,
            ],
            Self::Ambience => [263.0, 317.0, 389.0, 461.0, 547.0, 643.0, 739.0, 857.0],
        }
    }

    /// The diffuser delays (base frames at 48 kHz) and the all-pass gain.
    pub(crate) fn diffusion(self) -> ([f64; DIFFUSERS], f32) {
        match self {
            Self::Room => ([61.0, 173.0, 337.0], 0.55),
            Self::Hall => ([149.0, 349.0, 557.0], 0.65),
            Self::Plate => ([31.0, 83.0, 149.0], 0.75),
            Self::Classic => ([113.0, 263.0, 431.0], 0.72),
            Self::Ambience => ([43.0, 101.0, 197.0], 0.5),
        }
    }

    /// Scales the damping control. Classic is brighter: its damping has half
    /// the effect.
    fn damping_scale(self) -> f64 {
        match self {
            Self::Classic => 0.5,
            _ => 1.0,
        }
    }
}

/// Splits a delay of at least 0 frames into whole frames and the fraction.
///
/// For a delay of at least 0 the cast truncates, which is `floor`, and the
/// fraction is `delay - delay.floor()`: SSE2 has no `floor` instruction, so
/// this saves a libm call per read. A delay of `-0.0` gives a fraction of
/// `-0.0`, not `+0.0`; the read is the same, because a ring holds no `-0.0`.
#[inline]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "delays are nonnegative and below 2^31 frames"
)]
fn split(delay: f64) -> (usize, f32) {
    let whole = delay as i32;
    (whole as usize, (delay - f64::from(whole)) as f32)
}

/// A ring of samples with linear-interpolated reads. Its length is a power
/// of two, so a mask wraps every index. Every stored sample is flushed, so
/// the ring holds no `-0.0`.
#[derive(Debug)]
pub(crate) struct DelayLine {
    samples: Box<[f32]>,
    next: usize,
}

impl DelayLine {
    /// Allocates a ring for delays up to `max_delay` frames.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "maximum delay is positive and below 40000 frames"
    )]
    pub(crate) fn new(max_delay: f64) -> Self {
        let len = (max_delay.ceil() as usize + 2).next_power_of_two();
        Self {
            samples: vec![0.0; len].into_boxed_slice(),
            next: 0,
        }
    }

    /// Reads `delay` frames before slot `newest`. `delay` is at least 0
    /// and below the ring length.
    #[inline]
    fn tap_from(&self, newest: usize, delay: f64) -> f32 {
        let (whole, fraction) = split(delay);
        let mask = self.samples.len() - 1;
        let newer = newest.wrapping_sub(whole) & mask;
        let older = newer.wrapping_sub(1) & mask;
        self.samples[newer] + fraction * (self.samples[older] - self.samples[newer])
    }

    /// Reads `delay` frames before the slot that the next push writes.
    #[inline]
    pub(crate) fn tap(&self, delay: f64) -> f32 {
        self.tap_from(self.next, delay)
    }

    /// Reads `delay` frames before the last written slot.
    #[inline]
    fn tap_written(&self, delay: f64) -> f32 {
        self.tap_from(self.next.wrapping_sub(1), delay)
    }

    #[inline]
    pub(crate) fn push(&mut self, input: f32) {
        self.samples[self.next] = flush_subnormal(input);
        self.next = (self.next + 1) & (self.samples.len() - 1);
    }

    /// Copies `out.len()` samples from slot `start` on.
    fn copy_from(&self, start: usize, out: &mut [f32]) {
        let start = start & (self.samples.len() - 1);
        let (first, second) = out.split_at_mut(out.len().min(self.samples.len() - start));
        first.copy_from_slice(&self.samples[start..start + first.len()]);
        second.copy_from_slice(&self.samples[..second.len()]);
    }

    /// Writes `block`, whose samples are flushed, as one push per sample.
    fn write(&mut self, block: &[f32]) {
        let start = self.next;
        let (first, second) = block.split_at(block.len().min(self.samples.len() - start));
        self.samples[start..start + first.len()].copy_from_slice(first);
        self.samples[..second.len()].copy_from_slice(second);
        self.next = (start + block.len()) & (self.samples.len() - 1);
    }

    /// Writes `input`, then reads `delay` frames back. A zero delay returns
    /// `input`.
    #[inline]
    pub(crate) fn predelay(&mut self, input: f32, delay: f64) -> f32 {
        // Store first: a zero predelay must return this frame, not old ring data.
        self.samples[self.next] = flush_subnormal(input);
        let output = self.tap(delay);
        self.next = (self.next + 1) & (self.samples.len() - 1);
        flush_subnormal(output)
    }

    pub(crate) fn reset(&mut self) {
        self.samples.fill(0.0);
        self.next = 0;
    }
}

/// A Schroeder all-pass diffuser with an interpolated delay.
#[derive(Debug)]
pub(crate) struct AllPass {
    pub(crate) delay: DelayLine,
}

impl AllPass {
    #[inline]
    pub(crate) fn process(&mut self, input: f32, frames: f64, gain: f32) -> f32 {
        let delayed = self.delay.tap(frames);
        let output = flush_subnormal(delayed - gain * input);
        self.delay.push(input + gain * output);
        output
    }

    /// Runs `samples`, at most [`SEGMENT`] frames, through the diffuser in
    /// place with a fixed delay of `frames`, at least 1 frame, and the gain
    /// `gain(n)` in frame `n`. Frame by frame this is
    /// [`AllPass::process`]. A run of at most `whole` frames reads only
    /// samples that were written before the run, so each run reads its
    /// delayed samples as one slice, then writes its block.
    pub(crate) fn process_block(
        &mut self,
        samples: &mut [f32],
        frames: f64,
        gain: impl Fn(usize) -> f32,
    ) {
        let (whole, fraction) = split(frames);
        let mut history = [0.0; SEGMENT + 1];
        let mut written = [0.0; SEGMENT];
        for (index, run) in samples.chunks_mut(whole).enumerate() {
            let len = run.len();
            // `history[n]` and `history[n + 1]` are the older and newer
            // samples around the read of frame `n`.
            self.delay.copy_from(
                self.delay.next.wrapping_sub(whole + 1),
                &mut history[..=len],
            );
            let (older, newer) = (&history[..len], &history[1..=len]);
            for (n, (((sample, written), &older), &newer)) in run
                .iter_mut()
                .zip(&mut written)
                .zip(older)
                .zip(newer)
                .enumerate()
            {
                let gain = gain(index * whole + n);
                let delayed = newer + fraction * (older - newer);
                let output = flush_subnormal(delayed - gain * *sample);
                *written = flush_subnormal(*sample + gain * output);
                *sample = output;
            }
            self.delay.write(&written[..len]);
        }
    }
}

/// The eight-line FDN: delay lines, absorption filters, the Hadamard
/// feedback matrix and the stereo injection and output vectors.
#[derive(Debug)]
pub(crate) struct Fdn {
    lines: [DelayLine; LINES],
    absorption_state: [f32; LINES],
    absorption_gain: [f32; LINES],
    absorption_pole: [f32; LINES],
    /// `k - 1` of each line's bass shelf; 0 is off.
    bass_shelf: [f32; LINES],
    bass_pole: f32,
    bass_state: [f32; LINES],
}

impl Fdn {
    /// Allocates line `i` for delays up to `max_frames[i]`.
    pub(crate) fn new(max_frames: [f64; LINES], rate: f64) -> Self {
        Self {
            lines: max_frames.map(DelayLine::new),
            absorption_state: [0.0; LINES],
            absorption_gain: [0.0; LINES],
            absorption_pole: [0.0; LINES],
            bass_shelf: [0.0; LINES],
            bass_pole: one_pole(BASS_CROSSOVER_HZ, rate),
            bass_state: [0.0; LINES],
        }
    }

    /// Designs the absorption filters at the 48 kHz reference rate.
    /// `high_decay_ratio` is the Nyquist RT60 over the DC RT60, and
    /// `bass_decay_ratio` the DC RT60 of the bass shelf over the DC RT60
    /// (1 is no shelf).
    ///
    /// A ratio of exactly 1 gives the exponent of the DC gain, and a rate of
    /// 48 kHz a power of exactly 1, so those cases skip the libm call: its
    /// result would have the same bits.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::float_cmp,
        reason = "stable filter coefficients are in the f32 range; exact ratios skip a libm call"
    )]
    pub(crate) fn design(
        &mut self,
        base_frames: [f64; LINES],
        size: f64,
        rt60_seconds: f64,
        high_decay_ratio: f64,
        bass_decay_ratio: f64,
        rate: f64,
    ) {
        let decay_gain = |ratio: f64, gain: f64, delay_seconds: f64| {
            if ratio == 1.0 {
                gain
            } else {
                (-3.0 * std::f64::consts::LN_10 * delay_seconds / (rt60_seconds * ratio)).exp()
            }
        };
        for (i, base_frames) in base_frames.into_iter().enumerate() {
            let delay_seconds = base_frames * size / 48_000.0;
            let gain = (-3.0 * std::f64::consts::LN_10 * delay_seconds / rt60_seconds).exp();
            let high_gain = decay_gain(high_decay_ratio, gain, delay_seconds);
            self.absorption_gain[i] = gain as f32;
            // A ratio of exactly 1 gives the same exponent, so the shelf is 0.
            let bass_gain = decay_gain(bass_decay_ratio, gain, delay_seconds);
            self.bass_shelf[i] = (bass_gain / gain - 1.0) as f32;
            // Limit the 48 kHz pole, then preserve its time constant at this rate.
            let reference_pole =
                ((gain - high_gain) / (gain + high_gain)).min(MAX_REFERENCE_ABSORPTION_POLE);
            self.absorption_pole[i] = if rate == 48_000.0 {
                reference_pole
            } else {
                reference_pole.powf(48_000.0 / rate)
            } as f32;
        }
    }

    /// Runs `input.len()` frames, at most [`SEGMENT`]: in frame `n`, reads
    /// every line at `delays[n]`, then writes feedback plus the injected
    /// input. Writes the left and right wet outputs to `wet`.
    ///
    /// Every delay is longer than a segment, so no read reaches a slot that
    /// the segment writes. So all ring reads run first, then the lines run
    /// as lanes frame by frame (they are independent until the Hadamard
    /// matrix), then all ring writes. Each line does the same operations as
    /// in a frame-by-frame loop.
    #[inline]
    pub(crate) fn run(
        &mut self,
        mut delays: impl FnMut(usize) -> [f64; LINES],
        input: &[[f32; 2]],
        wet: &mut [[f32; 2]],
    ) {
        let len = input.len();
        let mut taps = [[0.0; LINES]; SEGMENT];
        for (n, taps) in taps[..len].iter_mut().enumerate() {
            for ((tap, line), delay) in taps.iter_mut().zip(&self.lines).zip(delays(n)) {
                *tap = flush_subnormal(line.tap_from(line.next + n, delay));
            }
        }
        let absorption_pole = self.absorption_pole;
        let absorption_gain = self.absorption_gain;
        let bass_shelf = self.bass_shelf;
        let bass_pole = self.bass_pole;
        let bass_on = bass_shelf.iter().any(|&shelf| shelf != 0.0);
        let mut absorption_state = self.absorption_state;
        let mut bass_state = self.bass_state;
        let mut writes = [[0.0; SEGMENT]; LINES];
        for (n, ((taps, input), wet)) in taps.iter().zip(input).zip(wet).enumerate() {
            for i in 0..LINES {
                let pole = absorption_pole[i];
                absorption_state[i] =
                    flush_subnormal((1.0 - pole) * taps[i] + pole * absorption_state[i]);
            }
            let mut absorbed = absorption_state;
            if bass_on {
                for i in 0..LINES {
                    if bass_shelf[i] == 0.0 {
                        bass_state[i] = 0.0;
                    } else {
                        bass_state[i] = flush_subnormal(
                            (1.0 - bass_pole) * absorbed[i] + bass_pole * bass_state[i],
                        );
                        absorbed[i] = flush_subnormal(absorbed[i] + bass_shelf[i] * bass_state[i]);
                    }
                }
            } else {
                bass_state = [0.0; LINES];
            }
            let mut feedback: [f32; LINES] =
                std::array::from_fn(|i| flush_subnormal(absorption_gain[i] * absorbed[i]));
            hadamard(&mut feedback);
            // A right sign of -1 makes `left + -right`, which is `left - right`.
            let injection = [
                (INPUT_GAIN * INV_SQRT_8) * (input[0] + input[1]),
                (INPUT_GAIN * INV_SQRT_8) * (input[0] - input[1]),
            ];
            let mut sums = [0.0; 2];
            for i in 0..LINES {
                writes[i][n] = flush_subnormal(feedback[i] + injection[i % 2]);
                sums[0] += LEFT_OUTPUT_SIGNS[i] * taps[i];
                sums[1] += RIGHT_OUTPUT_SIGNS[i] * taps[i];
            }
            *wet = [sums[0] * INV_SQRT_8, sums[1] * INV_SQRT_8];
        }
        self.absorption_state = absorption_state;
        self.bass_state = bass_state;
        for (line, writes) in self.lines.iter_mut().zip(&writes) {
            line.write(&writes[..len]);
        }
    }

    pub(crate) fn reset(&mut self) {
        for line in &mut self.lines {
            line.reset();
        }
        self.absorption_state.fill(0.0);
        self.bass_state.fill(0.0);
    }
}

/// The smoothed controls of one frame.
#[derive(Clone, Copy, Debug, Default)]
struct Controls {
    /// The predelay in frames.
    predelay: f64,
    size: f64,
    width: f32,
    mix: f32,
    early_gain: f32,
    low_pole: f32,
    low_amount: f32,
    high_pole: f32,
}

/// A room, hall, plate, classic or ambience reverb for mono and stereo
/// return buses, with wet low and high cuts, added early reflections and a
/// bass decay control.
#[derive(Debug)]
pub struct Reverb {
    rate: f64,
    width: Width,
    mode: Mode,
    predelay_ms: Smoother,
    decay_ms: Smoother,
    damping_percent: Smoother,
    size_percent: Smoother,
    width_percent: Smoother,
    mix_percent: Smoother,
    early_percent: Smoother,
    bass_decay: Smoother,
    /// The low cut: the pole of its one-pole low-pass, and the amount of
    /// that low-pass to subtract (0 is off).
    low_cut_pole: Smoother,
    low_cut_amount: Smoother,
    /// The pole of the high cut one-pole low-pass (0 is off).
    high_cut_pole: Smoother,
    low_cut_state: [f32; 2],
    high_cut_state: [f32; 2],
    predelays: [DelayLine; 2],
    diffusers: [[AllPass; DIFFUSERS]; 2],
    fdn: Fdn,
    phases: [u32; LINES],
    phase_steps: [u32; LINES],
    coefficient_clock: u8,
    /// The mode and the size, decay, damping and bass decay bits of the last
    /// absorption design. The design depends on nothing else.
    designed: Option<(Mode, [u32; 4])>,
}

impl Reverb {
    fn update_absorption(&mut self) {
        let key = (
            self.mode,
            [
                self.size_percent.value(),
                self.decay_ms.value(),
                self.damping_percent.value(),
                self.bass_decay.value(),
            ]
            .map(f32::to_bits),
        );
        if self.designed == Some(key) {
            return;
        }
        self.designed = Some(key);
        let size = f64::from(self.size_percent.value()) * 0.01;
        let rt60_seconds = f64::from(self.decay_ms.value()) * 0.001;
        let damping = f64::from(self.damping_percent.value()) * 0.01;
        let high_decay_ratio = 1.0 - 0.9 * damping * self.mode.damping_scale();
        self.fdn.design(
            self.mode.line_frames(),
            size,
            rt60_seconds,
            high_decay_ratio,
            f64::from(self.bass_decay.value()),
            self.rate,
        );
    }

    /// The smoothers, in the order that `reset` jumps them.
    fn smoothers(&mut self) -> [&mut Smoother; 11] {
        [
            &mut self.predelay_ms,
            &mut self.decay_ms,
            &mut self.damping_percent,
            &mut self.size_percent,
            &mut self.width_percent,
            &mut self.mix_percent,
            &mut self.early_percent,
            &mut self.bass_decay,
            &mut self.low_cut_pole,
            &mut self.low_cut_amount,
            &mut self.high_cut_pole,
        ]
    }

    /// Ticks every smoother one frame and returns the controls of that
    /// frame.
    fn tick(&mut self) -> Controls {
        self.decay_ms.tick();
        self.damping_percent.tick();
        self.bass_decay.tick();
        Controls {
            predelay: f64::from(self.predelay_ms.tick()) * self.rate * 0.001,
            size: f64::from(self.size_percent.tick()) * 0.01,
            width: self.width_percent.tick() * 0.01,
            mix: self.mix_percent.tick() * 0.01,
            early_gain: self.early_percent.tick() * 0.01,
            low_pole: self.low_cut_pole.tick().clamp(0.0, 1.0),
            low_amount: self.low_cut_amount.tick().clamp(0.0, 1.0),
            high_pole: self.high_cut_pole.tick().clamp(0.0, 1.0),
        }
    }

    /// Processes `C` channels in segments that end where the coefficient
    /// clock wraps, so an absorption design can only fall on the first
    /// frame of a segment. The controls of a segment are ticked before it
    /// renders; the design reads the smoothers after the first tick, as a
    /// per-frame loop would. When every smoother is settled, a tick returns
    /// the same values on every frame, so the segment renders with the
    /// controls of one tick, which lets the compiler hoist their work.
    fn run<const C: usize>(&mut self, channels: &mut [&mut [f32]]) {
        let frames = channels[0].len();
        let mut controls = [Controls::default(); SEGMENT];
        let mut start = 0;
        while start < frames {
            let len =
                (frames - start).min(usize::from(COEFFICIENT_INTERVAL - self.coefficient_clock));
            let controls = &mut controls[..len];
            let settled = self
                .smoothers()
                .iter()
                .all(|smoother| smoother.is_settled());
            controls[0] = self.tick();
            if self.coefficient_clock == 0 {
                self.update_absorption();
            }
            if !settled {
                for control in &mut controls[1..] {
                    *control = self.tick();
                }
            }
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a segment is at most COEFFICIENT_INTERVAL frames"
            )]
            let advanced = self.coefficient_clock + len as u8;
            self.coefficient_clock = advanced % COEFFICIENT_INTERVAL;
            if settled {
                let control = controls[0];
                self.render::<C>(len, |_| control, true, channels, start);
            } else {
                self.render::<C>(len, |n| controls[n], false, channels, start);
            }
            start += len;
        }
    }

    /// Renders `len` frames of `C` channels from frame `start`, with the
    /// controls `controls(n)` in frame `n`, stage by stage: the input path
    /// of each channel, then the FDN, then the output path. Only the FDN
    /// joins the channels. When `settled`, every frame has the same
    /// controls, so the diffusers run block by block.
    fn render<const C: usize>(
        &mut self,
        len: usize,
        controls: impl Fn(usize) -> Controls,
        settled: bool,
        channels: &mut [&mut [f32]],
        start: usize,
    ) {
        let (diffused, early) = self.input::<C>(len, &controls, settled, channels, start);
        let rate_scale = self.rate / 48_000.0;
        let line_frames = self.mode.line_frames().map(|base| base * rate_scale);
        let depth = MODULATION_MS * self.rate * 0.001;
        let steps = self.phase_steps;
        let mut phases = self.phases;
        let mut wet = [[0.0; 2]; SEGMENT];
        let mut delays = [[0.0; LINES]; SEGMENT];
        for (n, delays) in delays[..len].iter_mut().enumerate() {
            let size = controls(n).size;
            for i in 0..LINES {
                let phase = f64::from(phases[i]) / 4_294_967_296.0;
                let triangle = if phase < 0.5 {
                    4.0 * phase - 1.0
                } else {
                    3.0 - 4.0 * phase
                };
                delays[i] = line_frames[i] * size + depth * triangle;
                phases[i] = phases[i].wrapping_add(steps[i]);
            }
        }
        self.fdn
            .run(|n| delays[n], &diffused[..len], &mut wet[..len]);
        self.phases = phases;

        self.output::<C>(&mut wet[..len], &early, &controls, channels, start);
    }

    /// The input path of `len` frames of `C` channels from frame `start`:
    /// the predelay, the early reflections and the diffusers. Returns the
    /// diffused input and the early reflections of each frame.
    fn input<const C: usize>(
        &mut self,
        len: usize,
        controls: &impl Fn(usize) -> Controls,
        settled: bool,
        channels: &[&mut [f32]],
        start: usize,
    ) -> ([[f32; 2]; SEGMENT], [[f32; 2]; SEGMENT]) {
        let rate_scale = self.rate / 48_000.0;
        let ambience = self.mode == Mode::Ambience;
        let mut diffused = [[0.0; 2]; SEGMENT];
        let mut early = [[0.0; 2]; SEGMENT];
        let (diffusion_frames, diffusion_gain) = self.mode.diffusion();
        let diffusion_frames = diffusion_frames.map(|base| base * rate_scale);
        let early_frames = EARLY_FRAMES.map(|base| base * rate_scale);
        for channel in 0..C {
            let (channel_scale, gains) = if channel == 0 {
                (1.0, EARLY_LEFT_GAINS)
            } else {
                (RIGHT_DIFFUSION_SCALE, EARLY_RIGHT_GAINS)
            };
            let predelay_line = &mut self.predelays[channel];
            let diffusers = &mut self.diffusers[channel];
            let mut samples = [0.0; SEGMENT];
            let samples = &mut samples[..len];
            samples.copy_from_slice(&channels[channel][start..start + len]);
            for (n, sample) in samples.iter_mut().enumerate() {
                let control = controls(n);
                let (predelay, size) = (control.predelay, control.size);
                *sample = predelay_line.predelay(*sample, predelay);
                if ambience || control.early_gain > 0.0 {
                    for (base_frames, gain) in early_frames.into_iter().zip(gains) {
                        let frames = predelay + base_frames * size * channel_scale;
                        early[n][channel] += gain * predelay_line.tap_written(frames);
                    }
                }
            }
            if settled {
                let size = controls(0).size;
                for (diffuser, base_frames) in diffusers.iter_mut().zip(diffusion_frames) {
                    diffuser.process_block(samples, base_frames * size * channel_scale, |_| {
                        diffusion_gain
                    });
                }
            } else {
                for (n, sample) in samples.iter_mut().enumerate() {
                    let size = controls(n).size;
                    for (diffuser, base_frames) in diffusers.iter_mut().zip(diffusion_frames) {
                        *sample = diffuser.process(
                            *sample,
                            base_frames * size * channel_scale,
                            diffusion_gain,
                        );
                    }
                }
            }
            for (diffused, &sample) in diffused.iter_mut().zip(samples.iter()) {
                diffused[channel] = sample;
            }
        }

        (diffused, early)
    }

    /// The output path of the frames in `wet` from frame `start`: the early
    /// reflections, the width, the wet cuts and the mix.
    fn output<const C: usize>(
        &mut self,
        wet: &mut [[f32; 2]],
        early: &[[f32; 2]; SEGMENT],
        controls: &impl Fn(usize) -> Controls,
        channels: &mut [&mut [f32]],
        start: usize,
    ) {
        let ambience = self.mode == Mode::Ambience;
        for (n, (wet, early)) in wet.iter_mut().zip(early).enumerate() {
            let control = controls(n);
            let early_gain = control.early_gain;
            if ambience {
                // Ambience has the bank built in at level 1; the control adds to it.
                let early_level = 1.0 + early_gain;
                for channel in 0..C {
                    wet[channel] = flush_subnormal(
                        AMBIENCE_LATE_GAIN * wet[channel] + early_level * early[channel],
                    );
                }
            } else if early_gain > 0.0 {
                for channel in 0..C {
                    wet[channel] = flush_subnormal(wet[channel] + early_gain * early[channel]);
                }
            }
            if C == 2 {
                let mid = 0.5 * (wet[0] + wet[1]);
                let stereo_side = 0.5 * (wet[0] - wet[1]) * control.width;
                *wet = [mid + stereo_side, mid - stereo_side];
            }
            // The wet low cut, then the wet high cut. Each state follows the
            // wet signal even when its cut is off, and an off cut leaves the
            // wet value unchanged, bit for bit.
            let mix = control.mix;
            for channel in 0..C {
                let wet = &mut wet[channel];
                let low = &mut self.low_cut_state[channel];
                let high = &mut self.high_cut_state[channel];
                *low = flush_subnormal((1.0 - control.low_pole) * *wet + control.low_pole * *low);
                if control.low_amount > 0.0 {
                    *wet = flush_subnormal(*wet - control.low_amount * *low);
                }
                if control.high_pole > 0.0 {
                    *high = flush_subnormal(
                        (1.0 - control.high_pole) * *wet + control.high_pole * *high,
                    );
                    *wet = *high;
                } else {
                    *high = *wet;
                }
                let sample = &mut channels[channel][start + n];
                *sample = flush_subnormal((1.0 - mix) * *sample + mix * *wet);
            }
        }
    }
}

/// The normalized eight-point Hadamard transform, in place.
fn hadamard(values: &mut [f32; LINES]) {
    for stride in [1, 2, 4] {
        for start in (0..LINES).step_by(stride * 2) {
            for offset in 0..stride {
                let a = values[start + offset];
                let b = values[start + offset + stride];
                values[start + offset] = a + b;
                values[start + offset + stride] = a - b;
            }
        }
    }
    for value in values {
        *value *= INV_SQRT_8;
    }
}

impl Kernel for Reverb {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::reverb::REVERB_PARAMS;

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "positive phase steps are below 16000 and fit in u32"
    )]
    fn new(config: &KernelConfig) -> Self {
        let rate = f64::from(config.rate().hz());
        let rate_scale = rate / 48_000.0;
        let smoother = |value| Smoother::new(value, config.rate(), PARAM_RAMP_MS);
        // Hall has the longest lines and diffusers of every mode.
        let max_early = EARLY_FRAMES[LINES - 1] * rate_scale * 2.0 * RIGHT_DIFFUSION_SCALE;
        let mut reverb = Self {
            rate,
            width: config.width(),
            mode: Mode::Hall,
            predelay_ms: smoother(20.0),
            decay_ms: smoother(1_800.0),
            damping_percent: smoother(50.0),
            size_percent: smoother(100.0),
            width_percent: smoother(100.0),
            mix_percent: smoother(100.0),
            early_percent: smoother(0.0),
            bass_decay: smoother(1.0),
            low_cut_pole: smoother(one_pole(LOW_CUT_REST_HZ, rate)),
            low_cut_amount: smoother(0.0),
            high_cut_pole: smoother(0.0),
            low_cut_state: [0.0; 2],
            high_cut_state: [0.0; 2],
            predelays: std::array::from_fn(|_| DelayLine::new(0.2 * rate + max_early)),
            diffusers: std::array::from_fn(|_| {
                std::array::from_fn(|stage| AllPass {
                    delay: DelayLine::new(
                        Mode::Hall.diffusion().0[stage] * rate_scale * 2.0 * RIGHT_DIFFUSION_SCALE,
                    ),
                })
            }),
            fdn: Fdn::new(
                Mode::Hall
                    .line_frames()
                    .map(|base| base * rate_scale * 2.0 + MODULATION_MS * rate * 0.001),
                rate,
            ),
            phases: PHASE_SEEDS,
            phase_steps: std::array::from_fn(|i| {
                (MODULATION_HZ[i] * 4_294_967_296.0 / rate).round() as u32
            }),
            coefficient_clock: 0,
            designed: None,
        };
        reverb.update_absorption();
        reverb
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => {
                let Some(mode) = Mode::from_param(value) else {
                    return;
                };
                self.mode = mode;
                // Apply the new mode's absorption on the next frame.
                self.coefficient_clock = 0;
            }
            2 => self.predelay_ms.set_target(value),
            3 => self.decay_ms.set_target(value),
            8 => self.damping_percent.set_target(value),
            5 => self.mix_percent.set_target(value),
            6 => self.size_percent.set_target(value),
            7 => self.width_percent.set_target(value),
            9 => {
                let cutoff = if value > 0.0 {
                    f64::from(value)
                } else {
                    LOW_CUT_REST_HZ
                };
                self.low_cut_pole.set_target(one_pole(cutoff, self.rate));
                self.low_cut_amount
                    .set_target(if value > 0.0 { 1.0 } else { 0.0 });
            }
            10 => {
                let pole = if value >= HIGH_CUT_OFF_HZ {
                    0.0
                } else {
                    one_pole(f64::from(value), self.rate)
                };
                self.high_cut_pole.set_target(pole);
            }
            11 => self.early_percent.set_target(value),
            12 => self.bass_decay.set_target(value),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        match self.width {
            Width::Mono => self.run::<1>(channels),
            Width::Stereo => self.run::<2>(channels),
        }
    }

    fn reset(&mut self) {
        for predelay in &mut self.predelays {
            predelay.reset();
        }
        for channel in &mut self.diffusers {
            for diffuser in channel {
                diffuser.delay.reset();
            }
        }
        self.fdn.reset();
        self.low_cut_state = [0.0; 2];
        self.high_cut_state = [0.0; 2];
        self.phases = PHASE_SEEDS;
        self.coefficient_clock = 0;
        for smoother in self.smoothers() {
            smoother.jump(smoother.target());
        }
        self.update_absorption();
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "test frame counts and bounded sample values fit these casts"
)]
mod tests {
    use super::*;

    fn configured(rate: SampleRate, width: Width, params: &[(u16, f32)]) -> Reverb {
        let config = KernelConfig::new(rate, width, 1024).unwrap();
        let mut reverb = Reverb::new(&config);
        for &(id, value) in params {
            reverb.set_param(ParamId(id), value);
        }
        reverb.reset();
        reverb
    }

    fn render(reverb: &mut Reverb, audio: &mut [Vec<f32>], block: usize) {
        if audio.len() == 1 {
            for chunk in audio[0].chunks_mut(block) {
                reverb.process(&mut [chunk]);
            }
        } else {
            let (left, right) = audio.split_at_mut(1);
            for (left, right) in left[0].chunks_mut(block).zip(right[0].chunks_mut(block)) {
                reverb.process(&mut [left, right]);
            }
        }
    }

    fn impulse(rate: SampleRate, seconds: usize, width: Width) -> Vec<Vec<f32>> {
        let mut audio = vec![vec![0.0; rate.hz() as usize * seconds]; width.channels()];
        for channel in &mut audio {
            channel[0] = 1.0;
        }
        audio
    }

    fn measured_rt60(audio: &[f32], rate: SampleRate) -> f64 {
        let mut energy = vec![0.0; audio.len()];
        let mut sum = 0.0;
        for (i, &sample) in audio.iter().enumerate().rev() {
            sum += f64::from(sample).powi(2);
            energy[i] = sum;
        }
        let total = energy[0];
        assert!(total > 0.0);
        let (mut count, mut time_sum, mut db_sum, mut time_square_sum, mut time_db_sum) =
            (0.0, 0.0, 0.0, 0.0, 0.0);
        for (i, energy) in energy.into_iter().enumerate() {
            let db = 10.0 * (energy / total).log10();
            if (-35.0..=-5.0).contains(&db) {
                let time = i as f64 / f64::from(rate.hz());
                count += 1.0;
                time_sum += time;
                db_sum += db;
                time_square_sum += time * time;
                time_db_sum += time * db;
            }
        }
        assert!(count > 100.0);
        let slope = (count * time_db_sum - time_sum * db_sum)
            / (count * time_square_sum - time_sum * time_sum);
        -60.0 / slope
    }

    #[test]
    fn reverb_rt60_matches_two_decay_settings() {
        for rate in SampleRate::ALL {
            // Hall and Classic. Ambience's early reflections bend the energy curve.
            for (mode, decay_ms) in [(1.0, 800.0), (1.0, 2_400.0), (3.0, 800.0), (3.0, 2_400.0)] {
                let mut reverb =
                    configured(rate, Width::Mono, &[(1, mode), (3, decay_ms), (8, 0.0)]);
                let mut audio = impulse(rate, 10, Width::Mono);
                render(&mut reverb, &mut audio, 1024);
                let measured = measured_rt60(&audio[0], rate);
                let target = f64::from(decay_ms) * 0.001;
                println!(
                    "RT60 {rate:?}, mode={mode}, target={target:.3} s, measured={measured:.3} s"
                );
                assert!(
                    (measured / target - 1.0).abs() <= 0.15,
                    "rate={rate:?}, mode={mode}, target={target}, measured={measured}"
                );
            }
        }
    }

    #[test]
    fn reverb_absorption_matches_dc_and_reference_nyquist_decay() {
        for rate in SampleRate::ALL {
            for mode in [0.0, 1.0, 2.0, 3.0, 4.0] {
                for size in [50.0, 200.0] {
                    for decay_ms in [200.0, 10_000.0] {
                        for damping in [0.0, 50.0, 100.0] {
                            let reverb = configured(
                                rate,
                                Width::Mono,
                                &[(1, mode), (3, decay_ms), (6, size), (8, damping)],
                            );
                            for i in 0..LINES {
                                let delay_seconds = reverb.mode.line_frames()[i]
                                    * (f64::from(size) * 0.01)
                                    / 48_000.0;
                                let gain = f64::from(reverb.fdn.absorption_gain[i]);
                                // Undo rate matching before checking the 24 kHz reference gain.
                                let reference_pole = f64::from(reverb.fdn.absorption_pole[i])
                                    .powf(f64::from(rate.hz()) / 48_000.0);
                                let reference_nyquist_gain =
                                    gain * (1.0 - reference_pole) / (1.0 + reference_pole);
                                let low_rt60 =
                                    -3.0 * std::f64::consts::LN_10 * delay_seconds / gain.ln();
                                let high_rt60 = -3.0 * std::f64::consts::LN_10 * delay_seconds
                                    / reference_nyquist_gain.ln();
                                let target = f64::from(decay_ms) * 0.001;
                                let requested_high = target
                                    * (1.0
                                        - 0.9
                                            * (f64::from(damping) * 0.01)
                                            * reverb.mode.damping_scale());
                                let reference_nyquist_floor = gain
                                    * (1.0 - MAX_REFERENCE_ABSORPTION_POLE)
                                    / (1.0 + MAX_REFERENCE_ABSORPTION_POLE);
                                let pole_limited_rt60 =
                                    -3.0 * std::f64::consts::LN_10 * delay_seconds
                                        / reference_nyquist_floor.ln();
                                let high_target = requested_high.max(pole_limited_rt60);
                                assert!((low_rt60 / target - 1.0).abs() < 1e-4);
                                assert!((high_rt60 / high_target - 1.0).abs() < 1e-4);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[allow(
        clippy::cast_sign_loss,
        reason = "maximum delays are positive and below 20000 frames"
    )]
    fn reverb_maximum_delay_reads_keep_the_impulse() {
        fn check_tap(line: &mut DelayLine, delay: f64) {
            let whole = delay.floor() as usize;
            let fraction = (delay - delay.floor()) as f32;
            line.push(1.0);
            for _ in 1..whole {
                line.push(0.0);
            }
            assert_eq!(line.tap(delay).to_bits(), (1.0 - fraction).to_bits());
            line.push(0.0);
            assert_eq!(line.tap(delay).to_bits(), fraction.to_bits());
        }

        // Every mode fits the Hall allocation.
        for mode in [Mode::Room, Mode::Plate, Mode::Classic, Mode::Ambience] {
            let (diffusers, _) = mode.diffusion();
            assert!(
                mode.line_frames()
                    .iter()
                    .zip(Mode::Hall.line_frames())
                    .all(|(a, b)| *a <= b)
            );
            assert!(
                diffusers
                    .iter()
                    .zip(Mode::Hall.diffusion().0)
                    .all(|(a, b)| *a <= b)
            );
        }
        for rate in SampleRate::ALL {
            let mut reverb = configured(rate, Width::Stereo, &[(2, 200.0), (6, 200.0)]);
            let hz = f64::from(rate.hz());
            for (line, base) in reverb.fdn.lines.iter_mut().zip(Mode::Hall.line_frames()) {
                check_tap(line, base * hz / 48_000.0 * 2.0 + 0.0001 * hz);
            }
            for channel in &mut reverb.diffusers {
                for (diffuser, base) in channel.iter_mut().zip(Mode::Hall.diffusion().0) {
                    check_tap(&mut diffuser.delay, base * hz / 48_000.0 * 2.0 * 1.113);
                }
            }
            let max_predelay = 0.2 * hz;
            let max_early = EARLY_FRAMES[LINES - 1] * hz / 48_000.0 * 2.0 * 1.113;
            for predelay in &mut reverb.predelays {
                check_tap(predelay, max_predelay + max_early);
                predelay.reset();
                assert_eq!(predelay.predelay(1.0, max_predelay).to_bits(), 0);
                for _ in 1..max_predelay as usize {
                    assert_eq!(predelay.predelay(0.0, max_predelay).to_bits(), 0);
                }
                assert_eq!(
                    predelay.predelay(0.0, max_predelay).to_bits(),
                    1.0_f32.to_bits()
                );
            }
            // Exercise process at the maximum delays, including the modulation peak.
            reverb.reset();
            reverb.phases.fill(0x8000_0000);
            reverb.process(&mut [&mut [1.0], &mut [1.0]]);
            reverb.set_param(ParamId(1), 4.0);
            reverb.process(&mut [&mut [1.0], &mut [1.0]]);
        }
    }

    #[test]
    fn reverb_mode_change_updates_next_frame_and_keeps_state() {
        for rate in SampleRate::ALL {
            let mut reverb = configured(rate, Width::Stereo, &[]);
            let mut control = configured(rate, Width::Stereo, &[]);
            let mut warmup = impulse(rate, 1, Width::Stereo);
            for channel in &mut warmup {
                channel.truncate(rate.hz() as usize / 4 + 7);
            }
            let mut control_audio = warmup.clone();
            render(&mut reverb, &mut warmup, 1024);
            render(&mut control, &mut control_audio, 1024);
            assert_ne!(reverb.coefficient_clock, 0);
            assert!(
                reverb
                    .fdn
                    .absorption_state
                    .iter()
                    .any(|&state| state != 0.0)
            );

            reverb.set_param(ParamId(1), 0.0);
            assert!(matches!(reverb.mode, Mode::Room));
            assert_eq!(reverb.phases, control.phases);
            assert_eq!(
                reverb.fdn.absorption_state.map(f32::to_bits),
                control.fdn.absorption_state.map(f32::to_bits)
            );
            let rings = reverb
                .predelays
                .iter()
                .chain(reverb.diffusers.iter().flatten().map(|stage| &stage.delay))
                .chain(&reverb.fdn.lines);
            let control_rings = control
                .predelays
                .iter()
                .chain(control.diffusers.iter().flatten().map(|stage| &stage.delay))
                .chain(&control.fdn.lines);
            for (ring, control_ring) in rings.zip(control_rings) {
                assert_eq!(ring.next, control_ring.next);
                assert_eq!(ring.samples, control_ring.samples);
            }
            // Change only the mode and clock in the control instance.
            control.mode = Mode::Room;
            control.coefficient_clock = 0;
            reverb.process(&mut [&mut [0.0], &mut [0.0]]);
            control.process(&mut [&mut [0.0], &mut [0.0]]);
            let fresh_room = configured(rate, Width::Stereo, &[(1, 0.0)]);
            assert_eq!(
                reverb.fdn.absorption_gain.map(f32::to_bits),
                fresh_room.fdn.absorption_gain.map(f32::to_bits)
            );
            assert_eq!(
                reverb.fdn.absorption_pole.map(f32::to_bits),
                fresh_room.fdn.absorption_pole.map(f32::to_bits)
            );

            reverb.set_param(ParamId(1), 1.5);
            reverb.set_param(ParamId(4), 1_000.0);
            assert!(matches!(reverb.mode, Mode::Room));
            assert_eq!(reverb.coefficient_clock, control.coefficient_clock);
            let mut audio = impulse(rate, 1, Width::Stereo);
            let mut control_audio = audio.clone();
            render(&mut reverb, &mut audio, 1024);
            render(&mut control, &mut control_audio, 1024);
            assert_eq!(audio, control_audio);
        }
    }

    fn noise(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 8) as f32 / 8_388_608.0 - 1.0
    }

    #[test]
    fn reverb_maximum_decay_is_finite_and_bounded_for_twenty_seconds() {
        for rate in SampleRate::ALL {
            // Every mode at the defaults of the new controls, then Hall (the
            // longest lines) and Plate (the shortest) with the longest bass
            // decay and every early reflection.
            for (mode, bass, early) in [0.0, 1.0, 2.0, 3.0, 4.0]
                .map(|mode| (mode, 1.0, 0.0))
                .into_iter()
                .chain([(1.0, 2.0, 100.0), (2.0, 2.0, 100.0)])
            {
                let mut reverb = configured(
                    rate,
                    Width::Stereo,
                    &[
                        (1, mode),
                        (2, 200.0),
                        (3, 10_000.0),
                        (8, 0.0),
                        (6, 50.0),
                        (11, early),
                        (12, bass),
                    ],
                );
                let mut seed = 0x1234_5678;
                let mut left = [0.0; 1024];
                let mut right = [0.0; 1024];
                let mut remaining = rate.hz() as usize * 20;
                while remaining > 0 {
                    let frames = remaining.min(1024);
                    for i in 0..frames {
                        left[i] = noise(&mut seed);
                        right[i] = noise(&mut seed);
                    }
                    reverb.process(&mut [&mut left[..frames], &mut right[..frames]]);
                    for &sample in left[..frames].iter().chain(&right[..frames]) {
                        assert!(
                            sample.is_finite() && sample.abs() < 8.0,
                            "{rate:?}, {mode}, bass {bass}, {sample}"
                        );
                    }
                    remaining -= frames;
                }
            }
        }
    }

    #[test]
    fn reverb_stereo_tail_is_decorrelated_and_width_zero_is_mono() {
        for rate in SampleRate::ALL {
            for mode in [0.0, 1.0, 2.0, 3.0, 4.0] {
                let mut reverb = configured(rate, Width::Stereo, &[(1, mode)]);
                let mut audio = impulse(rate, 3, Width::Stereo);
                render(&mut reverb, &mut audio, 128);
                let start = rate.hz() as usize / 10;
                let end = rate.hz() as usize * 2;
                let (mut cross, mut left_energy, mut right_energy) = (0.0, 0.0, 0.0);
                for (&left, &right) in audio[0][start..end].iter().zip(&audio[1][start..end]) {
                    let left = f64::from(left);
                    let right = f64::from(right);
                    cross += left * right;
                    left_energy += left * left;
                    right_energy += right * right;
                }
                let correlation = cross / (left_energy * right_energy).sqrt();
                println!("Stereo correlation {rate:?}, mode={mode}, r={correlation:.4}");
                assert!(correlation.abs() < 0.35, "{rate:?}, {mode}, {correlation}");
                reverb.set_param(ParamId(7), 0.0);
                reverb.reset();
                let mut audio = impulse(rate, 1, Width::Stereo);
                render(&mut reverb, &mut audio, 1024);
                assert_eq!(audio[0], audio[1]);
            }
        }
    }

    #[test]
    fn reverb_is_deterministic_block_invariant_and_resettable() {
        for (rate, width, mode) in SampleRate::ALL
            .into_iter()
            .flat_map(|rate| Width::ALL.map(|width| (rate, width)))
            .flat_map(|(rate, width)| [1.0, 4.0].map(|mode| (rate, width, mode)))
        {
            {
                let mut source = impulse(rate, 1, width);
                let mut seed = 0x89ab_cdef;
                for channel in &mut source {
                    for sample in channel {
                        *sample = noise(&mut seed);
                    }
                }
                let mut first = configured(rate, width, &[(1, mode)]);
                let mut second = configured(rate, width, &[(1, mode)]);
                let mut a = source.clone();
                let mut b = source.clone();
                // Compare moving parameters too. Updates start at the same frame.
                for reverb in [&mut first, &mut second] {
                    reverb.set_param(ParamId(3), 2_700.0);
                    reverb.set_param(ParamId(8), 75.0);
                    reverb.set_param(ParamId(6), 120.0);
                    reverb.set_param(ParamId(9), 300.0);
                    reverb.set_param(ParamId(10), 6_000.0);
                    reverb.set_param(ParamId(11), 50.0);
                    reverb.set_param(ParamId(12), 1.5);
                }
                render(&mut first, &mut a, 1024);
                render(&mut second, &mut b, 7);
                assert_eq!(a, b);
                first.reset();
                second.reset();
                let mut a = source.clone();
                let mut b = source.clone();
                render(&mut first, &mut a, 1);
                render(&mut second, &mut b, 1024);
                assert_eq!(a, b);
                let mut fresh = configured(
                    rate,
                    width,
                    &[
                        (1, mode),
                        (3, 2_700.0),
                        (8, 75.0),
                        (6, 120.0),
                        (9, 300.0),
                        (10, 6_000.0),
                        (11, 50.0),
                        (12, 1.5),
                    ],
                );
                let mut c = source;
                render(&mut fresh, &mut c, 128);
                assert_eq!(a, c);
            }
        }
    }

    /// Ambience is a short space: most of its energy is in the early
    /// reflections. Hall is not.
    #[test]
    fn ambience_energy_is_mostly_early() {
        for rate in SampleRate::ALL {
            let early_fraction = |mode: f32| {
                let mut reverb = configured(rate, Width::Mono, &[(1, mode), (2, 0.0)]);
                let mut audio = impulse(rate, 3, Width::Mono);
                render(&mut reverb, &mut audio, 1024);
                let energy = |samples: &[f32]| {
                    samples
                        .iter()
                        .map(|&sample| f64::from(sample).powi(2))
                        .sum::<f64>()
                };
                let early_end = 3 * rate.hz() as usize / 100;
                energy(&audio[0][..early_end]) / energy(&audio[0])
            };
            let ambience = early_fraction(4.0);
            let hall = early_fraction(1.0);
            println!("Early energy {rate:?}: ambience={ambience:.3}, hall={hall:.3}");
            assert!(ambience > 0.5, "{rate:?}, {ambience}");
            assert!(hall < 0.1, "{rate:?}, {hall}");
        }
    }

    #[test]
    fn reverb_predelay_moves_the_wet_onset_and_dry_has_zero_latency() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut immediate = configured(rate, width, &[(2, 0.0)]);
                let mut delayed = configured(rate, width, &[(2, 100.0)]);
                let mut a = impulse(rate, 1, width);
                let mut b = a.clone();
                render(&mut immediate, &mut a, 1024);
                render(&mut delayed, &mut b, 1024);
                let onset =
                    |samples: &[f32]| samples.iter().position(|&sample| sample != 0.0).unwrap();
                // The LFO runs during predelay, so the FDN onset can move by one frame.
                let shift = onset(&b[0]) - onset(&a[0]);
                assert!(shift.abs_diff(rate.hz() as usize / 10) <= 1);
                let mut dry = configured(rate, width, &[(5, 0.0)]);
                let mut audio = impulse(rate, 1, width);
                let input = audio.clone();
                render(&mut dry, &mut audio, 1024);
                assert_eq!(audio, input);
                assert_eq!(Reverb::latency(rate), 0);
            }
        }
    }

    /// The squared magnitude of the DFT of `samples` at `hz`.
    fn band_energy(samples: &[f32], hz: f64, rate: SampleRate) -> f64 {
        let omega = std::f64::consts::TAU * hz / f64::from(rate.hz());
        let (mut re, mut im) = (0.0, 0.0);
        for (n, &sample) in samples.iter().enumerate() {
            let phase = omega * n as f64;
            re += f64::from(sample) * phase.cos();
            im -= f64::from(sample) * phase.sin();
        }
        re * re + im * im
    }

    /// The wet cuts are first-order filters on the wet output: each one
    /// cuts its stop band and leaves its pass band.
    #[test]
    fn reverb_wet_low_and_high_cuts_shape_the_tail() {
        for rate in SampleRate::ALL {
            let response = |params: &[(u16, f32)]| {
                let mut params = params.to_vec();
                params.push((3, 800.0));
                let mut reverb = configured(rate, Width::Mono, &params);
                let mut audio = impulse(rate, 3, Width::Mono);
                render(&mut reverb, &mut audio, 1024);
                audio.remove(0)
            };
            let plain = response(&[]);
            let low_cut = response(&[(9, 500.0)]);
            let high_cut = response(&[(10, 1_000.0)]);
            let db = |cut: &[f32], hz: f64| {
                10.0 * (band_energy(cut, hz, rate) / band_energy(&plain, hz, rate)).log10()
            };
            println!(
                "Wet cuts {rate:?}: low cut {:.1} dB at 50 Hz, {:.1} dB at 8 kHz; \
                 high cut {:.1} dB at 50 Hz, {:.1} dB at 8 kHz",
                db(&low_cut, 50.0),
                db(&low_cut, 8_000.0),
                db(&high_cut, 50.0),
                db(&high_cut, 8_000.0)
            );
            assert!(db(&low_cut, 50.0) < -12.0, "{rate:?}");
            assert!(db(&low_cut, 8_000.0).abs() < 0.5, "{rate:?}");
            assert!(db(&high_cut, 8_000.0) < -12.0, "{rate:?}");
            assert!(db(&high_cut, 50.0).abs() < 0.5, "{rate:?}");
        }
    }

    /// A cut at its off value, set after creation, leaves the output bit
    /// for bit as it was: 0 Hz and 20 kHz are exact bypasses, and so are
    /// no early reflections and a bass decay of 1.
    #[test]
    fn reverb_new_controls_at_their_off_values_are_exact_bypasses() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                for mode in [0.0, 1.0, 2.0, 3.0, 4.0] {
                    let mut plain = configured(rate, width, &[(1, mode)]);
                    // Move every new control away and back, then settle.
                    let mut moved = configured(
                        rate,
                        width,
                        &[(1, mode), (9, 400.0), (10, 2_000.0), (11, 80.0), (12, 0.5)],
                    );
                    for (id, value) in [(9, 0.0), (10, 20_000.0), (11, 0.0), (12, 1.0)] {
                        moved.set_param(ParamId(id), value);
                    }
                    moved.reset();
                    assert!(moved.fdn.bass_shelf.iter().all(|&shelf| shelf == 0.0));
                    let mut a = impulse(rate, 1, width);
                    let mut b = a.clone();
                    render(&mut plain, &mut a, 1024);
                    render(&mut moved, &mut b, 1024);
                    let bits = |audio: &[Vec<f32>]| -> Vec<u32> {
                        audio
                            .iter()
                            .flatten()
                            .map(|sample| sample.to_bits())
                            .collect()
                    };
                    assert_eq!(bits(&a), bits(&b), "{rate:?} {width:?} mode {mode}");
                }
            }
        }
    }

    /// Early reflections add the tap bank to every mode. Ambience has the
    /// bank built in, so the control adds to it.
    #[test]
    fn reverb_early_reflections_add_early_energy() {
        for rate in SampleRate::ALL {
            let early_fraction = |mode: f32, early: f32| {
                let mut reverb = configured(rate, Width::Mono, &[(1, mode), (2, 0.0), (11, early)]);
                let mut audio = impulse(rate, 3, Width::Mono);
                render(&mut reverb, &mut audio, 1024);
                let energy = |samples: &[f32]| {
                    samples
                        .iter()
                        .map(|&sample| f64::from(sample).powi(2))
                        .sum::<f64>()
                };
                let early_end = 3 * rate.hz() as usize / 100;
                energy(&audio[0][..early_end]) / energy(&audio[0])
            };
            for mode in [0.0, 1.0, 2.0, 3.0] {
                let none = early_fraction(mode, 0.0);
                let full = early_fraction(mode, 100.0);
                println!("Early energy {rate:?}, mode={mode}: 0% {none:.3}, 100% {full:.3}");
                assert!(full > none + 0.05, "{rate:?} mode {mode}: {none} {full}");
            }
            assert!(early_fraction(4.0, 100.0) > early_fraction(4.0, 0.0));
        }
    }

    /// Bass decay sets the DC RT60 of each line to `bass_decay` times the
    /// decay; at the reference Nyquist the shelf has almost no effect.
    #[test]
    fn reverb_bass_decay_scales_the_low_frequency_rt60() {
        for rate in SampleRate::ALL {
            for bass in [0.5_f32, 1.0, 2.0] {
                let reverb = configured(rate, Width::Mono, &[(3, 1_500.0), (12, bass)]);
                for i in 0..LINES {
                    let delay_seconds = reverb.mode.line_frames()[i] / 48_000.0;
                    let dc_gain = f64::from(reverb.fdn.absorption_gain[i])
                        * (1.0 + f64::from(reverb.fdn.bass_shelf[i]));
                    let low_rt60 = -3.0 * std::f64::consts::LN_10 * delay_seconds / dc_gain.ln();
                    let target = 1.5 * f64::from(bass);
                    assert!((low_rt60 / target - 1.0).abs() < 1e-4, "{rate:?} {bass}");
                }
            }
            // The late tail keeps more low end with a longer bass decay.
            let late_bass = |bass: f32| {
                let mut reverb = configured(rate, Width::Mono, &[(3, 1_500.0), (12, bass)]);
                let mut audio = impulse(rate, 4, Width::Mono);
                render(&mut reverb, &mut audio, 1024);
                let tail = &audio[0][rate.hz() as usize..];
                band_energy(tail, 60.0, rate) / band_energy(tail, 4_000.0, rate)
            };
            let (short, unity, long) = (late_bass(0.5), late_bass(1.0), late_bass(2.0));
            println!("Late 60 Hz / 4 kHz {rate:?}: {short:.3e} {unity:.3e} {long:.3e}");
            assert!(short < unity && unity < long, "{rate:?}");
        }
    }
}
