//! A stereo delay with filtered feedback. See `spec/dsp/delay.md`.

use crate::{
    Kernel, KernelConfig, PARAM_RAMP_MS, ParamDesc, ParamId, SampleRate, Smoother, Unit,
    flush_subnormal,
};

const DIVISIONS: &[&str] = &[
    "1/2",
    "dotted 1/4",
    "1/4",
    "1/4 triplet",
    "dotted 1/8",
    "1/8",
    "1/8 triplet",
    "dotted 1/16",
    "1/16",
    "1/16 triplet",
    "1/32",
];
const MAX_TIME_MS: f32 = 2_000.0;
const LOW_PASS_OFF_HZ: f32 = 20_000.0;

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
}

impl Delay {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "delay frames are finite and at most 192000"
    )]
    fn target_frames(&self) -> f32 {
        let time_ms = if self.sync {
            (60_000.0 * self.division.beats() / f64::from(self.tempo_bpm))
                .clamp(1.0, f64::from(MAX_TIME_MS))
        } else {
            f64::from(self.time_ms)
        };
        (time_ms * self.sample_rate_hz / 1_000.0) as f32
    }

    fn update_time(&mut self) {
        let target = f64::from(self.target_frames());
        self.time_frames.set_target(target);
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "a filter pole is finite and in 0..=1"
    )]
    fn pole(&self, cutoff_hz: f32) -> f32 {
        (-std::f64::consts::TAU * f64::from(cutoff_hz) / self.sample_rate_hz).exp() as f32
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "delay frames and indices are bounded by 192000; the fraction is in 0..1"
    )]
    fn read_tap(&self, channel: usize, delay_frames: f64) -> f32 {
        let delay_frames = delay_frames.clamp(
            self.sample_rate_hz / 1_000.0,
            (self.buffer.len() - 1) as f64,
        );
        let whole = delay_frames.floor() as usize;
        let fraction = (delay_frames - whole as f64) as f32;
        let newer = (self.write + self.buffer.len() - whole) % self.buffer.len();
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
}

impl Kernel for Delay {
    const PARAMS: &'static [ParamDesc] = &[
        ParamDesc::log(1, "time_ms", "Time", Unit::Ms, 1.0, MAX_TIME_MS, 350.0),
        ParamDesc::linear(
            2,
            "feedback_percent",
            "Feedback",
            Unit::Percent,
            0.0,
            95.0,
            30.0,
        ),
        ParamDesc::log(
            3,
            "high_cut_hz",
            "High cut",
            Unit::Hz,
            20.0,
            LOW_PASS_OFF_HZ,
            8_000.0,
        ),
        ParamDesc::linear(4, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
        ParamDesc::toggle(5, "sync", "Sync", false),
        ParamDesc::linear(6, "tempo_bpm", "Tempo", Unit::None, 30.0, 300.0, 120.0),
        ParamDesc::choice(7, "division", "Division", DIVISIONS, 2),
        ParamDesc::linear(8, "low_cut_hz", "Low cut", Unit::Hz, 0.0, 2_000.0, 120.0),
        ParamDesc::toggle(9, "ping_pong", "Ping-pong", false),
    ];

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
        };
        delay.time_frames.requested = f64::from(delay.target_frames());
        delay.time_frames.reset();
        delay.high_pass_pole.jump(delay.pole(120.0));
        delay.low_pass_pole.jump(delay.pole(8_000.0));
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
                    self.pole(value)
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
                self.high_pass_pole.set_target(self.pole(cutoff));
                self.high_pass_amount
                    .set_target(if value > 0.0 { 1.0 } else { 0.0 });
            }
            9 => self.ping_pong.set_target(value),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        for frame in 0..channels[0].len() {
            let (old_tap, new_tap, fraction) = self.time_frames.tick();
            let feedback = self.feedback.tick().clamp(0.0, 0.95);
            let high_pass_pole = self.high_pass_pole.tick().clamp(0.0, 1.0);
            let high_pass_amount = self.high_pass_amount.tick().clamp(0.0, 1.0);
            let low_pass_pole = self.low_pass_pole.tick().clamp(0.0, 1.0);
            let ping_pong = self.ping_pong.tick().clamp(0.0, 1.0);
            let mix = self.mix.tick().clamp(0.0, 1.0);
            let mut wet = [0.0; 2];
            let mut filtered = [0.0; 2];

            for channel in 0..self.channels {
                let old = self.read_tap(channel, old_tap);
                wet[channel] = if fraction > 0.0 {
                    let new = self.read_tap(channel, new_tap);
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
                self.buffer[self.write][channel] = flush_subnormal(dry + feedback * return_sample);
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
