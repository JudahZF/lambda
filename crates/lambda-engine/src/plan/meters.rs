//! Meter cells of a plan. The real-time side max-accumulates into atomics;
//! the control thread reads and resets them at 30 Hz.
//!
//! A peak cell holds the bits of a non-negative `f32`. For non-negative
//! values the bit order is the number order, so `fetch_max` on the bits is a
//! maximum of the values: no lock, no compare loop. A relaxed load first
//! skips the `fetch_max` when the cell already holds as much. A meter value of a
//! kernel can be negative, so its cell holds [`ordered`] bits instead.
//!
//! Detail meters of an FX instance and the output meters run only while a
//! client asks for them: the DSP side checks one flag per insert and one per
//! block. The strip meters, the gain reduction and the cue meter always run.

use std::collections::HashMap;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU32};

use lambda_dsp::{FxKind, MAX_BUS_CHANNELS, MeterDesc, MeterRead, gain_to_db};
use lambda_model::{CueId, FxId, StripRef};
use lambda_protocol::{FxMeter, FxMeters, FxReduction, MeterTap, StripMeters};

/// The meter cells of one strip.
#[derive(Debug)]
struct StripCells {
    strip: StripRef,
    /// The channel count of the strip's taps: 1 to 12.
    channels: usize,
    /// Linear sample peaks per tap ([`MeterTap`] order) and channel.
    taps: [[AtomicU32; MAX_BUS_CHANNELS]; 3],
    /// Per FX instance, in insert order.
    fx: Box<[FxCells]>,
    /// The automix gain reduction in positive dB, and true if the member
    /// was open, for a member of an automix group that runs.
    automix: Option<(AtomicU32, AtomicBool)>,
}

/// The meter cells of one FX instance.
#[derive(Debug)]
pub struct FxCells {
    id: FxId,
    /// The channel count of the strip that holds the instance.
    channels: usize,
    /// The kernel meter values, in the kind's order. Empty without a
    /// kernel.
    meters: &'static [MeterDesc],
    /// Gain reduction in positive dB.
    reduction: AtomicU32,
    /// True if the kind reports gain reduction
    /// ([`FxKind::reports_gain_reduction`]): only then do the strip meters
    /// list the instance.
    reports_reduction: bool,
    /// True while a client asks for the detail meters.
    detail: AtomicBool,
    /// Linear sample peaks before and after the insert, per channel.
    peaks: [[AtomicU32; MAX_BUS_CHANNELS]; 2],
    /// The kernel meter values, as [`ordered`] bits. 0: no value yet.
    values: Box<[AtomicU32]>,
}

impl FxCells {
    /// True while a client asks for the detail meters. One relaxed load.
    pub fn detail(&self) -> bool {
        self.detail.load(Relaxed)
    }

    /// Adds the gain reduction (positive dB) of one block. A NaN is
    /// ignored. No allocation.
    pub fn reduction(&self, db: f32) {
        accumulate(&self.reduction, db);
    }

    /// Adds the linear peaks (in channel order) before and after the
    /// insert for one block. No allocation.
    pub fn peaks(&self, input: [f32; MAX_BUS_CHANNELS], output: [f32; MAX_BUS_CHANNELS]) {
        for (cells, peaks) in self.peaks.iter().zip([input, output]) {
            for (cell, peak) in cells.iter().zip(peaks) {
                accumulate(cell, peak);
            }
        }
    }

    /// Adds the kernel meter values of one block, in the kind's order: the
    /// largest for a `Max` value, the latest for a `Last` value. A NaN is
    /// ignored. No allocation.
    pub fn values(&self, values: &[f32]) {
        for ((cell, desc), value) in self.values.iter().zip(self.meters).zip(values) {
            if value.is_nan() {
                continue;
            }
            match desc.read {
                MeterRead::Max => raise(cell, ordered(*value)),
                MeterRead::Last => cell.store(ordered(*value), Relaxed),
            }
        }
    }

    /// Reads and resets the detail cells as protocol meters. A `Max` value
    /// with no block since the last read is left out. Control thread;
    /// allocates.
    fn read(&self) -> FxMeters {
        let sides = self.channels;
        let peaks = |cells: &[AtomicU32; MAX_BUS_CHANNELS]| -> Vec<f32> {
            cells[..sides]
                .iter()
                .map(|cell| gain_to_db(take(cell)))
                .collect()
        };
        let values = (self.values.iter().zip(self.meters))
            .filter_map(|(cell, desc)| {
                let bits = match desc.read {
                    MeterRead::Max => cell.swap(0, Relaxed),
                    MeterRead::Last => cell.load(Relaxed),
                };
                (bits != 0).then(|| FxMeter {
                    id: desc.id.0,
                    value: unordered(bits),
                })
            })
            .collect();
        FxMeters {
            fx: self.id,
            input: peaks(&self.peaks[0]),
            output: peaks(&self.peaks[1]),
            values,
            plugin: None,
        }
    }

    fn new(fx: MeteredFx) -> Self {
        let meters = if fx.kernel { fx.kind.meters() } else { &[] };
        Self {
            id: fx.id,
            channels: fx.channels.clamp(1, MAX_BUS_CHANNELS),
            meters,
            reduction: AtomicU32::new(0),
            reports_reduction: fx.kind.reports_gain_reduction(),
            detail: AtomicBool::new(false),
            peaks: Default::default(),
            values: meters.iter().map(|_| AtomicU32::new(0)).collect(),
        }
    }

    /// Turns the detail meters on or off. A change clears the cells, so
    /// the first frame holds only new values.
    fn set_detail(&self, on: bool) {
        if self.detail.swap(on, Relaxed) != on {
            for cell in self.peaks.iter().flatten().chain(&self.values[..]) {
                cell.store(0, Relaxed);
            }
        }
    }
}

/// One FX instance of a strip, for [`Meters::new`].
#[derive(Clone, Copy, Debug)]
pub struct MeteredFx {
    /// The instance.
    pub id: FxId,
    /// Its kind.
    pub kind: FxKind,
    /// The channel count of its strip: its input and output meters have
    /// one peak per channel.
    pub channels: usize,
    /// True if a kernel runs it, so it has kernel meter values.
    pub kernel: bool,
}

/// The meter cells of every strip of a plan, the cue buses and the outputs.
#[derive(Debug, Default)]
pub struct Meters {
    strips: Box<[StripCells]>,
    index: HashMap<StripRef, usize>,
    /// The strip index and insert position of each FX instance.
    fx: HashMap<FxId, (usize, usize)>,
    /// Linear peaks of Cue A and Cue B after the cue level, per side.
    cue: [[AtomicU32; 2]; 2],
    /// Linear peaks per I/O output channel.
    outputs: Box<[AtomicU32]>,
    /// True while a client asks for the output meters.
    outputs_on: AtomicBool,
}

impl Meters {
    /// Makes zeroed cells: one entry per strip (its channel count, the FX
    /// instances of the strip in insert order, and true for a member of an
    /// automix group that runs), and `outputs` output cells. The position in
    /// `strips` is the strip index for [`Meters::peak`] and [`Meters::fx`].
    /// Control thread; allocates.
    pub fn new(
        strips: impl IntoIterator<Item = (StripRef, usize, Vec<MeteredFx>, bool)>,
        outputs: usize,
    ) -> Self {
        let strips: Box<[StripCells]> = strips
            .into_iter()
            .map(|(strip, channels, fx, automix)| StripCells {
                strip,
                channels: channels.clamp(1, MAX_BUS_CHANNELS),
                taps: Default::default(),
                fx: fx.into_iter().map(FxCells::new).collect(),
                automix: automix.then(|| (AtomicU32::new(0), AtomicBool::new(false))),
            })
            .collect();
        let index = strips
            .iter()
            .enumerate()
            .map(|(i, cells)| (cells.strip, i))
            .collect();
        let fx = (strips.iter().enumerate())
            .flat_map(|(strip, cells)| {
                (cells.fx.iter().enumerate()).map(move |(position, fx)| (fx.id, (strip, position)))
            })
            .collect();
        Self {
            strips,
            index,
            fx,
            cue: Default::default(),
            outputs: (0..outputs).map(|_| AtomicU32::new(0)).collect(),
            outputs_on: AtomicBool::new(false),
        }
    }

    /// The strip index of `strip`, if the plan meters it.
    pub fn index(&self, strip: StripRef) -> Option<usize> {
        self.index.get(&strip).copied()
    }

    /// Adds linear peaks (in channel order) at one tap of the strip at
    /// `strip`. A DSP task calls it once per block per tap, with the result
    /// of `PeakMeter::read_channels_and_reset`. No allocation. An index out
    /// of range or a NaN is ignored.
    pub fn peak(&self, strip: usize, tap: MeterTap, peaks: [f32; MAX_BUS_CHANNELS]) {
        if let Some(cells) = self.strips.get(strip) {
            for (cell, peak) in cells.taps[tap as usize].iter().zip(peaks) {
                accumulate(cell, peak);
            }
        }
    }

    /// Adds the automix gain reduction (positive dB) of one block of the
    /// strip at `strip`, and whether it was open. Ignored for a strip that
    /// is no member. No allocation.
    pub fn automix(&self, strip: usize, db: f32, open: bool) {
        if let Some((reduction, opened)) = self
            .strips
            .get(strip)
            .and_then(|cells| cells.automix.as_ref())
        {
            accumulate(reduction, db);
            if open {
                opened.store(true, Relaxed);
            }
        }
    }

    /// The cells of the `position`-th FX instance of the strip at `strip`.
    pub fn fx(&self, strip: usize, position: usize) -> Option<&FxCells> {
        self.strips.get(strip)?.fx.get(position)
    }

    /// Adds the linear peaks of the cue bus `cue` after the cue level. Its
    /// cue task calls it once per block. No allocation.
    pub fn cue(&self, cue: CueId, peaks: [f32; MAX_BUS_CHANNELS]) {
        for (cell, peak) in self.cue[cue.index()].iter().zip(peaks) {
            accumulate(cell, peak);
        }
    }

    /// True while a client asks for the output meters. One relaxed load.
    pub fn outputs_on(&self) -> bool {
        self.outputs_on.load(Relaxed)
    }

    /// Adds the linear peak of each I/O output channel, in channel order.
    /// The lead calls it once per block. No allocation.
    pub fn outputs(&self, peaks: impl IntoIterator<Item = f32>) {
        for (cell, peak) in self.outputs.iter().zip(peaks) {
            accumulate(cell, peak);
        }
    }

    /// Turns the detail meters on for the FX instances in `fx` and off for
    /// the others, and the output meters on or off. Control thread; no
    /// allocation.
    pub fn request(&self, fx: &[FxId], outputs: bool) {
        for cells in self.strips.iter().flat_map(|strip| &strip.fx) {
            cells.set_detail(fx.contains(&cells.id));
        }
        if self.outputs_on.swap(outputs, Relaxed) != outputs {
            for cell in &self.outputs {
                cell.store(0, Relaxed);
            }
        }
    }

    /// Reads and resets every strip, including strips without subscribers.
    /// Control thread; allocates. Filter the returned frame per client.
    pub fn read_all(&self) -> Vec<StripMeters> {
        let strips: Vec<_> = self.strips.iter().map(|cells| cells.strip).collect();
        self.read(&strips)
    }

    /// Reads and resets the cells of `strips`, in that order, as protocol
    /// meters (dBFS peaks). Skips a strip that the plan does not meter. The
    /// gain reduction lists only the FX instances whose kind reports it, so
    /// not a plug-in. Control thread only, so that no peak is lost;
    /// allocates.
    pub fn read(&self, strips: &[StripRef]) -> Vec<StripMeters> {
        strips
            .iter()
            .filter_map(|strip| self.strips.get(self.index(*strip)?))
            .map(|cells| {
                let sides = cells.channels;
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
                    reduction: (cells.fx.iter())
                        .filter(|fx| fx.reports_reduction)
                        .map(|fx| FxReduction {
                            fx: fx.id,
                            db: take(&fx.reduction),
                        })
                        .collect(),
                    automix: cells.automix.as_ref().map(|(reduction, _)| take(reduction)),
                    automix_open: (cells.automix.as_ref())
                        .is_some_and(|(_, opened)| opened.swap(false, Relaxed)),
                }
            })
            .collect()
    }

    /// Reads and resets the detail meters of the FX instances in `fx` that
    /// the plan runs, in that order. Control thread; allocates.
    pub fn read_fx(&self, fx: &[FxId]) -> Vec<FxMeters> {
        fx.iter()
            .filter_map(|id| {
                let &(strip, position) = self.fx.get(id)?;
                self.fx(strip, position)
            })
            .map(FxCells::read)
            .collect()
    }

    /// Reads and resets the peaks of each cue bus, in dBFS, left and right,
    /// Cue A first. Control thread; allocates.
    pub fn read_cue(&self) -> [Vec<f32>; 2] {
        self.cue
            .each_ref()
            .map(|cue| cue.iter().map(|cell| gain_to_db(take(cell))).collect())
    }

    /// Reads and resets the output peaks, in dBFS, in channel order.
    /// Control thread; allocates.
    pub fn read_outputs(&self) -> Vec<f32> {
        (self.outputs.iter())
            .map(|cell| gain_to_db(take(cell)))
            .collect()
    }
}

/// Max-accumulates a non-negative value. Negative values and NaN are
/// ignored, so the bit order stays the number order.
fn accumulate(cell: &AtomicU32, value: f32) {
    if value > 0.0 {
        raise(cell, value.to_bits());
    }
}

/// `fetch_max` that first reads the cell: most blocks do not raise a peak,
/// and a plain load costs much less than the read-modify-write. A reset by
/// the control thread between the load and a skip leaves the value in the
/// period that the reset read, which holds a value at least as large.
fn raise(cell: &AtomicU32, bits: u32) {
    if bits > cell.load(Relaxed) {
        cell.fetch_max(bits, Relaxed);
    }
}

/// Reads a cell and resets it to zero.
fn take(cell: &AtomicU32) -> f32 {
    f32::from_bits(cell.swap(0, Relaxed))
}

const SIGN: u32 = 1 << 31;

/// Maps a value that is not NaN to bits whose unsigned order is the number
/// order, all above 0. So `fetch_max` on them is a maximum, and 0 means
/// "no value".
fn ordered(value: f32) -> u32 {
    let bits = value.to_bits();
    if bits & SIGN == 0 { bits | SIGN } else { !bits }
}

/// The value of [`ordered`] bits.
fn unordered(bits: u32) -> f32 {
    f32::from_bits(if bits & SIGN == 0 {
        !bits
    } else {
        bits & !SIGN
    })
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "these tests check exact values")]
mod tests {
    use lambda_model::ChannelId;

    use super::*;

    /// Peaks in channel order, padded with zeros.
    fn wide(peaks: &[f32]) -> [f32; MAX_BUS_CHANNELS] {
        let mut out = [0.0; MAX_BUS_CHANNELS];
        out[..peaks.len()].copy_from_slice(peaks);
        out
    }

    /// A 7.1.4 bus meters one peak per channel at each tap.
    #[test]
    fn a_surround_bus_meters_every_channel() {
        let strip = StripRef::Bus(lambda_model::BusId::generate());
        let meters = Meters::new([(strip, 12, Vec::new(), false)], 0);
        let index = meters.index(strip).expect("metered");
        let peaks: Vec<f32> = (1..=12)
            .map(|k| 1.0 / f32::from(u8::try_from(k).unwrap()))
            .collect();
        meters.peak(index, MeterTap::PreFader, wide(&peaks));
        let read = meters.read(&[strip]);
        assert_eq!(read[0].pre_fader.len(), 12);
        assert_eq!(read[0].pre_fader[11], gain_to_db(peaks[11]));
    }

    /// A read gives the largest value since the last read, then resets.
    /// The gain reduction lists only the instances whose kind reports it:
    /// not an EQ, not a plug-in.
    #[test]
    fn read_returns_the_peak_and_resets() {
        let strip = StripRef::Channel(ChannelId::generate());
        let fx = FxId::generate();
        let inserts = [
            (FxId::generate(), FxKind::Eq4, true),
            (fx, FxKind::Compressor, true),
            (FxId::generate(), FxKind::Plugin, false),
        ];
        let meters = Meters::new(
            [(
                strip,
                1,
                (inserts.iter())
                    .map(|&(id, kind, kernel)| MeteredFx {
                        id,
                        kind,
                        channels: 1,
                        kernel,
                    })
                    .collect(),
                false,
            )],
            0,
        );
        let index = meters.index(strip).expect("metered");
        meters.peak(index, MeterTap::PostFader, wide(&[0.25, 0.0]));
        meters.peak(index, MeterTap::PostFader, wide(&[0.5, 0.0]));
        meters.peak(index, MeterTap::PostFader, wide(&[0.125, f32::NAN]));
        meters.fx(index, 1).expect("the FX").reduction(6.0);

        let first = meters.read(&[strip]);
        assert_eq!(first[0].post_fader, [gain_to_db(0.5)]);
        assert_eq!(first[0].input, [f32::NEG_INFINITY]);
        assert_eq!(first[0].reduction, [FxReduction { fx, db: 6.0 }]);

        let second = meters.read(&[strip]);
        assert_eq!(second[0].post_fader, [f32::NEG_INFINITY]);
        assert_eq!(second[0].reduction, [FxReduction { fx, db: 0.0 }]);
    }

    /// Signed kernel values combine by their read mode: `Max` keeps the
    /// largest (also of negative values) and resets, `Last` keeps the
    /// latest and stays. A value with no block since the last read is left
    /// out.
    #[test]
    fn kernel_values_combine_by_read_mode() {
        for value in [-400.0, -1.5, -0.0, 0.0, 3.25, f32::NEG_INFINITY] {
            assert_eq!(unordered(ordered(value)).to_bits(), value.to_bits());
        }
        assert!(ordered(-2.0) < ordered(-1.0) && ordered(-1.0) < ordered(1.0));
        let strip = StripRef::Channel(ChannelId::generate());
        let gate = FxId::generate();
        let meters = Meters::new(
            [(
                strip,
                1,
                vec![MeteredFx {
                    id: gate,
                    kind: FxKind::Gate,
                    channels: 1,
                    kernel: true,
                }],
                false,
            )],
            0,
        );
        meters.request(&[gate], false);
        let cells = meters.fx(0, 0).expect("the gate");
        assert!(cells.detail());
        cells.values(&[-30.0, 1.0]);
        cells.values(&[-50.0, 0.0]);
        cells.peaks(wide(&[0.5, 0.0]), wide(&[0.25, 0.0]));
        let read = meters.read_fx(&[gate]);
        assert_eq!(read[0].input, [gain_to_db(0.5)]);
        assert_eq!(read[0].output, [gain_to_db(0.25)]);
        assert_eq!(
            read[0].values,
            [
                FxMeter {
                    id: 1,
                    value: -30.0
                },
                FxMeter { id: 2, value: 0.0 }
            ]
        );
        let again = meters.read_fx(&[gate]);
        assert_eq!(again[0].values, [FxMeter { id: 2, value: 0.0 }]);
        meters.request(&[], false);
        assert!(!meters.fx(0, 0).expect("the gate").detail());
    }
}
