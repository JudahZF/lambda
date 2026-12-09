//! A guitar and bass amplifier with a cabinet. See `spec/dsp/amp_cab.md`.
//!
//! A tone stack of TPT SVF sections feeds a preamp and a power stage that
//! run 2x oversampled through the half-band pair of [`super::saturation`].
//! A presence shelf and a cabinet filter bank follow. The dry path has the
//! same fixed 32-frame delay as the oversampler.

use std::f64::consts::PI;

use crate::{
    Kernel, KernelConfig, MeterDesc, PARAM_RAMP_MS, ParamDesc, ParamId, SUBNORMAL_FLOOR,
    SampleRate, Smoother, db_to_gain, flush_subnormal, gain_to_db,
};

use super::eq::{Coefficients, Design, FilterState, Shape, tangent};
use super::saturation::{
    CHUNK, HALF_BAND_ODD, LANES, LATENCY_FRAMES, PHASE_TAPS, add_fir, flush_branch,
};

const BUTTERWORTH_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;
/// The tone stack: bass shelf, mid bell and treble shelf, then the
/// presence shelf after the power stage: corner in Hz and Q.
const BASS: (f32, f64) = (120.0, BUTTERWORTH_Q);
const MID: (f32, f64) = (650.0, 0.8);
const TREBLE: (f32, f64) = (2_500.0, BUTTERWORTH_Q);
const PRESENCE: (f32, f64) = (4_500.0, BUTTERWORTH_Q);
/// The corner of the coupling high-passes in the oversampled stages, in Hz.
const COUPLING_HZ: f64 = 10.0;
/// The history at the head of the toned line: the upsampler reads 31
/// frames back.
const TONED_HISTORY: usize = PHASE_TAPS - 1;
/// The history at the head of the even line: the wet path reads the even
/// phase 16 frames back.
const EVEN_HISTORY: usize = PHASE_TAPS / 2;

/// One gain stage: `((tanh(gain * x + bias) - tanh(bias)) * scale`, with
/// unity slope at 0 for a gain of 1.
#[derive(Clone, Copy, Debug)]
struct Stage {
    gain: f32,
    bias: f32,
}

/// The fixed design of one amp model.
#[derive(Clone, Copy, Debug)]
struct Model {
    /// The input high-pass corner, in Hz.
    high_pass_hz: f32,
    first: Stage,
    /// The second preamp stage of the cascaded model.
    second: Option<Stage>,
    power: Stage,
    trim: f32,
}

/// The models, in choice order.
const MODELS: [Model; 4] = [
    // Clean: low preamp gain, a symmetric power stage, much headroom.
    Model {
        high_pass_hz: 40.0,
        first: Stage {
            gain: 0.25,
            bias: 0.05,
        },
        second: None,
        power: Stage {
            gain: 0.8,
            bias: 0.0,
        },
        trim: 1.0,
    },
    // Crunch: an asymmetric preamp for even harmonics, a pushed power stage.
    Model {
        high_pass_hz: 60.0,
        first: Stage {
            gain: 1.0,
            bias: 0.3,
        },
        second: None,
        power: Stage {
            gain: 0.8,
            bias: 0.1,
        },
        trim: 1.0,
    },
    // Lead: a tight input high-pass and two cascaded preamp stages.
    Model {
        high_pass_hz: 120.0,
        first: Stage {
            gain: 2.0,
            bias: 0.2,
        },
        second: Some(Stage {
            gain: 4.0,
            bias: 0.35,
        }),
        power: Stage {
            gain: 0.8,
            bias: 0.1,
        },
        trim: 0.8,
    },
    // Bass: a low input corner, mild bias for odd and even warmth.
    Model {
        high_pass_hz: 25.0,
        first: Stage {
            gain: 0.5,
            bias: 0.15,
        },
        second: None,
        power: Stage {
            gain: 0.7,
            bias: 0.05,
        },
        trim: 1.0,
    },
];

/// The cabinet sections, in choice order from `1x12 Open`: shape, corner
/// in Hz, gain in dB (bells only) and Q.
const CAB_SECTIONS: [[(Shape, f32, f64, f64); 5]; 4] = [
    [
        (Shape::HighPass, 75.0, 0.0, 0.9),
        (Shape::Bell, 110.0, 3.0, 1.2),
        (Shape::Bell, 2_000.0, 3.0, 1.0),
        (Shape::LowPass, 5_500.0, 0.0, BUTTERWORTH_Q),
        (Shape::LowPass, 8_000.0, 0.0, 0.6),
    ],
    [
        (Shape::HighPass, 85.0, 0.0, 1.0),
        (Shape::Bell, 120.0, 4.0, 1.4),
        (Shape::Bell, 2_300.0, 4.0, 1.2),
        (Shape::LowPass, 5_000.0, 0.0, 0.75),
        (Shape::LowPass, 6_500.0, 0.0, 0.6),
    ],
    [
        (Shape::HighPass, 90.0, 0.0, 1.2),
        (Shape::Bell, 105.0, 5.0, 1.5),
        (Shape::Bell, 650.0, -4.0, 1.4),
        (Shape::LowPass, 4_200.0, 0.0, 0.8),
        (Shape::LowPass, 5_500.0, 0.0, 0.6),
    ],
    [
        (Shape::HighPass, 45.0, 0.0, 0.8),
        (Shape::Bell, 80.0, 4.0, 1.0),
        (Shape::Bell, 450.0, -3.0, 1.0),
        (Shape::LowPass, 3_500.0, 0.0, BUTTERWORTH_Q),
        (Shape::LowPass, 5_000.0, 0.0, 0.6),
    ],
];

/// A gain stage with its derived constants.
#[derive(Clone, Copy, Debug)]
struct Curve {
    gain: f32,
    bias: f32,
    offset: f32,
    scale: f32,
}

impl Curve {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the scale is computed in f64 and stored in f32"
    )]
    fn new(stage: Stage) -> Self {
        // The binary32 tanh of the bias, so that 0 gives exactly 0.
        let offset = stage.bias.tanh();
        Self {
            gain: stage.gain,
            bias: stage.bias,
            offset,
            scale: (1.0 / (1.0 - f64::from(offset).powi(2))) as f32,
        }
    }

    fn apply(self, x: f32) -> f32 {
        ((self.gain * x + self.bias).tanh() - self.offset) * self.scale
    }
}

/// The run-time form of the current model.
#[derive(Clone, Copy, Debug)]
struct Voicing {
    high_pass: Coefficients,
    first: Curve,
    second: Option<Curve>,
    power: Curve,
    trim: f32,
}

/// A one-pole coupling high-pass at the oversampled rate: `b1 = -b0`.
#[derive(Clone, Copy, Debug)]
struct Coupling {
    b0: f32,
    a1: f32,
}

impl Coupling {
    fn tick(self, memory: &mut f32, input: f32) -> f32 {
        let output = flush_branch(self.b0 * input + *memory);
        *memory = flush_branch(-self.b0 * input - self.a1 * output);
        output
    }
}

/// The per-frame controls that both channels share.
#[derive(Clone, Copy, Debug)]
struct Controls {
    drive: f32,
    tone: [Coefficients; 3],
    presence: Coefficients,
    output: f32,
    mix: f32,
}

/// The signal state of one channel.
///
/// A chunk runs in stages, each over all its frames: the input filters, the
/// upsampler FIR, the oversampled stages, the downsampler FIR, then the
/// presence and cab filters and the mix. Each line holds its history (frame
/// `-h` at index 0 for a history of `h` frames), then the frames of the
/// chunk, so each FIR window is one slice.
#[derive(Clone, Debug)]
struct Channel {
    /// The flushed input.
    dry: [f32; LATENCY_FRAMES + CHUNK],
    /// The input high-pass, then the bass, mid and treble sections.
    input_filters: [FilterState; 4],
    /// The presence section, then the cab sections.
    output_filters: [FilterState; 6],
    /// Per chunk frame: the signal of the filter cascades.
    filtered: [f64; CHUNK],
    /// The toned input of the oversampled stages.
    toned: [f32; TONED_HISTORY + CHUNK],
    /// The shaped even phase.
    even: [f32; EVEN_HISTORY + CHUNK],
    /// The shaped odd phase.
    odd: [f32; PHASE_TAPS + CHUNK],
    /// The high-rate samples of the chunk, in high-rate order.
    high: [f32; 2 * CHUNK],
    /// Per chunk frame: the upsampler FIR sum, then the downsampled wet
    /// sample.
    work: [f32; CHUNK],
    /// The coupling memories: after the second preamp stage's input, after
    /// the preamp and after the power stage.
    coupling: [f32; 3],
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            dry: [0.0; LATENCY_FRAMES + CHUNK],
            input_filters: [FilterState::default(); 4],
            output_filters: [FilterState::default(); 6],
            filtered: [0.0; CHUNK],
            toned: [0.0; TONED_HISTORY + CHUNK],
            even: [0.0; EVEN_HISTORY + CHUNK],
            odd: [0.0; PHASE_TAPS + CHUNK],
            high: [0.0; 2 * CHUNK],
            work: [0.0; CHUNK],
            coupling: [0.0; 3],
        }
    }
}

impl Channel {
    /// Runs the high-rate samples of `high` through the preamp and power
    /// stage, each stage over all samples: a curve has no state, so its
    /// calls overlap. Each sample sees the same operations in the same
    /// order as when the samples run one at a time.
    fn shape(&mut self, samples: usize, voicing: &Voicing, coupling: Coupling) {
        let high = &mut self.high[..samples];
        for x in high.iter_mut() {
            *x = voicing.first.apply(*x);
        }
        if let Some(second) = voicing.second {
            for x in high.iter_mut() {
                *x = coupling.tick(&mut self.coupling[0], *x);
            }
            for x in high.iter_mut() {
                *x = second.apply(*x);
            }
        }
        for x in high.iter_mut() {
            *x = coupling.tick(&mut self.coupling[1], *x);
        }
        for x in high.iter_mut() {
            *x = voicing.power.apply(*x);
        }
        for x in high {
            *x = flush_subnormal(voicing.trim * coupling.tick(&mut self.coupling[2], *x));
        }
    }

    /// Writes the high-rate samples of the chunk from the toned line: the
    /// half-band of `ToneSaturation`, each sum added tap by tap from the
    /// newest frame.
    fn upsample(&mut self, frames: usize) {
        let groups = frames.div_ceil(LANES) * LANES;
        self.work[..groups].fill(0.0);
        add_fir(&HALF_BAND_ODD, &self.toned, &mut self.work[..groups]);
        // The even phase is the toned input of frame n - 16.
        for ((pair, &odd), &even) in self
            .high
            .chunks_exact_mut(2)
            .zip(&self.work[..frames])
            .zip(&self.toned[TONED_HISTORY - PHASE_TAPS / 2..])
        {
            pair[0] = even;
            pair[1] = 2.0 * odd;
        }
    }

    /// Writes the shaped phases to their lines and downsamples them into
    /// `work`: the even phase of frame n - 16 and the odd phases of frames
    /// n - 32 to n - 1.
    fn downsample(&mut self, frames: usize) {
        for ((pair, even), odd) in self.high[..2 * frames]
            .chunks_exact(2)
            .zip(&mut self.even[EVEN_HISTORY..])
            .zip(&mut self.odd[PHASE_TAPS..])
        {
            *even = pair[0];
            *odd = pair[1];
        }
        let groups = frames.div_ceil(LANES) * LANES;
        for (wet, &even) in self.work[..groups].iter_mut().zip(&self.even) {
            *wet = 0.5 * even;
        }
        add_fir(&HALF_BAND_ODD, &self.odd, &mut self.work[..groups]);
    }

    /// Moves the newest frames of each line to its history.
    fn shift(&mut self, frames: usize) {
        self.dry.copy_within(frames..frames + LATENCY_FRAMES, 0);
        self.toned.copy_within(frames..frames + TONED_HISTORY, 0);
        self.even.copy_within(frames..frames + EVEN_HISTORY, 0);
        self.odd.copy_within(frames..frames + PHASE_TAPS, 0);
    }
}

/// The fixed parts of an [`AmpCab`] that a chunk reads.
#[derive(Clone, Copy, Debug)]
struct Fixed {
    voicing: Voicing,
    coupling: Coupling,
    cab: Option<[Coefficients; 5]>,
}

/// Runs the frames `range`, at most [`CHUNK`], of `channels` through
/// `states`, one channel after the other. Returns the largest level into
/// the oversampled stages: a largest magnitude does not depend on the order.
fn process_range(
    states: &mut [Channel; 2],
    channels: &mut [&mut [f32]],
    range: std::ops::Range<usize>,
    fixed: &Fixed,
    controls: impl Fn(usize) -> Controls + Copy,
) -> f32 {
    states
        .iter_mut()
        .zip(channels)
        .fold(0.0, |peak, (state, channel)| {
            peak.max(process_chunk(
                state,
                &mut channel[range.clone()],
                fixed,
                controls,
            ))
        })
}

/// Runs `x` through the SVF sections `states` in series, in place.
/// `coefficients(k, f)` gives the coefficients of section `k` at frame `f`.
///
/// Section `k` ticks frame `n - k` in iteration `n`, so the sections of one
/// iteration do not wait for each other and their recursions overlap. Each
/// section still ticks its frames in order with the same input, so every
/// output keeps its bits.
fn cascade<const K: usize>(
    states: &mut [FilterState; K],
    x: &mut [f64],
    coefficients: impl Fn(usize, usize) -> Coefficients,
) {
    let frames = x.len();
    // `pipe[k]`: the output of section k - 1 that section k ticks next.
    let mut pipe = [0.0; K];
    for n in 0..frames + K - 1 {
        // The last section first: it takes its input before the section
        // before it writes the next one.
        for k in (0..K).rev() {
            // Before its first frame, `n - k` wraps to a large index.
            let frame = n.wrapping_sub(k);
            if frame >= frames {
                continue;
            }
            let input = if k == 0 { x[frame] } else { pipe[k] };
            let output = states[k].tick(input, coefficients(k, frame));
            if k + 1 == K {
                x[frame] = output;
            } else {
                pipe[k + 1] = output;
            }
        }
    }
}

/// Runs one chunk of at most [`CHUNK`] frames of one channel, with the
/// controls of each chunk frame. Returns the largest level into the
/// oversampled stages.
#[allow(
    clippy::cast_possible_truncation,
    reason = "filter states run in f64; audio is stored in f32"
)]
fn process_chunk(
    state: &mut Channel,
    samples: &mut [f32],
    fixed: &Fixed,
    controls: impl Fn(usize) -> Controls,
) -> f32 {
    let frames = samples.len();
    for (frame, &input) in samples.iter().enumerate() {
        state.dry[LATENCY_FRAMES + frame] = flush_subnormal(input);
        state.filtered[frame] = f64::from(input * controls(frame).drive);
    }
    cascade(
        &mut state.input_filters,
        &mut state.filtered[..frames],
        |k, frame| match k.checked_sub(1) {
            None => fixed.voicing.high_pass,
            Some(band) => controls(frame).tone[band],
        },
    );
    let mut peak = 0.0_f32;
    for (toned, &x) in state.toned[TONED_HISTORY..]
        .iter_mut()
        .zip(&state.filtered[..frames])
    {
        *toned = flush_subnormal(x as f32);
        peak = peak.max(toned.abs());
    }
    state.upsample(frames);
    state.shape(2 * frames, &fixed.voicing, fixed.coupling);
    state.downsample(frames);
    for (x, &wet) in state.filtered.iter_mut().zip(&state.work[..frames]) {
        *x = f64::from(wet);
    }
    let presence = |frame| controls(frame).presence;
    if let Some(cab) = &fixed.cab {
        cascade(
            &mut state.output_filters,
            &mut state.filtered[..frames],
            |k, frame| match k.checked_sub(1) {
                None => presence(frame),
                Some(section) => cab[section],
            },
        );
    } else {
        let [first, ..] = &mut state.output_filters;
        cascade(
            std::array::from_mut(first),
            &mut state.filtered[..frames],
            |_, frame| presence(frame),
        );
    }
    for (frame, (sample, &y)) in samples.iter_mut().zip(&state.filtered).enumerate() {
        let controls = controls(frame);
        let wet = y as f32;
        let dry = state.dry[frame];
        *sample =
            flush_subnormal((1.0 - controls.mix) * dry + controls.mix * controls.output * wet);
    }
    state.shift(frames);
    peak
}

/// A guitar and bass amp with a cabinet. The wet and dry paths have a
/// fixed delay of 32 frames.
#[derive(Debug)]
pub struct AmpCab {
    channels: [Channel; 2],
    channel_count: usize,
    rate_hz: f64,
    tangents: [f64; 4],
    fixed: Fixed,
    drive: Smoother,
    tone: [Smoother; 3],
    presence: Smoother,
    output: Smoother,
    mix: Smoother,
    controls: Controls,
    /// The controls of each frame of a chunk while a ramp runs.
    ramp: [Controls; CHUNK],
    /// The largest level into the oversampled stages in the last block.
    peak: f32,
}

impl AmpCab {
    fn is_settled(&self) -> bool {
        self.drive.is_settled()
            && self.tone.iter().all(Smoother::is_settled)
            && self.presence.is_settled()
            && self.output.is_settled()
            && self.mix.is_settled()
    }

    fn shelf(shape: Shape, tangent: f64, gain_db: f32, q: f64) -> Coefficients {
        let a = 10.0_f64.powf(f64::from(gain_db) / 40.0);
        Design::band(shape, tangent, a, a.sqrt(), q).into()
    }

    fn tone_design(&self, index: usize, gain_db: f32) -> Coefficients {
        let (shape, q) = [
            (Shape::LowShelf, BASS.1),
            (Shape::Bell, MID.1),
            (Shape::HighShelf, TREBLE.1),
        ][index];
        Self::shelf(shape, self.tangents[index], gain_db, q)
    }

    fn presence_design(&self, gain_db: f32) -> Coefficients {
        Self::shelf(Shape::HighShelf, self.tangents[3], gain_db, PRESENCE.1)
    }

    fn voicing(model: Model, rate_hz: f64) -> Voicing {
        Voicing {
            high_pass: Design::band(
                Shape::HighPass,
                tangent(model.high_pass_hz, rate_hz),
                1.0,
                1.0,
                BUTTERWORTH_Q,
            )
            .into(),
            first: Curve::new(model.first),
            second: model.second.map(Curve::new),
            power: Curve::new(model.power),
            trim: model.trim,
        }
    }

    fn cab_design(index: usize, rate_hz: f64) -> Option<[Coefficients; 5]> {
        let sections = CAB_SECTIONS.get(index.checked_sub(1)?)?;
        Some(sections.map(|(shape, hz, gain_db, q)| {
            let a = 10.0_f64.powf(gain_db / 40.0);
            Design::band(shape, tangent(hz, rate_hz), a, a.sqrt(), q).into()
        }))
    }

    fn next_controls(&mut self) -> Controls {
        if !self.drive.is_settled() {
            self.controls.drive = db_to_gain(self.drive.tick());
        }
        for index in 0..3 {
            if !self.tone[index].is_settled() {
                let gain = self.tone[index].tick();
                self.controls.tone[index] = self.tone_design(index, gain);
            }
        }
        if !self.presence.is_settled() {
            let gain = self.presence.tick();
            self.controls.presence = self.presence_design(gain);
        }
        if !self.output.is_settled() {
            self.controls.output = db_to_gain(self.output.tick());
        }
        self.controls.mix = self.mix.tick().clamp(0.0, 1.0);
        self.controls
    }

    fn settled_controls(&self) -> Controls {
        Controls {
            drive: db_to_gain(self.drive.value()),
            tone: std::array::from_fn(|index| self.tone_design(index, self.tone[index].value())),
            presence: self.presence_design(self.presence.value()),
            output: db_to_gain(self.output.value()),
            mix: self.mix.value().clamp(0.0, 1.0),
        }
    }
}

impl Kernel for AmpCab {
    const PARAMS: &'static [ParamDesc] = lambda_catalogue::fx::amp_cab::AMP_CAB_PARAMS;

    const METERS: &'static [MeterDesc] = lambda_catalogue::fx::amp_cab::AMP_CAB_METERS;

    fn latency(_rate: SampleRate) -> u32 {
        32
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "coupling constants are designed in f64 and stored in f32"
    )]
    fn new(config: &KernelConfig) -> Self {
        let rate_hz = f64::from(config.rate().hz());
        let rate = config.rate();
        let k = (PI * COUPLING_HZ / (2.0 * rate_hz)).tan();
        let tangents = [BASS.0, MID.0, TREBLE.0, PRESENCE.0].map(|hz| tangent(hz, rate_hz));
        let flat = Design::band(Shape::Bell, 0.0, 1.0, 1.0, 1.0).into();
        let controls = Controls {
            drive: 1.0,
            tone: [flat; 3],
            presence: flat,
            output: 1.0,
            mix: 1.0,
        };
        let mut amp = Self {
            channels: std::array::from_fn(|_| Channel::default()),
            channel_count: config.width().channels(),
            rate_hz,
            tangents,
            fixed: Fixed {
                voicing: Self::voicing(MODELS[1], rate_hz),
                coupling: Coupling {
                    b0: (1.0 / (1.0 + k)) as f32,
                    a1: ((k - 1.0) / (k + 1.0)) as f32,
                },
                cab: None,
            },
            drive: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            tone: std::array::from_fn(|_| Smoother::new(0.0, rate, PARAM_RAMP_MS)),
            presence: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            output: Smoother::new(0.0, rate, PARAM_RAMP_MS),
            mix: Smoother::new(1.0, rate, PARAM_RAMP_MS),
            controls,
            ramp: [controls; CHUNK],
            peak: 0.0,
        };
        for param in Self::PARAMS {
            amp.set_param(param.id, param.default);
        }
        amp.reset();
        amp
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "choice values are small whole numbers, clamped first"
    )]
    fn set_param(&mut self, id: ParamId, value: f32) {
        match id.0 {
            1 => {
                let model = MODELS[value.round().clamp(0.0, 3.0) as usize];
                self.fixed.voicing = Self::voicing(model, self.rate_hz);
            }
            2 => self.drive.set_target(value),
            3..=5 => self.tone[usize::from(id.0 - 3)].set_target(value),
            6 => self.presence.set_target(value),
            7 => {
                let was_off = self.fixed.cab.is_none();
                self.fixed.cab =
                    Self::cab_design(value.round().clamp(0.0, 4.0) as usize, self.rate_hz);
                if was_off && self.fixed.cab.is_some() {
                    for channel in &mut self.channels {
                        channel.output_filters[1..].fill(FilterState::default());
                    }
                }
            }
            8 => self.output.set_target(value),
            9 => self.mix.set_target(value / 100.0),
            _ => {}
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]]) {
        let count = channels.len().min(self.channel_count);
        let channels = &mut channels[..count];
        let frames = channels.first().map_or(0, |channel| channel.len());
        let mut peak = 0.0_f32;
        for start in (0..frames).step_by(CHUNK) {
            let range = start..frames.min(start + CHUNK);
            let level = if self.is_settled() {
                // A settled frame changes nothing, so one serves the chunk.
                let controls = self.next_controls();
                process_range(&mut self.channels, channels, range, &self.fixed, |_| {
                    controls
                })
            } else {
                for frame in 0..range.len() {
                    self.ramp[frame] = self.next_controls();
                }
                let ramp = &self.ramp;
                process_range(&mut self.channels, channels, range, &self.fixed, |frame| {
                    ramp[frame]
                })
            };
            peak = peak.max(level);
        }
        self.peak = peak;
    }

    fn reset(&mut self) {
        for channel in &mut self.channels {
            *channel = Channel::default();
        }
        self.drive.jump(self.drive.target());
        for smoother in &mut self.tone {
            smoother.jump(smoother.target());
        }
        self.presence.jump(self.presence.target());
        self.output.jump(self.output.target());
        self.mix.jump(self.mix.target());
        self.controls = self.settled_controls();
        self.peak = 0.0;
    }

    fn meters(&self, values: &mut [f32]) {
        if let Some(value) = values.first_mut() {
            *value = gain_to_db(self.peak.max(SUBNORMAL_FLOOR));
        }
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
    use super::*;
    use crate::fx::vocal_tuner::tests::noise;
    use crate::{MAX_BLOCK_FRAMES, Width};

    fn kernel(rate: SampleRate, width: Width, params: &[(u16, f32)]) -> AmpCab {
        let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).expect("valid config");
        let mut kernel = AmpCab::new(&config);
        for &(id, value) in params {
            kernel.set_param(ParamId(id), value);
        }
        kernel.reset();
        kernel
    }

    fn process_mono(kernel: &mut AmpCab, signal: &mut [f32], block: usize) {
        for chunk in signal.chunks_mut(block) {
            kernel.process(&mut [chunk]);
        }
    }

    fn sine(rate: SampleRate, frequency: f64, amplitude: f64, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|frame| {
                (amplitude * (2.0 * PI * frequency * frame as f64 / f64::from(rate.hz())).sin())
                    as f32
            })
            .collect()
    }

    fn amplitude(signal: &[f32], rate: SampleRate, frequency: f64) -> f64 {
        let (mut real, mut imaginary) = (0.0, 0.0);
        for (frame, &value) in signal.iter().enumerate() {
            let angle = 2.0 * PI * frequency * frame as f64 / f64::from(rate.hz());
            real += f64::from(value) * angle.cos();
            imaginary += f64::from(value) * angle.sin();
        }
        2.0 * f64::hypot(real, imaginary) / signal.len() as f64
    }

    /// The settled output of a sine: 0.1 s after 0.1 s of warm-up.
    fn response(rate: SampleRate, frequency: f64, level: f64, params: &[(u16, f32)]) -> Vec<f32> {
        let mut kernel = kernel(rate, Width::Mono, params);
        let warm = rate.hz() as usize / 10;
        let mut signal = sine(rate, frequency, level, 2 * warm);
        process_mono(&mut kernel, &mut signal, MAX_BLOCK_FRAMES);
        signal.split_off(warm)
    }

    /// Small-signal gain in dB at `frequency`.
    fn gain_db(rate: SampleRate, frequency: f64, params: &[(u16, f32)]) -> f64 {
        let signal = response(rate, frequency, 1e-4, params);
        20.0 * (amplitude(&signal, rate, frequency) / 1e-4).log10()
    }

    /// The latency is 32 frames for every amp, cab and mix: at mix 0 the
    /// output is the input delayed by exactly 32 frames; with the cab off,
    /// the wet impulse peaks at frame 32; with a cab, it peaks no sooner
    /// and only the half-band pre-ring comes before frame 32.
    #[test]
    fn latency_is_32_frames_for_every_amp_cab_and_mix() {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                for amp in 0..4_u8 {
                    for cab in 0..5_u8 {
                        for mix in [0.0, 100.0] {
                            let params = [(1, f32::from(amp)), (7, f32::from(cab)), (9, mix)];
                            let mut kernel = kernel(rate, width, &params);
                            let mut audio = vec![vec![0.0_f32; 256]; width.channels()];
                            for channel in &mut audio {
                                channel[0] = 1e-3;
                            }
                            let mut slices: Vec<&mut [f32]> =
                                audio.iter_mut().map(Vec::as_mut_slice).collect();
                            kernel.process(&mut slices);
                            for channel in &audio {
                                let (peak, value) = channel
                                    .iter()
                                    .enumerate()
                                    .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                                    .expect("a block");
                                let at = format!("{rate:?} {width:?} amp {amp} cab {cab} {mix}");
                                if mix == 0.0 {
                                    assert_eq!(peak, 32, "{at}");
                                    assert_eq!(*value, 1e-3, "{at}");
                                    assert_eq!(channel.iter().filter(|&&x| x != 0.0).count(), 1);
                                } else if cab == 0 {
                                    assert_eq!(peak, 32, "{at}");
                                } else {
                                    assert!(peak >= 32, "{at}: {peak}");
                                    let early =
                                        channel[..32].iter().fold(0.0_f32, |m, x| m.max(x.abs()));
                                    assert!(early < 0.02 * value.abs(), "{at}: {early}");
                                }
                            }
                        }
                    }
                }
                assert_eq!(AmpCab::latency(rate), 32);
            }
        }
    }

    /// Harmonics rise with drive for every amp.
    #[test]
    fn harmonic_distortion_rises_with_drive() {
        for rate in SampleRate::ALL {
            for amp in 0..4_u8 {
                let mut previous = 0.0;
                for drive in [0.0, 18.0, 36.0] {
                    let params = [(1, f32::from(amp)), (2, drive), (7, 0.0)];
                    let signal = response(rate, 500.0, 0.1, &params);
                    let fundamental = amplitude(&signal, rate, 500.0);
                    let harmonics = (2..=6)
                        .map(|n| amplitude(&signal, rate, 500.0 * f64::from(n)).powi(2))
                        .sum::<f64>()
                        .sqrt();
                    let thd = harmonics / fundamental;
                    assert!(thd > previous, "{rate:?} amp {amp} drive {drive}: {thd}");
                    previous = thd;
                }
                assert!(previous > 0.05, "{rate:?} amp {amp}: {previous}");
            }
        }
    }

    /// Crunch is asymmetric: it adds a second harmonic. Clean at low drive
    /// stays nearly linear.
    #[test]
    fn crunch_adds_even_harmonics_and_clean_keeps_headroom() {
        for rate in SampleRate::ALL {
            let ratio = |params: &[(u16, f32)], n: f64| {
                let signal = response(rate, 500.0, 0.1, params);
                amplitude(&signal, rate, 500.0 * n) / amplitude(&signal, rate, 500.0)
            };
            assert!(
                ratio(&[(1, 1.0), (2, 24.0), (7, 0.0)], 2.0) > 0.02,
                "{rate:?}"
            );
            assert!(
                ratio(&[(1, 0.0), (2, 0.0), (7, 0.0)], 3.0) < 1e-3,
                "{rate:?}"
            );
        }
    }

    /// Each cab has its own response, and every cab rolls off the top
    /// against Off.
    #[test]
    fn every_cab_has_its_own_response() {
        for rate in SampleRate::ALL {
            let frequencies = [60.0, 110.0, 650.0, 2_200.0, 7_000.0];
            let curves: Vec<Vec<f64>> = (0..5_u8)
                .map(|cab| {
                    frequencies
                        .iter()
                        .map(|&hz| gain_db(rate, hz, &[(1, 0.0), (2, 0.0), (7, f32::from(cab))]))
                        .collect()
                })
                .collect();
            let off = &curves[0];
            for (cab, curve) in curves.iter().enumerate().skip(1) {
                assert!(curve[4] < off[4] - 6.0, "{rate:?} cab {cab}: {curve:?}");
                for other in &curves[cab + 1..] {
                    let largest = curve
                        .iter()
                        .zip(other)
                        .fold(0.0_f64, |m, (a, b)| m.max((a - b).abs()));
                    assert!(largest > 1.5, "{rate:?} cab {cab}: {curve:?} {other:?}");
                }
            }
        }
    }

    /// The tone controls move their bands by about their gain.
    #[test]
    fn tone_controls_move_their_bands() {
        for rate in SampleRate::ALL {
            let base = [(1, 0.0), (2, 0.0), (7, 0.0)];
            let change = |id: u16, db: f32, hz: f64| {
                let mut params = base.to_vec();
                params.push((id, db));
                gain_db(rate, hz, &params) - gain_db(rate, hz, &base)
            };
            assert!((change(3, 12.0, 40.0) - 12.0).abs() < 2.0, "{rate:?} bass");
            assert!((change(4, -12.0, 650.0) + 12.0).abs() < 1.0, "{rate:?} mid");
            assert!(
                (change(5, 12.0, 12_000.0) - 12.0).abs() < 2.0,
                "{rate:?} treble"
            );
            assert!(
                (change(6, 12.0, 14_000.0) - 12.0).abs() < 2.0,
                "{rate:?} presence"
            );
            assert!(
                change(3, 12.0, 4_000.0).abs() < 0.5,
                "{rate:?} bass at 4 kHz"
            );
        }
    }

    /// The meter is the peak level into the oversampled stages.
    #[test]
    fn the_meter_reads_the_driven_peak() {
        for rate in SampleRate::ALL {
            let mut kernel = kernel(rate, Width::Stereo, &[(2, 12.0)]);
            // The second block: the input high-pass has settled.
            let mut left = sine(rate, 1_000.0, 0.5, 2_048);
            let mut right = vec![0.0; 2_048];
            for (l, r) in left.chunks_mut(1_024).zip(right.chunks_mut(1_024)) {
                kernel.process(&mut [l, r]);
            }
            let mut meter = [0.0];
            kernel.meters(&mut meter);
            let expected = 20.0 * (0.5 * db_to_gain(12.0)).log10();
            assert!((meter[0] - expected).abs() < 0.05, "{rate:?}: {}", meter[0]);
            let mut silent = [0.0; 64];
            let mut quiet = [0.0; 64];
            kernel.reset();
            kernel.process(&mut [&mut silent, &mut quiet]);
            kernel.meters(&mut meter);
            assert!(meter[0] < -300.0);
        }
    }

    /// Full drive, every boost and loud noise stay finite and bounded.
    #[test]
    fn maximum_drive_and_boosts_stay_finite_and_bounded() {
        for rate in SampleRate::ALL {
            for amp in 0..4_u8 {
                let params = [
                    (1, f32::from(amp)),
                    (2, 36.0),
                    (3, 12.0),
                    (4, 12.0),
                    (5, 12.0),
                    (6, 12.0),
                    (7, 3.0),
                    (8, 12.0),
                ];
                let mut kernel = kernel(rate, Width::Mono, &params);
                let mut signal = noise(rate.hz() as usize, 11);
                for x in &mut signal {
                    *x *= 2.0;
                }
                process_mono(&mut kernel, &mut signal, MAX_BLOCK_FRAMES);
                assert!(
                    signal.iter().all(|x| x.is_finite() && x.abs() < 100.0),
                    "{rate:?} amp {amp}"
                );
            }
        }
    }

    #[test]
    fn block_splits_do_not_change_the_output() {
        for rate in SampleRate::ALL {
            let config = KernelConfig::new(rate, Width::Stereo, MAX_BLOCK_FRAMES).expect("valid");
            let mut whole = AmpCab::new(&config);
            let mut split = AmpCab::new(&config);
            for segment in 0..4_usize {
                let changes: &[(u16, f32)] = match segment {
                    1 => &[(1, 2.0), (2, 30.0), (3, 6.0), (7, 3.0)],
                    2 => &[(4, -9.0), (6, 9.0), (8, -6.0), (9, 40.0), (7, 0.0)],
                    3 => &[(1, 3.0), (5, -12.0), (7, 4.0)],
                    _ => &[],
                };
                for &(id, value) in changes {
                    whole.set_param(ParamId(id), value);
                    split.set_param(ParamId(id), value);
                }
                let left = sine(rate, 173.0 * (segment + 1) as f64, 0.4, 3_001);
                let right = sine(rate, 97.0, 0.3, 3_001);
                let mut expected = [left.clone(), right.clone()];
                let mut actual = [left, right];
                let [l, r] = &mut expected;
                for (a, b) in l
                    .chunks_mut(MAX_BLOCK_FRAMES)
                    .zip(r.chunks_mut(MAX_BLOCK_FRAMES))
                {
                    whole.process(&mut [a, b]);
                }
                let [l, r] = &mut actual;
                for (a, b) in l.chunks_mut(7).zip(r.chunks_mut(7)) {
                    split.process(&mut [a, b]);
                }
                assert_eq!(actual, expected, "{rate:?} segment {segment}");
            }
        }
    }

    #[test]
    fn reset_clears_signal_state_and_keeps_parameter_targets() {
        for rate in SampleRate::ALL {
            let params = [(1, 2.0), (2, 30.0), (4, 6.0), (7, 2.0), (9, 50.0)];
            let mut used = kernel(rate, Width::Mono, &[]);
            let mut history = sine(rate, 440.0, 0.5, 777);
            process_mono(&mut used, &mut history, 128);
            for &(id, value) in &params {
                used.set_param(ParamId(id), value);
            }
            process_mono(&mut used, &mut history, 128);
            used.reset();
            let mut fresh = kernel(rate, Width::Mono, &params);
            let mut used_signal = sine(rate, 1_000.0, 0.2, 2_048);
            let mut fresh_signal = used_signal.clone();
            process_mono(&mut used, &mut used_signal, 333);
            process_mono(&mut fresh, &mut fresh_signal, 1_024);
            assert_eq!(used_signal, fresh_signal);
        }
    }
}
