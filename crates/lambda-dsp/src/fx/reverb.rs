//! The eight-line feedback delay network reverb. See `spec/dsp/reverb.md`.

use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, Unit, Width,
    flush_subnormal,
};

const LINES: usize = 8;
const DIFFUSERS: usize = 3;
const COEFFICIENT_INTERVAL: u8 = 32;
const MAX_REFERENCE_ABSORPTION_POLE: f64 = 0.99;
const INV_SQRT_8: f32 = std::f32::consts::FRAC_1_SQRT_2 * 0.5;
const INPUT_GAIN: f32 = 0.5;
const MODULATION_MS: f64 = 0.1;
const RIGHT_DIFFUSION_SCALE: f64 = 1.113;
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

#[derive(Clone, Copy, Debug)]
enum Mode {
    Room,
    Hall,
    Plate,
}

impl Mode {
    fn line_frames(self) -> [f64; LINES] {
        match self {
            Self::Room => [
                1013.0, 1213.0, 1429.0, 1637.0, 1889.0, 2099.0, 2357.0, 2633.0,
            ],
            Self::Hall => [
                1789.0, 2081.0, 2543.0, 2957.0, 3449.0, 3821.0, 4297.0, 4871.0,
            ],
            Self::Plate => [541.0, 659.0, 859.0, 947.0, 1151.0, 1409.0, 1493.0, 1789.0],
        }
    }

    fn diffusion(self) -> ([f64; DIFFUSERS], f32) {
        match self {
            Self::Room => ([61.0, 173.0, 337.0], 0.55),
            Self::Hall => ([149.0, 349.0, 557.0], 0.65),
            Self::Plate => ([31.0, 83.0, 149.0], 0.75),
        }
    }
}

#[derive(Debug)]
struct DelayLine {
    samples: Box<[f32]>,
    next: usize,
}

impl DelayLine {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "maximum delay is positive and below 20000 frames"
    )]
    fn new(max_delay: f64) -> Self {
        Self {
            samples: vec![0.0; max_delay.ceil() as usize + 2].into_boxed_slice(),
            next: 0,
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "delay is nonnegative and inside the allocated ring"
    )]
    fn tap(&self, delay: f64) -> f32 {
        let whole = delay.floor() as usize;
        let fraction = (delay - delay.floor()) as f32;
        let newer = if self.next >= whole {
            self.next - whole
        } else {
            self.samples.len() + self.next - whole
        };
        let older = if newer == 0 {
            self.samples.len() - 1
        } else {
            newer - 1
        };
        self.samples[newer] + fraction * (self.samples[older] - self.samples[newer])
    }

    fn push(&mut self, input: f32) {
        self.samples[self.next] = flush_subnormal(input);
        self.next += 1;
        if self.next == self.samples.len() {
            self.next = 0;
        }
    }

    fn predelay(&mut self, input: f32, delay: f64) -> f32 {
        // Store first: a zero predelay must return this frame, not old ring data.
        self.samples[self.next] = flush_subnormal(input);
        let output = self.tap(delay);
        self.next += 1;
        if self.next == self.samples.len() {
            self.next = 0;
        }
        flush_subnormal(output)
    }

    fn reset(&mut self) {
        self.samples.fill(0.0);
        self.next = 0;
    }
}

#[derive(Debug)]
struct AllPass {
    delay: DelayLine,
}

impl AllPass {
    fn process(&mut self, input: f32, frames: f64, gain: f32) -> f32 {
        let delayed = self.delay.tap(frames);
        let output = flush_subnormal(delayed - gain * input);
        self.delay.push(input + gain * output);
        output
    }
}

/// A room, hall or plate reverb for mono and stereo return buses.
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
    predelays: [DelayLine; 2],
    diffusers: [[AllPass; DIFFUSERS]; 2],
    lines: [DelayLine; LINES],
    absorption_state: [f32; LINES],
    absorption_gain: [f32; LINES],
    absorption_pole: [f32; LINES],
    phases: [u32; LINES],
    phase_steps: [u32; LINES],
    coefficient_clock: u8,
}

impl Reverb {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "stable filter coefficients are in the f32 range"
    )]
    fn update_absorption(&mut self) {
        let size = f64::from(self.size_percent.value()) * 0.01;
        let rt60_seconds = f64::from(self.decay_ms.value()) * 0.001;
        let damping = f64::from(self.damping_percent.value()) * 0.01;
        let high_decay_ratio = 1.0 - 0.9 * damping;
        for (i, base_frames) in self.mode.line_frames().into_iter().enumerate() {
            let delay_seconds = base_frames * size / 48_000.0;
            let gain = (-3.0 * std::f64::consts::LN_10 * delay_seconds / rt60_seconds).exp();
            let high_gain = (-3.0 * std::f64::consts::LN_10 * delay_seconds
                / (rt60_seconds * high_decay_ratio))
                .exp();
            self.absorption_gain[i] = gain as f32;
            // Limit the 48 kHz pole, then preserve its time constant at this rate.
            let reference_pole =
                ((gain - high_gain) / (gain + high_gain)).min(MAX_REFERENCE_ABSORPTION_POLE);
            self.absorption_pole[i] = reference_pole.powf(48_000.0 / self.rate) as f32;
        }
    }

    fn frame(&mut self, input: [f32; 2]) -> [f32; 2] {
        let predelay = f64::from(self.predelay_ms.tick()) * self.rate * 0.001;
        self.decay_ms.tick();
        self.damping_percent.tick();
        let size = f64::from(self.size_percent.tick()) * 0.01;
        let width = self.width_percent.tick() * 0.01;
        let mix = self.mix_percent.tick() * 0.01;
        if self.coefficient_clock == 0 {
            self.update_absorption();
        }
        self.coefficient_clock += 1;
        if self.coefficient_clock == COEFFICIENT_INTERVAL {
            self.coefficient_clock = 0;
        }

        let rate_scale = self.rate / 48_000.0;
        let (diffusion_frames, diffusion_gain) = self.mode.diffusion();
        let mut diffused = [0.0; 2];
        for channel in 0..self.width.channels() {
            let mut sample = self.predelays[channel].predelay(input[channel], predelay);
            let channel_scale = if channel == 0 {
                1.0
            } else {
                RIGHT_DIFFUSION_SCALE
            };
            for (diffuser, base_frames) in self.diffusers[channel].iter_mut().zip(diffusion_frames)
            {
                sample = diffuser.process(
                    sample,
                    base_frames * rate_scale * size * channel_scale,
                    diffusion_gain,
                );
            }
            diffused[channel] = sample;
        }

        let mut taps = [0.0; LINES];
        let mut feedback = [0.0; LINES];
        for (i, base_frames) in self.mode.line_frames().into_iter().enumerate() {
            let phase = f64::from(self.phases[i]) / 4_294_967_296.0;
            let triangle = if phase < 0.5 {
                4.0 * phase - 1.0
            } else {
                3.0 - 4.0 * phase
            };
            let frames =
                base_frames * rate_scale * size + MODULATION_MS * self.rate * 0.001 * triangle;
            taps[i] = flush_subnormal(self.lines[i].tap(frames));
            let pole = self.absorption_pole[i];
            self.absorption_state[i] =
                flush_subnormal((1.0 - pole) * taps[i] + pole * self.absorption_state[i]);
            feedback[i] = flush_subnormal(self.absorption_gain[i] * self.absorption_state[i]);
            self.phases[i] = self.phases[i].wrapping_add(self.phase_steps[i]);
        }
        hadamard(&mut feedback);
        let mut wet = [0.0; 2];
        for i in 0..LINES {
            let right_sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            let injection = (INPUT_GAIN * INV_SQRT_8) * (diffused[0] + right_sign * diffused[1]);
            self.lines[i].push(feedback[i] + injection);
            wet[0] += LEFT_OUTPUT_SIGNS[i] * taps[i];
            wet[1] += RIGHT_OUTPUT_SIGNS[i] * taps[i];
        }
        wet[0] *= INV_SQRT_8;
        wet[1] *= INV_SQRT_8;
        if self.width == Width::Stereo {
            let mid = 0.5 * (wet[0] + wet[1]);
            let stereo_side = 0.5 * (wet[0] - wet[1]) * width;
            wet = [mid + stereo_side, mid - stereo_side];
        }
        [
            flush_subnormal((1.0 - mix) * input[0] + mix * wet[0]),
            flush_subnormal((1.0 - mix) * input[1] + mix * wet[1]),
        ]
    }
}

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
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::choice(1, "mode", "Mode", &["Room", "Hall", "Plate"], 1),
        ParamDesc::linear(2, "predelay_ms", "Pre-delay", Unit::Ms, 0.0, 200.0, 20.0),
        ParamDesc::log(3, "decay_ms", "Decay", Unit::Ms, 200.0, 10_000.0, 1_800.0),
        ParamDesc::linear(5, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
        ParamDesc::linear(6, "size_percent", "Size", Unit::Percent, 50.0, 200.0, 100.0),
        ParamDesc::linear(
            7,
            "width_percent",
            "Width",
            Unit::Percent,
            0.0,
            100.0,
            100.0,
        ),
        // ID 4 belonged to the removed damping_hz draft. Do not reuse it.
        ParamDesc::linear(
            8,
            "damping_percent",
            "Damping",
            Unit::Percent,
            0.0,
            100.0,
            50.0,
        ),
    ];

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
            predelays: std::array::from_fn(|_| DelayLine::new(0.2 * rate)),
            diffusers: std::array::from_fn(|_| {
                std::array::from_fn(|stage| AllPass {
                    delay: DelayLine::new(
                        Mode::Hall.diffusion().0[stage] * rate_scale * 2.0 * RIGHT_DIFFUSION_SCALE,
                    ),
                })
            }),
            lines: std::array::from_fn(|i| {
                DelayLine::new(
                    Mode::Hall.line_frames()[i] * rate_scale * 2.0 + MODULATION_MS * rate * 0.001,
                )
            }),
            absorption_state: [0.0; LINES],
            absorption_gain: [0.0; LINES],
            absorption_pole: [0.0; LINES],
            phases: PHASE_SEEDS,
            phase_steps: std::array::from_fn(|i| {
                (MODULATION_HZ[i] * 4_294_967_296.0 / rate).round() as u32
            }),
            coefficient_clock: 0,
        };
        reverb.update_absorption();
        reverb
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => {
                self.mode = match value {
                    0.0 => Mode::Room,
                    1.0 => Mode::Hall,
                    2.0 => Mode::Plate,
                    _ => return,
                };
                // Apply the new mode's absorption on the next frame.
                self.coefficient_clock = 0;
            }
            2 => self.predelay_ms.set_target(value),
            3 => self.decay_ms.set_target(value),
            8 => self.damping_percent.set_target(value),
            5 => self.mix_percent.set_target(value),
            6 => self.size_percent.set_target(value),
            7 => self.width_percent.set_target(value),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        match self.width {
            Width::Mono => {
                for sample in channels[0].iter_mut() {
                    *sample = self.frame([*sample, 0.0])[0];
                }
            }
            Width::Stereo => {
                let (left, right) = channels.split_at_mut(1);
                for (left, right) in left[0].iter_mut().zip(right[0].iter_mut()) {
                    let output = self.frame([*left, *right]);
                    *left = output[0];
                    *right = output[1];
                }
            }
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
        for line in &mut self.lines {
            line.reset();
        }
        self.absorption_state.fill(0.0);
        self.phases = PHASE_SEEDS;
        self.coefficient_clock = 0;
        for smoother in [
            &mut self.predelay_ms,
            &mut self.decay_ms,
            &mut self.damping_percent,
            &mut self.size_percent,
            &mut self.width_percent,
            &mut self.mix_percent,
        ] {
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
            for decay_ms in [800.0, 2_400.0] {
                let mut reverb = configured(rate, Width::Mono, &[(3, decay_ms), (8, 0.0)]);
                let mut audio = impulse(rate, 10, Width::Mono);
                render(&mut reverb, &mut audio, 1024);
                let measured = measured_rt60(&audio[0], rate);
                let target = f64::from(decay_ms) * 0.001;
                println!("RT60 {rate:?}, target={target:.3} s, measured={measured:.3} s");
                assert!(
                    (measured / target - 1.0).abs() <= 0.15,
                    "rate={rate:?}, target={target}, measured={measured}"
                );
            }
        }
    }

    #[test]
    fn reverb_absorption_matches_dc_and_reference_nyquist_decay() {
        for rate in SampleRate::ALL {
            for mode in [0.0, 1.0, 2.0] {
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
                                let gain = f64::from(reverb.absorption_gain[i]);
                                // Undo rate matching before checking the 24 kHz reference gain.
                                let reference_pole = f64::from(reverb.absorption_pole[i])
                                    .powf(f64::from(rate.hz()) / 48_000.0);
                                let reference_nyquist_gain =
                                    gain * (1.0 - reference_pole) / (1.0 + reference_pole);
                                let low_rt60 =
                                    -3.0 * std::f64::consts::LN_10 * delay_seconds / gain.ln();
                                let high_rt60 = -3.0 * std::f64::consts::LN_10 * delay_seconds
                                    / reference_nyquist_gain.ln();
                                let target = f64::from(decay_ms) * 0.001;
                                let requested_high =
                                    target * (1.0 - 0.9 * (f64::from(damping) * 0.01));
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

        for rate in SampleRate::ALL {
            let mut reverb = configured(rate, Width::Stereo, &[(2, 200.0), (6, 200.0)]);
            let hz = f64::from(rate.hz());
            for (line, base) in reverb.lines.iter_mut().zip(Mode::Hall.line_frames()) {
                check_tap(line, base * hz / 48_000.0 * 2.0 + 0.0001 * hz);
            }
            for channel in &mut reverb.diffusers {
                for (diffuser, base) in channel.iter_mut().zip(Mode::Hall.diffusion().0) {
                    check_tap(&mut diffuser.delay, base * hz / 48_000.0 * 2.0 * 1.113);
                }
            }
            let max_predelay = 0.2 * hz;
            for predelay in &mut reverb.predelays {
                check_tap(predelay, max_predelay);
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
            assert!(reverb.absorption_state.iter().any(|&state| state != 0.0));

            reverb.set_param(ParamId(1), 0.0);
            assert!(matches!(reverb.mode, Mode::Room));
            assert_eq!(reverb.phases, control.phases);
            assert_eq!(
                reverb.absorption_state.map(f32::to_bits),
                control.absorption_state.map(f32::to_bits)
            );
            let rings = reverb
                .predelays
                .iter()
                .chain(reverb.diffusers.iter().flatten().map(|stage| &stage.delay))
                .chain(&reverb.lines);
            let control_rings = control
                .predelays
                .iter()
                .chain(control.diffusers.iter().flatten().map(|stage| &stage.delay))
                .chain(&control.lines);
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
                reverb.absorption_gain.map(f32::to_bits),
                fresh_room.absorption_gain.map(f32::to_bits)
            );
            assert_eq!(
                reverb.absorption_pole.map(f32::to_bits),
                fresh_room.absorption_pole.map(f32::to_bits)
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
            for mode in [0.0, 1.0, 2.0] {
                let mut reverb = configured(
                    rate,
                    Width::Stereo,
                    &[(1, mode), (2, 200.0), (3, 10_000.0), (8, 0.0), (6, 50.0)],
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
                            "{rate:?}, {mode}, {sample}"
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
            for mode in [0.0, 1.0, 2.0] {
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
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let mut source = impulse(rate, 1, width);
                let mut seed = 0x89ab_cdef;
                for channel in &mut source {
                    for sample in channel {
                        *sample = noise(&mut seed);
                    }
                }
                let mut first = configured(rate, width, &[]);
                let mut second = configured(rate, width, &[]);
                let mut a = source.clone();
                let mut b = source.clone();
                // Compare moving parameters too. Updates start at the same frame.
                for reverb in [&mut first, &mut second] {
                    reverb.set_param(ParamId(3), 2_700.0);
                    reverb.set_param(ParamId(8), 75.0);
                    reverb.set_param(ParamId(6), 120.0);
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
                let mut fresh = configured(rate, width, &[(3, 2_700.0), (8, 75.0), (6, 120.0)]);
                let mut c = source;
                render(&mut fresh, &mut c, 128);
                assert_eq!(a, c);
            }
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
}
