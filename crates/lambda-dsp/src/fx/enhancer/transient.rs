//! The transient shaper.

use super::one_pole;
use crate::fx::Memo;
use crate::math::fast_db_to_gain;
use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, Unit,
    flush_subnormal,
};

/// The attack time of the fast and the sustain followers, in ms.
const FAST_ATTACK_MS: f32 = 0.1;
/// The release time of the fast and the attack followers, in ms.
const FAST_RELEASE_MS: f32 = 50.0;
/// The release time of the sustain follower, in ms.
const SUSTAIN_RELEASE_MS: f32 = 500.0;

/// One peak follower: a one-pole that moves up with `attack` and down with
/// `release`.
#[derive(Clone, Copy, Debug, Default)]
struct Follower {
    level: f32,
}

impl Follower {
    fn tick(&mut self, input: f32, attack: f32, release: f32) -> f32 {
        let coefficient = if input > self.level { attack } else { release };
        self.level = flush_subnormal(self.level + coefficient * (input - self.level));
        self.level
    }
}

/// `1 - min(low / high, 1)`, or 0 when `high` is 0.
fn shortfall(low: f32, high: f32) -> f32 {
    if high > 0.0 {
        1.0 - (low / high).min(1.0)
    } else {
        0.0
    }
}

/// A linked, level-independent transient shaper.
///
/// A fast peak follower watches the larger channel magnitude. Two slower
/// followers watch the fast one: the window follower rises slowly (it finds
/// onsets), the hold follower falls slowly (it finds decays). The ratio of
/// two followers sets the gain, so the gain does not depend on the level.
#[derive(Debug)]
pub struct TransientShaper {
    channel_count: usize,
    rate: SampleRate,
    attack: Smoother,
    sustain: Smoother,
    output: Smoother,
    mix: Smoother,
    output_gain: f32,
    fast_attack: f32,
    fast_release: f32,
    window_attack: f32,
    sustain_release: f32,
    fast: Follower,
    window: Follower,
    hold: Follower,
    reduction: f32,
    /// `fast_db_to_gain` of the shape: it holds at 0 dB while attack and
    /// sustain are 0 dB.
    shape_gain: Memo,
}

impl Kernel for TransientShaper {
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::linear(1, "attack_db", "Attack", Unit::Db, -24.0, 24.0, 0.0),
        ParamDesc::linear(2, "sustain_db", "Sustain", Unit::Db, -24.0, 24.0, 0.0),
        ParamDesc::log(
            3,
            "attack_time_ms",
            "Attack time",
            Unit::Ms,
            1.0,
            100.0,
            15.0,
        ),
        ParamDesc::linear(4, "output_db", "Output", Unit::Db, -24.0, 12.0, 0.0),
        ParamDesc::linear(5, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
    ];

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = config.rate();
        let params = Self::PARAMS;
        Self {
            channel_count: config.width().channels(),
            rate,
            attack: Smoother::new(params[0].default, rate, PARAM_RAMP_MS),
            sustain: Smoother::new(params[1].default, rate, PARAM_RAMP_MS),
            output: Smoother::new(params[3].default, rate, PARAM_RAMP_MS),
            mix: Smoother::new(params[4].default, rate, PARAM_RAMP_MS),
            output_gain: fast_db_to_gain(params[3].default),
            fast_attack: one_pole(FAST_ATTACK_MS, rate),
            fast_release: one_pole(FAST_RELEASE_MS, rate),
            window_attack: one_pole(params[2].default, rate),
            sustain_release: one_pole(SUSTAIN_RELEASE_MS, rate),
            fast: Follower::default(),
            window: Follower::default(),
            hold: Follower::default(),
            reduction: 0.0,
            shape_gain: Memo::new(0.0, fast_db_to_gain),
        }
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => self.attack.set_target(value),
            2 => self.sustain.set_target(value),
            3 => self.window_attack = one_pole(value, self.rate),
            4 => self.output.set_target(value),
            5 => self.mix.set_target(value),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let mut reduction = 0.0_f32;
        for frame in 0..channels[0].len() {
            let level = channels[..self.channel_count]
                .iter()
                .fold(0.0_f32, |level, channel| level.max(channel[frame].abs()));
            let fast = self.fast.tick(level, self.fast_attack, self.fast_release);
            // The slow followers watch the fast one, so all three agree on a
            // steady tone.
            let window = self
                .window
                .tick(fast, self.window_attack, self.fast_release);
            let hold = self.hold.tick(fast, self.fast_attack, self.sustain_release);

            let attack_db = self.attack.tick();
            let sustain_db = self.sustain.tick();
            if !self.output.is_settled() {
                self.output_gain = fast_db_to_gain(self.output.tick());
            }
            let mix = self.mix.tick() / 100.0;
            let shape_db = attack_db * shortfall(window, fast) + sustain_db * shortfall(fast, hold);
            reduction = reduction.max(-shape_db);
            let shape_gain = self.shape_gain.get(shape_db, fast_db_to_gain);
            let gain = (1.0 - mix) + mix * self.output_gain * shape_gain;
            for channel in &mut channels[..self.channel_count] {
                channel[frame] *= gain;
            }
        }
        self.reduction = reduction;
    }

    fn reset(&mut self) {
        self.fast = Follower::default();
        self.window = Follower::default();
        self.hold = Follower::default();
        self.reduction = 0.0;
        self.attack.jump(self.attack.target());
        self.sustain.jump(self.sustain.target());
        self.output.jump(self.output.target());
        self.mix.jump(self.mix.target());
        self.output_gain = fast_db_to_gain(self.output.value());
    }

    fn gain_reduction_db(&self) -> f32 {
        self.reduction
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "bounded test indices and exact comparisons check the DSP contract"
)]
mod tests {
    use super::super::testing::{kernel, process_mono, sine, whole_and_split};
    use super::*;
    use crate::{SUBNORMAL_FLOOR, Width, kernel::testing::assert_passes_through};

    /// A 1 kHz burst: silence, then `on_ms` of tone, then silence.
    fn burst(rate: SampleRate, amplitude: f64, on_ms: usize, frames: usize) -> Vec<f32> {
        let start = rate.hz() as usize / 100;
        let end = start + on_ms * rate.hz() as usize / 1000;
        let tone = sine(rate, 1000.0, amplitude, frames);
        (0..frames)
            .map(|n| {
                if (start..end).contains(&n) {
                    tone[n]
                } else {
                    0.0
                }
            })
            .collect()
    }

    /// The gain in dB at each nonzero input sample.
    fn gain_db(input: &[f32], output: &[f32]) -> Vec<(usize, f64)> {
        input
            .iter()
            .zip(output)
            .enumerate()
            .filter(|(_, (x, _))| x.abs() > 1e-6)
            .map(|(n, (&x, &y))| (n, 20.0 * f64::from(y / x).log10()))
            .collect()
    }

    fn render(rate: SampleRate, params: &[(u16, f32)], input: &[f32]) -> Vec<f32> {
        let mut kernel: TransientShaper = kernel(rate, Width::Mono, params);
        let mut output = input.to_vec();
        process_mono(&mut kernel, &mut output, 1024);
        output
    }

    #[test]
    fn defaults_pass_audio_through_bit_exactly() {
        assert_passes_through::<TransientShaper>();
    }

    /// The gain curve is the same at -30 and -10 dBFS.
    #[test]
    fn gain_does_not_depend_on_level() {
        for rate in SampleRate::ALL {
            let params = [(1, 12.0), (2, -12.0)];
            let frames = rate.hz() as usize / 5;
            let loud = burst(rate, 10.0_f64.powf(-0.5), 60, frames);
            let quiet = burst(rate, 10.0_f64.powf(-1.5), 60, frames);
            let loud_gain = gain_db(&loud, &render(rate, &params, &loud));
            let quiet_gain = gain_db(&quiet, &render(rate, &params, &quiet));
            assert_eq!(loud_gain.len(), quiet_gain.len());
            for ((n, a), (_, b)) in loud_gain.iter().zip(&quiet_gain) {
                assert!((a - b).abs() < 1e-3, "{rate:?}, frame {n}: {a} vs {b} dB");
            }
        }
    }

    /// Attack boosts or cuts the onset by nearly the set amount; the gain
    /// returns to 0 dB on a steady tone.
    #[test]
    fn attack_boosts_and_cuts_the_onset() {
        for rate in SampleRate::ALL {
            let frames = rate.hz() as usize / 2;
            let input = burst(rate, 0.25, 400, frames);
            let onset = rate.hz() as usize / 100;
            let steady = onset + rate.hz() as usize * 3 / 10;
            for attack in [12.0_f64, -12.0] {
                let gain = gain_db(&input, &render(rate, &[(1, attack as f32)], &input));
                let early = gain
                    .iter()
                    .filter(|(n, _)| (onset..onset + rate.hz() as usize / 1000).contains(n))
                    .map(|(_, g)| g * attack.signum())
                    .fold(f64::MIN, f64::max);
                assert!(early > 10.0, "{rate:?}, attack {attack}: onset {early} dB");
                let late = gain
                    .iter()
                    .filter(|(n, _)| (steady..steady + 480).contains(n))
                    .map(|(_, g)| g.abs())
                    .fold(0.0, f64::max);
                assert!(late < 0.5, "{rate:?}, attack {attack}: steady {late} dB");
            }
        }
    }

    /// Attack time sets how long the onset boost lasts: after one attack
    /// time the boost is near `attack_db / e`.
    #[test]
    fn attack_time_sets_the_onset_window() {
        for rate in SampleRate::ALL {
            let frames = rate.hz() as usize / 4;
            let mut input = vec![0.0_f32; frames];
            let onset = rate.hz() as usize / 100;
            input[onset..].fill(0.25);
            for time_ms in [5_u16, 30] {
                let gain = gain_db(
                    &input,
                    &render(rate, &[(1, 12.0), (3, f32::from(time_ms))], &input),
                );
                let after = onset + usize::from(time_ms) * rate.hz() as usize / 1000;
                let (_, at) = gain.iter().find(|(n, _)| *n == after).unwrap();
                let expected = 12.0 / std::f64::consts::E;
                assert!(
                    (at - expected).abs() < 0.5,
                    "{rate:?}, {time_ms} ms: {at} dB"
                );
            }
        }
    }

    /// Sustain lengthens or shortens the tail of a decaying tone.
    #[test]
    fn sustain_shapes_a_decaying_tone() {
        for rate in SampleRate::ALL {
            let hz = f64::from(rate.hz());
            let frames = rate.hz() as usize * 3 / 10;
            let tone = sine(rate, 1000.0, 0.5, frames);
            let input: Vec<f32> = tone
                .iter()
                .enumerate()
                .map(|(n, &x)| x * (-(n as f64) / (0.1 * hz)).exp() as f32)
                .collect();
            let window = |gain: &[(usize, f64)], ms: usize| {
                let first = ms * rate.hz() as usize / 1000;
                let values: Vec<f64> = gain
                    .iter()
                    .filter(|(n, _)| (first..first + 96).contains(n))
                    .map(|(_, g)| *g)
                    .collect();
                values.iter().sum::<f64>() / values.len() as f64
            };
            for sustain in [12.0_f64, -12.0] {
                let gain = gain_db(&input, &render(rate, &[(2, sustain as f32)], &input));
                let growth = (window(&gain, 200) - window(&gain, 50)) * sustain.signum();
                assert!(growth > 3.0, "{rate:?}, sustain {sustain}: {growth} dB");
            }
        }
    }

    /// Both channels get the same gain, set by the louder channel, and the
    /// output does not depend on the block size.
    #[test]
    fn stereo_is_linked_and_block_invariant() {
        for rate in SampleRate::ALL {
            let params = [(1, 12.0), (2, 6.0), (4, -3.0), (5, 70.0)];
            let left = burst(rate, 0.5, 40, 4096);
            let right: Vec<f32> = left.iter().map(|x| -0.25 * x).collect();
            let (whole, split) = whole_and_split::<TransientShaper>(rate, &params, &left, &right);
            assert_eq!(whole, split, "{rate:?}");
            let mono = render(rate, &params, &left);
            assert_eq!(whole[0], mono, "{rate:?}: louder left sets the gain");
            let scaled: Vec<f32> = whole[0].iter().map(|y| -0.25 * y).collect();
            assert_eq!(whole[1], scaled, "{rate:?}: right gets the same gain");
        }
    }

    /// A cut shows on the meter; silence keeps the followers clean.
    #[test]
    fn meter_shows_the_cut_and_state_flushes() {
        for rate in SampleRate::ALL {
            let mut kernel: TransientShaper = kernel(rate, Width::Mono, &[(1, -12.0)]);
            let mut signal = burst(rate, 0.5, 20, 1024);
            kernel.process(&mut [&mut signal]);
            assert!(kernel.gain_reduction_db() > 10.0, "{rate:?}");
            let mut silence = [0.0_f32; 1024];
            for _ in 0..(rate.hz() as usize * 4 / 1024) {
                kernel.process(&mut [&mut silence]);
            }
            for follower in [kernel.fast, kernel.window, kernel.hold] {
                assert!(follower.level == 0.0 || follower.level >= SUBNORMAL_FLOOR);
            }
            assert_eq!(kernel.fast.level, 0.0, "{rate:?}");
        }
    }

    #[test]
    fn reset_clears_state_and_keeps_targets() {
        for rate in SampleRate::ALL {
            let params = [(1, 9.0), (2, -6.0), (3, 4.0), (4, -2.0), (5, 80.0)];
            let mut used: TransientShaper = kernel(rate, Width::Mono, &[]);
            let mut noise = burst(rate, 0.7, 20, 2000);
            process_mono(&mut used, &mut noise, 1024);
            for &(id, value) in &params {
                used.set_param(ParamId(id), value);
            }
            process_mono(&mut used, &mut noise[..173], 1024);
            used.reset();
            let input = burst(rate, 0.3, 30, 4096);
            let mut a = input.clone();
            process_mono(&mut used, &mut a, 1024);
            assert_eq!(a, render(rate, &params, &input), "{rate:?}");
        }
    }
}
