//! A compressor with eight circuit-family models. The contract is
//! `spec/dsp/character.md`.
//!
//! Every model shares one signal path: a linked key detector, a log-domain
//! gain computer, a two-stage follower, the gain, and a 2x oversampled colour
//! shaper. A model only selects fixed traits from [`MODELS`]. The shaper adds
//! a residual to a 32-frame delay of the compressed signal, so colour 0 is an
//! exact delay and the latency is the same for every model.

use super::dynamics::{KeyFrame, high_pass_coefficient, parallel_gain, time_step, write_listen};
use super::saturation::{LANES, PHASE_TAPS, half_band_odd_sums};
use crate::{
    Kernel, KernelConfig, MeterDesc, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother,
    db_to_gain, flush_subnormal, gain_to_db,
};

const LEVEL_FLOOR: f32 = 1e-20;
const POWER_FLOOR: f32 = 1e-30;
const RMS_MS: f32 = 10.0;
const VU_MS: f32 = 15.0;
const DC_BLOCK_HZ: f32 = 5.0;
const CENTRE: usize = PHASE_TAPS / 2;
/// The frames that a block runs at a time.
const CHUNK_FRAMES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Topology {
    /// The detector reads the input.
    FeedForward,
    /// The detector reads the input less the last gain reduction.
    Feedback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Detector {
    /// The rectified key, sample by sample.
    Peak,
    /// A 10 ms one-pole mean square of the key.
    Rms,
    /// Two 15 ms one-poles on the rectified key: a critically damped average.
    Vu,
}

#[derive(Clone, Copy, Debug)]
enum Knee {
    /// A quadratic knee of this width in dB, centred on the threshold.
    Centred(f32),
    /// A quadratic knee of this width in dB that starts at the threshold, so
    /// the ratio rises with the level.
    Upper(f32),
}

impl Knee {
    /// The level excess in dB that the ratio slope multiplies.
    fn excess(self, over: f32) -> f32 {
        match self {
            Self::Centred(width) => {
                if width == 0.0 || over >= width * 0.5 {
                    over.max(0.0)
                } else if over <= -width * 0.5 {
                    0.0
                } else {
                    (over + width * 0.5).powi(2) / (2.0 * width)
                }
            }
            Self::Upper(width) => {
                if over <= 0.0 {
                    0.0
                } else if over < width {
                    over * over / (2.0 * width)
                } else {
                    over - width * 0.5
                }
            }
        }
    }
}

/// How a model reads a ratio or time parameter.
#[derive(Clone, Copy, Debug)]
enum Rule {
    /// Clamp to `min..=max`.
    Range(f32, f32),
    /// Snap to the nearest step on a log scale. A tie takes the lower step.
    Steps(&'static [f32]),
}

impl Rule {
    fn apply(self, value: f32) -> f32 {
        match self {
            Self::Range(min, max) => value.clamp(min, max),
            Self::Steps(steps) => {
                let mut best = steps[0];
                for &step in &steps[1..] {
                    if (value / step).ln().abs() < (value / best).ln().abs() {
                        best = step;
                    }
                }
                best
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Colour {
    /// A fixed-drive shaper, blended by the colour amount.
    Blend { drive_db: f32, bias: f32 },
    /// As `Blend`, but the blend also rises with the gain reduction.
    Reactive { drive_db: f32, bias: f32 },
    /// The full shaper. The colour amount sets the drive, 12 to 30 dB.
    Drive { bias: f32 },
}

/// The fixed traits of one model.
#[derive(Debug)]
struct Model {
    topology: Topology,
    detector: Detector,
    knee: Knee,
    ratio: Rule,
    attack: Rule,
    release: Rule,
    /// The fast release when auto release is on, in ms.
    auto_release_ms: f32,
    /// The slow release stage is this many times the fast release.
    slow_factor: f32,
    /// The time constant that charges the slow stage, in ms.
    charge_ms: f32,
    /// The part of the slow stage that holds the reduction.
    hold: f32,
    /// The two-stage release is always on, not only with auto release.
    always_two_stage: bool,
    colour: Colour,
}

impl Model {
    /// The reduction target in dB for a level `over` dB above the
    /// threshold. A feedback model reads `over` after the last reduction.
    fn target_db(&self, over: f32, ratio: f32) -> f32 {
        let slope = match self.topology {
            Topology::FeedForward => 1.0 - ratio.recip(),
            Topology::Feedback => ratio - 1.0,
        };
        slope * self.knee.excess(over)
    }

    /// The settled reduction in dB for a level `over` dB above the
    /// threshold. A feedback model settles where `R = target(over - R)`:
    /// `R - target(over - R)` rises with `R`, so bisection finds it in
    /// `0..=target(over)`.
    fn settled_db(&self, over: f32, ratio: f32) -> f32 {
        let open = self.target_db(over, ratio);
        if self.topology == Topology::FeedForward {
            return open;
        }
        let (mut low, mut high) = (0.0_f32, open);
        for _ in 0..40 {
            let middle = 0.5 * (low + high);
            if middle < self.target_db(over - middle, ratio) {
                low = middle;
            } else {
                high = middle;
            }
        }
        0.5 * (low + high)
    }
}

const ANY_RATIO: Rule = Rule::Range(1.0, 20.0);

static MODELS: [Model; 8] = [
    // VCA: clean, fast, soft knee.
    Model {
        topology: Topology::FeedForward,
        detector: Detector::Peak,
        knee: Knee::Centred(6.0),
        ratio: ANY_RATIO,
        attack: Rule::Range(0.1, 100.0),
        release: Rule::Range(10.0, 4_000.0),
        auto_release_ms: 40.0,
        slow_factor: 20.0,
        charge_ms: 300.0,
        hold: 0.5,
        always_two_stage: false,
        colour: Colour::Blend {
            drive_db: 3.0,
            bias: 0.0,
        },
    },
    // VCA VU: averaging detector, hard knee.
    Model {
        topology: Topology::FeedForward,
        detector: Detector::Vu,
        knee: Knee::Centred(0.0),
        ratio: ANY_RATIO,
        attack: Rule::Range(0.1, 100.0),
        release: Rule::Range(10.0, 4_000.0),
        auto_release_ms: 80.0,
        slow_factor: 20.0,
        charge_ms: 500.0,
        hold: 0.5,
        always_two_stage: false,
        colour: Colour::Blend {
            drive_db: 6.0,
            bias: 0.0,
        },
    },
    // Bus: stepped controls and a program-dependent auto release.
    Model {
        topology: Topology::FeedForward,
        detector: Detector::Peak,
        knee: Knee::Centred(3.0),
        ratio: Rule::Steps(&[2.0, 4.0, 10.0]),
        attack: Rule::Steps(&[0.1, 0.3, 1.0, 3.0, 10.0, 30.0]),
        release: Rule::Steps(&[100.0, 300.0, 600.0, 1_200.0]),
        auto_release_ms: 100.0,
        slow_factor: 12.0,
        charge_ms: 400.0,
        hold: 0.5,
        always_two_stage: false,
        colour: Colour::Blend {
            drive_db: 6.0,
            bias: 0.0,
        },
    },
    // FET: feedback, very fast attack, stepped ratios.
    Model {
        topology: Topology::Feedback,
        detector: Detector::Peak,
        knee: Knee::Centred(2.0),
        ratio: Rule::Steps(&[4.0, 8.0, 12.0, 20.0]),
        attack: Rule::Range(0.02, 0.8),
        release: Rule::Range(50.0, 1_100.0),
        auto_release_ms: 50.0,
        slow_factor: 16.0,
        charge_ms: 250.0,
        hold: 0.5,
        always_two_stage: false,
        colour: Colour::Blend {
            drive_db: 9.0,
            bias: 0.15,
        },
    },
    // Opto: feedback, RMS, wide knee, two-stage release.
    Model {
        topology: Topology::Feedback,
        detector: Detector::Rms,
        knee: Knee::Centred(10.0),
        ratio: ANY_RATIO,
        attack: Rule::Range(1.0, 100.0),
        release: Rule::Range(20.0, 500.0),
        auto_release_ms: 60.0,
        slow_factor: 10.0,
        charge_ms: 300.0,
        hold: 0.5,
        always_two_stage: true,
        colour: Colour::Blend {
            drive_db: 6.0,
            bias: 0.05,
        },
    },
    // Opto tube: slower opto with a longer memory and even harmonics.
    Model {
        topology: Topology::Feedback,
        detector: Detector::Rms,
        knee: Knee::Centred(12.0),
        ratio: ANY_RATIO,
        attack: Rule::Range(5.0, 100.0),
        release: Rule::Range(30.0, 500.0),
        auto_release_ms: 60.0,
        slow_factor: 20.0,
        charge_ms: 600.0,
        hold: 0.5,
        always_two_stage: true,
        colour: Colour::Blend {
            drive_db: 12.0,
            bias: 0.35,
        },
    },
    // Vari-mu: feedback, the ratio rises with the level, colour follows the
    // gain reduction.
    Model {
        topology: Topology::Feedback,
        detector: Detector::Rms,
        knee: Knee::Upper(24.0),
        ratio: ANY_RATIO,
        attack: Rule::Range(0.2, 100.0),
        release: Rule::Range(100.0, 4_000.0),
        auto_release_ms: 250.0,
        slow_factor: 10.0,
        charge_ms: 800.0,
        hold: 0.5,
        always_two_stage: false,
        colour: Colour::Reactive {
            drive_db: 12.0,
            bias: 0.25,
        },
    },
    // Distortion: hard compression into a drive stage that is always on.
    Model {
        topology: Topology::FeedForward,
        detector: Detector::Peak,
        knee: Knee::Centred(0.0),
        ratio: ANY_RATIO,
        attack: Rule::Range(0.02, 100.0),
        release: Rule::Range(10.0, 4_000.0),
        auto_release_ms: 40.0,
        slow_factor: 15.0,
        charge_ms: 200.0,
        hold: 0.5,
        always_two_stage: false,
        colour: Colour::Drive { bias: 0.3 },
    },
];

/// The waveshaper `S(u) = (tanh(d*u + b) - tanh(b)) / (d * (1 - tanh(b)^2))`,
/// with unity slope at zero.
#[derive(Clone, Copy, Debug)]
struct Shaper {
    drive: f32,
    bias: f32,
    bias_tanh: f32,
    scale: f32,
}

impl Shaper {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "shaper constants are computed in f64 and stored in f32"
    )]
    fn new(drive_db: f32, bias: f32) -> Self {
        let drive = 10.0_f64.powf(f64::from(drive_db) / 20.0);
        let bias_tanh = f64::from(bias).tanh();
        Self {
            drive: drive as f32,
            bias,
            bias_tanh: bias_tanh as f32,
            scale: (1.0 / (drive * (1.0 - bias_tanh * bias_tanh))) as f32,
        }
    }

    fn for_model(colour: Colour, amount: f32) -> Self {
        match colour {
            Colour::Blend { drive_db, bias } | Colour::Reactive { drive_db, bias } => {
                Self::new(drive_db, bias)
            }
            Colour::Drive { bias } => Self::new(12.0 + 18.0 * amount, bias),
        }
    }

    /// `blend * (S(u) - u)`.
    fn residual(&self, u: f32, blend: f32) -> f32 {
        blend * (((self.drive * u + self.bias).tanh() - self.bias_tanh) * self.scale - u)
    }
}

/// The level detectors. All three always run, so a model change finds them
/// warm.
#[derive(Debug, Default)]
struct Detectors {
    power: f32,
    average: [f32; 2],
}

impl Detectors {
    fn tick(&mut self, peak: f32, rms_step: f32, vu_step: f32) {
        self.power = flush_subnormal(self.power + rms_step * (peak * peak - self.power));
        self.average[0] = flush_subnormal(self.average[0] + vu_step * (peak - self.average[0]));
        self.average[1] =
            flush_subnormal(self.average[1] + vu_step * (self.average[0] - self.average[1]));
    }

    fn level_db(&self, detector: Detector, peak: f32) -> f32 {
        match detector {
            Detector::Peak => gain_to_db(peak.max(LEVEL_FLOOR)),
            Detector::Rms => 10.0 * self.power.max(POWER_FLOOR).log10(),
            Detector::Vu => gain_to_db(self.average[1].max(LEVEL_FLOOR)),
        }
    }
}

/// The time coefficients of the follower, as one-pole steps.
#[derive(Clone, Copy, Debug)]
struct Steps {
    attack: f64,
    release: f64,
    charge: f64,
    slow: f64,
}

/// A two-stage log-domain follower. `fast` follows the target with attack
/// and release. `slow` charges from `fast` and releases slowly. The output
/// holds `hold * slow` while `fast` falls below it.
#[derive(Debug, Default)]
struct Follower {
    fast: f64,
    slow: f64,
    reduction: f64,
}

impl Follower {
    fn tick(&mut self, target: f64, steps: Steps, attack: f64, release: f64, hold: f64) -> f64 {
        let step = if target > self.fast { attack } else { release };
        self.fast += step * (target - self.fast);
        let step = if self.fast > self.slow {
            steps.charge
        } else {
            steps.slow
        };
        self.slow += step * (self.fast - self.slow);
        // f64 state keeps the slow stage moving at time constants of seconds.
        if self.fast.abs() < f64::from(LEVEL_FLOOR) {
            self.fast = 0.0;
        }
        if self.slow.abs() < f64::from(LEVEL_FLOOR) {
            self.slow = 0.0;
        }
        self.reduction = self.fast.max(hold * self.slow);
        self.reduction
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct FrameAudio {
    gain: f32,
    blend: f32,
    makeup: f32,
    mix: f32,
    dc: f32,
}

/// The signal state of one channel. Each history holds the last 32
/// frames, oldest first.
#[derive(Clone, Debug)]
struct ChannelState {
    key_input: f32,
    key_output: f32,
    /// The compressed signal: the interpolator input and the 32-frame delay.
    compressed: [f32; PHASE_TAPS],
    even: [f32; PHASE_TAPS],
    odd: [f32; PHASE_TAPS],
    dry: [f32; PHASE_TAPS],
    /// The newest frames, at most 32, whose even and odd phases are both 0.
    /// The decimator output of 32 such frames is exactly +0.
    silent: usize,
    dc_input: f32,
    dc_output: f32,
}

impl Default for ChannelState {
    fn default() -> Self {
        Self {
            key_input: 0.0,
            key_output: 0.0,
            compressed: [0.0; PHASE_TAPS],
            even: [0.0; PHASE_TAPS],
            odd: [0.0; PHASE_TAPS],
            dry: [0.0; PHASE_TAPS],
            silent: PHASE_TAPS,
            dc_input: 0.0,
            dc_output: 0.0,
        }
    }
}

/// A history of 32 frames, then the frames of a chunk.
type Line = [f32; PHASE_TAPS + CHUNK_FRAMES];

/// The history, then room for the frames of a chunk.
fn line(history: &[f32; PHASE_TAPS]) -> Line {
    let mut line = [0.0; PHASE_TAPS + CHUNK_FRAMES];
    line[..PHASE_TAPS].copy_from_slice(history);
    line
}

/// [`half_band_odd_sum`](super::saturation::half_band_odd_sum) of the
/// 32-frame window that starts at `line[first + k]`, for each frame `k` of
/// the first `frames`, in whole groups of [`LANES`] frames.
fn odd_sums(line: &Line, first: usize, frames: usize) -> [f32; CHUNK_FRAMES] {
    let mut sums = [0.0; CHUNK_FRAMES];
    let groups = frames.next_multiple_of(LANES);
    half_band_odd_sums(
        &line[first..first + groups + PHASE_TAPS - 1],
        &mut sums[..groups],
    );
    sums
}

impl ChannelState {
    fn key(&mut self, input: f32, coefficient: f32, blend: f32) -> f32 {
        let filtered =
            coefficient * (input - self.key_input) + (2.0 * coefficient - 1.0) * self.key_output;
        self.key_input = flush_subnormal(input);
        self.key_output = flush_subnormal(filtered);
        if blend == 0.0 {
            input
        } else {
            (1.0 - blend) * input + blend * self.key_output
        }
    }

    /// Processes a chunk of at most [`CHUNK_FRAMES`] frames in place, with
    /// the shaper and the audio controls of each frame.
    ///
    /// The chunk runs in three passes over lines of history and chunk
    /// frames: the compressed signal, then the shaped phases, then the
    /// decimator, the DC blocker and the mix. A pass reads only the passes
    /// before it, and each FIR window is a slice of a line in the order of
    /// one pass per frame, so the operations of each frame stay the same.
    fn process(&mut self, samples: &mut [f32], shapers: &[Shaper], audio: &[FrameAudio]) {
        let length = samples.len();
        let mut compressed = line(&self.compressed);
        let mut dry = line(&self.dry);
        for (((compressed, dry), sample), audio) in compressed[PHASE_TAPS..]
            .iter_mut()
            .zip(&mut dry[PHASE_TAPS..])
            .zip(&*samples)
            .zip(audio)
        {
            *dry = flush_subnormal(*sample);
            *compressed = flush_subnormal(sample * audio.gain);
        }

        // Interpolate only when the residual can be nonzero. Frame `k` of
        // the chunk is at `k + 32`: its window holds the 32 compressed frames
        // up to it, and its centre is 16 frames back.
        let mut even = line(&self.even);
        let mut odd = line(&self.odd);
        let sums = odd_sums(&compressed, 1, length);
        for (frame, ((shaper, audio), sum)) in
            shapers.iter().zip(audio).zip(sums).take(length).enumerate()
        {
            let (shaped_even, shaped_odd) = if audio.blend == 0.0 {
                (0.0, 0.0)
            } else {
                (
                    shaper.residual(compressed[frame + CENTRE], audio.blend),
                    shaper.residual(2.0 * sum, audio.blend),
                )
            };
            even[frame + PHASE_TAPS] = flush_subnormal(shaped_even);
            odd[frame + PHASE_TAPS] = flush_subnormal(shaped_odd);
        }

        let sums = odd_sums(&odd, 0, length);
        for (frame, ((sample, audio), sum)) in samples.iter_mut().zip(audio).zip(sums).enumerate() {
            // Stored zeros are +0, so 32 silent frames give a sum of +0 terms.
            // The odd window holds the 32 frames before this one.
            let residual = if self.silent == PHASE_TAPS {
                0.0
            } else {
                0.5 * even[frame + CENTRE] + sum
            };
            self.silent = if even[frame + PHASE_TAPS] == 0.0 && odd[frame + PHASE_TAPS] == 0.0 {
                (self.silent + 1).min(PHASE_TAPS)
            } else {
                0
            };

            let blocked = flush_subnormal(
                audio.dc * (residual - self.dc_input) + (2.0 * audio.dc - 1.0) * self.dc_output,
            );
            self.dc_input = flush_subnormal(residual);
            self.dc_output = blocked;

            let wet = compressed[frame] + blocked;
            *sample =
                flush_subnormal((1.0 - audio.mix) * dry[frame] + audio.mix * audio.makeup * wet);
        }

        for (history, line) in [
            (&mut self.compressed, &compressed),
            (&mut self.dry, &dry),
            (&mut self.even, &even),
            (&mut self.odd, &odd),
        ] {
            history.copy_from_slice(&line[length..length + PHASE_TAPS]);
        }
    }
}

/// A linked compressor with eight circuit-family models, a 2x oversampled
/// colour shaper and parallel mix. The latency is 32 frames for every model.
#[derive(Debug)]
pub struct CharacterCompressor {
    rate: SampleRate,
    channel_count: usize,
    model: usize,
    ratio_value: f32,
    attack_value: f32,
    release_value: f32,
    auto_release: bool,
    threshold: Smoother,
    ratio: Smoother,
    makeup: Smoother,
    colour: Smoother,
    mix: Smoother,
    hold: Smoother,
    key_coefficient: Smoother,
    key_blend: Smoother,
    steps: Steps,
    rms_step: f32,
    vu_step: f32,
    dc: f32,
    makeup_gain: f32,
    shaper: Shaper,
    detectors: Detectors,
    follower: Follower,
    channels: [ChannelState; 2],
    meter: f32,
    /// The largest detector level of the last block, in dB.
    detector_db: f32,
}

impl CharacterCompressor {
    /// One block, keyed from `key` or from the audio. See
    /// [`Kernel::process_keyed`].
    fn run(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        mut listen: Option<&mut [&mut [f32]]>,
    ) {
        let model = self.model();
        let feedback = model.topology == Topology::Feedback;
        let channel_count = self.channel_count.min(channels.len());
        self.meter = 0.0;
        self.detector_db = f32::NEG_INFINITY;
        let length = channels[0].len();
        let mut start = 0;
        while start < length {
            let end = length.min(start + CHUNK_FRAMES);
            // The shaper and the audio controls of each frame.
            let mut shapers = [self.shaper; CHUNK_FRAMES];
            let mut audio = [FrameAudio::default(); CHUNK_FRAMES];
            for (frame, (shaper, audio)) in (start..end).zip(shapers.iter_mut().zip(&mut audio)) {
                *audio = self.control(model, feedback, channels, key, &mut listen, frame);
                *shaper = self.shaper;
            }
            for (state, channel) in self.channels[..channel_count]
                .iter_mut()
                .zip(channels.iter_mut())
            {
                state.process(&mut channel[start..end], &shapers, &audio);
            }
            start = end;
        }
    }

    /// Advances the controls, the key filter, the detectors and the
    /// follower by frame `frame`, and returns the audio controls of the
    /// frame.
    fn control(
        &mut self,
        model: &Model,
        feedback: bool,
        channels: &[&mut [f32]],
        key: Option<&[&[f32]]>,
        listen: &mut Option<&mut [&mut [f32]]>,
        frame: usize,
    ) -> FrameAudio {
        let threshold = self.threshold.tick();
        let ratio = self.ratio.tick();
        if !self.makeup.is_settled() {
            self.makeup_gain = db_to_gain(self.makeup.tick());
        }
        let colour_moving = !self.colour.is_settled();
        let amount = self.colour.tick() * 0.01;
        if colour_moving && matches!(model.colour, Colour::Drive { .. }) {
            self.shaper = Shaper::for_model(model.colour, amount);
        }
        let mix = self.mix.tick() * 0.01;
        let hold = f64::from(self.hold.tick());
        let key_coefficient = self.key_coefficient.tick();
        let key_blend = self.key_blend.tick();

        let input = KeyFrame::read(channels, key, frame);
        let mut keys = [0.0_f32; 2];
        let mut peak = 0.0_f32;
        for ((state, sample), out) in self.channels.iter_mut().zip(input.samples()).zip(&mut keys) {
            *out = state.key(*sample, key_coefficient, key_blend);
            peak = peak.max(out.abs());
        }
        write_listen(listen, frame, &keys[..input.len]);
        self.detectors.tick(peak, self.rms_step, self.vu_step);
        let level = self.detectors.level_db(model.detector, peak);
        self.detector_db = self.detector_db.max(level);

        #[allow(
            clippy::cast_possible_truncation,
            reason = "the reduction is a bounded dB control value"
        )]
        let (over, attack, release) = if feedback {
            // The loop gain is `ratio`; a step of at most 1/ratio keeps
            // the loop monotone.
            let limit = f64::from(ratio.recip());
            (
                level - threshold - self.follower.reduction as f32,
                self.steps.attack.min(limit),
                self.steps.release.min(limit),
            )
        } else {
            (level - threshold, self.steps.attack, self.steps.release)
        };
        let target = f64::from(model.target_db(over, ratio));
        #[allow(
            clippy::cast_possible_truncation,
            reason = "the reduction is a bounded dB control value"
        )]
        let reduction = self
            .follower
            .tick(target, self.steps, attack, release, hold) as f32;
        self.meter = self.meter.max(reduction);

        let blend = match model.colour {
            Colour::Blend { .. } => amount,
            Colour::Reactive { .. } => amount * (0.25 + 0.75 * (reduction / 15.0).min(1.0)),
            Colour::Drive { .. } => 1.0,
        };
        FrameAudio {
            gain: db_to_gain(-reduction),
            blend,
            makeup: self.makeup_gain,
            mix,
            dc: self.dc,
        }
    }

    fn model(&self) -> &'static Model {
        &MODELS[self.model]
    }

    /// Recomputes the time steps and the hold target from the stored
    /// parameter values and the model.
    fn update_times(&mut self) {
        let model = self.model();
        let fast_ms = if self.auto_release {
            model.auto_release_ms
        } else {
            model.release.apply(self.release_value)
        };
        let step = |ms: f32| f64::from(time_step(ms, self.rate));
        self.steps = Steps {
            attack: step(model.attack.apply(self.attack_value)),
            release: step(fast_ms),
            charge: step(model.charge_ms),
            slow: step(fast_ms * model.slow_factor),
        };
        let hold = if model.always_two_stage || self.auto_release {
            model.hold
        } else {
            0.0
        };
        self.hold.set_target(hold);
    }

    fn apply_model(&mut self) {
        let model = self.model();
        self.ratio.set_target(model.ratio.apply(self.ratio_value));
        self.update_times();
        self.shaper = Shaper::for_model(model.colour, self.colour.value() * 0.01);
    }
}

/// The settled static curve of a [`CharacterCompressor`], without the
/// colour stage.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CharacterCurve {
    model: &'static Model,
    threshold: f32,
    /// The ratio after the model's rule.
    ratio: f32,
    makeup_gain: f32,
    mix: f32,
}

impl CharacterCurve {
    /// The output level for a detector level of `input_db`, both in dBFS.
    pub(crate) fn output_db(&self, input_db: f32) -> f32 {
        let reduction = self.model.settled_db(input_db - self.threshold, self.ratio);
        let wet = self.makeup_gain * db_to_gain(-reduction);
        input_db + gain_to_db(parallel_gain(self.mix, wet))
    }
}

impl CharacterCompressor {
    /// The settled static curve. At a settled level the follower output is
    /// the target: the slow stage holds at most half of it.
    pub(crate) fn transfer(&self) -> CharacterCurve {
        CharacterCurve {
            model: self.model(),
            threshold: self.threshold.value(),
            ratio: self.ratio.value(),
            makeup_gain: self.makeup_gain,
            mix: self.mix.value() * 0.01,
        }
    }
}

impl Kernel for CharacterCompressor {
    const PARAMS: &'static [ParamDesc] =
        lambda_catalogue::fx::character::CHARACTER_COMPRESSOR_PARAMS;

    const METERS: &'static [MeterDesc] =
        lambda_catalogue::fx::character::CHARACTER_COMPRESSOR_METERS;

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the latency is the 32-frame half-band delay"
    )]
    fn latency(_rate: SampleRate) -> u32 {
        PHASE_TAPS as u32
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let params = Self::PARAMS;
        let ramp = |value: f32| Smoother::new(value, rate, PARAM_RAMP_MS);
        let mut kernel = Self {
            rate,
            channel_count: config.width().channels(),
            model: 0,
            ratio_value: params[2].default,
            attack_value: params[3].default,
            release_value: params[4].default,
            auto_release: false,
            threshold: ramp(params[1].default),
            ratio: ramp(params[2].default),
            makeup: ramp(params[6].default),
            colour: ramp(params[7].default),
            mix: ramp(params[8].default),
            hold: ramp(0.0),
            key_coefficient: ramp(high_pass_coefficient(params[10].default, rate)),
            key_blend: ramp(0.0),
            steps: Steps {
                attack: 0.0,
                release: 0.0,
                charge: 0.0,
                slow: 0.0,
            },
            rms_step: time_step(RMS_MS, rate),
            vu_step: time_step(VU_MS, rate),
            dc: high_pass_coefficient(DC_BLOCK_HZ, rate),
            makeup_gain: 1.0,
            shaper: Shaper::new(0.0, 0.0),
            detectors: Detectors::default(),
            follower: Follower::default(),
            channels: std::array::from_fn(|_| ChannelState::default()),
            meter: 0.0,
            detector_db: f32::NEG_INFINITY,
        };
        kernel.apply_model();
        kernel.reset();
        kernel
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a choice value is a whole number in 0..=7"
    )]
    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => {
                self.model = (value.max(0.0) as usize).min(MODELS.len() - 1);
                self.apply_model();
            }
            2 => self.threshold.set_target(value),
            3 => {
                self.ratio_value = value;
                self.ratio.set_target(self.model().ratio.apply(value));
            }
            4 => {
                self.attack_value = value;
                self.update_times();
            }
            5 => {
                self.release_value = value;
                self.update_times();
            }
            6 => {
                self.auto_release = value >= 0.5;
                self.update_times();
            }
            7 => self.makeup.set_target(value),
            8 => self.colour.set_target(value),
            9 => self.mix.set_target(value),
            10 => self.key_blend.set_target(value),
            11 => self
                .key_coefficient
                .set_target(high_pass_coefficient(value, self.rate)),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        self.run(channels, None, None);
    }

    fn process_keyed(
        &mut self,
        channels: &mut [&mut [f32]],
        key: Option<&[&[f32]]>,
        listen: Option<&mut [&mut [f32]]>,
    ) {
        self.run(channels, key, listen);
    }

    fn reset(&mut self) {
        for smoother in [
            &mut self.threshold,
            &mut self.ratio,
            &mut self.makeup,
            &mut self.colour,
            &mut self.mix,
            &mut self.hold,
            &mut self.key_coefficient,
            &mut self.key_blend,
        ] {
            smoother.jump(smoother.target());
        }
        self.makeup_gain = db_to_gain(self.makeup.value());
        self.shaper = Shaper::for_model(self.model().colour, self.colour.value() * 0.01);
        self.detectors = Detectors::default();
        self.follower = Follower::default();
        for channel in &mut self.channels {
            *channel = ChannelState::default();
        }
        self.meter = 0.0;
        self.detector_db = f32::NEG_INFINITY;
    }

    fn gain_reduction_db(&self) -> f32 {
        self.meter
    }

    fn meters(&self, values: &mut [f32]) {
        if let Some(value) = values.first_mut() {
            *value = self.detector_db;
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    reason = "tests use bounded frame counts and check exact delays and replay"
)]
mod tests {
    use std::f64::consts::PI;

    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width};

    const VCA: f32 = 0.0;
    const VCA_VU: f32 = 1.0;
    const BUS: f32 = 2.0;
    const FET: f32 = 3.0;
    const OPTO: f32 = 4.0;
    const OPTO_TUBE: f32 = 5.0;
    const VARI_MU: f32 = 6.0;
    const DISTORTION: f32 = 7.0;
    const LATENCY: usize = PHASE_TAPS;

    fn kernel(rate: SampleRate, width: Width, params: &[(u16, f32)]) -> CharacterCompressor {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid block size");
        let mut kernel = CharacterCompressor::new(&config);
        for &(id, value) in params {
            kernel.set_param(ParamId(id), value);
        }
        kernel.reset();
        kernel
    }

    fn run(kernel: &mut CharacterCompressor, signal: &mut [f32], block: usize) {
        for chunk in signal.chunks_mut(block) {
            kernel.process(&mut [chunk]);
        }
    }

    /// Feeds a constant level and returns the last applied reduction in dB.
    fn settle(kernel: &mut CharacterCompressor, level_db: f32, frames: usize) -> f32 {
        let input = db_to_gain(level_db);
        let mut signal = vec![input; frames];
        run(kernel, &mut signal, MAX_BLOCK_FRAMES);
        gain_to_db(input / signal[frames - 1])
    }

    /// Feeds frames one by one until the meter crosses `boundary`.
    fn frames_to_cross(
        kernel: &mut CharacterCompressor,
        level_db: f32,
        boundary: f32,
        rising: bool,
    ) -> usize {
        let input = db_to_gain(level_db);
        for elapsed in 1..=10 * 96_000 {
            let mut sample = [input];
            kernel.process(&mut [&mut sample]);
            let reduction = kernel.gain_reduction_db();
            if (rising && reduction >= boundary) || (!rising && reduction <= boundary) {
                return elapsed;
            }
        }
        panic!("the reduction did not cross {boundary} dB");
    }

    fn sine(rate: SampleRate, frequency: f64, amplitude: f64, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|n| {
                (amplitude * (2.0 * PI * frequency * n as f64 / f64::from(rate.hz())).sin()) as f32
            })
            .collect()
    }

    fn amplitude(signal: &[f32], rate: SampleRate, frequency: f64) -> f64 {
        let (mut real, mut imaginary) = (0.0, 0.0);
        for (n, &value) in signal.iter().enumerate() {
            let angle = 2.0 * PI * frequency * n as f64 / f64::from(rate.hz());
            real += f64::from(value) * angle.cos();
            imaginary += f64::from(value) * angle.sin();
        }
        2.0 * real.hypot(imaginary) / signal.len() as f64
    }

    /// Renders a settled 1 kHz sine and returns the fundamental, H2 and H3
    /// amplitudes over a coherent 0.1 s window.
    fn harmonics(rate: SampleRate, level: f64, params: &[(u16, f32)]) -> [f64; 3] {
        let mut kernel = kernel(rate, Width::Mono, params);
        let window = rate.hz() as usize / 10;
        let warm_up = rate.hz() as usize;
        let mut signal = sine(rate, 1000.0, level, warm_up + window);
        run(&mut kernel, &mut signal, MAX_BLOCK_FRAMES);
        let tail = &signal[warm_up..];
        [1000.0, 2000.0, 3000.0].map(|frequency| amplitude(tail, rate, frequency))
    }

    #[test]
    fn static_curves_follow_each_model() {
        // Threshold -20 dB, colour 0, fast times. Expected values are worked
        // by hand from the spec: feed-forward `(1 - 1/r) * excess`, feedback
        // the fixed point `R = (r - 1) * excess(L - T - R)`.
        let cases: &[(f32, f32, f32, f32)] = &[
            (VCA, 4.0, -30.0, 0.0),
            (VCA, 4.0, -20.0, 0.5625),
            (VCA, 4.0, -5.0, 11.25),
            (VCA_VU, 4.0, -21.0, 0.0),
            (VCA_VU, 4.0, -5.0, 11.25),
            // Bus snaps 3:1 to 4:1; FET snaps 6:1 to 8:1.
            (BUS, 3.0, -5.0, 11.25),
            (FET, 6.0, -5.0, 13.125),
            (OPTO, 3.0, 0.0, 13.333_333),
            (OPTO_TUBE, 3.0, 0.0, 13.333_333),
            (OPTO, 3.0, -26.0, 0.0),
            // Vari-mu: R = (20 - R)^2 / 16 and R = (10 - R)^2 / 16 at 4:1.
            (VARI_MU, 4.0, 0.0, 8.404_082),
            (VARI_MU, 4.0, -10.0, 3.033_599),
            (VARI_MU, 4.0, -20.0, 0.0),
            (DISTORTION, 4.0, -5.0, 11.25),
        ];
        for rate in SampleRate::ALL {
            for &(model, ratio, level, expected) in cases {
                let mut kernel = kernel(
                    rate,
                    Width::Mono,
                    &[
                        (1, model),
                        (2, -20.0),
                        (3, ratio),
                        (4, 1.0),
                        (5, 50.0),
                        (8, 0.0),
                    ],
                );
                let measured = settle(&mut kernel, level, rate.hz() as usize);
                assert!(
                    (measured - expected).abs() < 0.02,
                    "{rate:?} model {model} at {level} dB: {measured}, expected {expected}"
                );
                assert!((kernel.gain_reduction_db() - expected).abs() < 0.02);
            }
        }
    }

    #[test]
    fn vari_mu_ratio_rises_with_level() {
        // Output slope from the static points above: about 1.4:1 just over
        // the threshold and 2.2:1 10 dB higher, rising towards 4:1.
        let low = 10.0 / (10.0 - 3.033_599);
        let high = 10.0 / (10.0 - (8.404_082 - 3.033_599));
        assert!(low > 1.3 && low < 1.5, "{low}");
        assert!(high > 2.0 && high < 2.3, "{high}");
        let curve = Knee::Upper(24.0);
        let slopes: Vec<f32> = [1.0, 6.0, 12.0, 18.0, 23.0, 30.0]
            .iter()
            .map(|&over| (curve.excess(over + 0.01) - curve.excess(over)) / 0.01)
            .collect();
        assert!(slopes.windows(2).all(|pair| pair[1] >= pair[0]));
        assert!((slopes[5] - 1.0).abs() < 1e-3);
    }

    fn near(measured: usize, expected: f64, tolerance: f64) {
        assert!(
            (measured as f64 - expected).abs() <= tolerance.max(1.0),
            "{measured} frames, expected {expected}"
        );
    }

    #[test]
    fn feed_forward_and_stepped_time_constants() {
        let e = (-1.0_f32).exp();
        for rate in SampleRate::ALL {
            let per_ms = f64::from(rate.hz()) / 1_000.0;
            // VCA uses the times as given; Bus snaps 2 ms to 3 ms and
            // 250 ms to 300 ms.
            for (model, attack, release) in [(VCA, 2.0, 2.0), (BUS, 3.0, 300.0)] {
                let mut kernel = kernel(
                    rate,
                    Width::Mono,
                    &[
                        (1, model),
                        (2, -20.0),
                        (3, 4.0),
                        (4, 2.0),
                        (5, if model == VCA { 2.0 } else { 250.0 }),
                        (8, 0.0),
                    ],
                );
                // VCA release is clamped to 10 ms.
                let release = if model == VCA { 10.0 } else { release };
                let elapsed = frames_to_cross(&mut kernel, -10.0, 7.5 * (1.0 - e), true);
                near(elapsed, attack * per_ms, 0.05 * attack * per_ms);
                settle(&mut kernel, -10.0, rate.hz() as usize);
                let elapsed = frames_to_cross(&mut kernel, -40.0, 7.5 * e, false);
                near(elapsed, release * per_ms, 0.05 * release * per_ms);
            }
        }
    }

    #[test]
    fn feedback_loop_speeds_up_the_attack_by_the_ratio() {
        let e = (-1.0_f32).exp();
        for rate in SampleRate::ALL {
            let mut kernel = kernel(
                rate,
                Width::Mono,
                &[
                    (1, FET),
                    (2, -20.0),
                    (3, 4.0),
                    (4, 0.8),
                    (5, 50.0),
                    (8, 0.0),
                ],
            );
            // Inside the loop the pole is 1 - c * ratio, c = min(step, 1/ratio).
            let step = f64::from(time_step(0.8, rate)).min(0.25);
            let expected = -1.0 / (1.0 - 4.0 * step).ln();
            let elapsed = frames_to_cross(&mut kernel, -5.0, 11.25 * (1.0 - e), true);
            near(elapsed, expected, 1.0);
            assert!((elapsed as f64) < 0.5 * 0.8 * f64::from(rate.hz()) / 1_000.0);
            assert!((settle(&mut kernel, -5.0, rate.hz() as usize / 2) - 11.25).abs() < 0.02);
            // Below the threshold the loop opens: the release is the side-chain time.
            let elapsed = frames_to_cross(&mut kernel, -60.0, 11.25 * e, false);
            let release = 50.0 * f64::from(rate.hz()) / 1_000.0;
            near(elapsed, release, 0.05 * release);
        }
    }

    /// The reduction after `hold_ms` of compression and `after_ms` of silence.
    fn release_after(params: &[(u16, f32)], hold_ms: usize, after_ms: usize) -> f32 {
        let rate = SampleRate::Hz48000;
        let mut kernel = kernel(rate, Width::Mono, params);
        settle(&mut kernel, -10.0, hold_ms * 48);
        let mut quiet = vec![db_to_gain(-60.0); after_ms * 48];
        run(&mut kernel, &mut quiet, 1);
        kernel.gain_reduction_db()
    }

    #[test]
    fn two_stage_release_is_program_dependent() {
        // Threshold -30, 4:1 at -10 dB: 15 dB of reduction once settled.
        let opto = [
            (1, OPTO),
            (2, -30.0),
            (3, 4.0),
            (4, 10.0),
            (5, 60.0),
            (8, 0.0),
        ];
        // After a long hold: a fast drop to half, then the slow stage. The
        // slow stage follows the fast one, so at time t it holds
        // R * (s * exp(-t/s) - f * exp(-t/f)) / (s - f), half of that is kept.
        let held = |reduction: f64, fast: f64, slow: f64, t: f64| {
            0.5 * reduction * (slow * (-t / slow).exp() - fast * (-t / fast).exp()) / (slow - fast)
        };
        let long = release_after(&opto, 3_000, 150);
        let expected = held(15.0, 60.0, 600.0, 150.0) as f32;
        assert!((long - expected).abs() < 0.3, "{long}, expected {expected}");
        // After a short burst the slow stage has not charged: a fast release.
        let short = release_after(&opto, 30, 150);
        assert!(short < 2.0, "{short}");

        let vca = [
            (1, VCA),
            (2, -30.0),
            (3, 4.0),
            (4, 1.0),
            (5, 40.0),
            (8, 0.0),
        ];
        let plain = release_after(&vca, 3_000, 200);
        let one_stage = 15.0 * (-200.0_f32 / 40.0).exp();
        assert!(
            (plain - one_stage).abs() < 0.01,
            "a plain release has one stage: {plain}"
        );
        let mut auto = vca.to_vec();
        auto.push((6, 1.0));
        // Auto: 40 ms fast, 800 ms slow.
        let measured = release_after(&auto, 3_000, 200);
        let expected = held(15.0, 40.0, 800.0, 200.0) as f32;
        assert!(
            (measured - expected).abs() < 0.1,
            "{measured}, expected {expected}"
        );
        assert!(release_after(&auto, 30, 200) < 1.5);
    }

    #[test]
    fn detectors_follow_their_ballistics() {
        let rate = SampleRate::Hz48000;
        let rms = time_step(RMS_MS, rate);
        let vu = time_step(VU_MS, rate);
        let mut detectors = Detectors::default();
        let signal = sine(rate, 1000.0, 0.5, rate.hz() as usize / 2);
        for &sample in &signal {
            detectors.tick(sample.abs(), rms, vu);
        }
        // RMS reads a sine 3.01 dB below its peak; the average reads 3.92 dB below.
        let peak_db = gain_to_db(0.5);
        let rms_db = detectors.level_db(Detector::Rms, 0.0);
        let vu_db = detectors.level_db(Detector::Vu, 0.0);
        assert!((rms_db - (peak_db - 3.0103)).abs() < 0.1, "{rms_db}");
        assert!((vu_db - (peak_db - 3.9224)).abs() < 0.1, "{vu_db}");

        // A critically damped pair reaches 99% at 6.64 time constants.
        let mut detectors = Detectors::default();
        let mut frames = 0;
        while detectors.average[1] < 0.99 {
            detectors.tick(1.0, rms, vu);
            frames += 1;
        }
        let expected = 6.638 * VU_MS * 48.0;
        assert!((frames as f32 / expected - 1.0).abs() < 0.01, "{frames}");
    }

    #[test]
    fn colour_zero_is_an_exact_delay_except_distortion() {
        for rate in SampleRate::ALL {
            // Bus and FET have no 1:1 step, so stay below the threshold.
            for model in [VCA, VCA_VU, BUS, FET, OPTO, OPTO_TUBE, VARI_MU] {
                let mut kernel = kernel(
                    rate,
                    Width::Stereo,
                    &[(1, model), (2, 0.0), (3, 1.0), (8, 0.0)],
                );
                let input = sine(rate, 997.0, 0.4, 4_096);
                let mut left = input.clone();
                let mut right: Vec<f32> = input.iter().map(|x| -0.5 * x).collect();
                for (l, r) in left.chunks_mut(100).zip(right.chunks_mut(100)) {
                    kernel.process(&mut [l, r]);
                }
                assert!(left[..LATENCY].iter().all(|&x| x == 0.0));
                assert_eq!(&left[LATENCY..], &input[..input.len() - LATENCY], "{model}");
                for (out, x) in right[LATENCY..].iter().zip(&input) {
                    assert_eq!(*out, -0.5 * x);
                }
            }
            // Distortion keeps its drive at colour 0.
            let [h1, _, h3] = harmonics(rate, 0.25, &[(1, DISTORTION), (3, 1.0), (8, 0.0)]);
            assert!(h3 / h1 > 0.01, "{}", h3 / h1);
        }
    }

    #[test]
    fn colour_adds_each_models_harmonics() {
        for rate in SampleRate::ALL {
            let colour = |model| harmonics(rate, 0.25, &[(1, model), (3, 1.0), (8, 100.0)]);
            for model in [VCA, VCA_VU, BUS] {
                let [h1, h2, h3] = colour(model);
                assert!(h3 / h1 > 1e-3, "{model}: odd {}", h3 / h1);
                assert!(h2 / h1 < 1e-5, "{model}: even {}", h2 / h1);
            }
            for model in [FET, OPTO_TUBE, VARI_MU] {
                let [h1, h2, h3] = colour(model);
                assert!(h2 / h1 > 1e-3, "{model}: even {}", h2 / h1);
                assert!(h3 / h1 > 1e-4, "{model}: odd {}", h3 / h1);
            }
            // More drive in Distortion: more harmonics than at colour 0.
            let [h1, _, h3] = colour(DISTORTION);
            let [g1, _, g3] = harmonics(rate, 0.25, &[(1, DISTORTION), (3, 1.0), (8, 0.0)]);
            assert!(h3 / h1 > 2.0 * g3 / g1);
            // An asymmetric shaper adds no DC to the output.
            let mut kernel = kernel(rate, Width::Mono, &[(1, OPTO_TUBE), (3, 1.0), (8, 100.0)]);
            let mut signal = sine(rate, 1000.0, 0.8, 2 * rate.hz() as usize);
            run(&mut kernel, &mut signal, MAX_BLOCK_FRAMES);
            let tail = &signal[rate.hz() as usize..];
            let mean = tail.iter().map(|&x| f64::from(x)).sum::<f64>() / tail.len() as f64;
            assert!(mean.abs() < 1e-5, "{mean}");
        }
    }

    #[test]
    fn vari_mu_colour_follows_the_gain_reduction() {
        for rate in SampleRate::ALL {
            let slow = [(1, VARI_MU), (4, 100.0), (5, 4_000.0), (8, 100.0)];
            let mut open = slow.to_vec();
            open.push((3, 1.0));
            let [a1, a2, _] = harmonics(rate, 0.05, &open);
            // About 20 dB of reduction: the blend is four times larger.
            let mut squeezed = slow.to_vec();
            squeezed.extend([(2, -50.0), (3, 20.0)]);
            let [b1, b2, _] = harmonics(rate, 0.5, &squeezed);
            // H2/H1 scales with blend * level, so normalise the level out.
            let blend_ratio = (b2 / b1) / (a2 / a1) * (a1 / b1);
            assert!((blend_ratio - 4.0).abs() < 0.5, "{blend_ratio}");
        }
    }

    #[test]
    fn latency_is_fixed_for_every_model() {
        for rate in SampleRate::ALL {
            assert_eq!(CharacterCompressor::latency(rate), 32);
            for model in 0..MODELS.len() {
                for mix in [0.0, 100.0] {
                    let mut kernel = kernel(
                        rate,
                        Width::Mono,
                        &[(1, model as f32), (8, 100.0), (9, mix)],
                    );
                    let mut signal = [0.0_f32; 128];
                    signal[0] = 1e-4;
                    kernel.process(&mut [&mut signal]);
                    let peak = signal
                        .iter()
                        .enumerate()
                        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                        .map(|(frame, _)| frame);
                    assert_eq!(peak, Some(LATENCY), "model {model}, mix {mix}");
                    if mix == 0.0 {
                        assert_eq!(signal[LATENCY], 1e-4);
                        assert_eq!(signal.iter().filter(|&&x| x != 0.0).count(), 1);
                    }
                }
            }
        }
    }

    fn test_signal(rate: SampleRate) -> Vec<f32> {
        let tone = sine(rate, 1234.0, 0.6, 12_000);
        tone.iter()
            .enumerate()
            .map(|(n, x)| if n % 3_000 < 1_500 { *x } else { 0.01 * x })
            .collect()
    }

    #[test]
    fn block_split_and_reset_do_not_change_the_output() {
        for rate in SampleRate::ALL {
            for model in 0..MODELS.len() {
                let params = [
                    (1, model as f32),
                    (2, -30.0),
                    (3, 6.0),
                    (6, 1.0),
                    (7, 6.0),
                    (8, 60.0),
                    (9, 70.0),
                    (10, 1.0),
                    (11, 150.0),
                ];
                let input = test_signal(rate);
                let mut whole = kernel(rate, Width::Mono, &[]);
                let mut split = kernel(rate, Width::Mono, &[]);
                // Leave the ramps running across block edges.
                for &(id, value) in &params {
                    whole.set_param(ParamId(id), value);
                    split.set_param(ParamId(id), value);
                }
                let mut reference = input.clone();
                run(&mut whole, &mut reference, MAX_BLOCK_FRAMES);
                let mut output = input.clone();
                run(&mut split, &mut output, 17);
                assert_eq!(output, reference, "model {model}");

                split.reset();
                assert_eq!(split.gain_reduction_db(), 0.0);
                let mut fresh = kernel(rate, Width::Mono, &params);
                let mut expected = input.clone();
                run(&mut fresh, &mut expected, 512);
                let mut output = input.clone();
                run(&mut split, &mut output, 1);
                assert_eq!(output, expected, "model {model} after reset");
            }
        }
    }

    #[test]
    fn parameter_order_does_not_matter() {
        let rate = SampleRate::Hz48000;
        let model_first = kernel(
            rate,
            Width::Mono,
            &[(1, BUS), (3, 3.0), (4, 2.0), (5, 250.0)],
        );
        let model_last = kernel(
            rate,
            Width::Mono,
            &[(3, 3.0), (4, 2.0), (5, 250.0), (1, BUS)],
        );
        for mut kernel in [model_first, model_last] {
            assert_eq!(kernel.ratio.value(), 4.0);
            let mut signal = test_signal(rate);
            run(&mut kernel, &mut signal, 64);
            let mut reference = test_signal(rate);
            let mut again = self::kernel(
                rate,
                Width::Mono,
                &[(1, BUS), (3, 4.0), (4, 3.0), (5, 300.0)],
            );
            run(&mut again, &mut reference, 64);
            assert_eq!(signal, reference);
        }
    }

    #[test]
    fn stereo_link_uses_the_louder_channel() {
        for rate in SampleRate::ALL {
            for model in [VCA, FET, OPTO, VCA_VU] {
                let params = [(1, model), (2, -30.0), (3, 8.0), (8, 0.0)];
                let loud = test_signal(rate);
                let quiet: Vec<f32> = loud.iter().map(|x| 0.125 * x).collect();
                for loud_on_left in [true, false] {
                    let mut mono = kernel(rate, Width::Mono, &params);
                    let mut stereo = kernel(rate, Width::Stereo, &params);
                    let mut reference = loud.clone();
                    run(&mut mono, &mut reference, 256);
                    let (mut left, mut right) = if loud_on_left {
                        (loud.clone(), quiet.clone())
                    } else {
                        (quiet.clone(), loud.clone())
                    };
                    for (l, r) in left.chunks_mut(256).zip(right.chunks_mut(256)) {
                        stereo.process(&mut [l, r]);
                    }
                    let (loud_out, quiet_out) = if loud_on_left {
                        (left, right)
                    } else {
                        (right, left)
                    };
                    assert_eq!(loud_out, reference, "model {model}");
                    for (q, l) in quiet_out.iter().zip(&loud_out) {
                        assert!((q - 0.125 * l).abs() <= 1e-6 * l.abs().max(1e-3));
                    }
                }
            }
        }
    }

    #[test]
    fn extremes_and_model_changes_stay_finite() {
        for rate in SampleRate::ALL {
            let mut kernel = kernel(
                rate,
                Width::Stereo,
                &[
                    (2, -60.0),
                    (3, 20.0),
                    (4, 0.02),
                    (5, 10.0),
                    (7, 24.0),
                    (8, 100.0),
                    (10, 1.0),
                    (11, 2_000.0),
                ],
            );
            let mut seed = 0x1234_5678_u32;
            let mut noise = || {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed as f32 / u32::MAX as f32 - 0.5) * 8.0
            };
            for second in 0..4 {
                for model in 0..MODELS.len() {
                    kernel.set_param(ParamId(1), model as f32);
                    kernel.set_param(ParamId(6), (second % 2) as f32);
                    for _ in 0..rate.hz() / 8 / MAX_BLOCK_FRAMES as u32 {
                        let mut left: Vec<f32> = (0..MAX_BLOCK_FRAMES).map(|_| noise()).collect();
                        let mut right: Vec<f32> = (0..MAX_BLOCK_FRAMES).map(|_| noise()).collect();
                        kernel.process(&mut [&mut left, &mut right]);
                        assert!(
                            left.iter()
                                .chain(&right)
                                .all(|x| x.is_finite() && x.abs() < 1e3),
                            "model {model}"
                        );
                        assert!(kernel.gain_reduction_db().is_finite());
                    }
                }
            }
            // Silence afterwards decays to exact zero.
            let mut left = vec![0.0; MAX_BLOCK_FRAMES];
            let mut right = vec![0.0; MAX_BLOCK_FRAMES];
            for _ in 0..4 * rate.hz() as usize / MAX_BLOCK_FRAMES {
                left.fill(0.0);
                right.fill(0.0);
                kernel.process(&mut [&mut left, &mut right]);
            }
            assert!(left.iter().chain(&right).all(|&x| x == 0.0));
        }
    }

    /// Spec "Meters": all three detectors read a constant level, so every
    /// model's detector meter reads it, feedback models included. Reset
    /// clears it.
    #[test]
    fn detector_meter_reads_the_model_detector_level() {
        for rate in SampleRate::ALL {
            for model in 0..MODELS.len() {
                let mut kernel = kernel(rate, Width::Mono, &[(1, model as f32), (2, -30.0)]);
                settle(&mut kernel, -12.0, rate.hz() as usize * 3 / 10);
                let mut values = [f32::NAN];
                kernel.meters(&mut values);
                assert!(
                    (values[0] + 12.0).abs() < 0.05,
                    "{rate:?} model {model}: {} dB",
                    values[0]
                );
                kernel.reset();
                kernel.meters(&mut values);
                assert_eq!(values[0], f32::NEG_INFINITY);
            }
        }
    }
}
