//! The real-time side of the recorder and the player: the engine's virtual
//! devices in the DSP lead ([`VirtualIo`]).
//!
//! Each block the player copies one block of the file from its ring into
//! the virtual inputs, and the recorder copies the virtual outputs into
//! its ring. A disk thread empties or fills each ring. The control thread
//! sends a take (a recording) or a feed (a file from a position) through a
//! ring, and the real-time side gives it back through another ring when it ends,
//! so the real-time side never frees memory. A full recorder ring drops the
//! block and counts its frames; an empty player ring plays silence and
//! counts an underrun. Nothing waits.

use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize};
use std::sync::{Arc, Weak};

use lambda_engine::runtime::VirtualIo;
use rtrb::{Consumer, Producer, PushError, RingBuffer};

use super::{PLAYER_TRACKS, RECORDER_TRACKS};

/// Takes or feeds that may wait in a hand-off ring.
const HAND_OFF: usize = 4;

/// The player's fade at a pause, a play and a locate: 5 ms, as the
/// engine's switches.
const FADE_SECONDS: f32 = 0.005;

/// A next pass that waits for the end of the feed ([`FeedStats::pass`]).
pub(super) const PASS_WAITING: u8 = 0;
/// The real-time side started the next pass.
pub(super) const PASS_STARTED: u8 = 1;
/// The control thread withdrew the next pass before it started.
pub(super) const PASS_WITHDRAWN: u8 = 2;

/// Peaks of tracks as `f32` bits: the bits of non-negative floats order
/// as the values, so `fetch_max` keeps the largest.
pub(super) fn peaks(tracks: usize) -> Box<[AtomicU32]> {
    (0..tracks).map(|_| AtomicU32::new(0)).collect()
}

/// Takes the peaks since the last call, linear.
pub(super) fn take_peaks(peaks: &[AtomicU32]) -> Vec<f32> {
    peaks
        .iter()
        .map(|peak| f32::from_bits(peak.swap(0, Relaxed)))
        .collect()
}

/// The larger of `peak` and the level of `sample`; a NaN has none.
fn louder(peak: f32, sample: f32) -> f32 {
    let level = sample.abs();
    if level > peak { level } else { peak }
}

/// The peak of `samples`, linear: a peak in each of 8 lanes, so that the
/// compiler can vectorise it.
fn peak_of(samples: &[f32]) -> f32 {
    let (blocks, rest) = samples.as_chunks::<8>();
    let mut lanes = [0.0; 8];
    for block in blocks {
        for (lane, sample) in lanes.iter_mut().zip(block) {
            *lane = louder(*lane, *sample);
        }
    }
    lanes
        .iter()
        .chain(rest)
        .fold(0.0, |peak, s| louder(peak, *s))
}

/// The counters of a recording, shared by the real-time side, its writer and
/// the control thread.
#[derive(Debug)]
pub(super) struct TakeStats {
    /// Set by the control thread or the writer: the real-time side stops.
    pub stop: AtomicBool,
    /// Frames that went into the ring.
    pub frames: AtomicU64,
    /// Frames that the full ring dropped.
    pub dropped: AtomicU64,
    /// The peak of each track, as [`peaks`].
    pub peaks: Box<[AtomicU32]>,
}

impl TakeStats {
    pub(super) fn new(tracks: usize) -> Self {
        Self {
            stop: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            peaks: peaks(tracks),
        }
    }
}

/// A recording: the ring to its writer, interleaved frames of `tracks`.
pub(super) struct Take {
    pub ring: Producer<f32>,
    pub tracks: usize,
    pub stats: Arc<TakeStats>,
}

/// The state of a feed, shared by the real-time side, its reader and the control
/// thread.
#[derive(Debug)]
pub(super) struct FeedStats {
    /// Set by the control thread: the real-time side fades the feed out and
    /// gives it back.
    pub stop: AtomicBool,
    /// True while it plays. The real-time side clears it at the end of the file.
    pub playing: AtomicBool,
    /// Set by the reader: the ring holds enough to start.
    pub ready: AtomicBool,
    /// Set by the reader: nothing more comes.
    pub eof: AtomicBool,
    /// Set by the real-time side: it played the last frame.
    pub ended: AtomicBool,
    /// Where a loop's next pass stands between the two threads:
    /// [`PASS_WAITING`], then [`PASS_STARTED`] by the real-time side or
    /// [`PASS_WITHDRAWN`] by the control thread, whichever comes first. The
    /// one change from waiting decides: a withdraw after the start fails, and
    /// the control thread adopts the pass instead.
    pub pass: AtomicU8,
    /// Frames that the real-time side took from the ring.
    pub played: AtomicU64,
    /// Blocks that found too little in the ring and played silence.
    pub underruns: AtomicU64,
    /// The peak of each track, as [`peaks`].
    pub peaks: Box<[AtomicU32]>,
}

impl FeedStats {
    pub(super) fn new(tracks: usize, playing: bool) -> Self {
        Self {
            stop: AtomicBool::new(false),
            playing: AtomicBool::new(playing),
            ready: AtomicBool::new(false),
            eof: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            pass: AtomicU8::new(PASS_WAITING),
            played: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            peaks: peaks(tracks),
        }
    }
}

/// A file from a position: the ring from its reader, interleaved frames
/// of `tracks`.
pub(super) struct Feed {
    pub ring: Consumer<f32>,
    pub tracks: usize,
    pub stats: Arc<FeedStats>,
}

/// The control thread's end of one [`Virtual`].
pub(super) struct Links {
    pub takes: Producer<Take>,
    pub feeds: Producer<Feed>,
    /// A loop's next pass, ready: it follows on at the end of the feed.
    pub follows: Producer<Feed>,
    pub ended_takes: Consumer<Take>,
    pub ended_feeds: Consumer<Feed>,
    /// Lives as long as the real-time side.
    alive: Weak<()>,
}

impl Links {
    /// True while the real-time side exists: the session that has it runs.
    pub(super) fn attached(&self) -> bool {
        self.alive.strong_count() > 0
    }

    /// Frees the takes and feeds that ended. Control thread.
    pub(super) fn collect(&mut self) {
        while self.ended_takes.pop().is_ok() {}
        while self.ended_feeds.pop().is_ok() {}
    }
}

/// The virtual devices in the DSP lead: [`PLAYER_TRACKS`] inputs and
/// [`RECORDER_TRACKS`] outputs. Each block, the lead copies only the
/// player tracks that the feed has and the patch reads, and only the
/// recorder tracks of the take.
pub(super) struct Virtual {
    takes: Consumer<Take>,
    take: Option<Take>,
    ended_takes: Producer<Take>,
    feeds: Consumer<Feed>,
    feed: Option<Feed>,
    follows: Consumer<Feed>,
    /// The loop's next pass: it takes over in the block where the feed
    /// plays its last frame, with no gap.
    follow: Option<Feed>,
    ended_feeds: Producer<Feed>,
    /// The recorder tracks of one block, planar.
    record: Box<[f32]>,
    /// The player tracks of one block, planar.
    play: Box<[f32]>,
    /// One block of a take or a feed, interleaved: a ring moves it whole.
    interleaved: Box<[f32]>,
    frames: usize,
    /// The player tracks that the patch reads, from track 1. The control
    /// thread sets it.
    reads: Arc<AtomicUsize>,
    /// The player tracks in `play` this block.
    playing: usize,
    /// The player's fade gain, 0 to 1, and its step per frame.
    gain: f32,
    step: f32,
    _alive: Arc<()>,
}

impl Virtual {
    /// The virtual devices for blocks of `frames` at `rate` Hz, and the
    /// control thread's end. Control thread; allocates.
    pub(super) fn new(frames: usize, rate: u32, reads: Arc<AtomicUsize>) -> (Self, Links) {
        let (takes_tx, takes) = RingBuffer::new(HAND_OFF);
        let (ended_takes, ended_takes_rx) = RingBuffer::new(HAND_OFF);
        let (feeds_tx, feeds) = RingBuffer::new(HAND_OFF);
        let (follows_tx, follows) = RingBuffer::new(HAND_OFF);
        let (ended_feeds, ended_feeds_rx) = RingBuffer::new(HAND_OFF);
        let alive = Arc::new(());
        let links = Links {
            takes: takes_tx,
            feeds: feeds_tx,
            follows: follows_tx,
            ended_takes: ended_takes_rx,
            ended_feeds: ended_feeds_rx,
            alive: Arc::downgrade(&alive),
        };
        #[allow(clippy::cast_precision_loss, reason = "a sample rate")]
        let step = 1.0 / (rate as f32 * FADE_SECONDS);
        let side = Self {
            takes,
            take: None,
            ended_takes,
            feeds,
            feed: None,
            follows,
            follow: None,
            ended_feeds,
            record: vec![0.0; usize::from(RECORDER_TRACKS) * frames].into(),
            play: vec![0.0; usize::from(PLAYER_TRACKS) * frames].into(),
            interleaved: vec![0.0; usize::from(PLAYER_TRACKS.max(RECORDER_TRACKS)) * frames].into(),
            frames,
            reads,
            playing: 0,
            gain: 0.0,
            step,
            _alive: alive,
        };
        (side, links)
    }

    /// Gives a feed back to the control thread. With no room it stays.
    fn end_feed(&mut self) {
        if let Some(feed) = self.feed.take()
            && let Err(PushError::Full(feed)) = self.ended_feeds.push(feed)
        {
            self.feed = Some(feed);
        }
    }

    /// The player's block: the next frames of the feed into `play`, with
    /// the fade, for the tracks that the patch reads; none while paused,
    /// without a feed, or on an underrun. Sets `playing`. In the block where
    /// the feed plays its last frame, a loop's next pass takes over at the
    /// next frame.
    fn fill(&mut self) {
        self.playing = 0;
        if self.follow.is_none() {
            self.follow = self.follows.pop().ok();
        }
        // A next pass that the control thread withdrew goes back.
        if (self.follow.as_ref())
            .is_some_and(|next| next.stats.pass.load(Acquire) == PASS_WITHDRAWN)
            && let Some(next) = self.follow.take()
            && let Err(PushError::Full(next)) = self.ended_feeds.push(next)
        {
            self.follow = Some(next);
        }
        // The feed leaves for a stop or for a new feed, after its fade.
        let leaving = |side: &Self| {
            !side.feeds.is_empty()
                || (side.feed.as_ref()).is_some_and(|feed| feed.stats.stop.load(Acquire))
        };
        if self.gain == 0.0 && leaving(self) {
            self.end_feed();
        }
        if self.feed.is_none() {
            self.feed = self.feeds.pop().ok();
        }
        let leaving = leaving(self);
        let frames = self.frames;
        let Some(feed) = &self.feed else {
            return;
        };
        let stats = &*feed.stats;
        let target = stats.playing.load(Acquire) && !leaving;
        if !target && self.gain == 0.0 {
            return;
        }
        let tracks = feed.tracks;
        if feed.ring.slots() / tracks < frames && !stats.eof.load(Acquire) {
            stats.underruns.fetch_add(1, Relaxed);
            return;
        }
        let shown = tracks.min(self.reads.load(Relaxed));
        self.play[..shown * frames].fill(0.0);
        self.playing = shown;
        let read = self.read(0, target);
        if read == frames {
            return;
        }
        // The feed played its last frame. A loop's next pass goes on in this
        // block when the old feed has room to go back; else the feed ends.
        // The pass starts only if the control thread did not withdraw it
        // first; a withdrawn one goes back at the next block.
        let switch = self.ended_feeds.slots() > 0
            && !leaving
            && (self.follow.as_ref()).is_some_and(|next| {
                (next.stats.pass)
                    .compare_exchange(PASS_WAITING, PASS_STARTED, AcqRel, Acquire)
                    .is_ok()
            });
        if let Some(feed) = &self.feed {
            feed.stats.ended.store(true, Release);
            if !switch {
                feed.stats.playing.store(false, Release);
            }
        }
        if switch && let Some(next) = self.follow.take() {
            if let Some(old) = self.feed.replace(next) {
                let _ = self.ended_feeds.push(old);
            }
            self.read(read, target);
        } else {
            self.gain = 0.0;
        }
    }

    /// Reads the frames of the feed that the ring holds into `play` from
    /// frame `from` to the end of the block, with the fade towards `target`.
    /// Returns the frame after the last one read.
    fn read(&mut self, from: usize, target: bool) -> usize {
        let frames = self.frames;
        let Some(feed) = &mut self.feed else {
            return from;
        };
        let tracks = feed.tracks;
        let count = (feed.ring.slots() / tracks).min(frames - from);
        let block = &mut self.interleaved[..count * tracks];
        if feed.ring.pop_entire_slice(block).is_err() {
            return from;
        }
        let mut peaks = [0.0_f32; PLAYER_TRACKS as usize];
        for samples in block.chunks_exact_mut(tracks) {
            self.gain = if target {
                (self.gain + self.step).min(1.0)
            } else {
                (self.gain - self.step).max(0.0)
            };
            for (sample, peak) in samples.iter_mut().zip(&mut peaks) {
                *sample *= self.gain;
                *peak = louder(*peak, *sample);
            }
        }
        let planes = self.play.chunks_exact_mut(frames).take(self.playing);
        for (track, plane) in planes.enumerate() {
            for (to, samples) in plane[from..].iter_mut().zip(block.chunks_exact(tracks)) {
                *to = samples[track];
            }
        }
        for (peak, value) in feed.stats.peaks.iter().zip(peaks) {
            peak.fetch_max(value.to_bits(), Relaxed);
        }
        feed.stats.played.fetch_add(count as u64, Relaxed);
        from + count
    }

    /// Gives a take that stopped back to the control thread, and takes a
    /// new one. A take with no room to go back stays, stopped.
    fn follow_takes(&mut self) {
        if self
            .take
            .as_ref()
            .is_some_and(|take| take.stats.stop.load(Acquire))
            && let Some(take) = self.take.take()
            && let Err(PushError::Full(take)) = self.ended_takes.push(take)
        {
            self.take = Some(take);
            return;
        }
        if self.take.is_none() {
            self.take = self.takes.pop().ok();
        }
    }

    /// The recorder's block: the recorder tracks of `record` into the
    /// take's ring, or the frames counted as dropped when it is full.
    fn drain(&mut self) {
        let frames = self.frames;
        let Self {
            take,
            record,
            interleaved,
            ..
        } = self;
        let Some(take) = take else {
            return;
        };
        let stats = &*take.stats;
        if stats.stop.load(Acquire) {
            return;
        }
        let tracks = take.tracks;
        let block = &mut interleaved[..frames * tracks];
        let planes = record.chunks_exact(frames).take(tracks);
        for (track, (plane, peak)) in planes.zip(&stats.peaks).enumerate() {
            for (samples, from) in block.chunks_exact_mut(tracks).zip(plane) {
                samples[track] = *from;
            }
            peak.fetch_max(peak_of(plane).to_bits(), Relaxed);
        }
        let count = match take.ring.push_entire_slice(block) {
            Ok(()) => &stats.frames,
            Err(_) => &stats.dropped,
        };
        count.fetch_add(frames as u64, Relaxed);
    }
}

impl VirtualIo for Virtual {
    fn begin(&mut self, frames: usize) -> usize {
        debug_assert_eq!(frames, self.frames, "the block size is fixed");
        self.follow_takes();
        self.fill();
        self.playing
    }

    fn input(&self, channel: usize) -> Option<&[f32]> {
        (channel < self.playing)
            .then(|| &self.play[channel * self.frames..(channel + 1) * self.frames])
    }

    fn output(&mut self, channel: usize) -> Option<&mut [f32]> {
        let frames = self.frames;
        self.record
            .get_mut(channel * frames..(channel + 1) * frames)
    }

    fn outputs(&self) -> usize {
        self.take
            .as_ref()
            .filter(|take| !take.stats.stop.load(Acquire))
            .map_or(0, |take| take.tracks)
    }

    fn end(&mut self) {
        self.drain();
    }
}
