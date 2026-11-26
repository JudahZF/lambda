//! The analyser taps of a plan (architecture section 5.2).
//!
//! The control thread asks for a source per slot ([`Analyser::request`]).
//! At each block start the lead latches the requests ([`Analyser::latch`]),
//! so every task of one block sees the same sources and a slot has at most
//! one writer per block. The task that owns a source copies its block into
//! the slot's staging buffer (the mean of the sides of a stereo signal).
//! After the block the lead pushes each staging buffer into the slot's ring
//! ([`Analyser::push`]). The rings live in the lead, so they outlive every
//! plan; a plan swap needs no allocation.
//!
//! With no slot requested, the cost is one relaxed load per task and one on
//! the lead per block.
//!
//! The same pool has [`METER_TAPS`] stereo slots for the metered taps
//! (`spec/dsp/meters.md`), after the spectrum slots: slot
//! `SPECTRUM_TAPS + k` is meter slot k. A meter slot keeps the sides
//! apart, as interleaved (left, right) frames; a mono tap writes its signal
//! on both sides. Each block in a meter ring starts with a header of
//! [`METER_HEADER`] values: the control thread's mark of the request that
//! the lead latched, the width that the task copied (0: no task wrote it)
//! and the frame count. After the push the lead clears its staging buffer,
//! so a slot whose source no task writes (a tap that the plan lacks) pushes
//! silence and keeps its time.

use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicU32, AtomicU64};

use atomic_refcell::AtomicRefCell;
use lambda_protocol::MeterTap;
use rtrb::{Consumer, Producer, RingBuffer};

use lambda_dsp::BusFormat;
use lambda_dsp::surround::fold_frame;

use super::Planar;

/// The most analyser slots: different spectrum taps at a time.
pub const SPECTRUM_TAPS: usize = 4;

/// The most stereo meter slots: metered taps at a time
/// ([`lambda_model::MAX_LOUDNESS_TAPS`]).
pub const METER_TAPS: usize = lambda_model::MAX_LOUDNESS_TAPS;

/// Samples that each meter ring holds: 1 s of stereo frames at 96 kHz,
/// 2 s at 48 kHz. The control thread drains the rings at every tick; a full
/// ring drops a block and counts its frames.
pub const METER_RING: usize = 2 * 96_000;

/// The header of a block in a meter ring: the mark, the width (1 or 2, or
/// 0 for silence that no task wrote) and the frame count, each as the bits
/// of an `f32`. The block's interleaved frames follow.
pub const METER_HEADER: usize = 3;

/// Every slot: the spectrum slots, then the meter slots.
const SLOTS: usize = SPECTRUM_TAPS + METER_TAPS;

/// The source code of a meter slot that reads silence: no task has it.
const SILENT: u32 = u32::MAX;

/// What one analyser slot reads in one plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapSource {
    /// A strip, by strip index, at a meter tap.
    Strip(usize, MeterTap),
    /// The cue bus, after the cue level.
    Cue,
    /// An insert, by the plan's FX index, before it (`false`) or after it
    /// (`true`).
    Fx(usize, bool),
}

/// The bit of an insert's source code: the strip codes stay below it.
const FX_CODE: u32 = 1 << 30;

impl TapSource {
    /// The source as a non-zero cell value. 0 is "no source".
    fn code(self) -> u32 {
        match self {
            Self::Cue => 1,
            Self::Strip(strip, tap) => {
                let strip = u32::try_from(strip).unwrap_or(u32::MAX / 4);
                (2 + strip.saturating_mul(3) + tap as u32).min(FX_CODE - 1)
            }
            Self::Fx(fx, after) => {
                let fx = u32::try_from(fx).unwrap_or(u32::MAX / 4);
                FX_CODE | (fx.saturating_mul(2) + u32::from(after)).min(FX_CODE - 1)
            }
        }
    }
}

/// What one meter slot reads in one plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeterSource {
    /// Nothing: the slot is off.
    Off,
    /// Silence: the slot runs, but the plan does not have its tap.
    Silent,
    /// A strip at a meter tap.
    Tap(TapSource),
}

/// The lead's end of the meter rings: one per meter slot, and the frames
/// that each dropped.
pub struct MeterTx {
    rings: Vec<Producer<f32>>,
    dropped: Arc<[AtomicU64; METER_TAPS]>,
}

/// The control thread's end of the meter rings.
pub struct MeterRx {
    rings: Vec<Consumer<f32>>,
    dropped: Arc<[AtomicU64; METER_TAPS]>,
}

impl MeterRx {
    /// The ring of meter slot `slot`: interleaved (left, right) frames,
    /// oldest first.
    pub fn ring(&mut self, slot: usize) -> Option<&mut Consumer<f32>> {
        self.rings.get_mut(slot)
    }

    /// The frames that meter slot `slot` dropped since the runtime started.
    pub fn dropped(&self, slot: usize) -> u64 {
        self.dropped
            .get(slot)
            .map_or(0, |count| count.load(Relaxed))
    }
}

/// Makes the meter rings. Allocates.
pub fn meter_rings() -> (MeterTx, MeterRx) {
    let dropped = Arc::new(std::array::from_fn(|_| AtomicU64::new(0)));
    let (rings_tx, rings_rx) = (0..METER_TAPS).map(|_| RingBuffer::new(METER_RING)).unzip();
    (
        MeterTx {
            rings: rings_tx,
            dropped: Arc::clone(&dropped),
        },
        MeterRx {
            rings: rings_rx,
            dropped,
        },
    )
}

/// The analyser slots of one plan.
#[derive(Debug)]
pub(super) struct Analyser {
    /// The source of each slot that the control thread asks for.
    requested: [AtomicU32; SLOTS],
    /// Bit `k` is set while slot `k` has a requested source.
    requested_mask: AtomicU32,
    /// The sources that the lead latched for the running block.
    running: [AtomicU32; SLOTS],
    running_mask: AtomicU32,
    /// The mark of each meter slot's request, and the latched mark.
    requested_marks: [AtomicU32; METER_TAPS],
    running_marks: [AtomicU32; METER_TAPS],
    /// One block per slot: mono for a spectrum slot, interleaved stereo for
    /// a meter slot. Only the task that owns the source writes it, during
    /// the block; the lead reads it after.
    staging: [AtomicRefCell<Vec<f32>>; SLOTS],
}

impl Analyser {
    pub(super) fn new(frames: usize) -> Self {
        Self {
            requested: Default::default(),
            requested_mask: AtomicU32::new(0),
            running: Default::default(),
            running_mask: AtomicU32::new(0),
            requested_marks: Default::default(),
            running_marks: Default::default(),
            staging: std::array::from_fn(|slot| {
                if slot < SPECTRUM_TAPS {
                    return AtomicRefCell::new(vec![0.0; frames]);
                }
                let mut staging = vec![0.0; METER_HEADER + 2 * frames];
                staging[2] = f32::from_bits(u32::try_from(frames).unwrap_or(u32::MAX));
                AtomicRefCell::new(staging)
            }),
        }
    }

    /// Asks meter slot `slot` to read `source`, from the next block, and
    /// to write `mark` in the header of each block that it pushes. Control
    /// thread; no allocation.
    pub(super) fn request_meter(&self, slot: usize, source: MeterSource, mark: u32) {
        let Some(marks) = self.requested_marks.get(slot) else {
            return;
        };
        let slot = SPECTRUM_TAPS + slot;
        let code = match source {
            MeterSource::Off => 0,
            MeterSource::Silent => SILENT,
            MeterSource::Tap(tap) => tap.code(),
        };
        self.requested[slot].store(code, Relaxed);
        // After the source: a lead that sees the mark sees the source.
        marks.store(mark, Release);
        let bit = 1 << slot;
        if code == 0 {
            self.requested_mask.fetch_and(!bit, Relaxed);
        } else {
            self.requested_mask.fetch_or(bit, Relaxed);
        }
    }

    /// Asks for `source` in `slot`, or for nothing. The lead uses it from
    /// the next block. Control thread; no allocation.
    pub(super) fn request(&self, slot: usize, source: Option<TapSource>) {
        let Some(cell) = self.requested.get(slot) else {
            return;
        };
        cell.store(source.map_or(0, TapSource::code), Relaxed);
        let bit = 1 << slot;
        if source.is_some() {
            self.requested_mask.fetch_or(bit, Relaxed);
        } else {
            self.requested_mask.fetch_and(!bit, Relaxed);
        }
    }

    /// Latches the requested sources for the next block. `active` is the
    /// result of the last call (on any plan). Returns true if a slot has a
    /// source. The lead calls it between blocks. One relaxed load while no
    /// slot is requested and none was.
    pub(super) fn latch(&self, active: bool) -> bool {
        let mask = self.requested_mask.load(Relaxed);
        if mask != 0 || active {
            // Before the sources: a block never has a newer mark than its
            // source.
            for (running, requested) in self.running_marks.iter().zip(&self.requested_marks) {
                running.store(requested.load(Acquire), Relaxed);
            }
            for (running, requested) in self.running.iter().zip(&self.requested) {
                running.store(requested.load(Relaxed), Relaxed);
            }
            self.running_mask.store(mask, Relaxed);
        }
        mask != 0
    }

    /// The latched slots of this block, as a mask: one relaxed load. A task
    /// loads it once and passes it to [`Analyser::copy`].
    pub(super) fn mask(&self) -> u32 {
        self.running_mask.load(Relaxed)
    }

    /// Copies `signal` (mono, or the mean of a stereo pair) into the
    /// staging buffer of the slot that reads `source`, if one does. A task
    /// calls it at each of its taps with the mask of [`Analyser::mask`]. No
    /// allocation.
    pub(super) fn copy(&self, mask: u32, source: TapSource, signal: &Planar) {
        if mask == 0 {
            return;
        }
        let code = source.code();
        for (slot, running) in self.running.iter().enumerate() {
            if mask & (1 << slot) == 0 || running.load(Relaxed) != code {
                continue;
            }
            let mut staging = self.staging[slot].borrow_mut();
            if let Some(format) =
                BusFormat::from_channels(signal.channels()).filter(|format| format.is_surround())
            {
                // A surround tap is analysed and metered as its fold: a
                // meter slot gets the stereo fold after the block header.
                if slot >= SPECTRUM_TAPS {
                    staging[1] = f32::from_bits(2);
                }
                for frame in 0..signal.frames() {
                    let [left, right] = fold_frame(format, |k| signal.channel(k)[frame]);
                    if slot >= SPECTRUM_TAPS {
                        let at = METER_HEADER + 2 * frame;
                        if let Some(out) = staging.get_mut(at..at + 2) {
                            out[0] = left;
                            out[1] = right;
                        }
                    } else if let Some(out) = staging.get_mut(frame) {
                        *out = 0.5 * (left + right);
                    }
                }
                continue;
            }
            let mut sides = signal.iter();
            if slot >= SPECTRUM_TAPS {
                let left = sides.next();
                if let Some(left) = left {
                    let right = sides.next();
                    staging[1] = f32::from_bits(if right.is_some() { 2 } else { 1 });
                    let right = right.unwrap_or(left);
                    let frames = staging[METER_HEADER..].chunks_exact_mut(2);
                    for ((out, l), r) in frames.zip(left).zip(right) {
                        out[0] = *l;
                        out[1] = *r;
                    }
                }
                continue;
            }
            match (sides.next(), sides.next()) {
                (Some(left), Some(right)) => {
                    for ((out, l), r) in staging.iter_mut().zip(left).zip(right) {
                        *out = 0.5 * (l + r);
                    }
                }
                (Some(mono), None) => {
                    for (out, sample) in staging.iter_mut().zip(mono) {
                        *out = *sample;
                    }
                }
                _ => {}
            }
        }
    }

    /// Pushes the staging buffer of each latched slot into its ring. A full
    /// ring drops the block; a meter ring counts its frames. A meter slot's
    /// staging buffer is cleared after the push. The lead calls it after
    /// the block, only when [`Analyser::latch`] returned true. No
    /// allocation.
    pub(super) fn push(&self, rings: &mut [Producer<f32>], meters: &mut MeterTx) {
        let mask = self.running_mask.load(Relaxed);
        for (slot, ring) in rings.iter_mut().enumerate().take(SPECTRUM_TAPS) {
            if mask & (1 << slot) != 0 {
                let _ = ring.push_entire_slice(&self.staging[slot].borrow());
            }
        }
        for (index, ring) in meters.rings.iter_mut().enumerate() {
            let slot = SPECTRUM_TAPS + index;
            if mask & (1 << slot) == 0 {
                continue;
            }
            let mut staging = self.staging[slot].borrow_mut();
            staging[0] = f32::from_bits(self.running_marks[index].load(Relaxed));
            if ring.push_entire_slice(&staging).is_err() {
                let frames = u64::try_from((staging.len() - METER_HEADER) / 2).unwrap_or(u64::MAX);
                meters.dropped[index].fetch_add(frames, Relaxed);
            }
            staging[1] = 0.0;
            staging[METER_HEADER..].fill(0.0);
        }
    }
}
