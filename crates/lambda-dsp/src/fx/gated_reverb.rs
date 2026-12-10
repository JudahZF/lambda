//! A gated reverb: a dense FDN tail that a gate opens on each hit. See
//! `spec/dsp/gated_reverb.md`.

use lambda_catalogue::fx::gated_reverb::{LOW_PASS_OFF_HZ, MAX_PREDELAY_MS};

use super::delay::one_pole;
use super::reverb::{AllPass, DIFFUSERS, DelayLine, Fdn, Mode, RIGHT_DIFFUSION_SCALE, SEGMENT};
use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, Width,
    db_to_gain, flush_subnormal,
};

const ATTACK_MS: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Model {
    Classic,
    Panned,
    Heavy,
}

impl Model {
    fn from_param(value: f32) -> Option<Self> {
        match value {
            0.0 => Some(Self::Classic),
            1.0 => Some(Self::Panned),
            2.0 => Some(Self::Heavy),
            _ => None,
        }
    }

    /// The reverb mode whose line and diffuser delays this model uses.
    fn space(self) -> Mode {
        match self {
            Self::Classic | Self::Panned => Mode::Room,
            Self::Heavy => Mode::Hall,
        }
    }

    /// The internal RT60 in seconds and the Nyquist-to-DC decay ratio.
    fn decay(self) -> (f64, f64) {
        match self {
            Self::Classic | Self::Panned => (2.0, 1.0 - 0.9 * 0.3),
            Self::Heavy => (4.0, 1.0 - 0.9 * 0.15),
        }
    }
}

/// The gate: a hold counter that the detector reloads, a linear attack and
/// release envelope, and the pan sweep of the Panned model.
#[derive(Debug)]
struct Gate {
    threshold: f32,
    hold_frames: u32,
    attack_step: f64,
    release_step: f64,
    counter: u32,
    envelope: f64,
    pan: f64,
    pan_direction: f64,
    pan_step: f64,
}

impl Gate {
    /// Advances one frame with the detector level `level`. Returns the
    /// envelope gain.
    fn tick(&mut self, level: f32) -> f64 {
        if level >= self.threshold {
            if self.counter == 0 {
                // An onset: sweep toward the other side over the hold time.
                self.pan_direction = -self.pan_direction;
                self.pan_step = 2.0 / f64::from(self.hold_frames);
            }
            self.counter = self.hold_frames;
        } else if self.counter > 0 {
            self.counter -= 1;
        }
        self.envelope = if self.counter > 0 {
            let next = self.envelope + self.attack_step;
            if next > 1.0 - 0.5 * self.attack_step {
                1.0
            } else {
                next
            }
        } else {
            let next = self.envelope - self.release_step;
            if next < 0.5 * self.release_step {
                0.0
            } else {
                next
            }
        };
        self.pan = (self.pan + self.pan_direction * self.pan_step).clamp(-1.0, 1.0);
        self.envelope
    }

    fn reset(&mut self) {
        self.counter = 0;
        self.envelope = 0.0;
        self.pan = -1.0;
        self.pan_direction = -1.0;
        self.pan_step = 0.0;
    }
}

/// Converts a time to whole frames, at least one.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "times are positive and at most 1000 ms"
)]
fn frames(ms: f32, rate_hz: f64) -> u32 {
    (f64::from(ms) * rate_hz * 0.001).round().max(1.0) as u32
}

/// A gated reverb with Classic, Panned and Heavy models.
#[derive(Debug)]
pub struct GatedReverb {
    rate: f64,
    width: Width,
    model: Model,
    predelay_ms: Smoother,
    density_percent: Smoother,
    high_pass_pole: Smoother,
    high_pass_amount: Smoother,
    low_pass_pole: Smoother,
    mix: Smoother,
    predelays: [DelayLine; 2],
    diffusers: [[AllPass; DIFFUSERS]; 2],
    fdn: Fdn,
    high_pass_state: [f32; 2],
    low_pass_state: [f32; 2],
    gate: Gate,
}

impl GatedReverb {
    fn design(&mut self) {
        let (rt60, high_decay_ratio) = self.model.decay();
        self.fdn.design(
            self.model.space().line_frames(),
            1.0,
            rt60,
            high_decay_ratio,
            1.0,
            self.rate,
        );
    }

    /// The smoothers, in the order that `reset` jumps them.
    fn smoothers(&mut self) -> [&mut Smoother; 6] {
        [
            &mut self.predelay_ms,
            &mut self.density_percent,
            &mut self.high_pass_pole,
            &mut self.high_pass_amount,
            &mut self.low_pass_pole,
            &mut self.mix,
        ]
    }

    /// Ticks every smoother one frame and returns the controls of that
    /// frame.
    fn tick(&mut self) -> Controls {
        Controls {
            predelay: f64::from(self.predelay_ms.tick()) * self.rate * 0.001,
            diffusion_gain: 0.4 + 0.35 * (self.density_percent.tick() * 0.01),
            high_pass_pole: self.high_pass_pole.tick().clamp(0.0, 1.0),
            high_pass_amount: self.high_pass_amount.tick().clamp(0.0, 1.0),
            low_pass_pole: self.low_pass_pole.tick().clamp(0.0, 1.0),
            mix: self.mix.tick().clamp(0.0, 1.0),
        }
    }

    /// Processes `C` channels in segments of at most [`SEGMENT`] frames,
    /// stage by stage: the controls, the predelays and the gate, the
    /// diffusers of each channel, the FDN, then the output path. Each state
    /// sees the same operations in the same order as in a frame-by-frame
    /// loop. When every smoother is settled, a tick returns the same values
    /// on every frame, so one tick fills the segment.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "envelope and pan gains are in 0..=1"
    )]
    fn run<const C: usize>(&mut self, channels: &mut [&mut [f32]]) {
        let frames = channels[0].len();
        let rate_scale = self.rate / 48_000.0;
        let space = self.model.space();
        let diffusion_frames = space.diffusion().0.map(|base| base * rate_scale);
        let line_frames = space.line_frames().map(|base| base * rate_scale);
        let panned = self.model == Model::Panned && C == 2;
        let mut controls = [Controls::default(); SEGMENT];
        let mut start = 0;
        while start < frames {
            let len = (frames - start).min(SEGMENT);
            let controls = &mut controls[..len];
            if self
                .smoothers()
                .iter()
                .all(|smoother| smoother.is_settled())
            {
                controls.fill(self.tick());
            } else {
                for control in controls.iter_mut() {
                    *control = self.tick();
                }
            }

            let mut delayed = [[0.0; 2]; SEGMENT];
            let mut envelope = [0.0; SEGMENT];
            let mut pan = [0.0; SEGMENT];
            for (n, control) in controls.iter().enumerate() {
                for channel in 0..C {
                    delayed[n][channel] = self.predelays[channel]
                        .predelay(channels[channel][start + n], control.predelay);
                }
                let level = delayed[n][0].abs().max(delayed[n][1].abs());
                envelope[n] = self.gate.tick(level) as f32;
                pan[n] = self.gate.pan;
            }

            for channel in 0..C {
                let channel_scale = if channel == 0 {
                    1.0
                } else {
                    RIGHT_DIFFUSION_SCALE
                };
                let mut samples = [0.0; SEGMENT];
                for (sample, delayed) in samples.iter_mut().zip(&delayed[..len]) {
                    *sample = delayed[channel];
                }
                // The diffuser delays are fixed, so they run block by block.
                for (diffuser, base_frames) in
                    self.diffusers[channel].iter_mut().zip(diffusion_frames)
                {
                    diffuser.process_block(&mut samples[..len], base_frames * channel_scale, |n| {
                        controls[n].diffusion_gain
                    });
                }
                for (delayed, sample) in delayed.iter_mut().zip(samples) {
                    delayed[channel] = sample;
                }
            }

            let mut wet = [[0.0; 2]; SEGMENT];
            self.fdn
                .run(|_| line_frames, &delayed[..len], &mut wet[..len]);

            for (n, (control, mut wet)) in controls.iter().zip(wet).enumerate() {
                if panned {
                    let mono = (wet[0] + wet[1]) * std::f32::consts::FRAC_1_SQRT_2;
                    wet = [
                        mono * (0.5 * (1.0 - pan[n])).sqrt() as f32,
                        mono * (0.5 * (1.0 + pan[n])).sqrt() as f32,
                    ];
                }
                for channel in 0..C {
                    let high_pass_pole = control.high_pass_pole;
                    let low_pass_pole = control.low_pass_pole;
                    self.high_pass_state[channel] = flush_subnormal(
                        (1.0 - high_pass_pole) * wet[channel]
                            + high_pass_pole * self.high_pass_state[channel],
                    );
                    let high_pass =
                        wet[channel] - control.high_pass_amount * self.high_pass_state[channel];
                    self.low_pass_state[channel] = flush_subnormal(
                        (1.0 - low_pass_pole) * high_pass
                            + low_pass_pole * self.low_pass_state[channel],
                    );
                    let gated = envelope[n] * self.low_pass_state[channel];
                    let mix = control.mix;
                    if mix > 0.0 {
                        let sample = &mut channels[channel][start + n];
                        *sample = (1.0 - mix) * *sample + mix * gated;
                    }
                }
            }
            start += len;
        }
    }
}

/// The smoothed controls of one frame.
#[derive(Clone, Copy, Debug, Default)]
struct Controls {
    /// The predelay in frames.
    predelay: f64,
    diffusion_gain: f32,
    high_pass_pole: f32,
    high_pass_amount: f32,
    low_pass_pole: f32,
    mix: f32,
}

impl Kernel for GatedReverb {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::gated_reverb::GATED_REVERB_PARAMS;

    fn latency(_rate: SampleRate) -> u32 {
        0
    }

    fn new(config: &KernelConfig) -> Self {
        let rate = f64::from(config.rate().hz());
        let rate_scale = rate / 48_000.0;
        let smoother = |value| Smoother::new(value, config.rate(), PARAM_RAMP_MS);
        let mut reverb = Self {
            rate,
            width: config.width(),
            model: Model::Classic,
            predelay_ms: smoother(5.0),
            density_percent: smoother(75.0),
            high_pass_pole: smoother(one_pole(100.0, rate)),
            high_pass_amount: smoother(1.0),
            low_pass_pole: smoother(one_pole(10_000.0, rate)),
            mix: smoother(1.0),
            predelays: std::array::from_fn(|_| {
                DelayLine::new(f64::from(MAX_PREDELAY_MS) * rate * 0.001)
            }),
            // Heavy has the longest diffusers and lines of every model.
            diffusers: std::array::from_fn(|_| {
                std::array::from_fn(|stage| AllPass {
                    delay: DelayLine::new(
                        Mode::Hall.diffusion().0[stage] * rate_scale * RIGHT_DIFFUSION_SCALE,
                    ),
                })
            }),
            fdn: Fdn::new(Mode::Hall.line_frames().map(|base| base * rate_scale), rate),
            high_pass_state: [0.0; 2],
            low_pass_state: [0.0; 2],
            gate: Gate {
                threshold: db_to_gain(-30.0),
                hold_frames: frames(250.0, rate),
                attack_step: 1.0 / (ATTACK_MS * rate * 0.001).round(),
                release_step: 1.0 / f64::from(frames(30.0, rate)),
                counter: 0,
                envelope: 0.0,
                pan: -1.0,
                pan_direction: -1.0,
                pan_step: 0.0,
            },
        };
        reverb.design();
        reverb
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => {
                if let Some(model) = Model::from_param(value) {
                    self.model = model;
                    self.design();
                }
            }
            2 => self.predelay_ms.set_target(value),
            3 => self.gate.hold_frames = frames(value, self.rate),
            4 => self.gate.release_step = 1.0 / f64::from(frames(value, self.rate)),
            5 => self.gate.threshold = db_to_gain(value),
            6 => self.density_percent.set_target(value),
            7 => {
                let pole = if value >= LOW_PASS_OFF_HZ {
                    0.0
                } else {
                    one_pole(f64::from(value), self.rate)
                };
                self.low_pass_pole.set_target(pole);
            }
            8 => {
                let cutoff = if value > 0.0 { value } else { 20.0 };
                self.high_pass_pole
                    .set_target(one_pole(f64::from(cutoff), self.rate));
                self.high_pass_amount
                    .set_target(if value > 0.0 { 1.0 } else { 0.0 });
            }
            9 => self.mix.set_target(value * 0.01),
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
        self.high_pass_state = [0.0; 2];
        self.low_pass_state = [0.0; 2];
        self.gate.reset();
        for smoother in self.smoothers() {
            smoother.jump(smoother.target());
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    reason = "test frame counts are small; the gate envelope has exact endpoints"
)]
mod tests {
    use super::*;
    use crate::MAX_BLOCK_FRAMES;

    fn configured(rate: SampleRate, width: Width, params: &[(u16, f32)]) -> GatedReverb {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid config");
        let mut reverb = GatedReverb::new(&config);
        for &(id, value) in params {
            reverb.set_param(ParamId(id), value);
        }
        reverb.reset();
        reverb
    }

    fn render(reverb: &mut GatedReverb, audio: &mut [Vec<f32>], block: usize) {
        let frames = audio[0].len();
        for start in (0..frames).step_by(block) {
            let end = (start + block).min(frames);
            let mut channels: Vec<&mut [f32]> = audio
                .iter_mut()
                .map(|channel| &mut channel[start..end])
                .collect();
            reverb.process(&mut channels);
        }
    }

    fn noise(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 8) as f32 / 8_388_608.0 - 1.0
    }

    fn energy(samples: &[f32]) -> f64 {
        samples.iter().map(|&x| f64::from(x).powi(2)).sum()
    }

    /// A hit opens the gate for exactly the gate time from the last frame at
    /// or above the threshold. The envelope rises over 1 ms and falls
    /// linearly over the release time, to exactly zero.
    #[test]
    fn gate_holds_for_the_gate_time_then_fades_over_the_release() {
        for rate in SampleRate::ALL {
            let hz = rate.hz() as usize;
            let (hold, attack, release) = (hz / 20, hz / 1_000, hz / 100);
            // One hit, then two hits 30 ms apart: the second restarts the hold.
            for second_hit in [None, Some(3 * hz / 100)] {
                let mut reverb = configured(
                    rate,
                    Width::Mono,
                    &[(2, 0.0), (3, 50.0), (4, 10.0), (5, -30.0)],
                );
                let last_hit = second_hit.unwrap_or(0);
                let frames = last_hit + hold + release + hz / 2;
                let mut audio = [vec![0.0; frames]];
                audio[0][0] = 0.5;
                if let Some(frame) = second_hit {
                    audio[0][frame] = -0.5;
                }
                let mut envelope = Vec::with_capacity(frames);
                for frame in 0..frames {
                    reverb.process(&mut [&mut audio[0][frame..=frame]]);
                    envelope.push(reverb.gate.envelope);
                }
                for (frame, &value) in envelope.iter().enumerate() {
                    let expected = if frame < attack {
                        (frame + 1) as f64 / attack as f64
                    } else if frame < last_hit + hold {
                        1.0
                    } else if frame < last_hit + hold + release {
                        1.0 - (frame + 1 - last_hit - hold) as f64 / release as f64
                    } else {
                        0.0
                    };
                    assert!((value - expected).abs() < 1e-9, "{rate:?}, frame {frame}");
                }
                let closed = last_hit + hold + release - 1;
                assert_eq!(envelope[closed], 0.0);
                assert!(envelope[closed - 1] > 0.0);
                assert!(audio[0][closed..].iter().all(|&sample| sample == 0.0));
                assert!(energy(&audio[0][..closed]) > 0.0);
            }
        }
    }

    /// The dry level opens the gate at or above the threshold only.
    #[test]
    fn threshold_decides_whether_a_hit_opens_the_gate() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                for (level_db, opens) in [(-29.0, true), (-30.0, true), (-31.0, false)] {
                    let mut reverb = configured(rate, width, &[(5, -30.0)]);
                    let mut audio = vec![vec![0.0; rate.hz() as usize / 2]; width.channels()];
                    audio[width.channels() - 1][0] = db_to_gain(level_db);
                    render(&mut reverb, &mut audio, 256);
                    let total: f64 = audio.iter().map(|channel| energy(channel)).sum();
                    assert_eq!(total > 0.0, opens, "{rate:?}, {width:?}, {level_db} dB");
                }
            }
        }
    }

    /// Panned sweeps the tail from left to right over the gate time, and back
    /// on the next hit. Classic keeps both sides even.
    #[test]
    fn panned_model_sweeps_across_the_stereo_field() {
        for rate in SampleRate::ALL {
            let hz = rate.hz() as usize;
            let ratio = |audio: &[Vec<f32>], from: usize, to: usize| {
                energy(&audio[0][from..to]) / energy(&audio[1][from..to])
            };
            for model in [0.0, 1.0] {
                let mut reverb = configured(
                    rate,
                    Width::Stereo,
                    &[(1, model), (2, 0.0), (3, 400.0), (4, 1.0), (8, 0.0)],
                );
                let mut audio = vec![vec![0.0; hz * 6 / 5]; 2];
                for channel in &mut audio {
                    channel[0] = 0.5;
                    channel[hz * 3 / 5] = 0.5;
                }
                render(&mut reverb, &mut audio, 128);
                let windows = [
                    ratio(&audio, hz / 20, hz * 3 / 20),
                    ratio(&audio, hz * 3 / 10, hz * 2 / 5),
                    ratio(&audio, hz * 13 / 20, hz * 3 / 4),
                    ratio(&audio, hz * 9 / 10, hz),
                ];
                if model == 1.0 {
                    assert!(windows[0] > 3.0 && windows[1] < 1.0 / 3.0, "{windows:?}");
                    assert!(windows[2] < 1.0 / 3.0 && windows[3] > 3.0, "{windows:?}");
                } else {
                    assert!(
                        windows.iter().all(|r| (0.5..2.0).contains(r)),
                        "{windows:?}"
                    );
                }
            }
        }
    }

    /// Every model stays finite and bounded with loud noise, the gate held
    /// open and maximum density.
    #[test]
    fn every_model_is_finite_with_loud_noise() {
        for rate in SampleRate::ALL {
            for model in [0.0, 1.0, 2.0] {
                let mut reverb = configured(
                    rate,
                    Width::Stereo,
                    &[
                        (1, model),
                        (2, 100.0),
                        (3, 1_000.0),
                        (5, -60.0),
                        (6, 100.0),
                        (8, 0.0),
                    ],
                );
                let mut seed = 0x1234_5678;
                for _ in 0..(5 * rate.hz() as usize).div_ceil(MAX_BLOCK_FRAMES) {
                    let mut left: Vec<f32> =
                        (0..MAX_BLOCK_FRAMES).map(|_| noise(&mut seed)).collect();
                    let mut right: Vec<f32> =
                        (0..MAX_BLOCK_FRAMES).map(|_| noise(&mut seed)).collect();
                    reverb.process(&mut [&mut left, &mut right]);
                    assert!(
                        left.iter()
                            .chain(&right)
                            .all(|x| x.is_finite() && x.abs() < 8.0),
                        "{rate:?}, {model}"
                    );
                }
            }
        }
    }

    /// Mix 0 passes the input bit for bit, and the latency is zero.
    #[test]
    fn zero_mix_is_exactly_dry() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut reverb = configured(rate, width, &[(9, 0.0)]);
                let mut seed = 0x0bad_cafe;
                let mut audio: Vec<Vec<f32>> = (0..width.channels())
                    .map(|_| (0..4_096).map(|_| noise(&mut seed)).collect())
                    .collect();
                audio[0][1] = -0.0;
                audio[0][2] = 1e-40;
                let input = audio.clone();
                render(&mut reverb, &mut audio, 333);
                assert!(
                    audio
                        .iter()
                        .flatten()
                        .zip(input.iter().flatten())
                        .all(|(a, b)| a.to_bits() == b.to_bits())
                );
                assert_eq!(GatedReverb::latency(rate), 0);
            }
        }
    }

    /// Output does not depend on block size, and reset matches a new
    /// instance.
    #[test]
    fn gated_reverb_is_block_invariant_and_resettable() {
        let changes: [&[(u16, f32)]; 4] = [
            &[],
            &[(1, 1.0), (2, 40.0), (6, 20.0), (7, 3_000.0)],
            &[(3, 60.0), (4, 200.0), (8, 0.0), (9, 70.0)],
            &[(1, 2.0), (5, -50.0), (7, 20_000.0)],
        ];
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut one = configured(rate, width, &[]);
                let mut many = configured(rate, width, &[]);
                let mut seed = 0x89ab_cdef;
                for (segment, params) in changes.iter().enumerate() {
                    for &(id, value) in *params {
                        one.set_param(ParamId(id), value);
                        many.set_param(ParamId(id), value);
                    }
                    let input: Vec<Vec<f32>> = (0..width.channels())
                        .map(|_| {
                            (0..3_001)
                                .map(|n| {
                                    if n % 1_500 < 64 {
                                        noise(&mut seed)
                                    } else {
                                        0.0
                                    }
                                })
                                .collect()
                        })
                        .collect();
                    let mut expected = input.clone();
                    let mut actual = input;
                    render(&mut one, &mut expected, 1);
                    render(&mut many, &mut actual, 251);
                    assert_eq!(actual, expected, "{rate:?}, {width:?}, segment {segment}");
                }
                let all: Vec<(u16, f32)> = changes.iter().flat_map(|c| c.iter().copied()).collect();
                let mut fresh = configured(rate, width, &all);
                many.reset();
                let mut impulse = vec![vec![0.0; 8_192]; width.channels()];
                impulse[0][0] = 0.9;
                let mut expected = impulse.clone();
                render(&mut fresh, &mut expected, MAX_BLOCK_FRAMES);
                render(&mut many, &mut impulse, 77);
                assert_eq!(impulse, expected, "{rate:?}, {width:?}");
                assert!(energy(&expected[0]) > 0.0);
            }
        }
    }
}
