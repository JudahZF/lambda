//! The I/O side: the host's audio callback end of the runtime.

use std::iter;
use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};

use rtrb::{Consumer, Producer};

use super::{RING_BLOCKS, Shared};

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
    /// One input ring per input channel.
    input: Vec<Producer<f32>>,
    /// One output ring per output channel.
    output: Vec<Consumer<f32>>,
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
        input: Vec<Producer<f32>>,
        output: Vec<Consumer<f32>>,
        shared: Arc<Shared>,
        frames: usize,
    ) -> Self {
        Self {
            input,
            output,
            shared,
            frames,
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
    /// It copies `input` (block N) into the input rings, copies block N−1
    /// from the output rings into `output`, and wakes the lead. If block N−1
    /// is not ready, it writes silence and counts an underrun (not on the
    /// first call, when no block N−1 exists). If the output rings hold more
    /// than one block (the lead caught up after an underrun), it drops the
    /// older block, so the latency stays at one block. If the input rings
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

    /// Writes one input block into every input ring, or counts an overrun
    /// if the lead has not taken the older blocks.
    fn capture(&mut self, block: &impl IoBlock) {
        let shared = &*self.shared;
        // The lead commits its ring reads before it publishes `taken`, so
        // fewer than `RING_BLOCKS` waiting blocks means room in every ring.
        if self.captured - shared.taken.load(Acquire) >= RING_BLOCKS as u64 {
            shared.overruns.fetch_add(1, Relaxed);
            return;
        }
        for (index, ring) in self.input.iter_mut().enumerate() {
            let written = match block.input(index) {
                Some(samples) if samples.len() == self.frames => ring.push_entire_slice(samples),
                _ => ring.write_chunk_uninit(self.frames).map(|chunk| {
                    chunk.fill_from_iter(iter::repeat(0.0));
                }),
            };
            debug_assert!(written.is_ok(), "the block counters guarantee room");
        }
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
            for (index, ring) in self.output.iter_mut().enumerate() {
                for _ in 1..ready {
                    discard(ring, frames);
                }
                // The block counters guarantee a whole block; silence if not.
                let copied = match block.output(index) {
                    Some(samples) if samples.len() == frames => {
                        ring.pop_entire_slice(samples).is_ok()
                    }
                    _ => false,
                };
                if !copied {
                    if let Some(samples) = block.output(index) {
                        samples.fill(0.0);
                    }
                    discard(ring, frames);
                }
            }
            silence(block, self.output.len());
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

/// Drops `samples` samples from the front of `ring`.
fn discard(ring: &mut Consumer<f32>, samples: usize) {
    if let Ok(chunk) = ring.read_chunk(samples) {
        chunk.commit_all();
    }
}
