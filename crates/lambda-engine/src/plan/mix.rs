//! The sends of the strips into a bus as one matrix: the tap history of a
//! strip, and the settled sources that a bus adds many at a time. Every
//! constructor allocates (control thread); every other function is
//! real-time safe.

use std::mem;

use lambda_dsp::base::{sum_folded, sum_mono, sum_panned};
use lambda_dsp::flush_subnormal;

use super::Planar;
use super::state::Taps;

/// The taps of a strip for this block and for the blocks before it: enough
/// for the longest compensation delay of the strip's sends. So a delayed
/// send reads the tap where the strip wrote it, and keeps no copy.
#[derive(Debug)]
pub(super) struct TapHistory {
    blocks: Box<[Taps]>,
    /// The index of this block's taps in `blocks`.
    now: usize,
    /// True if every block has a pre-insert tap.
    pre_insert: bool,
}

/// A tap that a send reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SendTap {
    /// Before the inserts, then the strip's mute.
    PreInsert,
    /// After the inserts, then the strip's mute.
    PreFader,
    /// After mute and fader, before pan.
    PostFader,
    /// After pan.
    Panned,
}

impl SendTap {
    /// The signal of this tap. A strip without a pre-insert or a panned
    /// tap gives the tap after it.
    pub(super) fn signal(self, taps: &Taps) -> &Planar {
        match self {
            Self::PreInsert => taps.pre_insert.as_ref().unwrap_or(&taps.pre),
            Self::PreFader => &taps.pre,
            Self::PostFader => &taps.post,
            Self::Panned => &taps.panned,
        }
    }

    pub(super) fn before_mute(self) -> bool {
        matches!(self, Self::PreInsert | Self::PreFader)
    }

    /// True if the send reads the samples of the tap as they are: the mute
    /// is settled at unity, and no sample needs a flush.
    fn is_plain(self, taps: &Taps) -> bool {
        !self.before_mute() || (taps.mute.is_unity() && taps.flushed)
    }
}

impl TapHistory {
    /// The history of `taps()` for delays of up to `delay` frames, silent.
    pub(super) fn new(frames: usize, delay: usize, taps: impl FnMut() -> Taps) -> Self {
        let blocks: Box<[Taps]> = std::iter::repeat_with(taps)
            .take(1 + delay.div_ceil(frames))
            .collect();
        Self {
            now: 0,
            pre_insert: blocks.iter().all(|taps| taps.pre_insert.is_some()),
            blocks,
        }
    }

    /// Starts a block: the taps to write, which hold the oldest block.
    pub(super) fn advance(&mut self) -> &mut Taps {
        self.now += 1;
        if self.now == self.blocks.len() {
            self.now = 0;
        }
        self.now_mut()
    }

    /// The taps of this block.
    pub(super) fn now(&self) -> &Taps {
        &self.blocks[self.now]
    }

    /// The taps of this block, for change.
    pub(super) fn now_mut(&mut self) -> &mut Taps {
        &mut self.blocks[self.now]
    }

    /// The taps of `ago` blocks before this one. The history goes back that
    /// far.
    fn ago(&self, ago: usize) -> &Taps {
        &self.blocks[self.index(ago)]
    }

    fn index(&self, ago: usize) -> usize {
        if self.now >= ago {
            self.now - ago
        } else {
            self.now + self.blocks.len() - ago
        }
    }

    /// Takes the history of `old`, the same strip in the plan before, as far
    /// back as both go. No allocation. Without a send in both plans, no
    /// source carries and there is nothing to take.
    pub(super) fn take_over(&mut self, old: &mut Self) {
        if !(self.now().mute.is_kept() && old.now().mute.is_kept()) {
            return;
        }
        if self.blocks.len() == old.blocks.len() && (old.pre_insert || !self.pre_insert) {
            mem::swap(self, old);
            return;
        }
        for ago in 0..self.blocks.len().min(old.blocks.len()) {
            let (to, from) = (self.index(ago), old.index(ago));
            let (to, from) = (&mut self.blocks[to], &mut old.blocks[from]);
            mem::swap(to, from);
            // A pre-insert tap that only the new plan keeps starts silent.
            if to.pre_insert.is_none() {
                mem::swap(&mut to.pre_insert, &mut from.pre_insert);
            }
        }
        self.pre_insert = (self.blocks.iter()).all(|taps| taps.pre_insert.is_some());
    }

    /// Writes channel `side` of `tap` into `out` from frame `at` of this
    /// block on, `delay` frames late, as a compensation delay gives it:
    /// after the strip's mute for a tap before it, and flushed.
    pub(super) fn read(&self, tap: SendTap, side: usize, delay: usize, at: usize, out: &mut [f32]) {
        let start = At::new(delay, at, self.now().pre.frames());
        self.read_at(tap, side, start, out);
    }

    fn read_at(&self, tap: SendTap, side: usize, at: At, mut out: &mut [f32]) {
        let At { mut ago, mut start } = at;
        while !out.is_empty() {
            let taps = self.ago(ago);
            let source = &tap.signal(taps).channel(side)[start..];
            let count = out.len().min(source.len());
            let (now, later) = mem::take(&mut out).split_at_mut(count);
            now.copy_from_slice(&source[..count]);
            if !tap.is_plain(taps) {
                taps.mute.apply(start, now);
                for sample in now {
                    *sample = flush_subnormal(*sample);
                }
            }
            out = later;
            start = 0;
            ago = ago.saturating_sub(1);
        }
    }

    /// The channel count of `tap`.
    pub(super) fn channels(&self, tap: SendTap) -> usize {
        tap.signal(self.now()).channels()
    }
}

/// A frame of a tap history: `start` in the block `ago` blocks before this
/// one.
#[derive(Clone, Copy, Debug)]
struct At {
    ago: usize,
    start: usize,
}

impl At {
    /// The frame `delay` frames before frame `at` of a block of `frames`.
    fn new(delay: usize, at: usize, frames: usize) -> Self {
        let back = delay.saturating_sub(at);
        let ago = back.div_ceil(frames);
        Self {
            ago,
            start: ago * frames + at.saturating_sub(delay) - back,
        }
    }
}

/// A tap that a source in motion reads in place.
#[derive(Clone, Copy, Debug)]
pub(super) struct InPlace {
    tap: SendTap,
    /// The block of the tap, in blocks before this one.
    ago: usize,
}

impl InPlace {
    /// `tap` as it was `delay` frames before, if one block of `from` holds
    /// those samples as the source reads them.
    pub(super) fn new(from: &TapHistory, tap: SendTap, delay: usize) -> Option<Self> {
        let At { ago, start } = At::new(delay, 0, from.now().pre.frames());
        (start == 0 && tap.is_plain(from.ago(ago))).then_some(Self { tap, ago })
    }

    /// The samples.
    pub(super) fn signal(self, from: &TapHistory) -> &Planar {
        self.tap.signal(from.ago(self.ago))
    }
}

/// The place of a strip's taps: the strips that one task writes share a
/// bank, so that a bus borrows their taps at once.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TapPlace {
    pub(super) bank: usize,
    pub(super) index: usize,
}

/// A source whose route, delay and gains are settled: it adds the same
/// samples of its tap at the same gains on every block, until something
/// sets a value of it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Lane {
    pub(super) from: TapPlace,
    tap: SendTap,
    at: At,
    /// True if the tap has two channels.
    stereo: bool,
    gain: f32,
    /// The pan or balance gains into a stereo bus.
    pan: [f32; 2],
}

/// A settled source, for its [`Lane`].
#[derive(Clone, Copy, Debug)]
pub(super) struct Settled {
    pub(super) tap: SendTap,
    /// True if the tap has two channels.
    pub(super) stereo: bool,
    /// The compensation delay, in frames.
    pub(super) delay: usize,
    pub(super) gain: f32,
    pub(super) pan: [f32; 2],
}

impl Lane {
    pub(super) fn new(from: TapPlace, source: Settled, frames: usize) -> Self {
        Self {
            from,
            tap: source.tap,
            at: At::new(source.delay, 0, frames),
            stereo: source.stereo,
            gain: source.gain,
            pan: source.pan,
        }
    }

    /// True if one rule adds this source and `other` to a bus, so that one
    /// pass can add both.
    pub(super) fn joins(&self, other: &Self) -> bool {
        self.stereo == other.stereo
    }

    /// True if the source reads its samples in the taps `from` of its strip.
    fn reads_in_place(&self, from: &TapHistory) -> bool {
        self.at.start == 0 && self.tap.is_plain(from.ago(self.at.ago))
    }

    /// The index of the right channel: a mono tap gives its one channel for
    /// both sides.
    fn right(&self) -> usize {
        usize::from(self.stereo)
    }
}

/// The most sources that one pass over a bus adds.
pub(super) const PASS: usize = 8;

/// The channels of the work buffer of [`add_pass`]: two per source.
pub(super) const COPIES: usize = 2 * PASS;

/// Adds `lanes`, which join ([`Lane::joins`]), to `bus` (mono or stereo) in
/// order, in one pass. `from` holds the taps of the strip of each lane. If
/// a source cannot read its tap in place, the pass goes through `copies`.
pub(super) fn add_pass<const N: usize>(
    from: [&TapHistory; N],
    lanes: &[Lane; N],
    copies: &mut Planar,
    bus: &mut Planar,
) {
    if (from.iter().zip(lanes)).all(|(from, lane)| lane.reads_in_place(from)) {
        let signals: [&Planar; N] = std::array::from_fn(|slot| {
            let lane = &lanes[slot];
            lane.tap.signal(from[slot].ago(lane.at.ago))
        });
        add_signals(lanes, |slot, side| signals[slot].channel(side), bus);
        return;
    }
    for (slot, (from, lane)) in from.iter().zip(lanes).enumerate() {
        for side in 0..=lane.right() {
            let copy = copies.channel_mut(2 * slot + side);
            from.read_at(lane.tap, side, lane.at, copy);
        }
    }
    add_signals(lanes, |slot, side| copies.channel(2 * slot + side), bus);
}

/// Adds the sources of `lanes` to `bus`. `channel` gives a channel of the
/// source at an index of `lanes`.
#[inline]
fn add_signals<'a, const N: usize>(
    lanes: &[Lane; N],
    channel: impl Fn(usize, usize) -> &'a [f32],
    bus: &mut Planar,
) {
    let sides = |side: usize| {
        std::array::from_fn::<_, N, _>(|slot| [channel(slot, side.min(lanes[slot].right()))])
    };
    if bus.channels() == 2 {
        for (side, out) in bus.iter_mut().enumerate() {
            let gains = lanes.each_ref().map(|lane| [lane.gain, lane.pan[side]]);
            sum_panned(sides(side), gains, out);
        }
        return;
    }
    let gains = lanes.each_ref().map(|lane| lane.gain);
    for out in bus.iter_mut() {
        if lanes.iter().any(|lane| lane.stereo) {
            let both = std::array::from_fn(|slot| [channel(slot, 0), channel(slot, 1)]);
            sum_folded(both, gains, out);
        } else {
            sum_mono(sides(0), gains, out);
        }
    }
}
