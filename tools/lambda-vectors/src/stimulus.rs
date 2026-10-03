//! Short deterministic inputs. Audio samples in the files are authoritative.

use lambda_dsp::{SampleRate, Width};

pub(crate) const NOISE_SEED: u32 = 0x1234_5678;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Stimulus {
    Impulse { amplitude: f32, side: usize },
    Sine { frequency_hz: u32, amplitude: f32 },
    Sweep,
    Levels,
    Noise,
    Constant(f32),
}

impl Stimulus {
    pub fn describe(self) -> String {
        match self {
            Self::Impulse { amplitude, side } => format!("impulse amplitude={amplitude}, side={side}"),
            Self::Sine { frequency_hz, amplitude } => format!("sine {frequency_hz} Hz, peak={amplitude}"),
            Self::Sweep => "log sine sweep, 20..20000 Hz, peak=0.1".to_owned(),
            Self::Levels => "signed constant levels -40, -10, -40, -20 dBFS; equal quarter lengths".to_owned(),
            Self::Noise => "128-frame noise burst; LCG 1664525*s+1013904223; high 24 bits / 8388608 - 1; then zero".to_owned(),
            Self::Constant(value) => format!("constant {value}"),
        }
    }

    pub fn render(self, rate: SampleRate, width: Width, frames: u32) -> Vec<Vec<f32>> {
        let mut input = vec![vec![0.0; frames as usize]; width.channels()];
        let mut seed = NOISE_SEED;
        let mut phase = 0.0;
        for n in 0..frames {
            let sample = match self {
                Self::Impulse { amplitude, .. } => {
                    if n == 0 {
                        amplitude
                    } else {
                        0.0
                    }
                }
                Self::Sine {
                    frequency_hz,
                    amplitude,
                } => {
                    // Integer phase reduction makes coherent periods byte-identical.
                    let phase = (u64::from(n) * u64::from(frequency_hz)) % u64::from(rate.hz());
                    #[allow(
                        clippy::cast_possible_truncation,
                        reason = "the phase is reduced modulo the u32 sample rate"
                    )]
                    let phase = phase as u32;
                    amplitude * sine(f64::from(phase) / f64::from(rate.hz()))
                }
                Self::Sweep => {
                    let fraction = f64::from(n) / f64::from(frames.saturating_sub(1).max(1));
                    let frequency = 20.0 * libm::pow(1000.0, fraction);
                    let value = 0.1 * sine(phase);
                    phase = (phase + frequency / f64::from(rate.hz())).fract();
                    value
                }
                Self::Levels => {
                    let db = [-40.0, -10.0, -40.0, -20.0][(n * 4 / frames).min(3) as usize];
                    let amplitude = lambda_dsp::db_to_gain(db);
                    if n >= frames / 2 {
                        -amplitude
                    } else {
                        amplitude
                    }
                }
                Self::Noise => 0.0,
                Self::Constant(value) => value,
            };
            for (side, channel) in input.iter_mut().enumerate() {
                channel[n as usize] = match self {
                    Self::Noise if n < 128 => {
                        // Generate left then right, as specified by the reverb contract.
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let high = f64::from(seed >> 8);
                        #[allow(
                            clippy::cast_possible_truncation,
                            reason = "the 24-bit integer and power-of-two scale are exact in f32"
                        )]
                        let value = (high / 8_388_608.0 - 1.0) as f32;
                        value
                    }
                    Self::Impulse { side: wanted, .. } => {
                        if side == wanted {
                            sample
                        } else {
                            0.0
                        }
                    }
                    _ if side == 0 => sample,
                    _ => -0.5 * sample,
                };
            }
        }
        input
    }
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "stimuli are rounded once from binary64 to audio binary32"
)]
pub(crate) fn sine(turns: f64) -> f32 {
    libm::sin(std::f64::consts::TAU * turns) as f32
}
