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

use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::Relaxed;

use atomic_refcell::AtomicRefCell;
use lambda_protocol::MeterTap;
use rtrb::Producer;

use super::Planar;

/// The most analyser slots: different spectrum taps at a time.
pub const SPECTRUM_TAPS: usize = 4;

/// What one analyser slot reads in one plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapSource {
    /// A strip, by strip index, at a meter tap.
    Strip(usize, MeterTap),
    /// The cue bus, after the cue level.
    Cue,
}

impl TapSource {
    /// The source as a non-zero cell value. 0 is "no source".
    fn code(self) -> u32 {
        match self {
            Self::Cue => 1,
            Self::Strip(strip, tap) => {
                let strip = u32::try_from(strip).unwrap_or(u32::MAX / 4);
                2 + strip.saturating_mul(3) + tap as u32
            }
        }
    }
}

/// The analyser slots of one plan.
#[derive(Debug)]
pub(super) struct Analyser {
    /// The source of each slot that the control thread asks for.
    requested: [AtomicU32; SPECTRUM_TAPS],
    /// Bit `k` is set while slot `k` has a requested source.
    requested_mask: AtomicU32,
    /// The sources that the lead latched for the running block.
    running: [AtomicU32; SPECTRUM_TAPS],
    running_mask: AtomicU32,
    /// One mono block per slot. Only the task that owns the source writes
    /// it, during the block; the lead reads it after.
    staging: [AtomicRefCell<Vec<f32>>; SPECTRUM_TAPS],
}

impl Analyser {
    pub(super) fn new(frames: usize) -> Self {
        Self {
            requested: Default::default(),
            requested_mask: AtomicU32::new(0),
            running: Default::default(),
            running_mask: AtomicU32::new(0),
            staging: std::array::from_fn(|_| AtomicRefCell::new(vec![0.0; frames])),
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
            let mut sides = signal.iter();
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
    /// ring drops the block. The lead calls it after the block, only when
    /// [`Analyser::latch`] returned true. No allocation.
    pub(super) fn push(&self, rings: &mut [Producer<f32>]) {
        let mask = self.running_mask.load(Relaxed);
        for (slot, ring) in rings.iter_mut().enumerate().take(SPECTRUM_TAPS) {
            if mask & (1 << slot) != 0 {
                let _ = ring.push_entire_slice(&self.staging[slot].borrow());
            }
        }
    }
}
