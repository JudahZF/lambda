//! Planar sample buffers.

use std::slice::{ChunksExact, ChunksExactMut};

/// A planar block of samples: `channels` slices of `frames` samples each,
/// in one allocation.
///
/// Make it on the control thread. Reads, writes and [`Planar::fill`] do not
/// allocate, so any thread may use them.
#[derive(Clone, Debug, PartialEq)]
pub struct Planar {
    frames: usize,
    samples: Box<[f32]>,
}

impl Planar {
    /// A silent buffer. Allocates.
    ///
    /// # Panics
    ///
    /// If `frames` is 0.
    pub fn new(channels: usize, frames: usize) -> Self {
        assert!(frames > 0, "a planar buffer has at least one frame");
        Self {
            frames,
            samples: vec![0.0; channels * frames].into_boxed_slice(),
        }
    }

    /// The channel count.
    pub fn channels(&self) -> usize {
        self.samples.len() / self.frames
    }

    /// The frames of each channel.
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// One channel.
    ///
    /// # Panics
    ///
    /// If `index` is not below [`Planar::channels`].
    pub fn channel(&self, index: usize) -> &[f32] {
        &self.samples[index * self.frames..(index + 1) * self.frames]
    }

    /// One channel, for change.
    ///
    /// # Panics
    ///
    /// If `index` is not below [`Planar::channels`].
    pub fn channel_mut(&mut self, index: usize) -> &mut [f32] {
        &mut self.samples[index * self.frames..(index + 1) * self.frames]
    }

    /// Every channel, in order.
    pub fn iter(&self) -> ChunksExact<'_, f32> {
        self.samples.chunks_exact(self.frames)
    }

    /// Every channel, in order, for change. Collect two of them into a
    /// `[&mut [f32]; 2]` to call a stereo kernel without allocation.
    pub fn iter_mut(&mut self) -> ChunksExactMut<'_, f32> {
        self.samples.chunks_exact_mut(self.frames)
    }

    /// Sets every sample to `value`. Use 0.0 for silence.
    pub fn fill(&mut self, value: f32) {
        self.samples.fill(value);
    }
}

impl<'a> IntoIterator for &'a Planar {
    type Item = &'a [f32];
    type IntoIter = ChunksExact<'a, f32>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut Planar {
    type Item = &'a mut [f32];
    type IntoIter = ChunksExactMut<'a, f32>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}
