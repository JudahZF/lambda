//! The control side of the analyser (architecture section 5.2): the
//! history of each slot, the window, the FFT and the band levels.
//!
//! Each slot keeps the latest [`Analyser::window`] samples of its source.
//! A spectrum is a Hann window over them, a real FFT, and for each band the
//! power of the bins inside it, scaled so that a sine of peak amplitude A
//! whose main lobe lies in the band reads `20 log10(A)`.

use std::ops::Range;
use std::sync::Arc;

use lambda_dsp::SampleRate;
use lambda_protocol::{SPECTRUM_BANDS, SpectrumTap, spectrum_band_hz};
use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use rtrb::Consumer;

use crate::plan::SPECTRUM_TAPS;

/// The window at 48 kHz, in samples (0.34 s, 2.9 Hz per bin). At 96 kHz it
/// is twice as long, so the time and the bin width stay.
const WINDOW_48K: usize = 16_384;

/// One analyser slot: its tap and the latest samples of its source.
struct Slot {
    tap: SpectrumTap,
    /// A ring of the latest samples; `write` is the oldest.
    history: Vec<f32>,
    write: usize,
    /// True until the first drain: the ring still holds the samples of the
    /// slot's earlier source.
    fresh: bool,
}

/// The analyser: up to [`SPECTRUM_TAPS`] slots and one FFT.
pub(super) struct Analyser {
    slots: [Option<Slot>; SPECTRUM_TAPS],
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    frame: Vec<f32>,
    spectrum: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    /// The FFT bins of each band.
    bands: Vec<Range<usize>>,
    /// Scales a band's power sum to the squared peak amplitude of a sine.
    scale: f32,
}

impl Analyser {
    /// Makes the analyser for `rate`. Allocates the FFT and its buffers.
    pub(super) fn new(rate: SampleRate) -> Self {
        let hz = rate.hz();
        let length = WINDOW_48K * (hz / 48_000) as usize;
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(length);
        let n = f64::from(u32::try_from(length).unwrap_or(u32::MAX));
        let window: Vec<f32> = (0..length)
            .map(|i| {
                let i = f64::from(u32::try_from(i).unwrap_or(u32::MAX));
                #[allow(clippy::cast_possible_truncation, reason = "a window weight")]
                let weight = (0.5 - 0.5 * (std::f64::consts::TAU * i / n).cos()) as f32;
                weight
            })
            .collect();
        let energy: f64 = window.iter().map(|w| f64::from(*w).powi(2)).sum();
        let bin_hz = f64::from(hz) / n;
        let last = length / 2;
        let bin = |hz: f64| -> usize {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a positive bin index below the window length"
            )]
            let index = (hz / bin_hz).ceil() as usize;
            index.min(last + 1)
        };
        let bands = (0..u8::try_from(SPECTRUM_BANDS).unwrap_or(u8::MAX))
            .map(|band| {
                let centre = f64::from(spectrum_band_hz(band));
                let edge = 10.0_f64.powf(1.0 / 40.0);
                let bins = bin(centre / edge)..bin(centre * edge);
                if bins.is_empty() {
                    // A low band narrower than a bin reads the nearest bin.
                    let nearest = bin(centre - bin_hz / 2.0).min(last);
                    nearest..nearest + 1
                } else {
                    bins
                }
            })
            .collect();
        #[allow(clippy::cast_possible_truncation, reason = "a scale factor")]
        let scale = (4.0 / (n * energy)) as f32;
        Self {
            slots: Default::default(),
            frame: fft.make_input_vec(),
            spectrum: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
            window,
            bands,
            scale,
        }
    }

    /// Gives a slot to each tap of `wanted`, in order, while slots are
    /// free. A tap that keeps its slot keeps its history. Returns the taps
    /// that get no slot.
    pub(super) fn assign(&mut self, wanted: &[SpectrumTap]) -> Vec<SpectrumTap> {
        for slot in &mut self.slots {
            if slot
                .as_ref()
                .is_some_and(|slot| !wanted.contains(&slot.tap))
            {
                *slot = None;
            }
        }
        let length = self.window.len();
        let mut refused = Vec::new();
        for &tap in wanted {
            if self.slot(tap).is_some() {
                continue;
            }
            match self.slots.iter_mut().find(|slot| slot.is_none()) {
                Some(free) => {
                    *free = Some(Slot {
                        tap,
                        history: vec![0.0; length],
                        write: 0,
                        fresh: true,
                    });
                }
                None => refused.push(tap),
            }
        }
        refused
    }

    /// The slot of `tap`, if it has one.
    pub(super) fn slot(&self, tap: SpectrumTap) -> Option<usize> {
        (self.slots.iter()).position(|slot| slot.as_ref().is_some_and(|slot| slot.tap == tap))
    }

    /// The tap of `slot`, if it has one.
    pub(super) fn tap(&self, slot: usize) -> Option<SpectrumTap> {
        Some(self.slots.get(slot)?.as_ref()?.tap)
    }

    /// Moves every sample that waits in `rings` (by slot) into the history
    /// of its slot. A free or fresh slot drops its samples. Call it at every
    /// tick, so the rings do not fill.
    pub(super) fn drain(&mut self, rings: &mut [Consumer<f32>]) {
        for (ring, slot) in rings.iter_mut().zip(&mut self.slots) {
            let Ok(chunk) = ring.read_chunk(ring.slots()) else {
                continue;
            };
            if let Some(slot) = slot.as_mut().filter(|slot| !slot.fresh) {
                let (first, second) = chunk.as_slices();
                for &sample in first.iter().chain(second) {
                    slot.history[slot.write] = sample;
                    slot.write = (slot.write + 1) % slot.history.len();
                }
            }
            chunk.commit_all();
            if let Some(slot) = slot {
                slot.fresh = false;
            }
        }
    }

    /// Clears the history of `slot`: its source is not in the running plan.
    pub(super) fn clear(&mut self, slot: usize) {
        if let Some(Some(slot)) = self.slots.get_mut(slot) {
            slot.history.fill(0.0);
        }
    }

    /// The level of each band of `slot`, in dB (`spectrum` in
    /// `spec/protocol.cddl`). Empty for a slot without a tap. Allocates the
    /// result only.
    pub(super) fn bands(&mut self, slot: usize) -> Vec<f32> {
        let Some(Some(slot)) = self.slots.get(slot) else {
            return Vec::new();
        };
        let (older, newer) = slot.history.split_at(slot.write);
        for ((out, sample), weight) in (self.frame.iter_mut())
            .zip(newer.iter().chain(older))
            .zip(&self.window)
        {
            *out = sample * weight;
        }
        if self
            .fft
            .process_with_scratch(&mut self.frame, &mut self.spectrum, &mut self.scratch)
            .is_err()
        {
            return vec![f32::NEG_INFINITY; SPECTRUM_BANDS];
        }
        (self.bands.iter())
            .map(|bins| {
                let power: f32 = self.spectrum[bins.clone()]
                    .iter()
                    .map(Complex::norm_sqr)
                    .sum();
                10.0 * (power * self.scale).log10()
            })
            .collect()
    }

    /// The window length, in samples.
    #[cfg(test)]
    pub(super) fn window(&self) -> usize {
        self.window.len()
    }
}

#[cfg(test)]
mod tests {
    use rtrb::RingBuffer;

    use super::*;

    /// A sine of a known level reads that level in its band, and bands one
    /// octave away and further read far below it, at both rates. Band
    /// edges: every bin belongs to at most one band.
    #[test]
    fn a_sine_reads_its_level_in_its_band() {
        for rate in SampleRate::ALL {
            let mut analyser = Analyser::new(rate);
            for pair in analyser.bands.windows(2) {
                assert!(pair[0].end <= pair[1].start || pair[0] == pair[1]);
            }
            let tap = SpectrumTap::Cue;
            assert!(analyser.assign(&[tap]).is_empty());
            let (mut producer, mut consumer) = RingBuffer::new(analyser.window() + 1);
            let hz = f64::from(rate.hz());
            let amplitude = 0.5_f64;
            let frames = u32::try_from(analyser.window()).expect("a short window");
            let samples: Vec<f32> = (0..frames)
                .map(|n| {
                    let phase = std::f64::consts::TAU * 1_000.0 * f64::from(n) / hz;
                    #[allow(clippy::cast_possible_truncation, reason = "a test sample")]
                    let sample = (amplitude * phase.sin()) as f32;
                    sample
                })
                .collect();
            // The first drain of a fresh slot drops the old source.
            producer.push_entire_slice(&[1.0; 64]).unwrap();
            analyser.drain(std::slice::from_mut(&mut consumer));
            producer.push_entire_slice(&samples).unwrap();
            analyser.drain(std::slice::from_mut(&mut consumer));
            let bands = analyser.bands(0);
            assert_eq!(bands.len(), SPECTRUM_BANDS);
            let level = 20.0 * 0.5_f32.log10();
            assert!((bands[34] - level).abs() < 0.1, "{rate:?}: {}", bands[34]);
            for (band, value) in bands.iter().enumerate() {
                if band.abs_diff(34) >= 6 {
                    assert!(*value < level - 80.0, "{rate:?} band {band}: {value} dB");
                }
            }
            analyser.clear(0);
            assert!(analyser.bands(0).iter().all(|v| *v == f32::NEG_INFINITY));
        }
    }

    /// Slots go to the first taps in order; a tap beyond the limit is
    /// refused, and gets a slot when one frees. A kept tap keeps its slot.
    #[test]
    fn taps_beyond_the_slots_are_refused_until_one_frees() {
        use lambda_model::{ChannelId, StripRef};
        use lambda_protocol::MeterTap;
        let mut analyser = Analyser::new(SampleRate::Hz48000);
        let strip = StripRef::Channel(ChannelId::generate());
        let taps = [
            SpectrumTap::Cue,
            SpectrumTap::Strip(strip, MeterTap::Input),
            SpectrumTap::Strip(strip, MeterTap::PreFader),
            SpectrumTap::Strip(strip, MeterTap::PostFader),
            SpectrumTap::Strip(StripRef::Channel(ChannelId::generate()), MeterTap::Input),
        ];
        assert_eq!(analyser.assign(&taps), [taps[4]]);
        assert_eq!(analyser.slot(taps[3]), Some(3));
        assert_eq!(analyser.assign(&[taps[3], taps[4]]), []);
        assert_eq!(analyser.slot(taps[3]), Some(3), "a kept tap keeps its slot");
        assert_eq!(analyser.slot(taps[4]), Some(0));
        assert_eq!(analyser.tap(1), None);
    }
}
