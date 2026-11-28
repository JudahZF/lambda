//! Planar sample buffers.

use std::iter::FusedIterator;
use std::slice::{ChunksExact, ChunksExactMut};

/// The channel alignment, in samples: 16 `f32` are 64 bytes, one cache
/// line and the widest SIMD load.
const ALIGN: usize = 16;

/// A planar block of samples: `channels` slices of `frames` samples each,
/// in one allocation. Each channel starts on a 64-byte boundary: the
/// channels sit `stride` samples apart (`frames` rounded up to 16), after
/// a lead of up to 15 samples. A view of a channel has `frames` samples;
/// the padding is never read or written through one.
///
/// Make it on the control thread. Reads, writes and [`Planar::fill`] do not
/// allocate, so any thread may use them.
#[derive(Debug)]
pub struct Planar {
    channels: usize,
    frames: usize,
    stride: usize,
    /// The index of the first sample of channel 0 in `samples`.
    lead: usize,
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
        let stride = frames.next_multiple_of(ALIGN);
        let extra = if channels == 0 { 0 } else { ALIGN - 1 };
        let samples = vec![0.0; channels * stride + extra].into_boxed_slice();
        // The allocation is at least 4-byte aligned: skip to the next
        // 64-byte boundary.
        let bytes = ALIGN * size_of::<f32>();
        let misaligned = samples.as_ptr().addr() % bytes;
        let lead = if channels == 0 {
            0
        } else {
            (bytes - misaligned) % bytes / size_of::<f32>()
        };
        Self {
            channels,
            frames,
            stride,
            lead,
            samples,
        }
    }

    /// The channel count.
    pub fn channels(&self) -> usize {
        self.channels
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
        assert!(index < self.channels, "channel {index} out of range");
        let start = self.lead + index * self.stride;
        &self.samples[start..start + self.frames]
    }

    /// One channel, for change.
    ///
    /// # Panics
    ///
    /// If `index` is not below [`Planar::channels`].
    pub fn channel_mut(&mut self, index: usize) -> &mut [f32] {
        assert!(index < self.channels, "channel {index} out of range");
        let start = self.lead + index * self.stride;
        &mut self.samples[start..start + self.frames]
    }

    /// Every channel, in order.
    pub fn iter(&self) -> Channels<'_> {
        let body = self.lead..self.lead + self.channels * self.stride;
        Channels {
            chunks: self.samples[body].chunks_exact(self.stride),
            frames: self.frames,
        }
    }

    /// Every channel, in order, for change. Collect two of them into a
    /// `[&mut [f32]; 2]` to call a stereo kernel without allocation.
    pub fn iter_mut(&mut self) -> ChannelsMut<'_> {
        let body = self.lead..self.lead + self.channels * self.stride;
        ChannelsMut {
            chunks: self.samples[body].chunks_exact_mut(self.stride),
            frames: self.frames,
        }
    }

    /// Sets every sample to `value`. Use 0.0 for silence.
    pub fn fill(&mut self, value: f32) {
        self.iter_mut().for_each(|channel| channel.fill(value));
    }
}

impl Clone for Planar {
    /// A new buffer, aligned on its own, with the same samples.
    fn clone(&self) -> Self {
        let mut copy = Self::new(self.channels, self.frames);
        for (to, from) in copy.iter_mut().zip(self) {
            to.copy_from_slice(from);
        }
        copy
    }
}

impl PartialEq for Planar {
    /// Equal channel counts, frames and samples; the padding does not count.
    fn eq(&self, other: &Self) -> bool {
        self.channels == other.channels
            && self.frames == other.frames
            && self.iter().eq(other.iter())
    }
}

/// The channels of a [`Planar`], in order ([`Planar::iter`]).
#[derive(Clone, Debug)]
pub struct Channels<'a> {
    chunks: ChunksExact<'a, f32>,
    frames: usize,
}

impl<'a> Iterator for Channels<'a> {
    type Item = &'a [f32];

    fn next(&mut self) -> Option<Self::Item> {
        Some(&self.chunks.next()?[..self.frames])
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.chunks.size_hint()
    }
}

impl DoubleEndedIterator for Channels<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        Some(&self.chunks.next_back()?[..self.frames])
    }
}

impl ExactSizeIterator for Channels<'_> {}
impl FusedIterator for Channels<'_> {}

/// The channels of a [`Planar`], in order, for change
/// ([`Planar::iter_mut`]).
#[derive(Debug)]
pub struct ChannelsMut<'a> {
    chunks: ChunksExactMut<'a, f32>,
    frames: usize,
}

impl<'a> Iterator for ChannelsMut<'a> {
    type Item = &'a mut [f32];

    fn next(&mut self) -> Option<Self::Item> {
        let frames = self.frames;
        Some(&mut self.chunks.next()?[..frames])
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.chunks.size_hint()
    }
}

impl DoubleEndedIterator for ChannelsMut<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let frames = self.frames;
        Some(&mut self.chunks.next_back()?[..frames])
    }
}

impl ExactSizeIterator for ChannelsMut<'_> {}
impl FusedIterator for ChannelsMut<'_> {}

impl<'a> IntoIterator for &'a Planar {
    type Item = &'a [f32];
    type IntoIter = Channels<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut Planar {
    type Item = &'a mut [f32];
    type IntoIter = ChannelsMut<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each channel starts on a 64-byte boundary and has `frames` samples,
    /// for any frame count; a clone is aligned on its own and equal.
    #[test]
    fn channels_are_aligned_views_of_frames() {
        for frames in [1, 15, 16, 17, 64, 100] {
            let mut planar = Planar::new(3, frames);
            for (k, channel) in planar.iter_mut().enumerate() {
                channel.fill(f32::from(u8::try_from(k).unwrap()));
            }
            let copy = planar.clone();
            assert_eq!(copy, planar);
            for buffer in [&planar, &copy] {
                assert_eq!(buffer.iter().len(), 3);
                for (k, channel) in buffer.iter().enumerate() {
                    assert_eq!(channel.len(), frames);
                    assert_eq!(channel.as_ptr().addr() % 64, 0, "{frames} frames");
                    assert_eq!(channel, buffer.channel(k));
                    assert!(
                        channel
                            .iter()
                            .all(|&x| x.to_bits() == f32::from(u8::try_from(k).unwrap()).to_bits())
                    );
                }
            }
        }
        assert_eq!(Planar::new(0, 4).iter().count(), 0);
    }
}
