//! A stereo delay with filtered feedback and digital, bucket-brigade or
//! tape character. See `spec/dsp/delay.md`.

use lambda_catalogue::fx::delay::{DEFAULT_AGE_PERCENT, LOW_PASS_OFF_HZ, MAX_TIME_MS};

use super::eq::{Coefficients, Design, FilterState, Shape, tangent};
use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, flush_subnormal,
};

const ANALOG_INTERVAL: u8 = 32;
const NOISE_SEED: u32 = 0x6d2b_79f5;
const DRIFT_SEED: u32 = 0x9e37_79b9;
const WOW_PHASE_SEED: u32 = 0;
const FLUTTER_PHASE_SEED: u32 = 0x4000_0000;
const WOW_HZ: f64 = 0.55;
const FLUTTER_HZ: f64 = 6.3;
const DRIFT_HZ: f64 = 1.5;
const HEAD_BUMP_HZ: f32 = 100.0;
const HEAD_BUMP_Q: f64 = 0.9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Character {
    Digital,
    BucketBrigade,
    Tape,
}

impl Character {
    fn from_param(value: f32) -> Self {
        match value {
            1.0 => Self::BucketBrigade,
            2.0 => Self::Tape,
            _ => Self::Digital,
        }
    }
}

/// One xorshift32 step. Returns a uniform value in `[-1, 1)`.
#[allow(
    clippy::cast_precision_loss,
    reason = "a 24-bit integer is exact in f32"
)]
fn uniform(seed: &mut u32) -> f32 {
    let mut x = *seed;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *seed = x;
    (x >> 8) as f32 / 8_388_608.0 - 1.0
}

/// A parabolic sine of a `u32` phase: 0 at phase 0, +1 at a quarter turn.
fn parabolic_sine(phase: u32) -> f64 {
    let t = 1.0 - 2.0 * (f64::from(phase) / 4_294_967_296.0);
    4.0 * t * (1.0 - t.abs())
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "a filter pole is finite and in 0..=1"
)]
/// The pole of a one-pole filter: `exp(-2 * pi * cutoff / rate)`.
pub(crate) fn one_pole(cutoff_hz: f64, rate_hz: f64) -> f32 {
    (-std::f64::consts::TAU * cutoff_hz / rate_hz).exp() as f32
}

/// The state of the bucket-brigade and tape characters: the record-path
/// saturation and filters, the noise source and the tape transport.
#[derive(Debug)]
struct Analog {
    age_percent: Smoother,
    clock_ms: Smoother,
    coefficient_clock: u8,
    noise_on: bool,
    drive: f32,
    noise_gain: f32,
    low_pass_pole: f32,
    bump: Coefficients,
    bump_scale: f32,
    wow_frames: f64,
    flutter_frames: f64,
    low_pass_state: [[f32; 2]; 2],
    bump_state: [FilterState; 2],
    noise_seed: u32,
    drift_seed: u32,
    drift: f32,
    drift_coefficient: f32,
    drift_scale: f32,
    wow_phase: u32,
    wow_step: u32,
    flutter_phase: u32,
    flutter_step: u32,
    /// The character and the age and clock bits of the last design. The
    /// design depends on nothing else.
    designed: Option<(Character, [u32; 2])>,
}

impl Analog {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "phase steps are positive and below 2^32; scales fit f32"
    )]
    fn new(rate: SampleRate) -> Self {
        let rate_hz = f64::from(rate.hz());
        let step = |hz: f64| (hz * 4_294_967_296.0 / rate_hz).round() as u32;
        let drift = 1.0 - (-std::f64::consts::TAU * DRIFT_HZ / rate_hz).exp();
        Self {
            age_percent: Smoother::new(DEFAULT_AGE_PERCENT, rate, PARAM_RAMP_MS),
            clock_ms: Smoother::new(350.0, rate, PARAM_RAMP_MS),
            coefficient_clock: 0,
            noise_on: false,
            drive: 0.0,
            noise_gain: 0.0,
            low_pass_pole: 0.0,
            bump: Design::band(Shape::Bell, tangent(HEAD_BUMP_HZ, rate_hz), 1.0, 1.0, 1.0).into(),
            bump_scale: 1.0,
            wow_frames: 0.0,
            flutter_frames: 0.0,
            low_pass_state: [[0.0; 2]; 2],
            bump_state: [FilterState::default(); 2],
            noise_seed: NOISE_SEED,
            drift_seed: DRIFT_SEED,
            drift: 0.0,
            drift_coefficient: drift as f32,
            drift_scale: (3.0 * (2.0 - drift) / drift).sqrt() as f32,
            wow_phase: WOW_PHASE_SEED,
            wow_step: step(WOW_HZ),
            flutter_phase: FLUTTER_PHASE_SEED,
            flutter_step: step(FLUTTER_HZ),
            designed: None,
        }
    }

    /// Designs the record path of `character` from the smoothed controls.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "gains and scales are finite and fit f32"
    )]
    fn update(&mut self, character: Character, rate_hz: f64) {
        let key = (
            character,
            [self.age_percent.value(), self.clock_ms.value()].map(f32::to_bits),
        );
        if self.designed == Some(key) {
            return;
        }
        self.designed = Some(key);
        let age = f64::from(self.age_percent.value()) * 0.01;
        match character {
            Character::Digital => return,
            Character::BucketBrigade => {
                let clock_seconds = f64::from(self.clock_ms.value()) * 0.001;
                let cutoff = (1_200.0 / clock_seconds).clamp(1_000.0, 12_000.0) * (1.0 - 0.5 * age);
                self.low_pass_pole = one_pole(cutoff, rate_hz);
                self.drive = (0.2 + 0.6 * age) as f32;
                self.wow_frames = 0.0;
                self.flutter_frames = 0.0;
            }
            Character::Tape => {
                self.low_pass_pole = one_pole(10_000.0 * (1.0 - 0.65 * age), rate_hz);
                self.drive = (0.3 + 1.2 * age) as f32;
                let bump_db = 1.5 + 2.5 * age;
                let a = 10.0_f64.powf(bump_db / 40.0);
                self.bump = Design::band(
                    Shape::Bell,
                    tangent(HEAD_BUMP_HZ, rate_hz),
                    a,
                    a.sqrt(),
                    HEAD_BUMP_Q,
                )
                .into();
                self.bump_scale = 10.0_f64.powf(-bump_db / 20.0) as f32;
                self.wow_frames = (0.2 + 1.4 * age) * rate_hz * 0.001;
                self.flutter_frames = (0.01 + 0.05 * age) * rate_hz * 0.001;
            }
        }
        self.noise_gain = (10.0_f64.powf(-78.0 / 20.0) * (1.0 + 3.0 * age)) as f32;
    }

    /// Advances one frame. Returns the noise values for left and right and
    /// the tape read offset in frames.
    ///
    /// Digital only ticks the two ramps. The design clock, generators and
    /// phases hold their state: Digital never reads them, and a change of
    /// character restarts the design clock, so the next analogue frame
    /// designs and resumes the generators from where they stopped.
    fn advance(&mut self, character: Character, rate_hz: f64) -> ([f32; 2], f64) {
        self.age_percent.tick();
        self.clock_ms.tick();
        if character == Character::Digital {
            return ([0.0; 2], 0.0);
        }
        if self.coefficient_clock == 0 {
            self.update(character, rate_hz);
        }
        self.coefficient_clock += 1;
        if self.coefficient_clock == ANALOG_INTERVAL {
            self.coefficient_clock = 0;
        }
        let u = uniform(&mut self.drift_seed);
        self.drift = flush_subnormal(self.drift + self.drift_coefficient * (u - self.drift));
        // Only tape reads the transport; bucket brigade only advances it.
        let offset = if character == Character::Tape {
            let random = (self.drift_scale * self.drift).clamp(-2.0, 2.0);
            let wow = parabolic_sine(self.wow_phase);
            let flutter = parabolic_sine(self.flutter_phase);
            self.wow_frames * (0.7 * wow + 0.3 * f64::from(random)) + self.flutter_frames * flutter
        } else {
            0.0
        };
        self.wow_phase = self.wow_phase.wrapping_add(self.wow_step);
        self.flutter_phase = self.flutter_phase.wrapping_add(self.flutter_step);
        let noise = [uniform(&mut self.noise_seed), uniform(&mut self.noise_seed)];
        (noise, offset)
    }

    /// The record path: saturation, noise, then the character filters.
    fn record(&mut self, character: Character, channel: usize, input: f32, noise: f32) -> f32 {
        let mut sample = input / (1.0 + self.drive * input.abs());
        if self.noise_on {
            sample += self.noise_gain * noise;
        }
        if character == Character::Tape {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "the filter output is audio in the f32 range"
            )]
            let bumped = self.bump_state[channel].tick(f64::from(sample), self.bump) as f32;
            sample = self.bump_scale * bumped;
        }
        let pole = self.low_pass_pole;
        let [first, second] = &mut self.low_pass_state;
        first[channel] = flush_subnormal((1.0 - pole) * sample + pole * first[channel]);
        second[channel] = flush_subnormal((1.0 - pole) * first[channel] + pole * second[channel]);
        second[channel]
    }

    fn clear_filters(&mut self) {
        self.low_pass_state = [[0.0; 2]; 2];
        self.bump_state = [FilterState::default(); 2];
    }

    fn reset(&mut self) {
        self.clear_filters();
        self.coefficient_clock = 0;
        self.noise_seed = NOISE_SEED;
        self.drift_seed = DRIFT_SEED;
        self.drift = 0.0;
        self.wow_phase = WOW_PHASE_SEED;
        self.flutter_phase = FLUTTER_PHASE_SEED;
        self.age_percent.jump(self.age_percent.target());
        self.clock_ms.jump(self.clock_ms.target());
    }
}

#[derive(Clone, Copy, Debug)]
enum Division {
    Half,
    DottedQuarter,
    Quarter,
    QuarterTriplet,
    DottedEighth,
    Eighth,
    EighthTriplet,
    DottedSixteenth,
    Sixteenth,
    SixteenthTriplet,
    ThirtySecond,
}

impl Division {
    fn from_param(value: f32) -> Self {
        match value {
            0.0 => Self::Half,
            1.0 => Self::DottedQuarter,
            3.0 => Self::QuarterTriplet,
            4.0 => Self::DottedEighth,
            5.0 => Self::Eighth,
            6.0 => Self::EighthTriplet,
            7.0 => Self::DottedSixteenth,
            8.0 => Self::Sixteenth,
            9.0 => Self::SixteenthTriplet,
            10.0 => Self::ThirtySecond,
            _ => Self::Quarter,
        }
    }

    fn beats(self) -> f64 {
        match self {
            Self::Half => 2.0,
            Self::DottedQuarter => 1.5,
            Self::Quarter => 1.0,
            Self::QuarterTriplet => 2.0 / 3.0,
            Self::DottedEighth => 0.75,
            Self::Eighth => 0.5,
            Self::EighthTriplet => 1.0 / 3.0,
            Self::DottedSixteenth => 0.375,
            Self::Sixteenth => 0.25,
            Self::SixteenthTriplet => 1.0 / 6.0,
            Self::ThirtySecond => 0.125,
        }
    }
}

#[derive(Debug)]
struct TapCrossfade {
    current: f64,
    destination: f64,
    requested: f64,
    elapsed: u32,
    fade_frames: u32,
}

impl TapCrossfade {
    #[allow(
        clippy::float_cmp,
        reason = "tap targets are finite; an identical target must not start a fade"
    )]
    fn set_target(&mut self, target: f64) {
        self.requested = target;
        if self.elapsed == self.fade_frames && target != self.current {
            self.destination = target;
            self.elapsed = 0;
        }
    }

    #[allow(
        clippy::float_cmp,
        clippy::cast_possible_truncation,
        reason = "tap targets are finite; the crossfade fraction is in 0..=1"
    )]
    fn tick(&mut self) -> (f64, f64, f32) {
        if self.elapsed == self.fade_frames && self.requested != self.current {
            self.destination = self.requested;
            self.elapsed = 0;
        }
        if self.elapsed < self.fade_frames {
            self.elapsed += 1;
            if self.elapsed < self.fade_frames {
                let fraction = (f64::from(self.elapsed) / f64::from(self.fade_frames)) as f32;
                return (self.current, self.destination, fraction);
            }
            self.current = self.destination;
        }
        (self.current, self.current, 0.0)
    }

    fn reset(&mut self) {
        self.current = self.requested;
        self.destination = self.requested;
        self.elapsed = self.fade_frames;
    }
}

/// A delay with two fixed taps and optional cross-channel feedback.
#[derive(Debug)]
pub struct Delay {
    channels: usize,
    sample_rate_hz: f64,
    buffer: Vec<[f32; 2]>,
    write: usize,
    time_ms: f32,
    sync: bool,
    tempo_bpm: f32,
    division: Division,
    time_frames: TapCrossfade,
    feedback: Smoother,
    high_pass_pole: Smoother,
    high_pass_amount: Smoother,
    low_pass_pole: Smoother,
    high_pass_state: [f32; 2],
    low_pass_state: [f32; 2],
    ping_pong: Smoother,
    mix: Smoother,
    character: Character,
    analog: Analog,
}

impl Delay {
    fn target_ms(&self) -> f64 {
        if self.sync {
            (60_000.0 * self.division.beats() / f64::from(self.tempo_bpm))
                .clamp(1.0, f64::from(MAX_TIME_MS))
        } else {
            f64::from(self.time_ms)
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "delay frames are finite and at most 192000"
    )]
    fn target_frames(&self) -> f32 {
        (self.target_ms() * self.sample_rate_hz / 1_000.0) as f32
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "delay times are at most 2000 ms"
    )]
    fn update_time(&mut self) {
        let target = f64::from(self.target_frames());
        self.time_frames.set_target(target);
        self.analog.clock_ms.set_target(self.target_ms() as f32);
    }

    /// Reads `delay_frames`, from 1 ms to the ring length less one frame,
    /// before the write slot of `channel`.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "delay frames and indices are bounded by 192000; the fraction is in 0..1"
    )]
    fn read_tap(&self, channel: usize, delay_frames: f64) -> f32 {
        // The delay is positive, so the cast truncates, which is `floor`:
        // SSE2 has no `floor` instruction, so this saves a libm call.
        let whole = delay_frames as usize;
        let fraction = (delay_frames - whole as f64) as f32;
        // `write < len` and `whole < len`: one subtraction wraps the index.
        let newer = if self.write >= whole {
            self.write - whole
        } else {
            self.write + self.buffer.len() - whole
        };
        let near = self.buffer[newer][channel];
        if fraction > 0.0 {
            let older = if newer == 0 {
                self.buffer.len() - 1
            } else {
                newer - 1
            };
            let far = self.buffer[older][channel];
            flush_subnormal(near + fraction * (far - near))
        } else {
            flush_subnormal(near)
        }
    }

    /// True when a frame changes no state but the ring and the filters:
    /// no crossfade or ramp runs and the character is Digital.
    #[allow(
        clippy::float_cmp,
        reason = "a pending tap starts a fade unless it equals the current tap exactly"
    )]
    fn settled(&self) -> bool {
        let taps = &self.time_frames;
        taps.elapsed == taps.fade_frames
            && taps.requested == taps.current
            && self.character == Character::Digital
            && [
                &self.feedback,
                &self.high_pass_pole,
                &self.high_pass_amount,
                &self.low_pass_pole,
                &self.ping_pong,
                &self.mix,
                &self.analog.age_percent,
                &self.analog.clock_ms,
            ]
            .iter()
            .all(|smoother| smoother.is_settled())
    }

    /// Advances the controls one frame and returns them.
    ///
    /// Always inlined: a call returns the controls through memory, and the
    /// frame loop reloads them as wider vectors, which stalls store
    /// forwarding on every frame.
    #[allow(
        clippy::inline_always,
        reason = "a call returns the controls through memory and stalls every frame"
    )]
    #[inline(always)]
    fn tick(&mut self) -> Controls {
        let (old_tap, new_tap, fraction) = self.time_frames.tick();
        let feedback = self.feedback.tick().clamp(0.0, 0.95);
        let high_pass_pole = self.high_pass_pole.tick().clamp(0.0, 1.0);
        let high_pass_amount = self.high_pass_amount.tick().clamp(0.0, 1.0);
        let low_pass_pole = self.low_pass_pole.tick().clamp(0.0, 1.0);
        let ping_pong = self.ping_pong.tick().clamp(0.0, 1.0);
        let mix = self.mix.tick().clamp(0.0, 1.0);
        let (noise, offset) = self.analog.advance(self.character, self.sample_rate_hz);
        Controls {
            old_tap,
            new_tap,
            fraction,
            feedback,
            high_pass_pole,
            high_pass_amount,
            low_pass_pole,
            ping_pong,
            mix,
            noise,
            offset,
        }
    }

    /// Processes a block with the controls that `next` returns for each
    /// frame. When [`Delay::settled`], a tick changes no state and returns
    /// the same controls on every frame, so one tick serves the whole block
    /// and the compiler hoists the setup of the tap reads.
    fn render(&mut self, channels: &mut [&mut [f32]], mut next: impl FnMut(&mut Self) -> Controls) {
        // The range of a tap: 1 ms to the ring length less one frame.
        #[allow(
            clippy::cast_precision_loss,
            reason = "ring lengths are at most 192001 frames"
        )]
        let (shortest, longest) = (
            self.sample_rate_hz / 1_000.0,
            (self.buffer.len() - 1) as f64,
        );
        for frame in 0..channels[0].len() {
            let Controls {
                old_tap,
                new_tap,
                fraction,
                feedback,
                high_pass_pole,
                high_pass_amount,
                low_pass_pole,
                ping_pong,
                mix,
                noise,
                offset,
            } = next(self);
            let mut wet = [0.0; 2];
            let mut filtered = [0.0; 2];

            for channel in 0..self.channels {
                let old = self.read_tap(channel, (old_tap + offset).clamp(shortest, longest));
                wet[channel] = if fraction > 0.0 {
                    let new = self.read_tap(channel, (new_tap + offset).clamp(shortest, longest));
                    flush_subnormal(old + fraction * (new - old))
                } else {
                    old
                };
                self.high_pass_state[channel] = flush_subnormal(
                    (1.0 - high_pass_pole) * wet[channel]
                        + high_pass_pole * self.high_pass_state[channel],
                );
                let high_pass = wet[channel] - high_pass_amount * self.high_pass_state[channel];
                self.low_pass_state[channel] = flush_subnormal(
                    (1.0 - low_pass_pole) * high_pass
                        + low_pass_pole * self.low_pass_state[channel],
                );
                filtered[channel] = self.low_pass_state[channel];
            }

            for (channel, samples) in channels.iter_mut().enumerate() {
                let cross = if self.channels == 2 {
                    channel ^ 1
                } else {
                    channel
                };
                let return_sample =
                    filtered[channel] + ping_pong * (filtered[cross] - filtered[channel]);
                let dry = samples[frame];
                let record = dry + feedback * return_sample;
                self.buffer[self.write][channel] = flush_subnormal(match self.character {
                    Character::Digital => record,
                    character => self
                        .analog
                        .record(character, channel, record, noise[channel]),
                });
                samples[frame] = if mix <= 0.0 {
                    dry
                } else {
                    (1.0 - mix) * dry + mix * wet[channel]
                };
            }

            self.write += 1;
            if self.write == self.buffer.len() {
                self.write = 0;
            }
        }
    }
}

/// The controls of one frame.
#[derive(Clone, Copy, Debug)]
struct Controls {
    old_tap: f64,
    new_tap: f64,
    fraction: f32,
    feedback: f32,
    high_pass_pole: f32,
    high_pass_amount: f32,
    low_pass_pole: f32,
    ping_pong: f32,
    mix: f32,
    noise: [f32; 2],
    offset: f64,
}

impl Kernel for Delay {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::delay::DELAY_PARAMS;

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let max_delay_frames = match rate {
            SampleRate::Hz48000 => 96_000,
            SampleRate::Hz96000 => 192_000,
        };
        let mut delay = Self {
            channels: config.width().channels(),
            sample_rate_hz: f64::from(rate.hz()),
            buffer: vec![[0.0; 2]; max_delay_frames + 1],
            write: 0,
            time_ms: 350.0,
            sync: false,
            tempo_bpm: 120.0,
            division: Division::Quarter,
            time_frames: TapCrossfade {
                current: 0.0,
                destination: 0.0,
                requested: 0.0,
                elapsed: rate.hz() / 50,
                fade_frames: rate.hz() / 50,
            },
            feedback: Smoother::new(0.3, rate, PARAM_RAMP_MS),
            high_pass_pole: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            high_pass_amount: Smoother::new(1.0, rate, PARAM_RAMP_MS),
            low_pass_pole: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            high_pass_state: [0.0; 2],
            low_pass_state: [0.0; 2],
            ping_pong: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            mix: Smoother::new(1.0, rate, PARAM_RAMP_MS),
            character: Character::Digital,
            analog: Analog::new(rate),
        };
        delay.time_frames.requested = f64::from(delay.target_frames());
        delay.time_frames.reset();
        delay
            .high_pass_pole
            .jump(one_pole(120.0, delay.sample_rate_hz));
        delay
            .low_pass_pole
            .jump(one_pole(8_000.0, delay.sample_rate_hz));
        delay
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => {
                self.time_ms = value;
                self.update_time();
            }
            2 => self.feedback.set_target(value / 100.0),
            3 => {
                let pole = if value >= LOW_PASS_OFF_HZ {
                    0.0
                } else {
                    one_pole(f64::from(value), self.sample_rate_hz)
                };
                self.low_pass_pole.set_target(pole);
            }
            4 => self.mix.set_target(value / 100.0),
            5 => {
                self.sync = value != 0.0;
                self.update_time();
            }
            6 => {
                self.tempo_bpm = value;
                self.update_time();
            }
            7 => {
                self.division = Division::from_param(value);
                self.update_time();
            }
            8 => {
                let cutoff = if value > 0.0 { value } else { 20.0 };
                self.high_pass_pole
                    .set_target(one_pole(f64::from(cutoff), self.sample_rate_hz));
                self.high_pass_amount
                    .set_target(if value > 0.0 { 1.0 } else { 0.0 });
            }
            9 => self.ping_pong.set_target(value),
            10 => {
                let character = Character::from_param(value);
                if character != self.character {
                    self.character = character;
                    self.analog.clear_filters();
                }
                // Apply the new character's design on the next frame.
                self.analog.coefficient_clock = 0;
            }
            11 => self.analog.age_percent.set_target(value),
            12 => self.analog.noise_on = value != 0.0,
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        if self.settled() {
            let controls = self.tick();
            self.render(channels, |_| controls);
        } else {
            #[allow(
                clippy::redundant_closure_for_method_calls,
                reason = "the closure inlines; the method path goes through a shim"
            )]
            self.render(channels, |delay| delay.tick());
        }
    }

    fn reset(&mut self) {
        self.buffer.fill([0.0; 2]);
        self.write = 0;
        self.high_pass_state = [0.0; 2];
        self.low_pass_state = [0.0; 2];
        self.time_frames.reset();
        self.feedback.jump(self.feedback.target());
        self.high_pass_pole.jump(self.high_pass_pole.target());
        self.high_pass_amount.jump(self.high_pass_amount.target());
        self.low_pass_pole.jump(self.low_pass_pole.target());
        self.ping_pong.jump(self.ping_pong.target());
        self.mix.jump(self.mix.target());
        self.analog.reset();
        self.analog.update(self.character, self.sample_rate_hz);
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "test vectors use bounded frame counts and require exact dry or timing values"
)]
mod tests {
    use super::*;
    use crate::{MAX_BLOCK_FRAMES, Width};

    fn make_delay(rate: SampleRate, width: Width) -> Delay {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid test config");
        Delay::new(&config)
    }

    fn unfiltered(delay: &mut Delay, time_ms: f32, feedback: f32) {
        delay.set_param(ParamId(1), time_ms);
        delay.set_param(ParamId(2), feedback);
        delay.set_param(ParamId(3), LOW_PASS_OFF_HZ);
        delay.set_param(ParamId(8), 0.0);
        delay.reset();
    }

    fn render(delay: &mut Delay, audio: &mut [Vec<f32>], block_frames: usize) {
        let frames = audio[0].len();
        for start in (0..frames).step_by(block_frames) {
            let end = (start + block_frames).min(frames);
            let mut channels: Vec<&mut [f32]> = audio
                .iter_mut()
                .map(|channel| &mut channel[start..end])
                .collect();
            delay.process(&mut channels);
        }
    }

    fn set_character(delay: &mut Delay, character: f32, age: f32) {
        delay.set_param(ParamId(10), character);
        delay.set_param(ParamId(11), age);
        delay.reset();
    }

    fn rms(samples: &[f32]) -> f64 {
        (samples.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
    }

    fn sine(rate: SampleRate, frequency: f64, amplitude: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|n| {
                amplitude
                    * (std::f64::consts::TAU * frequency * n as f64 / f64::from(rate.hz())).sin()
                        as f32
            })
            .collect()
    }

    fn noise(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 8) as f32 / 8_388_608.0 - 1.0
    }

    /// Age and noise act only on the analog characters. Digital stays the
    /// original kernel, bit for bit.
    #[test]
    fn analog_controls_do_not_change_the_digital_character() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut plain = make_delay(rate, width);
                let mut touched = make_delay(rate, width);
                for delay in [&mut plain, &mut touched] {
                    for (id, value) in [(1, 3.3), (2, 80.0), (9, 1.0)] {
                        delay.set_param(ParamId(id), value);
                    }
                }
                for (id, value) in [(11, 100.0), (12, 1.0), (10, 2.0), (10, 0.0)] {
                    touched.set_param(ParamId(id), value);
                }
                plain.reset();
                touched.reset();
                let mut seed = 0x2468_ace0;
                let input: Vec<Vec<f32>> = (0..width.channels())
                    .map(|_| (0..4_096).map(|_| noise(&mut seed) * 0.5).collect())
                    .collect();
                let mut expected = input.clone();
                let mut actual = input;
                render(&mut plain, &mut expected, 97);
                render(&mut touched, &mut actual, 97);
                touched.set_param(ParamId(11), 0.0);
                render(&mut plain, &mut expected, 97);
                render(&mut touched, &mut actual, 97);
                assert!(
                    actual
                        .iter()
                        .flatten()
                        .zip(expected.iter().flatten())
                        .all(|(a, b)| a.to_bits() == b.to_bits())
                );
            }
        }
    }

    /// The bucket-brigade low-pass is two one-poles at
    /// `clamp(1200 / T, 1000, 12000) * (1 - 0.5 * age)` Hz.
    #[test]
    fn bucket_brigade_bandwidth_falls_with_delay_time() {
        for rate in SampleRate::ALL {
            let hz = f64::from(rate.hz());
            for (time_ms, age, cutoff) in [
                (50.0, 0.0, 12_000.0),
                (600.0, 0.0, 2_000.0),
                (2_000.0, 0.0, 1_000.0),
                (600.0, 100.0, 1_000.0),
            ] {
                let mut delay = make_delay(rate, Width::Mono);
                unfiltered(&mut delay, time_ms, 0.0);
                set_character(&mut delay, 1.0, age);
                let delay_frames = (f64::from(time_ms) * hz / 1_000.0) as usize;
                let window = rate.hz() as usize / 20;
                let mut audio = vec![sine(rate, 3_000.0, 0.01, delay_frames + 2 * window)];
                render(&mut delay, &mut audio, MAX_BLOCK_FRAMES);
                let pole = (-std::f64::consts::TAU * cutoff / hz).exp();
                let omega = std::f64::consts::TAU * 3_000.0 / hz;
                let one_pole = (1.0 - pole) / (1.0 + pole * pole - 2.0 * pole * omega.cos()).sqrt();
                let expected = 0.01 / 2.0_f64.sqrt() * one_pole * one_pole;
                let measured = rms(&audio[0][delay_frames + window..]);
                let error_db = 20.0 * (measured / expected).log10();
                assert!(
                    error_db.abs() < 0.1,
                    "{rate:?}, {time_ms} ms, age {age}: {error_db} dB"
                );
            }
        }
    }

    /// Both analog characters saturate the record path with
    /// `x / (1 + drive * |x|)`. Tape scales by the head-bump normalization.
    #[test]
    fn analog_saturation_follows_the_rational_curve() {
        for rate in SampleRate::ALL {
            for (character, age, drive, bump_db) in [
                (1.0, 0.0, 0.2, 0.0),
                (1.0, 100.0, 0.8, 0.0),
                (2.0, 0.0, 0.3, 1.5),
                (2.0, 100.0, 1.5, 4.0),
            ] {
                let mut delay = make_delay(rate, Width::Mono);
                unfiltered(&mut delay, 1.0, 0.0);
                set_character(&mut delay, character, age);
                let mut audio = vec![vec![0.5; rate.hz() as usize / 2]];
                render(&mut delay, &mut audio, MAX_BLOCK_FRAMES);
                let expected = 0.5 / (1.0 + drive * 0.5) * 10.0_f64.powf(-bump_db / 20.0);
                let actual = f64::from(*audio[0].last().expect("frames"));
                assert!(
                    (actual - expected).abs() < 1e-4,
                    "{rate:?}, {character}, {age}: {actual} vs {expected}"
                );
            }
        }
    }

    /// The tape head bump lifts 100 Hz by `1.5 + 2.5 * age` dB over 1 kHz,
    /// beside the high loss of two one-poles at `10000 * (1 - 0.65 * age)` Hz.
    #[test]
    fn tape_head_bump_lifts_the_low_end() {
        for rate in SampleRate::ALL {
            let hz = f64::from(rate.hz());
            for (age, bump_db, cutoff) in [(0.0, 1.5, 10_000.0), (100.0, 4.0, 3_500.0)] {
                let pole = (-std::f64::consts::TAU * cutoff / hz).exp();
                let loss_db = |frequency: f64| {
                    let omega = std::f64::consts::TAU * frequency / hz;
                    40.0 * ((1.0 - pole) / (1.0 + pole * pole - 2.0 * pole * omega.cos()).sqrt())
                        .log10()
                };
                let gain = |frequency: f64| {
                    let mut delay = make_delay(rate, Width::Mono);
                    unfiltered(&mut delay, 10.0, 0.0);
                    set_character(&mut delay, 2.0, age);
                    let window = rate.hz() as usize / 10;
                    let mut audio = vec![sine(rate, frequency, 0.01, 3 * window)];
                    render(&mut delay, &mut audio, MAX_BLOCK_FRAMES);
                    rms(&audio[0][2 * window..])
                };
                let lift = 20.0 * (gain(100.0) / gain(1_000.0)).log10();
                let expected = bump_db + loss_db(100.0) - loss_db(1_000.0);
                assert!(
                    (lift - expected).abs() < 0.3,
                    "{rate:?}, age {age}: {lift} dB"
                );
            }
        }
    }

    /// Tape wow and flutter move the read position inside the stated depth.
    /// The sequence repeats from reset. Other characters do not move it,
    /// and Digital does not advance it.
    #[test]
    fn tape_transport_moves_within_its_depth_and_repeats() {
        for rate in SampleRate::ALL {
            let hz = f64::from(rate.hz());
            for age in [0.0, 100.0] {
                let offsets = |character: f32| {
                    let mut delay = make_delay(rate, Width::Mono);
                    set_character(&mut delay, character, age);
                    (0..rate.hz() * 10)
                        .map(|_| delay.analog.advance(delay.character, hz).1)
                        .collect::<Vec<f64>>()
                };
                let tape = offsets(2.0);
                let wow = (0.2 + 1.4 * f64::from(age) * 0.01) * hz * 0.001;
                let flutter = (0.01 + 0.05 * f64::from(age) * 0.01) * hz * 0.001;
                let bound = wow * (0.7 + 0.3 * 2.0) + flutter + 1e-9;
                let (low, high) = tape
                    .iter()
                    .fold((f64::MAX, f64::MIN), |(lo, hi), &x| (lo.min(x), hi.max(x)));
                assert!(-bound <= low && high <= bound, "{rate:?}, {age}");
                assert!(high - low > wow, "{rate:?}, {age}: {low}..{high}");
                assert_eq!(tape, offsets(2.0));
                assert!(offsets(1.0).iter().all(|&x| x == 0.0));
                // Digital holds the transport: Tape after a Digital stretch
                // resumes the sequence from the start.
                let mut delay = make_delay(rate, Width::Mono);
                set_character(&mut delay, 0.0, age);
                let mut audio = vec![vec![0.0; 4_096]];
                render(&mut delay, &mut audio, 97);
                delay.set_param(ParamId(10), 2.0);
                let resumed: Vec<f64> = (0..tape.len())
                    .map(|_| delay.analog.advance(delay.character, hz).1)
                    .collect();
                assert_eq!(tape, resumed, "{rate:?}, {age}");
            }
        }
    }

    /// The noise is faint, seeded, different on each side, and runs only
    /// on an analog character with noise on.
    #[test]
    fn noise_is_faint_and_only_on_analog_characters() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                for (character, noise_on, audible) in [
                    (0.0, 1.0, false),
                    (1.0, 0.0, false),
                    (1.0, 1.0, true),
                    (2.0, 1.0, true),
                ] {
                    let mut delay = make_delay(rate, width);
                    delay.set_param(ParamId(12), noise_on);
                    unfiltered(&mut delay, 10.0, 50.0);
                    set_character(&mut delay, character, 100.0);
                    let mut audio = vec![vec![0.0; rate.hz() as usize / 2]; width.channels()];
                    render(&mut delay, &mut audio, 256);
                    let peak = audio.iter().flatten().fold(0.0_f32, |p, &x| p.max(x.abs()));
                    if audible {
                        assert!(peak > 0.0 && peak < 1e-3, "{rate:?}, {character}: {peak}");
                        if width == Width::Stereo {
                            assert_ne!(audio[0], audio[1]);
                        }
                    } else {
                        assert!(peak == 0.0, "{rate:?}, {character}, {noise_on}");
                    }
                }
            }
        }
    }

    /// Every character stays finite and bounded at 95 % feedback with loud
    /// noise, ping-pong on and both feedback filters off.
    #[test]
    fn every_character_is_stable_at_maximum_feedback() {
        for rate in SampleRate::ALL {
            for character in [0.0, 1.0, 2.0] {
                for age in [0.0, 100.0] {
                    let mut delay = make_delay(rate, Width::Stereo);
                    delay.set_param(ParamId(9), 1.0);
                    delay.set_param(ParamId(12), 1.0);
                    unfiltered(&mut delay, 1.0, 95.0);
                    set_character(&mut delay, character, age);
                    let mut seed = 0x1234_5678;
                    for _ in 0..(3 * rate.hz() as usize).div_ceil(MAX_BLOCK_FRAMES) {
                        let mut left: Vec<f32> =
                            (0..MAX_BLOCK_FRAMES).map(|_| noise(&mut seed)).collect();
                        let mut right: Vec<f32> =
                            (0..MAX_BLOCK_FRAMES).map(|_| noise(&mut seed)).collect();
                        delay.process(&mut [&mut left, &mut right]);
                        assert!(
                            left.iter()
                                .chain(&right)
                                .all(|x| x.is_finite() && x.abs() < 25.0),
                            "{rate:?}, {character}, {age}"
                        );
                    }
                }
            }
        }
    }

    /// Sync, ping-pong and the low cut keep working with every character.
    #[test]
    fn sync_ping_pong_and_low_cut_work_with_every_character() {
        for rate in SampleRate::ALL {
            for character in [0.0, 1.0, 2.0] {
                let mut delay = make_delay(rate, Width::Stereo);
                unfiltered(&mut delay, 1.0, 50.0);
                // 120 BPM, 1/16: 125 ms.
                for (id, value) in [(5, 1.0), (6, 120.0), (7, 8.0), (8, 200.0), (9, 1.0)] {
                    delay.set_param(ParamId(id), value);
                }
                set_character(&mut delay, character, 0.0);
                let period = rate.hz() as usize / 8;
                let half = rate.hz() as usize / 100;
                let mut audio = vec![vec![0.0; 2 * period + half]; 2];
                audio[0][0] = 0.5;
                render(&mut delay, &mut audio, 211);
                let window =
                    |side: usize, center: usize| &audio[side][center - half..center + half];
                let energy = |samples: &[f32]| samples.iter().map(|&x| x * x).sum::<f32>();
                let sum = |samples: &[f32]| samples.iter().sum::<f32>();
                // The first tap stays left; the first repeat moves right.
                assert!(energy(window(0, period)) > 1e4 * energy(window(1, period)));
                assert!(energy(window(1, 2 * period)) > 1e4 * energy(window(0, 2 * period)));
                // The low cut removes DC from the repeat but not from the first tap.
                let first = sum(window(0, period));
                assert!(first > 0.3, "{rate:?}, {character}: {first}");
                let repeat = sum(window(1, 2 * period));
                assert!(
                    repeat.abs() < 0.02 * first,
                    "{rate:?}, {character}: {repeat}"
                );
            }
        }
    }

    /// Analog output does not depend on block size, and reset matches a new
    /// instance.
    #[test]
    fn analog_characters_are_block_invariant_and_reset_like_new() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                for character in [1.0, 2.0] {
                    let configure = |delay: &mut Delay| {
                        for (id, value) in [(1, 7.0), (2, 70.0), (9, 1.0), (12, 1.0)] {
                            delay.set_param(ParamId(id), value);
                        }
                        set_character(delay, character, 60.0);
                    };
                    let mut one = make_delay(rate, width);
                    let mut many = make_delay(rate, width);
                    configure(&mut one);
                    configure(&mut many);
                    let mut seed = 0x1357_9bdf;
                    for segment in 0..6 {
                        let params: &[(u16, f32)] = match segment {
                            1 => &[(11, 10.0), (1, 30.0)],
                            2 => &[(10, 3.0 - character), (8, 0.0)],
                            3 => &[(5, 1.0), (6, 300.0), (7, 10.0), (12, 0.0)],
                            _ => &[],
                        };
                        for &(id, value) in params {
                            one.set_param(ParamId(id), value);
                            many.set_param(ParamId(id), value);
                        }
                        let input: Vec<Vec<f32>> = (0..width.channels())
                            .map(|_| (0..1_201).map(|_| noise(&mut seed) * 0.8).collect())
                            .collect();
                        let mut expected = input.clone();
                        let mut actual = input;
                        render(&mut one, &mut expected, 1);
                        render(&mut many, &mut actual, 173);
                        assert_eq!(actual, expected, "{rate:?}, {width:?}, segment {segment}");
                    }
                    let mut fresh = make_delay(rate, width);
                    configure(&mut fresh);
                    for (id, value) in [
                        (11, 10.0),
                        (1, 30.0),
                        (10, 3.0 - character),
                        (8, 0.0),
                        (5, 1.0),
                        (6, 300.0),
                        (7, 10.0),
                        (12, 0.0),
                    ] {
                        fresh.set_param(ParamId(id), value);
                    }
                    fresh.reset();
                    many.reset();
                    let mut impulse = vec![vec![0.0; 4_096]; width.channels()];
                    impulse[0][0] = 1.0;
                    let mut expected = impulse.clone();
                    render(&mut fresh, &mut expected, MAX_BLOCK_FRAMES);
                    render(&mut many, &mut impulse, 61);
                    assert_eq!(impulse, expected, "{rate:?}, {width:?}, {character}");
                }
            }
        }
    }

    #[test]
    fn impulse_appears_at_exact_time_including_memory_limit() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                for time_ms in [1.0, 350.0, MAX_TIME_MS] {
                    let frames = (f64::from(time_ms) * f64::from(rate.hz()) / 1_000.0) as usize;
                    let mut delay = make_delay(rate, width);
                    unfiltered(&mut delay, time_ms, 0.0);
                    let mut audio = vec![vec![0.0; frames + 2]; width.channels()];
                    for channel in &mut audio {
                        channel[0] = 1.0;
                    }
                    render(&mut delay, &mut audio, 127);
                    for channel in audio {
                        assert!(channel[..frames].iter().all(|&sample| sample == 0.0));
                        assert_eq!(channel[frames], 1.0, "{rate:?}, {width:?}, {time_ms} ms");
                        assert_eq!(channel[frames + 1], 0.0);
                    }
                }
            }
        }
    }

    #[test]
    fn fractional_time_uses_two_sample_linear_interpolation() {
        for rate in SampleRate::ALL {
            let mut delay = make_delay(rate, Width::Mono);
            unfiltered(&mut delay, 1.01, 0.0);
            let target = delay.time_frames.requested;
            let whole = target.floor() as usize;
            let fraction = (target - whole as f64) as f32;
            let mut audio = vec![vec![0.0; whole + 3]];
            audio[0][0] = 1.0;
            render(&mut delay, &mut audio, 17);
            assert_eq!(audio[0][whole], 1.0 - fraction);
            assert_eq!(audio[0][whole + 1], fraction);
            assert_eq!(audio[0].iter().sum::<f32>(), 1.0);
        }
    }

    #[test]
    fn repeats_follow_feedback_gain() {
        for rate in SampleRate::ALL {
            for feedback_percent in [0.0, 50.0, 95.0] {
                let period = (rate.hz() / 1_000) as usize;
                let mut delay = make_delay(rate, Width::Mono);
                unfiltered(&mut delay, 1.0, feedback_percent);
                let mut audio = vec![vec![0.0; period * 9 + 1]];
                audio[0][0] = 1.0;
                render(&mut delay, &mut audio, 31);
                let mut amplitude = 1.0;
                for repeat in 1..=9 {
                    assert_eq!(audio[0][period * repeat], amplitude);
                    amplitude *= feedback_percent / 100.0;
                }
                for (frame, &sample) in audio[0].iter().enumerate() {
                    if frame % period != 0 {
                        assert_eq!(sample, 0.0);
                    }
                }
            }
        }
    }

    #[test]
    fn tempo_and_every_division_set_the_expected_impulse_time() {
        let beats = [
            2.0,
            1.5,
            1.0,
            2.0 / 3.0,
            0.75,
            0.5,
            1.0 / 3.0,
            0.375,
            0.25,
            1.0 / 6.0,
            0.125,
        ];
        for rate in SampleRate::ALL {
            for tempo in [30.0, 120.0, 300.0] {
                for (division, beats) in beats.into_iter().enumerate() {
                    let mut delay = make_delay(rate, Width::Mono);
                    unfiltered(&mut delay, 1.0, 0.0);
                    delay.set_param(ParamId(5), 1.0);
                    delay.set_param(ParamId(6), tempo);
                    delay.set_param(ParamId(7), division as f32);
                    // Manual time is stored, but must not alter a synced tap.
                    delay.set_param(ParamId(1), 2_000.0);
                    delay.reset();
                    let expected = (60_000.0 * beats / f64::from(tempo)).min(2_000.0)
                        * f64::from(rate.hz())
                        / 1_000.0;
                    let frame = expected.round() as usize;
                    assert_eq!(delay.time_frames.current, frame as f64);
                    let mut audio = vec![vec![0.0; frame + 1]];
                    audio[0][0] = 1.0;
                    render(&mut delay, &mut audio, MAX_BLOCK_FRAMES);
                    assert_eq!(
                        audio[0][frame], 1.0,
                        "{rate:?}, {tempo} BPM, division {division}"
                    );
                    assert!(audio[0][..frame].iter().all(|&sample| sample == 0.0));
                    delay.set_param(ParamId(5), 0.0);
                    delay.reset();
                    assert_eq!(delay.time_frames.current, f64::from(rate.hz() * 2));
                }
            }
        }
    }

    #[test]
    fn ping_pong_swaps_each_repeat_but_not_the_first_tap() {
        for rate in SampleRate::ALL {
            for first_channel in 0..2 {
                let period = (rate.hz() / 1_000) as usize;
                let mut delay = make_delay(rate, Width::Stereo);
                unfiltered(&mut delay, 1.0, 50.0);
                delay.set_param(ParamId(9), 1.0);
                delay.reset();
                let mut audio = vec![vec![0.0; period * 5 + 1]; 2];
                audio[first_channel][0] = 1.0;
                render(&mut delay, &mut audio, 19);
                let mut amplitude = 1.0;
                for repeat in 1..=5 {
                    let side = first_channel ^ ((repeat - 1) % 2);
                    assert_eq!(audio[side][period * repeat], amplitude);
                    assert_eq!(audio[side ^ 1][period * repeat], 0.0);
                    amplitude *= 0.5;
                }
            }
            let mut mono = make_delay(rate, Width::Mono);
            unfiltered(&mut mono, 1.0, 50.0);
            mono.set_param(ParamId(9), 1.0);
            mono.reset();
            let period = (rate.hz() / 1_000) as usize;
            let mut audio = vec![vec![0.0; period * 2 + 1]];
            audio[0][0] = 1.0;
            render(&mut mono, &mut audio, 23);
            assert_eq!(audio[0][period], 1.0);
            assert_eq!(audio[0][period * 2], 0.5);
        }
    }

    #[test]
    fn zero_mix_is_exactly_dry_with_an_active_delay_tail() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut delay = make_delay(rate, width);
                delay.set_param(ParamId(1), 1.0);
                delay.set_param(ParamId(2), 95.0);
                delay.set_param(ParamId(4), 0.0);
                delay.set_param(ParamId(9), 1.0);
                delay.reset();
                let mut audio: Vec<Vec<f32>> = (0..width.channels())
                    .map(|channel| {
                        (0..4_097)
                            .map(|frame| ((frame + channel * 29) as f32 * 0.03).sin() * 0.5)
                            .collect()
                    })
                    .collect();
                audio[0][0] = -0.0;
                audio[0][1] = 1e-25;
                audio[0][2] = -1e-25;
                audio[0][3] = 1e-40;
                let original = audio.clone();
                render(&mut delay, &mut audio, 63);
                assert!(
                    audio
                        .iter()
                        .flatten()
                        .zip(original.iter().flatten())
                        .all(|(actual, expected)| actual.to_bits() == expected.to_bits())
                );
                assert!(delay.buffer.iter().any(|frame| frame[0] != 0.0));
            }
        }
    }

    #[test]
    fn feedback_filters_shape_only_repeats() {
        for rate in SampleRate::ALL {
            let mut delay = make_delay(rate, Width::Mono);
            delay.set_param(ParamId(1), 10.0);
            delay.set_param(ParamId(2), 50.0);
            delay.set_param(ParamId(3), 3_000.0);
            delay.set_param(ParamId(8), 500.0);
            delay.reset();
            let period = (rate.hz() / 100) as usize;
            let mut audio = vec![vec![0.0; period * 2 + 65]];
            audio[0][0] = 1.0;
            render(&mut delay, &mut audio, 43);
            assert_eq!(audio[0][period], 1.0);
            assert!(
                audio[0][period + 1..period * 2]
                    .iter()
                    .all(|&sample| sample == 0.0)
            );
            let a = (-std::f64::consts::TAU * 500.0 / f64::from(rate.hz())).exp();
            let b = (-std::f64::consts::TAU * 3_000.0 / f64::from(rate.hz())).exp();
            for frame in 0_i32..=64 {
                let hp = |index| {
                    if index == 0 {
                        a
                    } else {
                        -(1.0 - a) * a.powi(index)
                    }
                };
                let expected = 0.5
                    * (1.0 - b)
                    * (0..=frame)
                        .map(|index| b.powi(index) * hp(frame - index))
                        .sum::<f64>();
                let actual = f64::from(audio[0][period * 2 + frame as usize]);
                assert!((actual - expected).abs() < 2e-6, "{rate:?}, sample {frame}");
            }
        }
    }

    #[test]
    fn time_changes_crossfade_fixed_taps_for_twenty_ms() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut delay = make_delay(rate, width);
                unfiltered(&mut delay, 10.0, 0.0);
                let warm_frames = (rate.hz() / 20) as usize;
                let fade_frames = (rate.hz() / 50) as usize;
                let old_tap = (rate.hz() / 100) as usize;
                let new_tap = (rate.hz() / 50) as usize;
                let input = |frame: usize, channel: usize| {
                    ((frame + channel * 29) as f32 * 0.17).sin() * 0.5
                };
                let mut warm: Vec<Vec<f32>> = (0..width.channels())
                    .map(|channel| {
                        (0..warm_frames)
                            .map(|frame| input(frame, channel))
                            .collect()
                    })
                    .collect();
                render(&mut delay, &mut warm, 47);
                delay.set_param(ParamId(1), 20.0);
                let mut audio: Vec<Vec<f32>> = (0..width.channels())
                    .map(|channel| {
                        (warm_frames..warm_frames + fade_frames + 2)
                            .map(|frame| input(frame, channel))
                            .collect()
                    })
                    .collect();
                render(&mut delay, &mut audio, 1);
                for (channel, audio) in audio.iter().enumerate() {
                    for (frame, &sample) in audio.iter().enumerate() {
                        let fraction = ((frame + 1) as f32 / fade_frames as f32).min(1.0);
                        let old = input(warm_frames + frame - old_tap, channel);
                        let new = input(warm_frames + frame - new_tap, channel);
                        let expected = old + fraction * (new - old);
                        assert!(
                            (sample - expected).abs() < 2e-6,
                            "{rate:?}, {width:?}, channel {channel}, sample {frame}"
                        );
                    }
                }
                assert_eq!(delay.time_frames.current, new_tap as f64);
                assert_eq!(delay.time_frames.elapsed, delay.time_frames.fade_frames);
            }
        }
    }

    #[test]
    fn large_time_jump_stays_in_the_envelope_of_the_two_taps() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut delay = make_delay(rate, width);
                unfiltered(&mut delay, 10.0, 0.0);
                let warm_frames = (rate.hz() * 2) as usize;
                let old_tap = (rate.hz() / 100) as usize;
                let fade_frames = (rate.hz() / 50) as usize;
                // The two fixed taps are quiet and opposite. The history
                // between them is louder, so a moving tap fails this check.
                let mut warm: Vec<Vec<f32>> = (0..width.channels())
                    .map(|channel| {
                        let sign = if channel == 0 { 1.0 } else { -1.0 };
                        (0..warm_frames)
                            .map(|frame| {
                                sign * if frame < fade_frames {
                                    -0.25
                                } else if frame >= warm_frames - old_tap {
                                    0.25
                                } else {
                                    1.0
                                }
                            })
                            .collect()
                    })
                    .collect();
                render(&mut delay, &mut warm, MAX_BLOCK_FRAMES);
                delay.set_param(ParamId(1), MAX_TIME_MS);
                let mut audio: Vec<Vec<f32>> = (0..width.channels())
                    .map(|channel| vec![if channel == 0 { 0.25 } else { -0.25 }; fade_frames])
                    .collect();
                render(&mut delay, &mut audio, 64);
                for (channel, audio) in audio.iter().enumerate() {
                    let old = if channel == 0 { 0.25 } else { -0.25 };
                    for (frame, &sample) in audio.iter().enumerate() {
                        let fraction = (frame + 1) as f32 / fade_frames as f32;
                        let expected = old + fraction * (-old - old);
                        assert!((-0.25..=0.25).contains(&sample));
                        assert!((sample - expected).abs() <= 2e-7);
                    }
                    assert_eq!(audio[fade_frames - 1], -old);
                }
                assert_eq!(delay.time_frames.current, warm_frames as f64);
            }
        }
    }

    #[test]
    fn changes_during_a_fade_keep_only_the_latest_pending_destination() {
        for rate in SampleRate::ALL {
            for targets in [[30.0, 40.0], [30.0, 10.0], [30.0, 20.0]] {
                let mut delay = make_delay(rate, Width::Mono);
                unfiltered(&mut delay, 10.0, 0.0);
                let old = delay.time_frames.current;
                delay.set_param(ParamId(1), 20.0);
                let first_destination = delay.time_frames.destination;
                let fade_frames = delay.time_frames.fade_frames;
                for frame in 1..=fade_frames {
                    if frame == fade_frames / 2 {
                        for target in targets {
                            delay.set_param(ParamId(1), target);
                        }
                    }
                    // An identical request must not restart the active fade.
                    delay.set_param(ParamId(1), delay.time_ms);
                    let mut silence = [0.0];
                    delay.process(&mut [&mut silence]);
                    assert_eq!(delay.time_frames.elapsed, frame);
                    assert_eq!(delay.time_frames.destination, first_destination);
                    assert_eq!(
                        delay.time_frames.current,
                        if frame == fade_frames {
                            first_destination
                        } else {
                            old
                        }
                    );
                }
                let pending = delay.time_frames.requested;
                let mut silence = [0.0];
                delay.process(&mut [&mut silence]);
                if targets[1] == 20.0 {
                    // Requesting the active destination cancels the pending fade.
                    assert_eq!(delay.time_frames.elapsed, fade_frames);
                    assert_eq!(delay.time_frames.current, pending);
                } else {
                    assert_eq!(delay.time_frames.elapsed, 1);
                    assert_eq!(delay.time_frames.current, first_destination);
                    assert_eq!(delay.time_frames.destination, pending);
                    for _ in 1..fade_frames {
                        delay.process(&mut [&mut silence]);
                    }
                    assert_eq!(delay.time_frames.current, pending);
                    assert_eq!(delay.time_frames.elapsed, fade_frames);
                }
            }
        }
    }

    #[test]
    fn feedback_uses_the_crossfaded_output_before_ping_pong_routing() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut delay = make_delay(rate, width);
                unfiltered(&mut delay, 10.0, 50.0);
                delay.set_param(ParamId(9), 1.0);
                delay.reset();
                for (frame, samples) in delay.buffer.iter_mut().enumerate() {
                    *samples = [
                        (frame as f32 * 0.17).sin() * 0.5,
                        (frame as f32 * 0.11).cos() * 0.25,
                    ];
                }
                delay.set_param(ParamId(1), MAX_TIME_MS);
                for _ in 0..delay.time_frames.fade_frames {
                    let write = delay.write;
                    let mut left = [0.125];
                    let mut right = [-0.25];
                    let mut channels = [&mut left[..], &mut right[..]];
                    delay.process(&mut channels[..width.channels()]);
                    let feedback_left = if width == Width::Stereo {
                        right[0]
                    } else {
                        left[0]
                    };
                    assert!((delay.buffer[write][0] - (0.125 + 0.5 * feedback_left)).abs() <= 1e-7);
                    if width == Width::Stereo {
                        assert!((delay.buffer[write][1] - (-0.25 + 0.5 * left[0])).abs() <= 1e-7);
                    }
                }
            }
        }
    }

    #[test]
    fn short_time_changes_near_bounds_keep_fixed_positions_and_reach_exact_targets() {
        for rate in SampleRate::ALL {
            for (start_ms, target_ms) in [(1.01, 1.0), (1_999.75, 2_000.0), (1_999.99, 2_000.0)] {
                let mut delay = make_delay(rate, Width::Mono);
                unfiltered(&mut delay, start_ms, 0.0);
                let start = delay.time_frames.current;
                delay.set_param(ParamId(1), target_ms);
                let target = delay.time_frames.destination;
                let fade_frames = delay.time_frames.fade_frames;
                for frame in 1..=fade_frames {
                    let mut silence = [0.0];
                    delay.process(&mut [&mut silence]);
                    assert_eq!(delay.time_frames.elapsed, frame);
                    assert_eq!(delay.time_frames.destination, target);
                    assert_eq!(
                        delay.time_frames.current,
                        if frame == fade_frames { target } else { start }
                    );
                    assert_eq!(silence, [0.0]);
                }
                assert_eq!(delay.time_frames.current, target);
            }
        }
    }

    #[test]
    fn block_splits_do_not_change_audio_or_parameter_ramps() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut one = make_delay(rate, width);
                let mut many = make_delay(rate, width);
                for delay in [&mut one, &mut many] {
                    unfiltered(delay, 1.0, 60.0);
                }
                // Continue long enough to finish the pending fade at 96 kHz.
                for segment in 0..8 {
                    let params: &[(u16, f32)] = match segment {
                        1 => &[(1, 1.75), (2, 90.0), (3, 4_000.0), (8, 250.0), (9, 1.0)],
                        2 => &[(1, 1.25), (3, 20_000.0), (8, 0.0), (4, 30.0)],
                        3 => &[(5, 1.0), (6, 300.0), (7, 10.0), (9, 0.0)],
                        _ => &[],
                    };
                    for &(id, value) in params {
                        one.set_param(ParamId(id), value);
                        many.set_param(ParamId(id), value);
                    }
                    let input: Vec<Vec<f32>> = (0..width.channels())
                        .map(|channel| {
                            (0..577)
                                .map(|frame| {
                                    ((frame + segment * 577 + channel * 17) as f32 * 0.05).sin()
                                        * 0.25
                                })
                                .collect()
                        })
                        .collect();
                    let mut expected = input.clone();
                    let mut actual = input;
                    render(&mut one, &mut expected, 1);
                    render(&mut many, &mut actual, 127);
                    assert_eq!(actual, expected, "{rate:?}, {width:?}, segment {segment}");
                }
                assert_eq!(one.time_frames.current, one.time_frames.requested);
                assert_eq!(many.time_frames.current, many.time_frames.requested);
            }
        }
    }

    #[test]
    fn reset_clears_audio_state_and_jumps_to_parameter_targets() {
        for rate in SampleRate::ALL {
            let mut dirty = make_delay(rate, Width::Stereo);
            unfiltered(&mut dirty, 1.0, 95.0);
            let mut history = vec![vec![0.5; 1_024]; 2];
            render(&mut dirty, &mut history, 64);
            let mut clean = make_delay(rate, Width::Stereo);
            for delay in [&mut dirty, &mut clean] {
                for (id, value) in [
                    (1, 2.0),
                    (2, 40.0),
                    (3, 5_000.0),
                    (8, 200.0),
                    (9, 1.0),
                    (4, 75.0),
                ] {
                    delay.set_param(ParamId(id), value);
                }
            }
            let mut partial = vec![vec![0.0; 37]; 2];
            render(&mut dirty, &mut partial, 37);
            dirty.set_param(ParamId(1), 3.0);
            clean.set_param(ParamId(1), 3.0);
            dirty.reset();
            clean.reset();
            assert_eq!(dirty.time_frames.current, f64::from(rate.hz()) * 0.003);
            assert_eq!(dirty.time_frames.elapsed, dirty.time_frames.fade_frames);
            let mut actual = vec![vec![0.0; 2_048]; 2];
            actual[0][0] = 1.0;
            let mut expected = actual.clone();
            render(&mut dirty, &mut actual, 31);
            render(&mut clean, &mut expected, MAX_BLOCK_FRAMES);
            assert_eq!(actual, expected);
            dirty.reset();
            let mut silence = vec![vec![0.0; 2_048]; 2];
            render(&mut dirty, &mut silence, MAX_BLOCK_FRAMES);
            assert!(silence.iter().flatten().all(|&sample| sample == 0.0));
        }
    }
}
