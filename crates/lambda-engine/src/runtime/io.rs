//! The I/O side: the host's audio callback end of the runtime, and the
//! block slots between it and the lead.

use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};

use atomic_refcell::{AtomicRef, AtomicRefCell, AtomicRefMut};

use super::{RING_BLOCKS, Shared};
use crate::exec::CachePadded;

/// One direction of I/O between the I/O side and the lead: [`RING_BLOCKS`]
/// planar blocks of every channel, allocated at start. Block `n` goes in
/// slot `n % RING_BLOCKS`.
///
/// The block counters in [`Shared`] are the head and tail: the writer
/// fills the slot of block `n` only while fewer than [`RING_BLOCKS`]
/// blocks wait, and publishes `n + 1` after it releases the slot; the
/// reader takes the slot only after it reads that count, and publishes
/// that it took the block after it releases the slot. So the two sides
/// never borrow one slot at once. A borrow that fails anyway (a bug)
/// reads as silence or drops the block; it does not wait or panic.
pub(super) struct BlockSlots {
    channels: usize,
    frames: usize,
    /// Each slot holds `channels` channels of `frames` samples, in order.
    slots: [CachePadded<AtomicRefCell<Box<[f32]>>>; RING_BLOCKS],
}

impl BlockSlots {
    /// Silent slots of `channels` channels of `frames` frames. Allocates.
    pub(super) fn new(channels: usize, frames: usize) -> Self {
        Self {
            channels,
            frames,
            slots: std::array::from_fn(|_| {
                CachePadded(AtomicRefCell::new(vec![0.0; channels * frames].into()))
            }),
        }
    }

    /// The channel count.
    pub(super) fn channels(&self) -> usize {
        self.channels
    }

    /// The frames of each channel. At least 1.
    pub(super) fn frames(&self) -> usize {
        self.frames
    }

    /// The slot of block `block` to write, or `None` if the reader holds it.
    pub(super) fn write(&self, block: u64) -> Option<AtomicRefMut<'_, Box<[f32]>>> {
        self.slot(block).try_borrow_mut().ok()
    }

    /// The slot of block `block` to read, or `None` if the writer holds it.
    pub(super) fn read(&self, block: u64) -> Option<AtomicRef<'_, Box<[f32]>>> {
        self.slot(block).try_borrow().ok()
    }

    fn slot(&self, block: u64) -> &AtomicRefCell<Box<[f32]>> {
        // `RING_BLOCKS` is small, so the remainder fits in `usize`.
        &self.slots[usize::try_from(block % RING_BLOCKS as u64).unwrap_or(0)]
    }
}

/// Per-channel access to a host audio block. Accessors must not allocate or wait.
/// Output channels are numbered `0..output_channels()`; a missing channel is skipped.
/// A host can borrow one output at a time without collecting slice references.
pub trait IoBlock {
    /// The input channel, or `None` if it is missing.
    fn input(&self, channel: usize) -> Option<&[f32]>;
    /// The output channel, or `None` if it is missing.
    fn output(&mut self, channel: usize) -> Option<&mut [f32]>;
    /// The output channel count, including any unpatched channels to silence.
    fn output_channels(&self) -> usize;
}

impl IoBlock for (&[&[f32]], &mut [&mut [f32]]) {
    fn input(&self, channel: usize) -> Option<&[f32]> {
        self.0.get(channel).copied()
    }

    fn output(&mut self, channel: usize) -> Option<&mut [f32]> {
        self.1.get_mut(channel).map(|samples| &mut **samples)
    }

    fn output_channels(&self) -> usize {
        self.1.len()
    }
}

/// The I/O callback's end of the runtime. Move it into the host's audio
/// callback (JACK, AUHAL or the Tunnel network thread).
pub struct IoSide {
    /// The input blocks, to the lead.
    input: Arc<BlockSlots>,
    /// The output blocks, from the lead.
    output: Arc<BlockSlots>,
    shared: Arc<Shared>,
    frames: usize,
    /// Input blocks written. The I/O side owns `Shared::captured`.
    captured: u64,
    /// Output blocks taken. The I/O side owns `Shared::played`.
    played: u64,
    /// False before the first call. At the first call no block N−1 exists,
    /// so silence there is not an underrun.
    started: bool,
}

impl IoSide {
    pub(super) fn new(
        input: Arc<BlockSlots>,
        output: Arc<BlockSlots>,
        shared: Arc<Shared>,
    ) -> Self {
        Self {
            frames: input.frames(),
            input,
            output,
            shared,
            captured: 0,
            played: 0,
            started: false,
        }
    }

    /// The block size, in frames. Every slice that [`IoSide::process`] gets
    /// has this length.
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// The engine input frame of the first sample of the next input block
    /// that the lead gets: frame 0 is the first input frame of the runtime.
    /// A dropped block (an overrun) has no frames. Real-time.
    pub fn next_frame(&self) -> u64 {
        self.captured * self.frames as u64
    }

    /// Runs one I/O block. The host's I/O callback calls it once per block
    /// with an [`IoBlock`] of [`IoSide::frames`] frames per channel.
    ///
    /// It copies `input` (block N) into the input slots, copies block N−1
    /// from the output slots into `output`, and wakes the lead. If block N−1
    /// is not ready, it writes silence and counts an underrun (not on the
    /// first call, when no block N−1 exists). If the output slots hold more
    /// than one block (the lead caught up after an underrun), it drops the
    /// older block, so the latency stays at one block. If the input slots
    /// have no room, it drops the input block and counts an overrun.
    /// Missing or extra channels and wrong slice lengths read as silence and
    /// are ignored. After [`RuntimeLink::stop`](super::RuntimeLink::stop) it
    /// writes silence.
    ///
    /// Returns true if `output` holds a block that the lead rendered. It
    /// returns false when it wrote silence: at the first call, after an
    /// underrun, and after a stop. A host that sends protected flows marks
    /// such a block as not rendered.
    ///
    /// Real-time: no allocation, no lock, no wait. The wake is
    /// `Thread::unpark`.
    pub fn process(&mut self, block: &mut impl IoBlock) -> bool {
        if self.shared.stop.load(Acquire) {
            silence(block, 0);
            return false;
        }
        self.capture(block);
        let rendered = self.play(block);
        if let Some(lead) = self.shared.lead.get() {
            lead.unpark();
        }
        rendered
    }

    /// Runs a block supplied as planar slice references. This adapter uses
    /// the same per-channel path as [`Self::process`] and does not allocate.
    /// Returns what [`Self::process`] returns.
    pub fn process_planar(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) -> bool {
        let mut block = (input, output);
        self.process(&mut block)
    }

    /// Writes one input block into its input slot, or counts an overrun if
    /// the lead has not taken the older blocks.
    fn capture(&mut self, block: &impl IoBlock) {
        let shared = &*self.shared;
        // The lead releases a slot before it publishes `taken`, so fewer
        // than `RING_BLOCKS` waiting blocks means that the slot is free.
        if self.captured - shared.taken.load(Acquire) >= RING_BLOCKS as u64 {
            shared.overruns.fetch_add(1, Relaxed);
            return;
        }
        let frames = self.frames;
        let slot = self.input.write(self.captured);
        debug_assert!(slot.is_some(), "the block counters guarantee a free slot");
        let Some(mut slot) = slot else {
            shared.overruns.fetch_add(1, Relaxed);
            return;
        };
        for (index, channel) in slot.chunks_exact_mut(frames).enumerate() {
            match block.input(index) {
                Some(samples) if samples.len() == frames => channel.copy_from_slice(samples),
                _ => channel.fill(0.0),
            }
        }
        drop(slot);
        self.captured += 1;
        shared.captured.store(self.captured, Release);
    }

    /// Copies the newest whole output block into `output` and drops older
    /// ones, or writes silence and counts an underrun if no block is ready.
    /// Returns true if it copied a block.
    fn play(&mut self, block: &mut impl IoBlock) -> bool {
        let shared = &*self.shared;
        let published = shared.published.load(Acquire);
        let ready = published - self.played;
        let rendered = ready > 0;
        if ready == 0 {
            silence(block, 0);
            if self.started {
                shared.underruns.fetch_add(1, Relaxed);
            }
        } else {
            let frames = self.frames;
            // Only the newest block plays: the older ones are dropped. The
            // block counters guarantee that the lead does not hold its
            // slot; silence if it does.
            let newest = self.output.read(published - 1);
            for index in 0..self.output.channels() {
                let Some(samples) = block.output(index) else {
                    continue;
                };
                match &newest {
                    Some(slot) if samples.len() == frames => {
                        samples.copy_from_slice(&slot[index * frames..(index + 1) * frames]);
                    }
                    _ => samples.fill(0.0),
                }
            }
            drop(newest);
            silence(block, self.output.channels());
            self.played = published;
            shared.played.store(published, Release);
        }
        self.started = true;
        rendered
    }
}

/// Writes silence into every channel.
fn silence(block: &mut impl IoBlock, first: usize) {
    for index in first..block.output_channels() {
        if let Some(channel) = block.output(index) {
            channel.fill(0.0);
        }
    }
}
