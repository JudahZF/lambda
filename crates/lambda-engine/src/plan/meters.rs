//! Meter cells of a plan. The real-time side max-accumulates into atomics;
//! the control thread reads and resets them at 30 Hz.
//!
//! A cell holds the bits of a non-negative `f32`. For non-negative values
//! the bit order is the number order, so `fetch_max` on the bits is a
//! maximum of the values: no lock, no compare loop.

use std::collections::HashMap;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::Relaxed;

use lambda_dsp::{Width, gain_to_db};
use lambda_model::{FxId, StripRef};
use lambda_protocol::{FxReduction, StripMeters};

/// A meter tap of a strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MeterTap {
    /// Channel: after source selection, before trim. Bus: summed sources before inserts.
    Input,
    /// Before the fader (after the inserts).
    PreFader,
    /// After mute and fader: before pan on mono, after balance on stereo.
    PostFader,
}

/// The meter cells of one strip.
#[derive(Debug)]
struct StripCells {
    strip: StripRef,
    width: Width,
    /// Linear sample peaks per tap ([`MeterTap`] order) and side.
    taps: [[AtomicU32; 2]; 3],
    /// Gain reduction in positive dB, per FX instance in insert order.
    reduction: Box<[(FxId, AtomicU32)]>,
}

/// The meter cells of every strip of a plan.
#[derive(Debug, Default)]
pub struct Meters {
    strips: Box<[StripCells]>,
    index: HashMap<StripRef, usize>,
}

impl Meters {
    /// Makes zeroed cells: one entry per strip, with the FX instances of the
    /// strip in insert order. The position in `strips` is the strip index
    /// for [`Meters::peak`] and [`Meters::reduction`]. Control thread;
    /// allocates.
    pub fn new(strips: impl IntoIterator<Item = (StripRef, Width, Vec<FxId>)>) -> Self {
        let strips: Box<[StripCells]> = strips
            .into_iter()
            .map(|(strip, width, fx)| StripCells {
                strip,
                width,
                taps: Default::default(),
                reduction: fx.into_iter().map(|id| (id, AtomicU32::new(0))).collect(),
            })
            .collect();
        let index = strips
            .iter()
            .enumerate()
            .map(|(i, cells)| (cells.strip, i))
            .collect();
        Self { strips, index }
    }

    /// The strip index of `strip`, if the plan meters it.
    pub fn index(&self, strip: StripRef) -> Option<usize> {
        self.index.get(&strip).copied()
    }

    /// Adds linear peaks (left or mono first) at one tap of the strip at
    /// `strip`. A DSP task calls it once per block per tap, with the result
    /// of `PeakMeter::read_and_reset`. No allocation. An index out of range
    /// or a NaN is ignored.
    pub fn peak(&self, strip: usize, tap: MeterTap, peaks: [f32; 2]) {
        if let Some(cells) = self.strips.get(strip) {
            for (cell, peak) in cells.taps[tap as usize].iter().zip(peaks) {
                accumulate(cell, peak);
            }
        }
    }

    /// Adds the gain reduction (positive dB) of the `fx`-th FX instance of
    /// the strip at `strip`. A DSP task calls it once per block. No
    /// allocation. An index out of range or a NaN is ignored.
    pub fn reduction(&self, strip: usize, fx: usize, db: f32) {
        if let Some((_, cell)) = self.strips.get(strip).and_then(|s| s.reduction.get(fx)) {
            accumulate(cell, db);
        }
    }

    /// Reads and resets every strip, including strips without subscribers.
    /// Control thread; allocates. Filter the returned frame per client.
    pub fn read_all(&self) -> Vec<StripMeters> {
        let strips: Vec<_> = self.strips.iter().map(|cells| cells.strip).collect();
        self.read(&strips)
    }

    /// Reads and resets the cells of `strips`, in that order, as protocol
    /// meters (dBFS peaks). Skips a strip that the plan does not meter.
    /// Control thread only, so that no peak is lost; allocates.
    pub fn read(&self, strips: &[StripRef]) -> Vec<StripMeters> {
        strips
            .iter()
            .filter_map(|strip| self.strips.get(self.index(*strip)?))
            .map(|cells| {
                let sides = cells.width.channels();
                let tap = |tap: MeterTap| -> Vec<f32> {
                    cells.taps[tap as usize][..sides]
                        .iter()
                        .map(|cell| gain_to_db(take(cell)))
                        .collect()
                };
                StripMeters {
                    strip: cells.strip,
                    input: tap(MeterTap::Input),
                    pre_fader: tap(MeterTap::PreFader),
                    post_fader: tap(MeterTap::PostFader),
                    reduction: cells
                        .reduction
                        .iter()
                        .map(|(fx, cell)| FxReduction {
                            fx: *fx,
                            db: take(cell),
                        })
                        .collect(),
                }
            })
            .collect()
    }
}

/// Max-accumulates a non-negative value. Negative values and NaN are
/// ignored, so the bit order stays the number order.
fn accumulate(cell: &AtomicU32, value: f32) {
    if value > 0.0 {
        cell.fetch_max(value.to_bits(), Relaxed);
    }
}

/// Reads a cell and resets it to zero.
fn take(cell: &AtomicU32) -> f32 {
    f32::from_bits(cell.swap(0, Relaxed))
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "these tests check exact values")]
mod tests {
    use lambda_model::ChannelId;

    use super::*;

    /// A read gives the largest value since the last read, then resets.
    #[test]
    fn read_returns_the_peak_and_resets() {
        let strip = StripRef::Channel(ChannelId::generate());
        let fx = FxId::generate();
        let meters = Meters::new([(strip, Width::Mono, vec![fx])]);
        let index = meters.index(strip).expect("metered");
        meters.peak(index, MeterTap::PostFader, [0.25, 0.0]);
        meters.peak(index, MeterTap::PostFader, [0.5, 0.0]);
        meters.peak(index, MeterTap::PostFader, [0.125, f32::NAN]);
        meters.reduction(index, 0, 6.0);

        let first = meters.read(&[strip]);
        assert_eq!(first[0].post_fader, [gain_to_db(0.5)]);
        assert_eq!(first[0].input, [f32::NEG_INFINITY]);
        assert_eq!(first[0].reduction, [FxReduction { fx, db: 6.0 }]);

        let second = meters.read(&[strip]);
        assert_eq!(second[0].post_fader, [f32::NEG_INFINITY]);
        assert_eq!(second[0].reduction[0].db, 0.0);
    }
}
