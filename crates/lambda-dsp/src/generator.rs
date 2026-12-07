//! The signal generator: a mono test signal, sine, white noise or pink
//! noise, with a level and an on switch. The contract is
//! `spec/dsp/generator.md`.

use crate::base::{GainStage, Mute};
use crate::{ParamDesc, ParamId, SampleRate, Unit, flush_subnormal};

/// The lowest sine frequency, in hertz.
pub const MIN_FREQ_HZ: f32 = 20.0;
/// The highest sine frequency, in hertz.
pub const MAX_FREQ_HZ: f32 = 20_000.0;
/// The sine frequency of a new generator, in hertz.
pub const DEFAULT_FREQ_HZ: f32 = 1_000.0;
/// The lowest level, in dBFS: the sine peak, or the noise RMS.
pub const MIN_LEVEL_DB: f32 = -60.0;
/// The highest level, in dBFS. At this level no kind passes full scale
/// (`spec/dsp/generator.md`, "Level and peak bound").
pub const MAX_LEVEL_DB: f32 = -18.0;
/// The level of a new generator, in dBFS.
pub const DEFAULT_LEVEL_DB: f32 = -20.0;
/// The seed of the noise generator at creation.
pub const NOISE_SEED: u32 = 0x6C61_6D62;

/// `round_f32(sqrt(3))`: the white noise scale that gives unit RMS.
const WHITE_SCALE: f32 = 1.732_050_8;
/// `round_f32(sqrt(3) / L2)`, with `L2` the energy norm of the pink filter's
/// impulse response: the pink noise scale that gives unit RMS.
const PINK_SCALE: f32 = 0.567_415_3;
/// The pole and input coefficient of each one-pole section of the pink
/// filter (Paul Kellet's refined filter).
const PINK_SECTIONS: [(f32, f32); 6] = [
    (0.998_86, 0.055_517_9),
    (0.993_32, 0.075_075_9),
    (0.969_00, 0.153_852),
    (0.866_50, 0.310_485_6),
    (0.550_00, 0.532_952_2),
    (-0.761_6, -0.016_898_0),
];
/// The direct white noise coefficient of the pink filter.
const PINK_DIRECT: f32 = 0.536_2;
/// The coefficient of the white noise one frame late.
const PINK_LATE: f32 = 0.115_926;
/// The phase of one full turn: 2^64.
const TURN: f64 = 18_446_744_073_709_551_616.0;

/// What the generator plays. The code is the value of parameter 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GeneratorKind {
    /// A sine at the set frequency. The level is its peak.
    #[default]
    Sine,
    /// White noise: flat power per hertz. The level is its RMS.
    White,
    /// Pink noise: −3 dB per octave. The level is its RMS.
    Pink,
}

impl GeneratorKind {
    /// Every kind, in code order.
    pub const ALL: [Self; 3] = [Self::Sine, Self::White, Self::Pink];

    /// The code: 0 sine, 1 white, 2 pink.
    pub const fn code(self) -> u8 {
        match self {
            Self::Sine => 0,
            Self::White => 1,
            Self::Pink => 2,
        }
    }

    /// The kind with `code`, or `None` above 2.
    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.get(usize::from(code)).copied()
    }

    /// The kind whose code is the number `value` (a parameter value), or
    /// `None` if no code is exactly equal.
    pub fn from_number(value: f32) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| f32::from(kind.code()).to_bits() == value.to_bits())
    }
}

/// The noise source: Marsaglia's 32-bit xorshift (13, 17, 5).
#[derive(Clone, Copy, Debug)]
struct Noise(u32);

impl Noise {
    /// The next white sample in `[-1, 1]`.
    #[allow(
        clippy::cast_possible_wrap,
        clippy::cast_precision_loss,
        reason = "the state is read as a signed 32-bit number and rounded to f32, as the spec says"
    )]
    fn next(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        (x as i32) as f32 * (1.0 / 2_147_483_648.0)
    }
}

/// The pink filter state: six one-pole sections and the late white sample.
#[derive(Clone, Copy, Debug, Default)]
struct Pink {
    sections: [f32; 6],
    late: f32,
}

impl Pink {
    /// Filters one white sample. The sum is in section order.
    fn next(&mut self, white: f32) -> f32 {
        let mut sum = 0.0;
        for (state, &(pole, input)) in self.sections.iter_mut().zip(&PINK_SECTIONS) {
            *state = flush_subnormal(pole * *state + input * white);
            sum += *state;
        }
        sum += self.late;
        sum += PINK_DIRECT * white;
        self.late = PINK_LATE * white;
        sum
    }
}

/// A mono signal generator. It owns all its state, so a block split does not
/// change its output, and it never allocates after [`Generator::new`].
///
/// While silent (off, with the on ramp at zero) [`Generator::render`]
/// writes nothing and advances nothing.
#[derive(Debug)]
pub struct Generator {
    /// The kind that plays.
    kind: GeneratorKind,
    /// The kind that was asked for. A change goes through off.
    requested: GeneratorKind,
    on: bool,
    /// The on ramp: the 5 ms mute ramp.
    gate: Mute,
    /// The level: the 10 ms gain ramp.
    level: GainStage,
    /// The sine phase: one turn is 2^64.
    phase: u64,
    /// The phase step of one frame.
    step: u64,
    rate: SampleRate,
    noise: Noise,
    pink: Pink,
}

impl Generator {
    /// The parameters, by ID. The engine and the vectors use the IDs.
    pub const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::choice(1, "kind", "Kind", &["Sine", "White noise", "Pink noise"], 0),
        ParamDesc::log(
            2,
            "freq_hz",
            "Frequency",
            Unit::Hz,
            MIN_FREQ_HZ,
            MAX_FREQ_HZ,
            DEFAULT_FREQ_HZ,
        ),
        ParamDesc::linear(
            3,
            "level_db",
            "Level",
            Unit::Db,
            MIN_LEVEL_DB,
            MAX_LEVEL_DB,
            DEFAULT_LEVEL_DB,
        ),
        ParamDesc::toggle(4, "on", "On", false),
    ];

    /// A generator at the defaults: off, sine, 1 kHz, −20 dBFS, the noise
    /// at its seed.
    pub fn new(rate: SampleRate) -> Self {
        let mut gate = Mute::new(rate);
        gate.set_muted(true);
        gate.reset();
        let mut generator = Self {
            kind: GeneratorKind::Sine,
            requested: GeneratorKind::Sine,
            on: false,
            gate,
            level: GainStage::new(rate, DEFAULT_LEVEL_DB),
            phase: 0,
            step: 0,
            rate,
            noise: Noise(NOISE_SEED),
            pink: Pink::default(),
        };
        generator.set_frequency(DEFAULT_FREQ_HZ);
        generator
    }

    /// Sets one parameter by its ID in [`Generator::PARAMS`]. Unknown IDs
    /// and values that fit no parameter do nothing.
    pub fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => {
                if let Some(kind) = GeneratorKind::from_number(value) {
                    self.set_kind(kind);
                }
            }
            2 => self.set_frequency(value),
            3 => self.set_level_db(value),
            4 => self.set_on(value >= 0.5),
            _ => {}
        }
    }

    /// Turns the generator on or off with the 5 ms mute ramp.
    pub fn set_on(&mut self, on: bool) {
        self.on = on;
        self.gate.set_muted(!on || self.kind != self.requested);
    }

    /// Selects the kind. While the generator is not silent, the change
    /// goes through off: the on ramp falls to zero, the kind changes, and
    /// the ramp rises again if the generator is on.
    pub fn set_kind(&mut self, kind: GeneratorKind) {
        self.requested = kind;
        if self.gate.settled() == Some(0.0) {
            self.kind = kind;
        }
        self.gate.set_muted(!self.on || self.kind != self.requested);
    }

    /// Sets the sine frequency, clamped to 20 Hz to 20 kHz, from the next
    /// frame. The phase continues. NaN is ignored.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the step is a positive whole number below 2^63"
    )]
    pub fn set_frequency(&mut self, hz: f32) {
        if hz.is_nan() {
            return;
        }
        let hz = f64::from(hz.clamp(MIN_FREQ_HZ, MAX_FREQ_HZ));
        self.step = (hz * TURN / f64::from(self.rate.hz())).round() as u64;
    }

    /// Sets the level in dBFS, clamped to −60 to −18, with the 10 ms gain
    /// ramp. NaN is ignored.
    pub fn set_level_db(&mut self, db: f32) {
        if !db.is_nan() {
            self.level.set_gain_db(db.clamp(MIN_LEVEL_DB, MAX_LEVEL_DB));
        }
    }

    /// Jumps the level and on ramps to their targets and ends a waiting
    /// kind change. The phase, the noise and the pink filter go on.
    pub fn reset(&mut self) {
        self.kind = self.requested;
        self.gate.set_muted(!self.on);
        self.gate.reset();
        self.level.reset();
    }

    /// True while the generator is off, its on ramp is at zero and no kind
    /// change waits: [`Generator::render`] then writes nothing.
    pub fn is_silent(&self) -> bool {
        self.gate.settled() == Some(0.0) && self.kind == self.requested
    }

    /// Writes one block into `out`, or returns false and leaves `out` as it
    /// is while the generator is silent.
    pub fn render(&mut self, out: &mut [f32]) -> bool {
        if self.is_silent() {
            return false;
        }
        for sample in out {
            if self.kind != self.requested && self.gate.settled() == Some(0.0) {
                self.kind = self.requested;
                self.gate.set_muted(!self.on);
            }
            let level = self.level.next_gain();
            let gate = self.gate.next_gain();
            *sample = flush_subnormal(self.next_raw() * level * gate);
        }
        true
    }

    /// The next unit sample of the kind that plays, and the advance of its
    /// state.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "the angle is f64 and the sample rounds once to f32, as the spec says"
    )]
    fn next_raw(&mut self) -> f32 {
        match self.kind {
            GeneratorKind::Sine => {
                let angle = self.phase as f64 * (std::f64::consts::TAU / TURN);
                self.phase = self.phase.wrapping_add(self.step);
                angle.sin() as f32
            }
            GeneratorKind::White | GeneratorKind::Pink => {
                let white = self.noise.next();
                let pink = self.pink.next(white);
                if self.kind == GeneratorKind::White {
                    white * WHITE_SCALE
                } else {
                    pink * PINK_SCALE
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "these tests check exact values")]
mod tests {
    use super::*;
    use crate::db_to_gain;

    fn on(rate: SampleRate, kind: GeneratorKind, hz: f32, db: f32) -> Generator {
        let mut generator = Generator::new(rate);
        generator.set_kind(kind);
        generator.set_frequency(hz);
        generator.set_level_db(db);
        generator.reset();
        generator.set_on(true);
        generator
    }

    fn render(generator: &mut Generator, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames];
        for block in out.chunks_mut(1024) {
            assert!(generator.render(block));
        }
        out
    }

    fn rms(samples: &[f32]) -> f64 {
        let sum: f64 = samples.iter().map(|&x| f64::from(x).powi(2)).sum();
        (sum / f64::from(u32::try_from(samples.len()).unwrap())).sqrt()
    }

    /// Spec "Sine": the phase accumulator keeps the frequency exact over a
    /// long run, so the count of rising zero crossings over 60 s is the
    /// frequency times the time, within one.
    #[test]
    fn sine_frequency_does_not_drift() {
        for rate in SampleRate::ALL {
            for hz in [997.0_f32, 19_999.0] {
                let mut generator = on(rate, GeneratorKind::Sine, hz, -20.0);
                let seconds = 60;
                let mut crossings = 0_u64;
                let mut previous = 0.0_f32;
                let mut block = [0.0_f32; 1024];
                let frames = u64::from(rate.hz()) * seconds;
                let mut done = 0;
                while done < frames {
                    let count = usize::try_from((frames - done).min(1024)).unwrap();
                    generator.render(&mut block[..count]);
                    for &sample in &block[..count] {
                        crossings += u64::from(previous < 0.0 && sample >= 0.0);
                        previous = sample;
                    }
                    done += count as u64;
                }
                let expected = f64::from(hz) * 60.0;
                #[allow(clippy::cast_precision_loss, reason = "counts below 2^53")]
                let error = (crossings as f64 - expected).abs();
                assert!(error <= 1.0, "{rate:?} {hz} Hz: {crossings} vs {expected}");
            }
        }
    }

    /// Spec "Sine": the level is the peak.
    #[test]
    fn sine_peak_is_its_level() {
        for rate in SampleRate::ALL {
            let mut generator = on(rate, GeneratorKind::Sine, 1_001.0, -20.0);
            let out = render(&mut generator, 96_000);
            let peak = out[480..].iter().fold(0.0_f32, |p, x| p.max(x.abs()));
            let level = db_to_gain(-20.0);
            assert!(peak <= level * (1.0 + 1e-6), "{peak}");
            assert!(peak >= level * (1.0 - 1e-5), "{peak}");
        }
    }

    /// Spec "White noise": the RMS is the level within 0.05 dB, and every
    /// sample is within `sqrt(3)` times the level.
    #[test]
    fn white_noise_rms_and_peak_bound() {
        let mut generator = on(SampleRate::Hz48000, GeneratorKind::White, 1_000.0, -20.0);
        let out = render(&mut generator, 1 << 20);
        let level = f64::from(db_to_gain(-20.0));
        let error_db = 20.0 * (rms(&out[240..]) / level).log10();
        assert!(error_db.abs() < 0.05, "{error_db}");
        let peak = out.iter().fold(0.0_f32, |p, x| p.max(x.abs()));
        assert!(f64::from(peak) <= level * 3.0_f64.sqrt() * (1.0 + 1e-6));
    }

    /// Spec "Pink noise": the filter is −3 dB per octave within 0.25 dB
    /// from 20 Hz to 20 kHz at both rates, from its impulse response, and
    /// the noise RMS is the level within 0.1 dB.
    #[test]
    fn pink_noise_slope_and_rms() {
        for rate in SampleRate::ALL {
            let mut pink = Pink::default();
            let response: Vec<f64> = (0..1 << 18)
                .map(|n| f64::from(pink.next(if n == 0 { 1.0 } else { 0.0 })))
                .collect();
            let magnitude = |hz: f64| {
                let w = std::f64::consts::TAU * hz / f64::from(rate.hz());
                let (re, im) =
                    (response.iter().enumerate()).fold((0.0, 0.0), |(re, im), (n, h)| {
                        #[allow(clippy::cast_precision_loss, reason = "n is below 2^18")]
                        let phase = w * n as f64;
                        (re + h * phase.cos(), im - h * phase.sin())
                    });
                (re * re + im * im).sqrt()
            };
            let reference = magnitude(1_000.0);
            for hz in [20.0_f64, 50.0, 100.0, 315.0, 3_150.0, 10_000.0, 20_000.0] {
                let slope = -10.0 * (hz / 1_000.0).log10();
                let error = 20.0 * (magnitude(hz) / reference).log10() - slope;
                assert!(error.abs() < 0.25, "{rate:?} {hz} Hz: {error} dB");
            }
        }
        let mut generator = on(SampleRate::Hz48000, GeneratorKind::Pink, 1_000.0, -20.0);
        let out = render(&mut generator, 1 << 21);
        let error_db = 20.0 * (rms(&out[1 << 16..]) / f64::from(db_to_gain(-20.0))).log10();
        assert!(error_db.abs() < 0.1, "{error_db}");
    }

    /// Spec "Level and peak bound": at the top level no kind reaches full
    /// scale. Pink noise is checked over its first 2^24 samples here; the
    /// spec states the bound over the full period.
    #[test]
    fn no_sample_reaches_full_scale_at_the_top_level() {
        for kind in GeneratorKind::ALL {
            let mut generator = on(SampleRate::Hz48000, kind, MAX_FREQ_HZ, MAX_LEVEL_DB);
            let mut block = [0.0_f32; 1024];
            let mut peak = 0.0_f32;
            for _ in 0..(1 << 14) {
                generator.render(&mut block);
                peak = block.iter().fold(peak, |p, x| p.max(x.abs()));
            }
            assert!(peak < 1.0, "{kind:?}: {peak}");
        }
    }

    /// Spec "Level and peak bound": the bound also holds through jumps of
    /// the frequency between its ends, for a kind whose state follows the
    /// frequency.
    #[test]
    fn a_frequency_jump_keeps_the_peak_bound() {
        for rate in SampleRate::ALL {
            for kind in GeneratorKind::ALL {
                let mut generator = on(rate, kind, MAX_FREQ_HZ, MAX_LEVEL_DB);
                let mut block = [0.0_f32; 1024];
                let mut peak = 0.0_f32;
                for jump in 0..256 {
                    let hz = if jump % 2 == 0 {
                        MIN_FREQ_HZ
                    } else {
                        MAX_FREQ_HZ
                    };
                    generator.set_frequency(hz);
                    generator.render(&mut block);
                    peak = block.iter().fold(peak, |p, x| p.max(x.abs()));
                }
                assert!(peak < 1.0, "{rate:?} {kind:?}: {peak}");
            }
        }
    }

    /// Every noise kind reads the one noise sequence and keeps the state of
    /// the others up to date: after a change from one noise kind to another,
    /// the samples are those of a generator that played the new kind from
    /// the start.
    #[test]
    fn the_noise_kinds_read_one_sequence() {
        let noise = GeneratorKind::ALL
            .into_iter()
            .filter(|kind| *kind != GeneratorKind::Sine);
        for first in noise.clone() {
            for second in noise.clone().filter(|kind| *kind != first) {
                let mut changed = on(SampleRate::Hz48000, first, 1_000.0, -20.0);
                render(&mut changed, 4_096);
                changed.set_kind(second);
                changed.reset();
                let mut steady = on(SampleRate::Hz48000, second, 1_000.0, -20.0);
                render(&mut steady, 4_096);
                assert_eq!(
                    render(&mut changed, 1_024),
                    render(&mut steady, 1_024),
                    "{first:?} then {second:?}"
                );
            }
        }
    }

    /// Spec "Block independence": 1-frame and 1024-frame blocks give the
    /// same samples, with control changes at the same frames.
    #[test]
    fn block_size_does_not_change_the_samples() {
        let run = |frames: usize| {
            let mut generator = Generator::new(SampleRate::Hz48000);
            let mut out = vec![0.0; 8_192];
            let mut start = 0;
            while start < out.len() {
                match start {
                    0 => generator.set_on(true),
                    2_048 => generator.set_kind(GeneratorKind::Pink),
                    4_096 => generator.set_level_db(-30.0),
                    6_144 => generator.set_on(false),
                    _ => {}
                }
                let end = (start + frames).min(out.len());
                generator.render(&mut out[start..end]);
                start = end;
            }
            out
        };
        let one = run(1);
        let big = run(1_024);
        assert!(
            one.iter()
                .zip(&big)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
        assert!(big[6_144 + 240..].iter().all(|&x| x == 0.0));
    }

    /// Spec "Sine": a frequency change keeps the phase, so no step between
    /// frames passes `A * 2 * pi * f / Fs` of the higher frequency.
    #[test]
    fn a_frequency_change_has_no_step() {
        for rate in SampleRate::ALL {
            let mut generator = on(rate, GeneratorKind::Sine, 1_000.0, MAX_LEVEL_DB);
            let mut out = render(&mut generator, 4_801);
            generator.set_frequency(10_000.0);
            out.extend(render(&mut generator, 4_800));
            let level = f64::from(db_to_gain(MAX_LEVEL_DB));
            let bound = level * std::f64::consts::TAU * 10_000.0 / f64::from(rate.hz()) + 1e-6;
            let step = out
                .windows(2)
                .map(|pair| f64::from(pair[1] - pair[0]).abs())
                .fold(0.0, f64::max);
            assert!(step <= bound, "{rate:?}: {step} > {bound}");
        }
    }

    /// Spec "Kind": a change while on goes through off: the output falls to
    /// exact zero in 240 frames at 48 kHz before the new kind starts.
    #[test]
    fn a_kind_change_goes_through_off() {
        let mut generator = on(SampleRate::Hz48000, GeneratorKind::Sine, 1_000.0, -20.0);
        render(&mut generator, 960);
        generator.set_kind(GeneratorKind::White);
        let out = render(&mut generator, 960);
        assert_eq!(out[239], 0.0);
        assert_eq!(generator.kind, GeneratorKind::White);
        assert!(out[241..480].iter().any(|&x| x != 0.0));
    }

    /// Spec "On": off renders nothing and advances nothing.
    #[test]
    fn off_is_silent_and_frozen() {
        let mut generator = Generator::new(SampleRate::Hz48000);
        let mut block = [1.0_f32; 64];
        assert!(!generator.render(&mut block));
        assert!(block.iter().all(|&x| x == 1.0));
        assert_eq!(generator.noise.0, NOISE_SEED);
    }
}
