//! The recorder and the player (architecture section 8.11): virtual
//! devices in the patch.
//!
//! The engine has [`PLAYER_TRACKS`] virtual inputs and [`RECORDER_TRACKS`]
//! virtual outputs from [`VIRTUAL_BASE`], above the clock's channels. The
//! operator patches a bus, a direct output or a cue to "Rec" outputs and
//! channel sources, tie lines, a cue bus's external input or talkback to
//! "Play" inputs with the normal patch. The recorder writes tracks 1 to N
//! of a take to a WAV file in the `recordings` folder of the data
//! directory; the player plays one WAV or FLAC file of that folder into its
//! tracks, resampled to the engine rate when the file has another rate.
//!
//! [`Recorder`] is the control thread's part: the requests, the state for
//! clients, the names of new files, and the hand-off of takes and feeds to
//! the real-time side ([`rt`]). Disk threads ([`disk`]) write and read the
//! files, list the folder and do the file jobs of transfers; the control
//! thread does no file I/O.

mod disk;
mod rt;
mod source;
mod wav;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use std::{fs, io};

use lambda_engine::plan::{IoChannels, PlanConfig};
use lambda_engine::runtime::VirtualIo;
use lambda_model::{Show, VIRTUAL_BASE};
use lambda_protocol::{
    Chunk, Failure, FileKind, Player, RECORDER_RESERVE_BYTES, RecorderRequest, RecorderState,
    Recording, RecordingFile, RecordingGap, Response, SampleFormat,
};
use rtrb::{PushError, RingBuffer};

use self::disk::{Asker, Event, Job, Reading};
use self::rt::{
    Feed, FeedStats, Links, PASS_STARTED, PASS_WAITING, PASS_WITHDRAWN, Take, TakeStats, Virtual,
    take_peaks,
};
use self::source::Info;
use self::wav::Format;

/// The recorder tracks: engine outputs from [`VIRTUAL_BASE`].
pub const RECORDER_TRACKS: u16 = 64;

/// The player tracks: engine inputs from [`VIRTUAL_BASE`].
pub const PLAYER_TRACKS: u16 = 64;

/// The engine I/O of every session: the clock's channels below
/// [`VIRTUAL_BASE`], then the virtual devices. A clock gives at most
/// `quanta_audio_io::MAX_CHANNELS` channels each way.
pub const ENGINE_IO: IoChannels = IoChannels {
    inputs: VIRTUAL_BASE + PLAYER_TRACKS,
    outputs: VIRTUAL_BASE + RECORDER_TRACKS,
};

const _: () = assert!(quanta_audio_io::MAX_CHANNELS <= VIRTUAL_BASE);

/// Seconds of audio in a recording's ring: the time that the disk may
/// stall before frames drop.
const RECORD_SECONDS: usize = 2;
/// Seconds of audio in a feed's ring.
const PLAY_SECONDS: usize = 1;
/// How often the state goes to clients while a recording or the player
/// runs.
const STATE_INTERVAL: Duration = Duration::from_millis(200);
/// How often the folder and the free space are read while a take runs.
const LISTING_INTERVAL: Duration = Duration::from_secs(2);
/// An upload that gets no part for this long ends, and its part file goes.
const UPLOAD_EXPIRY: Duration = Duration::from_mins(1);
/// The file rates that the player resamples from.
const PLAY_RATES: std::ops::RangeInclusive<u32> = 8_000..=384_000;

/// A take that runs: one file of a recording.
struct Active {
    id: u64,
    /// The file, `<base>.wav` or `<base>-<part>.wav`.
    file: String,
    base: String,
    part: u32,
    tracks: u16,
    format: SampleFormat,
    stats: Arc<TakeStats>,
    /// The operator asked it to stop: a session restart does not resume it.
    stopping: bool,
    /// The frames seen at the last pass, and when they last grew.
    seen: u64,
    progress: Instant,
    /// The gap before this take, which ends at its first frames: its
    /// index in the gaps and when it began.
    gap: Option<(usize, Instant)>,
}

/// A recording that a session restart stopped, to go on in a new take.
struct Resume {
    tracks: u16,
    format: SampleFormat,
    base: String,
    part: u32,
    /// The take that stopped, and when its last frames came.
    stopped: String,
    since: Instant,
    rate: u32,
}

/// A file that a client sends in parts ([`RecorderRequest::Upload`]). It
/// is written as `.<name>.<id>.part`, which the listing leaves out, and joins
/// the folder after its last part, never over a file.
struct Upload {
    /// Its own ID: a restart of the same name is another upload, and the
    /// answers of the earlier one's queued parts do not touch it.
    id: u64,
    client: lambda_engine::control::ClientId,
    name: String,
    total: u64,
    /// The bytes sent to the file worker.
    queued: u64,
    last: Instant,
    part: PathBuf,
}

/// The player tracks that `show` reads, from track 1: the highest one
/// that a channel source, a tie line, a cue bus's external input (a pair)
/// or the talkback input takes.
fn player_reads(show: &Show) -> u16 {
    let track = |input: lambda_model::IoChannel, width: u16| {
        Some(input.0.checked_sub(VIRTUAL_BASE)? + width)
    };
    let ties = (show.patch.outputs.iter()).filter_map(|patch| match patch.source {
        lambda_model::OutputSource::Tie(input) => track(input, 1),
        _ => None,
    });
    let channels = (show.patch.inputs.iter()).filter_map(|patch| {
        let width = show.channel(patch.channel).ok()?.width;
        track(patch.input, lambda_model::channel_count(width))
    });
    let externals = [&show.cue, &show.cue_b]
        .into_iter()
        .filter_map(|cue| track(cue.external?, 2));
    let talkback = show.talkback.input.and_then(|input| track(input, 1));
    channels
        .chain(ties)
        .chain(externals)
        .chain(talkback)
        .max()
        .unwrap_or(0)
}

/// Refuses a name that is not a plain file name that ends in `.wav` or
/// `.flac`; else its kind.
fn plain_name(name: &str) -> Result<FileKind, String> {
    let plain = !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && !name.contains(['/', '\\']);
    source::kind(name)
        .filter(|_| plain)
        .ok_or_else(|| format!("{name:?} is not a plain file name that ends in .wav or .flac"))
}

/// The number of a take name: 7 for `take-007.wav` and `take-007-2.wav`.
fn take_number(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("take-")?;
    let digits = rest.split(['-', '.']).next()?;
    digits.parse().ok()
}

/// `frames` at `from` Hz as frames at `to` Hz.
fn scale(frames: u64, from: u32, to: u32) -> u64 {
    let scaled = u128::from(frames) * u128::from(to) / u128::from(from.max(1));
    u64::try_from(scaled).unwrap_or(u64::MAX)
}

/// The file in the player. Frames are at the engine rate, except where
/// they say the file's.
struct Loaded {
    file: RecordingFile,
    /// The length at the engine rate.
    length: u64,
    looping: bool,
    playing: bool,
    /// The position while no feed runs.
    position: u64,
    /// The feed that the real-time side has, from its start frame.
    feed: Option<(u64, Arc<FeedStats>)>,
    /// A feed that its reader fills, from its start frame. It goes to the
    /// real-time side when it is ready and replaces `feed` there.
    pending: Option<(u64, Feed)>,
    /// With Loop on, after the reader of `feed` read the whole file: the
    /// next pass from the start ([`LoopState`]).
    next: Next,
}

/// The next pass of a looped file, from its start.
enum Next {
    /// None.
    None,
    /// Its reader fills it; the real-time side does not have it.
    Staged(Feed),
    /// The real-time side has it, ready, and takes it in the block where
    /// the feed plays its last frame, with no gap.
    HandedOver(Arc<FeedStats>),
}

impl Next {
    /// Takes the next pass back: a staged one goes, one that the
    /// real-time side has goes back to the control thread. One that the
    /// real-time side already started cannot: it comes back, to adopt.
    fn withdraw(&mut self) -> Option<Arc<FeedStats>> {
        let Self::HandedOver(stats) = std::mem::replace(self, Self::None) else {
            return None;
        };
        let withdrawn = (stats.pass)
            .compare_exchange(PASS_WAITING, PASS_WITHDRAWN, AcqRel, Acquire)
            .is_ok();
        (!withdrawn).then_some(stats)
    }
}

/// Where the loop's hand-over stands, from the facts of the feed and of
/// its next pass. While a new feed replaces the feed (a locate, a load),
/// there is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoopState {
    /// The feed's reader reads. A feed is one pass of the file: only this
    /// state machine makes a file repeat.
    Reading,
    /// The reader read the whole file; the feed plays its tail.
    ReadDone,
    /// The feed played its last frame and no next pass took over.
    Ended,
    /// A next pass is staged; its reader has not filled it.
    Staged,
    /// The staged next pass is ready.
    Ready,
    /// The real-time side has the next pass.
    HandedOver,
    /// The real-time side took the next pass over from the feed.
    TookOver,
}

/// What the control thread does in a [`LoopState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoopAction {
    /// Nothing now.
    Wait,
    /// Stage a next pass from the start.
    Stage,
    /// Give the ready next pass to the real-time side.
    HandOver,
    /// Take the next pass back: Loop is off.
    Withdraw,
    /// The next pass is the feed now.
    TakeOver,
    /// Play again from the start with the 5 ms fade: Loop came on after the
    /// feed's last block.
    Restart,
    /// The file ended: the player stops.
    Stop,
}

/// The one transition rule of the loop's hand-over: the action in
/// `state`, with Loop on or off and the player playing or not. Only a
/// ready next pass goes to the real-time side.
fn loop_action(state: LoopState, looping: bool, playing: bool) -> LoopAction {
    match state {
        LoopState::TookOver => LoopAction::TakeOver,
        LoopState::Staged | LoopState::Ready | LoopState::HandedOver if !looping => {
            LoopAction::Withdraw
        }
        LoopState::ReadDone if looping => LoopAction::Stage,
        LoopState::Ready => LoopAction::HandOver,
        LoopState::Ended if looping && playing => LoopAction::Restart,
        LoopState::Ended if playing => LoopAction::Stop,
        _ => LoopAction::Wait,
    }
}

impl Loaded {
    /// The state of the loop's hand-over; `None` without a feed or while a
    /// new feed replaces it.
    fn loop_state(&self) -> Option<LoopState> {
        if self.pending.is_some() {
            return None;
        }
        let (_, feed) = self.feed.as_ref()?;
        // The real-time side writes the next pass's state, then the feed's
        // end: read them in the other order, so an end with a started pass
        // is always a take-over, never an end to restart from.
        let ended = feed.ended.load(Acquire);
        Some(self.state_after(ended, feed))
    }

    /// The loop state, from `ended`, the feed's end that was read first.
    fn state_after(&self, ended: bool, feed: &FeedStats) -> LoopState {
        match &self.next {
            Next::HandedOver(next) if next.pass.load(Acquire) == PASS_STARTED => {
                LoopState::TookOver
            }
            _ if ended => LoopState::Ended,
            Next::HandedOver(_) => LoopState::HandedOver,
            Next::Staged(next) if next.stats.ready.load(Acquire) => LoopState::Ready,
            Next::Staged(_) => LoopState::Staged,
            Next::None if feed.eof.load(Acquire) => LoopState::ReadDone,
            Next::None => LoopState::Reading,
        }
    }

    /// Adopts a next pass that the real-time side started: it is the feed
    /// that plays. The control thread calls it before a request acts on
    /// the player, so the request acts on the pass that plays.
    fn adopt_started(&mut self) {
        let started =
            matches!(&self.next, Next::HandedOver(next) if next.pass.load(Acquire) == PASS_STARTED);
        if started && let Next::HandedOver(next) = std::mem::replace(&mut self.next, Next::None) {
            self.feed = Some((0, next));
        }
    }

    /// Withdraws the next pass. If the real-time side started it after
    /// [`Self::adopt_started`] looked, the withdraw fails and the pass that
    /// plays is adopted: it plays to its own end.
    fn withdraw_next(&mut self) {
        if let Some(started) = self.next.withdraw() {
            self.feed = Some((0, started));
        }
    }

    fn position(&self) -> u64 {
        if let Some((start, _)) = &self.pending {
            return *start;
        }
        // A next pass that took over plays from the start: its frames count
        // also before the control thread adopts it.
        if let Next::HandedOver(next) = &self.next
            && next.pass.load(Acquire) == PASS_STARTED
        {
            return next.played.load(Relaxed).min(self.length);
        }
        let Some((start, stats)) = &self.feed else {
            return self.position;
        };
        // A feed is one pass, so it ends at the length.
        start
            .saturating_add(stats.played.load(Relaxed))
            .min(self.length)
    }

    /// Every feed of the player: the real-time side's, the pending one
    /// and the next pass of a loop.
    fn feeds(&self) -> impl Iterator<Item = &FeedStats> {
        let pending = self.pending.as_ref().map(|(_, feed)| &*feed.stats);
        let next = match &self.next {
            Next::None => None,
            Next::Staged(feed) => Some(&*feed.stats),
            Next::HandedOver(stats) => Some(&**stats),
        };
        self.feed
            .as_ref()
            .map(|(_, stats)| &**stats)
            .into_iter()
            .chain(pending)
            .chain(next)
    }
}

/// The recorder and the player. Control thread. It lives as long as the
/// host; each session with a clock attaches a new real-time side.
pub struct Recorder {
    folder: PathBuf,
    links: Option<Links>,
    /// The engine rate of the last session.
    rate: Option<u32>,
    sender: Sender<Event>,
    events: Receiver<Event>,
    /// Asks the listing for the folder now.
    poke: Sender<u64>,
    /// The requests for a listing sent so far.
    pokes: u64,
    /// Names that a closed take, an upload or a rename just wrote, with the
    /// number of the listing request sent after: each stays reserved until
    /// a listing read after that request comes, which holds the file.
    recent: Vec<(String, u64)>,
    /// The file worker: reads, writes, deletes and renames.
    jobs: Sender<Job>,
    /// The answers that the file worker gave, for the control loop.
    answers: Vec<(Asker, Response)>,
    files: Vec<RecordingFile>,
    free: Option<u64>,
    take: Option<Active>,
    next_take: u64,
    /// A recording that waits for a session to go on in.
    resume: Option<Resume>,
    /// The gaps of the recording since its start.
    gaps: Vec<RecordingGap>,
    player: Option<Loaded>,
    notice: Option<String>,
    /// The state changed since it last went to clients.
    dirty: bool,
    next_state: Instant,
    /// The next listing while a take runs.
    next_listing: Instant,
    /// The player tracks that the show reads, for the real-time side.
    reads: Arc<AtomicUsize>,
    uploads: Vec<Upload>,
    next_upload: u64,
    /// The names that a queued delete or rename changes: no other request
    /// may use them until the file worker answers.
    changing: Vec<String>,
}

impl Recorder {
    /// The recorder of the `recordings` folder in `data`; makes the folder
    /// and starts its disk threads.
    ///
    /// # Errors
    ///
    /// The folder or a disk thread could not be made.
    pub fn start(data: &Path) -> io::Result<Self> {
        let folder = data.join("recordings");
        fs::create_dir_all(&folder)?;
        // Uploads that a stop of the host cut short.
        for entry in fs::read_dir(&folder)?.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') && name.ends_with(".part") {
                let _ = fs::remove_file(entry.path());
            }
        }
        let (sender, events) = mpsc::channel();
        let poke = disk::list(folder.clone(), sender.clone())?;
        let jobs = disk::worker(sender.clone())?;
        Ok(Self {
            folder,
            links: None,
            rate: None,
            sender,
            events,
            poke,
            pokes: 0,
            recent: Vec::new(),
            jobs,
            answers: Vec::new(),
            files: Vec::new(),
            free: None,
            take: None,
            next_take: 0,
            resume: None,
            gaps: Vec::new(),
            player: None,
            notice: None,
            dirty: true,
            next_state: Instant::now(),
            next_listing: Instant::now(),
            reads: Arc::new(AtomicUsize::new(0)),
            uploads: Vec::new(),
            next_upload: 0,
            changing: Vec::new(),
        })
    }

    /// The virtual devices for a session with a clock at `plan`. A
    /// recording that a restart stopped goes on in a new take at once, at
    /// the same rate; the player keeps its file and position, paused.
    pub fn attach(&mut self, plan: PlanConfig) -> Box<dyn VirtualIo> {
        self.lose_session();
        let rate = plan.rate.hz();
        let (side, links) = Virtual::new(plan.block.frames(), rate, Arc::clone(&self.reads));
        self.links = Some(links);
        let old = self.rate.replace(rate);
        if let Some(player) = &mut self.player {
            player.length = scale(player.file.frames, player.file.rate, rate);
            if let Some(old) = old {
                player.position = scale(player.position, old, rate).min(player.length);
            }
        }
        // A file of a few frames can have no frame at the new rate: as at
        // Load, the player does not keep a pass of length 0.
        if let Some(player) = self.player.as_ref().filter(|player| player.length == 0) {
            self.notice = Some(format!(
                "{} has no audio at {rate} Hz: the player unloaded it",
                player.file.name
            ));
            self.dirty = true;
            self.unload();
        }
        if let Some(position) = self.player.as_ref().map(|player| player.position) {
            self.start_feed(position);
        }
        self.resume_take(rate);
        Box::new(side)
    }

    /// A session without a clock at `plan`: nothing plays or records. A
    /// stopped recording waits for the next session with a clock.
    pub fn detach(&mut self, plan: PlanConfig) {
        self.lose_session();
        self.rate = Some(plan.rate.hz());
    }

    /// The real-time side is gone: the take ends (a recording that the
    /// operator did not stop waits to go on), the player pauses.
    fn lose_session(&mut self) {
        let Some(links) = self.links.take() else {
            return;
        };
        drop(links);
        if let Some(take) = self.take.take() {
            take.stats.stop.store(true, Release);
            if !take.stopping {
                self.resume = Some(Resume {
                    tracks: take.tracks,
                    format: take.format,
                    base: take.base,
                    part: take.part.saturating_add(1),
                    stopped: take.file,
                    since: take.progress,
                    rate: self.rate.unwrap_or(0),
                });
                self.notice = Some(
                    "The audio session restarts: the recording goes on in a new file when the \
                     audio comes back"
                        .into(),
                );
            }
        }
        if let Some(player) = &mut self.player {
            player.position = player.position();
            player.playing = false;
            player.feed = None;
            player.pending = None;
            player.next = Next::None;
        }
        self.dirty = true;
    }

    /// Goes on with a recording that a session restart stopped: a new take
    /// at the same rate, with the gap until its first frames. At another
    /// rate the recording ends, and the notice says why.
    fn resume_take(&mut self, rate: u32) {
        let Some(resume) = self.resume.take() else {
            return;
        };
        let index = self.gaps.len();
        self.gaps.push(RecordingGap {
            stopped: resume.stopped.clone(),
            resumed: None,
            millis: 0,
        });
        if resume.rate != rate {
            self.notice = Some(format!(
                "The recording stopped: the engine now runs at {rate} Hz and the recording at \
                 {} Hz",
                resume.rate
            ));
            return;
        }
        match self.start_take(resume.tracks, resume.format, &resume.base, resume.part) {
            Ok(()) => {
                if let Some(take) = &mut self.take {
                    take.gap = Some((index, resume.since));
                    self.gaps[index].resumed = Some(take.file.clone());
                }
                self.notice = None;
            }
            Err(why) => self.notice = Some(format!("The recording did not go on: {why}")),
        }
    }

    /// Answers a request now, or `None`: the file worker answers it later
    /// ([`Self::take_answers`]). Every answer that changes the folder or
    /// the transport changes the state that clients see; a refusal of
    /// such a request is also its notice.
    pub fn request(&mut self, to: Asker, request: RecorderRequest) -> Option<Response> {
        // A request acts on the pass that plays: the real-time side's truth.
        if let Some(player) = &mut self.player {
            player.adopt_started();
        }
        let answer = match request {
            // A transfer is the asking client's own: its parts change no
            // state, and its refusals are not the notice.
            RecorderRequest::Download { name, offset } => return self.download(to, &name, offset),
            RecorderRequest::Upload { name, chunk } => return self.upload(to, name, chunk),
            RecorderRequest::Delete(name) => self.delete(to, &name),
            RecorderRequest::Rename { from, to: into } => self.rename(to, &from, &into),
            RecorderRequest::Record { tracks, format } => self.record(tracks, format),
            RecorderRequest::Stop => self.stop(),
            RecorderRequest::Load(Some(name)) => self.load(&name),
            RecorderRequest::Load(None) => {
                self.unload();
                Ok(None)
            }
            RecorderRequest::Play => self.play(),
            RecorderRequest::Pause => self.loaded().map(|player| {
                player.playing = false;
                for stats in player.feeds() {
                    stats.playing.store(false, Release);
                }
                None
            }),
            RecorderRequest::Locate(frame) => {
                let at = self.loaded().map(|player| frame.min(player.length));
                at.map(|at| {
                    self.start_feed(at);
                    None
                })
            }
            // A feed is one pass: Loop on gets a next pass when the reader
            // read to the end; Loop off withdraws it, and the pass that plays
            // ends at its end ([`LoopState`]).
            RecorderRequest::Loop(looping) => self.loaded().map(|player| {
                player.looping = looping;
                if !looping {
                    player.withdraw_next();
                }
                None
            }),
            RecorderRequest::Refresh => {
                self.refresh();
                Ok(None)
            }
        };
        self.dirty = true;
        match answer {
            Ok(Some(job)) => {
                if self.jobs.send(job).is_err() {
                    return Some(Response::HostRefused("The file worker stopped".into()));
                }
                None
            }
            Ok(None) => {
                self.notice = None;
                Some(Response::Done)
            }
            Err(reason) => {
                self.notice = Some(reason.clone());
                Some(Response::HostRefused(reason))
            }
        }
    }

    /// Asks the listing for the folder now; returns the request's number.
    fn refresh(&mut self) -> u64 {
        self.pokes += 1;
        let _ = self.poke.send(self.pokes);
        self.pokes
    }

    /// Keeps `name` reserved until a listing read after now comes.
    fn reserve(&mut self, name: String) {
        let request = self.refresh();
        self.recent.push((name, request));
    }

    /// The answers of the file worker since the last call.
    pub fn take_answers(&mut self) -> Vec<(Asker, Response)> {
        std::mem::take(&mut self.answers)
    }

    /// Every name in use: the files of the folder, the take that runs and
    /// the base names of the running and the waiting recording (their next
    /// parts), the uploads, and both names of each queued delete or rename.
    /// The one list of name sources: [`Self::taken`] and [`Self::new_base`]
    /// read it.
    fn names(&self, except: Option<u64>) -> impl Iterator<Item = &str> {
        let files = self.files.iter().map(|file| file.name.as_str());
        let recent = self.recent.iter().map(|(name, _)| name.as_str());
        let take = (self.take.iter()).flat_map(|take| [take.file.as_str(), take.base.as_str()]);
        let resume = self.resume.iter().map(|resume| resume.base.as_str());
        let uploads = (self.uploads.iter())
            .filter(move |upload| Some(upload.id) != except)
            .map(|upload| upload.name.as_str());
        let changing = self.changing.iter().map(String::as_str);
        files
            .chain(recent)
            .chain(take)
            .chain(resume)
            .chain(uploads)
            .chain(changing)
    }

    /// True if a new file may not take `name`: a name in use has it, or,
    /// unless `name` is a recording's own next part (`own_part`), it has
    /// the take number of the running or the waiting recording, whose next
    /// parts it could meet.
    fn taken(&self, name: &str, own_part: bool, except: Option<u64>) -> bool {
        let number = take_number(name);
        let recording = (self.take.iter().map(|take| take.base.as_str()))
            .chain(self.resume.iter().map(|resume| resume.base.as_str()));
        self.names(except).any(|used| used == name)
            || (!own_part
                && number.is_some()
                && recording.map(take_number).any(|base| base == number))
    }

    /// A base name for a new recording: `take-NNN`, one past the highest
    /// take number of every name in use.
    fn new_base(&self) -> String {
        let last = self.names(None).filter_map(take_number).max().unwrap_or(0);
        format!("take-{:03}", last.saturating_add(1))
    }

    /// Refuses a file that the folder does not have, or that plays or
    /// records.
    fn changeable(&self, name: &str) -> Result<(), String> {
        self.listed(name)?;
        if (self.player.as_ref()).is_some_and(|player| player.file.name == name) {
            return Err(format!("{name} is in the player: unload it first"));
        }
        if self.recording(name) {
            return Err(format!("{name} records now"));
        }
        Ok(())
    }

    /// Refuses a file that the folder does not have, or that a queued
    /// delete or rename changes.
    fn listed(&self, name: &str) -> Result<(), String> {
        if !self.files.iter().any(|file| file.name == name) {
            return Err(format!("No recording is named {name}"));
        }
        if self.changing.iter().any(|changing| changing == name) {
            return Err(format!("{name} is being deleted or renamed"));
        }
        Ok(())
    }

    /// True if the take that runs writes the file `name`.
    fn recording(&self, name: &str) -> bool {
        self.take.as_ref().is_some_and(|take| take.file == name)
    }

    fn delete(&mut self, to: Asker, name: &str) -> Result<Option<Job>, String> {
        self.changeable(name)?;
        self.changing.push(name.to_owned());
        Ok(Some(Job::Delete {
            to,
            path: self.folder.join(name),
        }))
    }

    fn rename(&mut self, to: Asker, from: &str, into: &str) -> Result<Option<Job>, String> {
        self.changeable(from)?;
        if plain_name(into)? != plain_name(from)? {
            return Err(format!("{into} needs the extension of {from}"));
        }
        if self.taken(into, false, None) {
            return Err(format!("The folder has a file named {into}"));
        }
        self.changing.extend([from.to_owned(), into.to_owned()]);
        Ok(Some(Job::Rename {
            to,
            from: self.folder.join(from),
            into: self.folder.join(into),
        }))
    }

    /// Sends the part of `name` from byte `offset` through the file worker.
    fn download(&mut self, to: Asker, name: &str, offset: u64) -> Option<Response> {
        let refused = if let Err(reason) = self.listed(name) {
            Some(reason)
        } else if self.recording(name) {
            Some(format!("{name} records now: download it after Stop"))
        } else {
            None
        };
        if let Some(reason) = refused {
            return Some(Response::HostRefused(reason));
        }
        let job = Job::Read {
            to,
            path: self.folder.join(name),
            offset,
        };
        self.jobs
            .send(job)
            .map_err(|_| Response::HostRefused("The file worker stopped".into()))
            .err()
    }

    /// Takes the next part of an upload of client `to`. Each client has
    /// its own uploads; a name that another client uploads is refused.
    fn upload(&mut self, to: Asker, name: String, chunk: Chunk) -> Option<Response> {
        let now = Instant::now();
        let refuse = |reason: String| Some(Response::HostRefused(reason));
        let end = (chunk.offset).checked_add(chunk.data.len() as u64);
        if chunk.offset == 0 {
            // A start or a restart. Every check of the first part comes
            // before anything changes: a refusal leaves the earlier upload
            // and the records as they were.
            let earlier = self.uploads.iter().position(|upload| upload.name == name);
            if let Some(index) = earlier {
                let upload = &self.uploads[index];
                if upload.client != to.0 {
                    return refuse(format!("Another client uploads {name} now"));
                }
                // Its last part is with the file worker: it may join the
                // folder, so a restart waits for its answer.
                if upload.queued == upload.total {
                    return refuse(format!("The upload of {name} is finishing: try again"));
                }
            }
            if end.is_none_or(|end| end > chunk.total) {
                return Some(Response::Failed(Failure::ChunkOrder));
            }
            let except = earlier.map(|index| self.uploads[index].id);
            if let Err(reason) = self.check_upload(&name, chunk.total, except) {
                return refuse(reason);
            }
            // An accepted restart: the earlier part file goes through the
            // ordered file worker, after the earlier upload's queued parts.
            if let Some(index) = earlier {
                let earlier = self.uploads.remove(index);
                let _ = self.jobs.send(Job::Drop(earlier.part));
            }
            let id = self.next_upload;
            self.next_upload += 1;
            self.uploads.push(Upload {
                id,
                client: to.0,
                part: self.folder.join(format!(".{name}.{id}.part")),
                name: name.clone(),
                total: chunk.total,
                queued: 0,
                last: now,
            });
        }
        let Some((upload, end)) = (self.uploads.iter_mut())
            .find(|upload| upload.name == name && upload.client == to.0)
            .zip(end)
            .filter(|(upload, end)| {
                upload.queued == chunk.offset && upload.total == chunk.total && *end <= upload.total
            })
        else {
            return Some(Response::Failed(Failure::ChunkOrder));
        };
        upload.queued = end;
        upload.last = now;
        let id = upload.id;
        let publish = (end == upload.total).then(|| {
            let kind = source::kind(&name).unwrap_or(FileKind::Wav);
            (self.folder.join(&name), kind)
        });
        let job = Job::Write {
            to,
            upload: id,
            name,
            part: upload.part.clone(),
            offset: chunk.offset,
            data: chunk.data,
            publish,
        };
        if self.jobs.send(job).is_err() {
            // No record stays for a part that did not go.
            self.uploads.retain(|upload| upload.id != id);
            return refuse("The file worker stopped".into());
        }
        None
    }

    /// Checks a new upload of `total` bytes named `name`; `except` is the
    /// earlier upload of the same client and name that it starts again.
    fn check_upload(&self, name: &str, total: u64, except: Option<u64>) -> Result<(), String> {
        plain_name(name)?;
        if self.taken(name, false, except) {
            return Err(format!(
                "The folder has a file named {name}, or one starts: delete or rename it first"
            ));
        }
        if total == 0 {
            return Err(format!("{name} is empty"));
        }
        if let Some(free) = self.free
            && free < total.saturating_add(RECORDER_RESERVE_BYTES)
        {
            return Err(format!(
                "{name} needs {total} bytes, and the disk keeps 1 GiB free of its {free}"
            ));
        }
        Ok(())
    }

    fn loaded(&mut self) -> Result<&mut Loaded, String> {
        self.player
            .as_mut()
            .ok_or_else(|| "No file is in the player".to_owned())
    }

    fn record(&mut self, tracks: u16, format: SampleFormat) -> Result<Option<Job>, String> {
        if self.take.is_some() || self.resume.is_some() {
            return Err("A recording runs: stop it first".into());
        }
        if !(1..=RECORDER_TRACKS).contains(&tracks) {
            return Err(format!("The recorder has tracks 1 to {RECORDER_TRACKS}"));
        }
        if !matches!(format, SampleFormat::Int24 | SampleFormat::Float32) {
            return Err("The recorder writes 24-bit integer or 32-bit float".into());
        }
        if self.free.is_some_and(|free| free < RECORDER_RESERVE_BYTES) {
            return Err("The disk has less than 1 GiB free".into());
        }
        let base = self.new_base();
        self.start_take(tracks, format, &base, 1)?;
        self.gaps.clear();
        Ok(None)
    }

    /// Stops the recording, also one that waits to go on.
    fn stop(&mut self) -> Result<Option<Job>, String> {
        if self.resume.take().is_some() {
            return Ok(None);
        }
        let take = self.take.as_mut().ok_or("No recording runs")?;
        take.stopping = true;
        take.stats.stop.store(true, Release);
        Ok(None)
    }

    /// Starts part `part` of the recording `base` with the real-time side.
    fn start_take(
        &mut self,
        tracks: u16,
        format: SampleFormat,
        base: &str,
        part: u32,
    ) -> Result<(), String> {
        let rate = self.rate.unwrap_or(0);
        let file = if part == 1 {
            format!("{base}.wav")
        } else {
            format!("{base}-{part}.wav")
        };
        // A new recording takes a base that no name has; a next part may
        // share only its own recording's number.
        if self.taken(&file, part > 1, None) {
            return Err(format!("A file named {file} is in use"));
        }
        let links = (self.links.as_mut())
            .filter(|links| links.attached())
            .ok_or("No audio clock runs: the recorder records only with a clock")?;
        let samples = usize::from(tracks) * rate as usize * RECORD_SECONDS;
        let (producer, consumer) = RingBuffer::new(samples);
        let stats = Arc::new(TakeStats::new(usize::from(tracks)));
        let take = Take {
            ring: producer,
            tracks: usize::from(tracks),
            stats: Arc::clone(&stats),
        };
        if links.takes.push(take).is_err() {
            return Err("The recorder is busy: try again".into());
        }
        let id = self.next_take;
        self.next_take += 1;
        let writer = disk::write(
            id,
            self.folder.join(&file),
            Format {
                tracks,
                rate,
                sample: format,
            },
            consumer,
            Arc::clone(&stats),
            self.sender.clone(),
        );
        if let Err(error) = writer {
            stats.stop.store(true, Release);
            return Err(format!("The recorder did not start its writer: {error}"));
        }
        self.take = Some(Active {
            id,
            file,
            base: base.to_owned(),
            part,
            tracks,
            format,
            stats,
            stopping: false,
            seen: 0,
            progress: Instant::now(),
            gap: None,
        });
        self.refresh();
        Ok(())
    }

    fn load(&mut self, name: &str) -> Result<Option<Job>, String> {
        self.listed(name)?;
        let file = (self.files.iter())
            .find(|file| file.name == name)
            .cloned()
            .ok_or_else(|| format!("No recording is named {name}"))?;
        if file.tracks > PLAYER_TRACKS {
            return Err(format!(
                "{name} has {} tracks; the player has {PLAYER_TRACKS}",
                file.tracks
            ));
        }
        if !PLAY_RATES.contains(&file.rate) {
            return Err(format!(
                "{name} runs at {} Hz; the player plays files of 8 to 384 kHz",
                file.rate
            ));
        }
        let rate = self.rate.unwrap_or(file.rate);
        // A pass over no frames ends at once: with Loop on, every poll would
        // start it again. The file stays listed, so its name stays in use.
        let length = scale(file.frames, file.rate, rate);
        if length == 0 {
            return Err(format!("{name} has no audio"));
        }
        self.unload();
        self.player = Some(Loaded {
            length,
            file,
            looping: false,
            playing: false,
            position: 0,
            feed: None,
            pending: None,
            next: Next::None,
        });
        self.start_feed(0);
        Ok(None)
    }

    fn unload(&mut self) {
        if let Some(mut player) = self.player.take() {
            player.withdraw_next();
            for stats in player.feeds() {
                stats.stop.store(true, Release);
            }
        }
    }

    fn play(&mut self) -> Result<Option<Job>, String> {
        let player = self.loaded()?;
        player.playing = true;
        // The loop's one ordered decision: a pass that the real-time side
        // started is adopted and plays on; only an end without one restarts.
        let ended = match player.loop_state() {
            Some(LoopState::TookOver) => {
                player.adopt_started();
                false
            }
            // A feed that starts at the end (a locate there, a new session
            // at the end) has nothing to play: it counts as ended. Its start
            // does not change, so this read cannot race the real-time side.
            Some(state) => {
                state == LoopState::Ended
                    || player
                        .feed
                        .as_ref()
                        .is_some_and(|(start, _)| *start >= player.length)
            }
            None => {
                let start = match (&player.pending, &player.feed) {
                    (Some((start, _)), _) => Some(*start),
                    (None, None) => Some(player.position),
                    (None, Some(_)) => None,
                };
                start.is_some_and(|start| start >= player.length)
            }
        };
        if ended {
            self.start_feed(0);
            return Ok(None);
        }
        for stats in player.feeds() {
            stats.playing.store(true, Release);
        }
        if player.feed.is_none() && player.pending.is_none() {
            let position = player.position;
            self.start_feed(position);
        }
        Ok(None)
    }

    /// Starts a reader of the player's file from engine frame `start` into
    /// a new feed. Without a clock the player only keeps the position.
    fn start_feed(&mut self, start: u64) {
        let Some(player) = &mut self.player else {
            return;
        };
        player.position = start;
        player.withdraw_next();
        let feed = self.new_feed(start);
        if let (Some(player), Some(feed)) = (&mut self.player, feed) {
            player.pending = Some((start, feed));
        }
    }

    /// A feed of the player's file from engine frame `start`, with its
    /// reader running. `None` without a file or a clock, or when the reader
    /// did not start (the notice says so).
    fn new_feed(&mut self, start: u64) -> Option<Feed> {
        let (Some(player), Some(rate)) = (&self.player, self.rate) else {
            return None;
        };
        if !self.links.as_ref().is_some_and(Links::attached) {
            return None;
        }
        let file = &player.file;
        let tracks = usize::from(file.tracks);
        let (producer, consumer) = RingBuffer::new(tracks * rate as usize * PLAY_SECONDS);
        let stats = Arc::new(FeedStats::new(tracks, player.playing));
        let reading = Reading {
            path: self.folder.join(&file.name),
            info: Info {
                kind: file.kind,
                format: Format {
                    tracks: file.tracks,
                    rate: file.rate,
                    sample: file.format,
                },
                frames: file.frames,
                lost: file.lost,
            },
            rate,
            start: scale(start, rate, file.rate),
        };
        match disk::read(reading, producer, Arc::clone(&stats), self.sender.clone()) {
            Ok(()) => Some(Feed {
                ring: consumer,
                tracks,
                stats,
            }),
            Err(error) => {
                self.notice = Some(format!("The player did not start its reader: {error}"));
                None
            }
        }
    }

    /// One pass of the control loop: frees what the real-time side gave
    /// back, takes the disk threads' events, hands a ready feed to the
    /// real-time side, ends uploads that stopped. Returns the state when it
    /// changed, and five times a second while something runs.
    pub fn poll(&mut self, now: Instant, show: &Show) -> Option<RecorderState> {
        self.reads.store(usize::from(player_reads(show)), Relaxed);
        if self.links.as_ref().is_some_and(|links| !links.attached()) {
            self.lose_session();
        }
        if let Some(links) = &mut self.links {
            links.collect();
        }
        while let Ok(event) = self.events.try_recv() {
            self.event(event);
        }
        for upload in (self.uploads).extract_if(.., |upload| {
            now.saturating_duration_since(upload.last) > UPLOAD_EXPIRY
        }) {
            let _ = self.jobs.send(Job::Drop(upload.part));
        }
        if let Some(take) = &mut self.take {
            let frames = take.stats.frames.load(Relaxed);
            if frames != take.seen {
                take.seen = frames;
                take.progress = now;
                if let Some((index, since)) = take.gap.take()
                    && let Some(gap) = self.gaps.get_mut(index)
                {
                    let millis = now.saturating_duration_since(since).as_millis();
                    gap.millis = u64::try_from(millis).unwrap_or(u64::MAX);
                    self.dirty = true;
                }
            }
        }
        if let (Some(links), Some(player)) = (&mut self.links, &mut self.player) {
            let ready =
                (player.pending.as_ref()).is_some_and(|(_, feed)| feed.stats.ready.load(Acquire));
            if ready && let Some((start, feed)) = player.pending.take() {
                let stats = Arc::clone(&feed.stats);
                match links.feeds.push(feed) {
                    Ok(()) => player.feed = Some((start, stats)),
                    Err(PushError::Full(feed)) => player.pending = Some((start, feed)),
                }
            }
        }
        // A few steps: a chain such as ready, then handed over, goes on in
        // the same pass.
        for _ in 0..4 {
            if !self.step_loop() {
                break;
            }
        }
        if self.take.is_some() && now >= self.next_listing {
            self.refresh();
            self.next_listing = now + LISTING_INTERVAL;
        }
        let active = self.take.is_some() || self.player.as_ref().is_some_and(|p| p.playing);
        if !self.dirty && (!active || now < self.next_state) {
            return None;
        }
        self.dirty = false;
        self.next_state = now + STATE_INTERVAL;
        Some(self.state())
    }

    /// Does the action of the loop's hand-over in its state now
    /// ([`loop_action`]). Returns true if it did something.
    fn step_loop(&mut self) -> bool {
        let Some(player) = &self.player else {
            return false;
        };
        let Some(state) = player.loop_state() else {
            return false;
        };
        let action = loop_action(state, player.looping, player.playing);
        match action {
            LoopAction::Wait => return false,
            LoopAction::Stage => {
                let next = self.new_feed(0);
                let Some(player) = &mut self.player else {
                    return false;
                };
                match next {
                    Some(next) => player.next = Next::Staged(next),
                    // The notice says why; the file ends as without Loop.
                    None => return false,
                }
            }
            LoopAction::HandOver => {
                let (Some(links), Some(player)) = (&mut self.links, &mut self.player) else {
                    return false;
                };
                let Next::Staged(pass) = std::mem::replace(&mut player.next, Next::None) else {
                    return false;
                };
                pass.stats.playing.store(player.playing, Release);
                let handed = Arc::clone(&pass.stats);
                match links.follows.push(pass) {
                    Ok(()) => player.next = Next::HandedOver(handed),
                    Err(PushError::Full(pass)) => {
                        player.next = Next::Staged(pass);
                        return false;
                    }
                }
            }
            LoopAction::Withdraw => {
                if let Some(player) = &mut self.player {
                    player.withdraw_next();
                }
            }
            LoopAction::TakeOver => {
                if let Some(player) = &mut self.player {
                    player.adopt_started();
                }
            }
            LoopAction::Restart => self.start_feed(0),
            LoopAction::Stop => {
                if let Some(player) = &mut self.player {
                    player.withdraw_next();
                    player.playing = false;
                }
                self.dirty = true;
            }
        }
        true
    }

    /// Takes one event of the disk threads.
    fn event(&mut self, event: Event) {
        match event {
            // The file of a take that closed, of an upload that joined the
            // folder and both names of a delete or rename stay reserved until
            // a listing read after now comes.
            Event::Closed(id, file) => {
                self.dirty |= self.take.take_if(|take| take.id == id).is_some();
                self.reserve(file);
            }
            Event::Failed(reason) => {
                self.notice = Some(reason);
                self.dirty = true;
            }
            Event::Listing(files, free, served) => {
                self.recent.retain(|(_, request)| *request > served);
                self.dirty |= (&files, free) != (&self.files, self.free);
                self.files = files;
                self.free = free;
            }
            Event::Answered {
                to,
                response,
                public,
                upload,
                names,
            } => {
                self.changing.retain(|changing| !names.contains(changing));
                for name in names {
                    self.reserve(name);
                }
                // An upload that ended without its file in the folder leaves
                // a part file, which goes once, with its record.
                if let Some(id) = upload
                    && let Some(index) = self.uploads.iter().position(|upload| upload.id == id)
                {
                    let ended = self.uploads.remove(index);
                    if matches!(response, Response::Done) {
                        self.reserve(ended.name);
                    } else {
                        let _ = self.jobs.send(Job::Drop(ended.part));
                    }
                }
                if public {
                    self.notice = match &response {
                        Response::HostRefused(reason) => Some(reason.clone()),
                        _ => None,
                    };
                    self.dirty = true;
                    self.refresh();
                }
                self.answers.push((to, response));
            }
        }
    }

    /// The state now. Takes the peaks since the last state.
    fn state(&self) -> RecorderState {
        let recording = self.take.as_ref().map(|take| Recording {
            file: Some(take.file.clone()),
            tracks: take.tracks,
            format: take.format,
            frames: take.stats.frames.load(Relaxed),
            dropped: take.stats.dropped.load(Relaxed),
            levels: take_peaks(&take.stats.peaks),
        });
        let player = self.player.as_ref().map(|player| {
            let feed = player.feed.as_ref().map(|(_, stats)| &**stats);
            Player {
                file: player.file.name.clone(),
                tracks: player.file.tracks,
                frames: player.length,
                position: player.position(),
                playing: player.playing,
                looping: player.looping,
                underruns: feed.map_or(0, |stats| stats.underruns.load(Relaxed)),
                levels: feed.map_or_else(
                    || vec![0.0; usize::from(player.file.tracks)],
                    |stats| take_peaks(&stats.peaks),
                ),
            }
        });
        RecorderState {
            tracks: RECORDER_TRACKS,
            players: PLAYER_TRACKS,
            recording,
            player,
            files: self.files.clone(),
            free_bytes: self.free,
            notice: self.notice.clone(),
            gaps: self.gaps.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Read, Seek, SeekFrom};
    use std::thread;

    use assert_no_alloc::assert_no_alloc;
    use lambda_engine::control::ClientId;
    use lambda_engine::plan::BlockFrames;
    use lambda_model::{ClockSource, IoChannel, SampleRate, ShowId};
    use lambda_protocol::RequestId;

    use super::*;

    const FRAMES: usize = 64;
    const ONE: Asker = (ClientId(1), RequestId(1));
    const TWO: Asker = (ClientId(2), RequestId(1));

    fn root(test: &str) -> PathBuf {
        std::env::temp_dir().join(format!("lambda-recorder-{test}-{}", uuid::Uuid::now_v7()))
    }

    fn plan(rate: SampleRate) -> PlanConfig {
        PlanConfig {
            rate,
            block: BlockFrames::new(64).unwrap(),
            io: ENGINE_IO,
        }
    }

    fn show() -> Show {
        Show::new(
            ShowId::generate(),
            "Test",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        )
    }

    /// Polls `recorder` until a state passes `done`, for at most 5 s.
    /// Removes the folder of a test. The recorder's threads end a moment
    /// after it drops, and one that still writes there makes a try fail.
    fn clear(root: &Path) {
        let end = Instant::now() + Duration::from_secs(5);
        while let Err(error) = fs::remove_dir_all(root) {
            assert!(Instant::now() < end, "the folder stays: {error}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn until(recorder: &mut Recorder, done: impl Fn(&RecorderState) -> bool) -> RecorderState {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            recorder.dirty = true;
            let state = recorder.poll(Instant::now(), &show()).unwrap();
            if done(&state) {
                return state;
            }
            assert!(Instant::now() < end, "no such state came: {state:?}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn record(recorder: &mut Recorder) -> Option<Response> {
        let record = RecorderRequest::Record {
            tracks: 2,
            format: SampleFormat::Int24,
        };
        recorder.request(ONE, record)
    }

    /// A sample on the 24-bit grid, different for each frame and track.
    #[allow(clippy::cast_precision_loss, reason = "24-bit values")]
    fn sample(frame: usize, track: usize) -> f32 {
        let step = (frame * 7919 + track * 104_729) % (1 << 24);
        (step as f32 - 8_388_608.0) / 8_388_608.0
    }

    /// A signal that goes through the real-time side, the ring and the writer
    /// comes back from the file sample for sample, and the real-time side does
    /// not allocate.
    #[test]
    fn a_recording_reads_back_sample_exact() {
        let root = root("round-trip");
        let mut recorder = Recorder::start(&root).unwrap();
        let mut io = recorder.attach(plan(SampleRate::Hz48000));
        assert_eq!(record(&mut recorder), Some(Response::Done));
        let blocks = 20;
        for block in 0..blocks {
            assert_no_alloc(|| {
                io.begin(FRAMES);
                for track in 0..2 {
                    let output = io.output(track).unwrap();
                    for (index, value) in output.iter_mut().enumerate() {
                        *value = sample(block * FRAMES + index, track);
                    }
                }
                io.end();
            });
        }
        assert_eq!(
            recorder.request(ONE, RecorderRequest::Stop),
            Some(Response::Done)
        );
        // The next block gives the take back; the control thread frees it.
        assert_no_alloc(|| {
            io.begin(FRAMES);
            io.end();
        });
        let frames = (blocks * FRAMES) as u64;
        let state = until(&mut recorder, |state| {
            state.recording.is_none() && state.files.iter().any(|file| file.frames == frames)
        });
        assert_eq!(state.notice, None);
        let path = root.join("recordings").join(&state.files[0].name);
        let mut file = File::open(path).unwrap();
        let header = wav::read_header(&mut file).unwrap();
        assert_eq!(header.frames, frames);
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(header.data_offset)).unwrap();
        file.take(frames * 6).read_to_end(&mut bytes).unwrap();
        let mut read = vec![0.0; blocks * FRAMES * 2];
        wav::decode(SampleFormat::Int24, &bytes, &mut read);
        for (index, value) in read.iter().enumerate() {
            assert_eq!(
                value.to_bits(),
                sample(index / 2, index % 2).to_bits(),
                "sample {index}"
            );
        }
        drop(recorder);
        clear(&root);
    }

    /// A ring that the writer does not empty drops whole blocks and counts
    /// their frames; the real-time side neither waits nor allocates.
    #[test]
    fn a_full_ring_drops_and_counts_without_waiting() {
        let (mut side, mut links) = Virtual::new(FRAMES, 48_000, Arc::default());
        let (ring, _writer) = RingBuffer::new(2 * FRAMES);
        let stats = Arc::new(TakeStats::new(2));
        let take = Take {
            ring,
            tracks: 2,
            stats: Arc::clone(&stats),
        };
        assert!(links.takes.push(take).is_ok());
        for _ in 0..3 {
            assert_no_alloc(|| {
                side.begin(FRAMES);
                side.end();
            });
        }
        assert_eq!(stats.frames.load(Relaxed), FRAMES as u64);
        assert_eq!(stats.dropped.load(Relaxed), 2 * FRAMES as u64);
    }

    /// A feed whose reader is late plays silence and counts an underrun;
    /// once the frames come, it plays them, fading in.
    #[test]
    fn an_empty_feed_plays_silence_and_counts_an_underrun() {
        let reads = Arc::new(AtomicUsize::new(2));
        let (mut side, mut links) = Virtual::new(FRAMES, 48_000, reads);
        let (mut reader, ring) = RingBuffer::new(2 * FRAMES);
        let stats = Arc::new(FeedStats::new(2, true));
        let feed = Feed {
            ring,
            tracks: 2,
            stats: Arc::clone(&stats),
        };
        assert!(links.feeds.push(feed).is_ok());
        // No track goes into the plan: the lead makes it silent.
        assert_eq!(assert_no_alloc(|| side.begin(FRAMES)), 0);
        assert_eq!(stats.underruns.load(Relaxed), 1);
        for _ in 0..2 * FRAMES {
            assert!(reader.push(0.5).is_ok());
        }
        assert_eq!(assert_no_alloc(|| side.begin(FRAMES)), 2);
        let input = side.input(0).unwrap();
        assert!(0.0 < input[0] && input[0] < input[FRAMES - 1]);
        assert_eq!(stats.underruns.load(Relaxed), 1);
        assert_eq!(stats.played.load(Relaxed), FRAMES as u64);
    }

    /// Review finding C8: the player refused a file at another rate. A
    /// 24 kHz file of one second plays as one second at 48 kHz, through
    /// the reader's resampler, and its tone keeps its level.
    #[test]
    #[allow(clippy::cast_possible_truncation, reason = "a test tone")]
    fn a_file_at_another_rate_plays_resampled() {
        let root = root("rate");
        fs::create_dir_all(&root).unwrap();
        let format = Format {
            tracks: 1,
            rate: 24_000,
            sample: SampleFormat::Float32,
        };
        let path = root.join("tone.wav");
        let mut writer = wav::Writer::new(File::create(&path).unwrap(), format).unwrap();
        let tone: Vec<f32> = (0..24_000)
            .map(|frame| (f64::from(frame) * 1_000.0 * std::f64::consts::TAU / 24_000.0).sin())
            .map(|value| 0.5 * value as f32)
            .collect();
        let mut bytes = Vec::new();
        wav::encode(SampleFormat::Float32, tone.into_iter(), &mut bytes);
        writer.write(&bytes).unwrap();
        writer.finish(0).unwrap();
        let info = source::probe(&path, FileKind::Wav).unwrap();
        let (producer, mut ring) = RingBuffer::new(96_000);
        let stats = Arc::new(FeedStats::new(1, true));
        let reading = Reading {
            path,
            info,
            rate: 48_000,
            start: 0,
        };
        let (sender, _events) = mpsc::channel();
        disk::read(reading, producer, Arc::clone(&stats), sender).unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while !stats.eof.load(Acquire) {
            assert!(Instant::now() < end, "the reader did not end");
            thread::sleep(Duration::from_millis(10));
        }
        let played: Vec<f32> = std::iter::from_fn(|| ring.pop().ok()).collect();
        assert!(
            (47_500..=48_500).contains(&played.len()),
            "{}",
            played.len()
        );
        let peak = played[4_800..43_200]
            .iter()
            .fold(0.0_f32, |peak, v| peak.max(v.abs()));
        assert!((0.49..0.51).contains(&peak), "{peak}");
        drop(ring);
        clear(&root);
    }

    /// Review finding C2: one upload slot served every client, so a second
    /// client's upload of the same name deleted the first one's, and an
    /// offset past the end overflowed. Each client has its own upload; a
    /// second upload of a name is refused; a bad offset is out of order.
    #[test]
    fn an_upload_belongs_to_its_client() {
        let root = root("uploads");
        let mut recorder = Recorder::start(&root).unwrap();
        let chunk = |offset| Chunk {
            offset,
            total: 8,
            data: vec![0; 4],
        };
        let upload = |offset| RecorderRequest::Upload {
            name: "walk-in.wav".into(),
            chunk: chunk(offset),
        };
        // The file worker answers the first part.
        assert_eq!(recorder.request(ONE, upload(0)), None);
        let refused = recorder.request(TWO, upload(0));
        assert!(
            matches!(&refused, Some(Response::HostRefused(why)) if why.contains("Another client")),
            "{refused:?}"
        );
        assert_eq!(
            recorder.request(TWO, upload(4)),
            Some(Response::Failed(Failure::ChunkOrder))
        );
        assert_eq!(
            recorder.request(ONE, upload(u64::MAX - 1)),
            Some(Response::Failed(Failure::ChunkOrder))
        );
        drop(recorder);
        clear(&root);
    }

    /// Review finding C3: an upload could replace a take that started
    /// during the transfer. The recorder hands out names in one place: an
    /// upload of the name that a take writes is refused, and a new take
    /// does not take a name that an upload makes.
    #[test]
    fn a_take_and_an_upload_never_share_a_name() {
        let root = root("names");
        let mut recorder = Recorder::start(&root).unwrap();
        let _io = recorder.attach(plan(SampleRate::Hz48000));
        let upload = |name: &str| RecorderRequest::Upload {
            name: name.into(),
            chunk: Chunk {
                offset: 0,
                total: 8,
                data: vec![0; 4],
            },
        };
        assert_eq!(recorder.request(TWO, upload("take-001.wav")), None);
        assert_eq!(record(&mut recorder), Some(Response::Done));
        assert_eq!(recorder.take.as_ref().unwrap().file, "take-002.wav");
        let refused = recorder.request(TWO, upload("take-002.wav"));
        assert!(
            matches!(refused, Some(Response::HostRefused(_))),
            "{refused:?}"
        );
        drop(recorder);
        clear(&root);
    }

    /// Review finding C4: a session restart ended a recording for good. At
    /// the same rate it goes on at once in a new part with the gap named;
    /// at another rate it stops and says why.
    #[test]
    fn a_recording_goes_on_after_a_session_restart() {
        let root = root("restart");
        let mut recorder = Recorder::start(&root).unwrap();
        let first = recorder.attach(plan(SampleRate::Hz48000));
        assert_eq!(record(&mut recorder), Some(Response::Done));
        drop(first);
        let _second = recorder.attach(plan(SampleRate::Hz48000));
        assert_eq!(recorder.take.as_ref().unwrap().file, "take-001-2.wav");
        let gap = RecordingGap {
            stopped: "take-001.wav".into(),
            resumed: Some("take-001-2.wav".into()),
            millis: 0,
        };
        assert_eq!(recorder.gaps, [gap]);
        let _third = recorder.attach(plan(SampleRate::Hz96000));
        assert!(recorder.take.is_none());
        assert_eq!(recorder.gaps[1].resumed, None);
        assert!(
            recorder
                .notice
                .as_deref()
                .is_some_and(|why| why.contains("96000 Hz"))
        );
        drop(recorder);
        clear(&root);
    }

    /// Review finding C7: a cue bus's external input or the talkback input
    /// on a Play track got silence: the player fed only channel sources
    /// and tie lines.
    #[test]
    fn the_player_feeds_the_cue_external_input_and_talkback() {
        let mut show = show();
        show.talkback.input = Some(IoChannel(VIRTUAL_BASE + 2));
        assert_eq!(player_reads(&show), 3);
        show.cue_b.external = Some(IoChannel(VIRTUAL_BASE + 4));
        assert_eq!(player_reads(&show), 6);
    }

    /// Review findings R14 and C2: a restart of an upload is checked before
    /// the earlier upload goes, a refused restart leaves the earlier one as
    /// it was, and an accepted one removes the earlier part file through the
    /// ordered file worker; the earlier upload's answers do not touch the
    /// new one. A restart while the last part is with the worker waits.
    #[test]
    fn a_restarted_upload_replaces_the_earlier_one_cleanly() {
        let root = root("restart-upload");
        let mut recorder = Recorder::start(&root).unwrap();
        let upload = |offset, total| RecorderRequest::Upload {
            name: "a.wav".into(),
            chunk: Chunk {
                offset,
                total,
                data: vec![0; 4],
            },
        };
        // Lets the file worker do the queued jobs and the recorder take
        // their answers.
        let settle = |recorder: &mut Recorder| {
            for _ in 0..25 {
                recorder.poll(Instant::now(), &show());
                recorder.take_answers();
                thread::sleep(Duration::from_millis(20));
            }
        };
        let part = |id: u64| root.join("recordings").join(format!(".a.wav.{id}.part"));
        assert_eq!(recorder.request(ONE, upload(0, 8)), None);
        settle(&mut recorder);
        assert!(part(0).exists());
        // Review finding C2 (round 5): a restart whose first part is longer
        // than its file is refused before anything changes: the earlier
        // upload, its part file and the records stay as they were. So does
        // a refused empty restart.
        let refused = recorder.request(ONE, upload(0, 2));
        assert_eq!(refused, Some(Response::Failed(Failure::ChunkOrder)));
        let empty = RecorderRequest::Upload {
            name: "a.wav".into(),
            chunk: Chunk {
                offset: 0,
                total: 0,
                data: Vec::new(),
            },
        };
        let refused = recorder.request(ONE, empty);
        assert!(
            matches!(refused, Some(Response::HostRefused(_))),
            "{refused:?}"
        );
        settle(&mut recorder);
        assert_eq!(recorder.uploads.len(), 1);
        assert_eq!(recorder.uploads[0].id, 0);
        assert!(part(0).exists());
        // An accepted restart: a new upload, and the earlier part file goes.
        assert_eq!(recorder.request(ONE, upload(0, 8)), None);
        settle(&mut recorder);
        assert!(!part(0).exists() && part(1).exists());
        assert_eq!(recorder.request(ONE, upload(4, 8)), None);
        // Its last part is with the worker: a restart waits for its answer.
        let waits = recorder.request(ONE, upload(0, 8));
        assert!(matches!(waits, Some(Response::HostRefused(_))), "{waits:?}");
        drop(recorder);
        clear(&root);
    }

    /// Review finding C3: a new take's name did not count a queued
    /// rename's new name. Every name source counts, through one function.
    #[test]
    fn a_new_take_does_not_take_a_queued_rename_name() {
        let root = root("rename-name");
        fs::create_dir_all(root.join("recordings")).unwrap();
        let format = Format {
            tracks: 1,
            rate: 48_000,
            sample: SampleFormat::Int24,
        };
        let path = root.join("recordings").join("x.wav");
        wav::Writer::new(File::create(path).unwrap(), format)
            .unwrap()
            .finish(0)
            .unwrap();
        let mut recorder = Recorder::start(&root).unwrap();
        let io = recorder.attach(plan(SampleRate::Hz48000));
        until(&mut recorder, |state| !state.files.is_empty());
        let rename = RecorderRequest::Rename {
            from: "x.wav".into(),
            to: "take-001.wav".into(),
        };
        // The file worker answers it later: the name is in use until then.
        assert_eq!(recorder.request(ONE, rename), None);
        assert_eq!(record(&mut recorder), Some(Response::Done));
        assert_eq!(recorder.take.as_ref().unwrap().file, "take-002.wav");
        // The take's writer and the file worker end before the folder goes.
        drop(io);
        until(&mut recorder, |state| {
            state.recording.is_none() && state.files.iter().any(|file| file.name == "take-001.wav")
        });
        drop(recorder);
        clear(&root);
    }

    /// Review finding R3: a file with no frames loaded, and with Loop on
    /// every poll started its pass again on a new reader thread. Load
    /// refuses it; the file stays listed, so its name stays in use.
    #[test]
    fn a_file_with_no_audio_does_not_load() {
        let root = root("no-audio");
        fs::create_dir_all(root.join("recordings")).unwrap();
        let format = Format {
            tracks: 1,
            rate: 48_000,
            sample: SampleFormat::Int24,
        };
        let path = root.join("recordings").join("empty.wav");
        wav::Writer::new(File::create(path).unwrap(), format)
            .unwrap()
            .finish(0)
            .unwrap();
        let mut recorder = Recorder::start(&root).unwrap();
        until(&mut recorder, |state| !state.files.is_empty());
        let refused = recorder.request(ONE, RecorderRequest::Load(Some("empty.wav".into())));
        assert!(
            matches!(&refused, Some(Response::HostRefused(why)) if why == "empty.wav has no audio"),
            "{refused:?}"
        );
        assert!(recorder.player.is_none());
        drop(recorder);
        clear(&root);
    }

    /// Review finding D10: an upload of a file with no frames joined the
    /// folder, a file that Load refuses. The last part's check refuses it.
    #[test]
    fn an_upload_with_no_audio_is_refused() {
        let root = root("upload-no-audio");
        let path = std::env::temp_dir().join(format!("lambda-empty-{}.wav", uuid::Uuid::now_v7()));
        let format = Format {
            tracks: 1,
            rate: 48_000,
            sample: SampleFormat::Int24,
        };
        wav::Writer::new(File::create(&path).unwrap(), format)
            .unwrap()
            .finish(0)
            .unwrap();
        let data = fs::read(&path).unwrap();
        fs::remove_file(path).unwrap();
        let mut recorder = Recorder::start(&root).unwrap();
        let upload = RecorderRequest::Upload {
            name: "empty.wav".into(),
            chunk: Chunk {
                offset: 0,
                total: u64::try_from(data.len()).unwrap(),
                data,
            },
        };
        assert_eq!(recorder.request(ONE, upload), None);
        let refused = Response::HostRefused("empty.wav: it has no audio".into());
        let end = Instant::now() + Duration::from_secs(5);
        while !recorder.take_answers().contains(&(ONE, refused.clone())) {
            assert!(Instant::now() < end, "no refusal came");
            recorder.poll(Instant::now(), &show());
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!root.join("recordings").join("empty.wav").exists());
        drop(recorder);
        clear(&root);
    }

    /// Review finding D10: a new session recomputed the loaded file's length
    /// at its rate and could get 0, a pass that Loop restarts on every poll.
    /// The player unloads such a file and says why.
    #[test]
    fn a_file_with_no_frame_at_the_new_rate_unloads() {
        let root = root("no-frame-at-rate");
        fs::create_dir_all(root.join("recordings")).unwrap();
        let format = Format {
            tracks: 1,
            rate: 384_000,
            sample: SampleFormat::Int24,
        };
        let path = root.join("recordings").join("blip.wav");
        let mut writer = wav::Writer::new(File::create(path).unwrap(), format).unwrap();
        writer.write(&[0; 3]).unwrap();
        writer.finish(0).unwrap();
        let mut recorder = Recorder::start(&root).unwrap();
        until(&mut recorder, |state| !state.files.is_empty());
        let load = RecorderRequest::Load(Some("blip.wav".into()));
        assert_eq!(recorder.request(ONE, load), Some(Response::Done));
        let _io = recorder.attach(plan(SampleRate::Hz48000));
        assert!(recorder.player.is_none());
        assert_eq!(
            recorder.notice.as_deref(),
            Some("blip.wav has no audio at 48000 Hz: the player unloaded it")
        );
        drop(recorder);
        clear(&root);
    }

    /// Review finding C1: the loop's hand-over is one transition rule over
    /// named states. For every state and every Loop and play setting that
    /// a request makes: only a ready next pass goes to the real-time side,
    /// Loop off withdraws a staged or handed-over one, Loop on in the last
    /// block starts again from the start, and a file without Loop stops.
    /// Locate, Unload and a session restart replace the feed or drop the
    /// player, so they withdraw the next pass in any state. A feed is one
    /// pass: Loop off while it reads or plays its tail (`Reading`, `ReadDone`)
    /// waits, so the pass that plays finishes and nothing follows. In the
    /// gap where the real-time side started the next pass and the control
    /// thread has not adopted it (`TookOver`), every request adopts first,
    /// so Loop off, Pause and Locate act on the pass that plays.
    #[test]
    fn the_loop_hand_over_has_one_rule_for_every_state() {
        use LoopAction::{HandOver, Restart, Stage, Stop, TakeOver, Wait, Withdraw};
        use LoopState::{Ended, HandedOver, ReadDone, Reading, Ready, Staged, TookOver};
        // (looping, playing): off and paused, off and playing, on and
        // paused, on and playing.
        let table = [
            (Reading, [Wait, Wait, Wait, Wait]),
            (ReadDone, [Wait, Wait, Stage, Stage]),
            (Ended, [Wait, Stop, Wait, Restart]),
            (Staged, [Withdraw, Withdraw, Wait, Wait]),
            (Ready, [Withdraw, Withdraw, HandOver, HandOver]),
            (HandedOver, [Withdraw, Withdraw, Wait, Wait]),
            (TookOver, [TakeOver, TakeOver, TakeOver, TakeOver]),
        ];
        let settings = [(false, false), (false, true), (true, false), (true, true)];
        for (state, actions) in table {
            for ((looping, playing), action) in settings.into_iter().zip(actions) {
                assert_eq!(
                    loop_action(state, looping, playing),
                    action,
                    "{state:?}, Loop {looping}, playing {playing}"
                );
            }
        }
    }

    /// Review finding C1: at the seam of a loop, the next pass takes over in
    /// the block where the feed plays its last frame, with no silent frame,
    /// when its ring is filled.
    #[test]
    fn a_loop_seam_has_no_silent_frame() {
        let reads = Arc::new(AtomicUsize::new(1));
        let (mut side, mut links) = Virtual::new(FRAMES, 48_000, reads);
        let feed = |frames: usize| {
            let (mut writer, ring) = RingBuffer::new(FRAMES * 2);
            for _ in 0..frames {
                assert!(writer.push(0.5).is_ok());
            }
            let stats = Arc::new(FeedStats::new(1, true));
            (
                writer,
                Feed {
                    ring,
                    tracks: 1,
                    stats,
                },
            )
        };
        let (_first_writer, first) = feed(FRAMES + 10);
        let first_stats = Arc::clone(&first.stats);
        first_stats.eof.store(true, Release);
        assert!(links.feeds.push(first).is_ok());
        let (_next_writer, next) = feed(FRAMES * 2);
        let next_stats = Arc::clone(&next.stats);
        assert!(links.follows.push(next).is_ok());
        assert_no_alloc(|| side.begin(FRAMES));
        assert_eq!(assert_no_alloc(|| side.begin(FRAMES)), 1);
        assert!(side.input(0).unwrap().iter().all(|value| *value > 0.0));
        assert!(first_stats.ended.load(Acquire) && next_stats.pass.load(Acquire) == PASS_STARTED);
        assert_eq!(next_stats.played.load(Relaxed), (FRAMES - 10) as u64);
    }

    /// Review finding R13: Loop switched on after the reader read a short
    /// file to its end only set a flag, and playback stopped at the end.
    /// The next pass now starts from the start, for as long as Loop is on.
    #[test]
    fn loop_switched_on_late_plays_the_file_again() {
        let root = root("late-loop");
        fs::create_dir_all(root.join("recordings")).unwrap();
        let format = Format {
            tracks: 1,
            rate: 48_000,
            sample: SampleFormat::Float32,
        };
        let path = root.join("recordings").join("short.wav");
        let mut writer = wav::Writer::new(File::create(&path).unwrap(), format).unwrap();
        let mut bytes = Vec::new();
        wav::encode(
            SampleFormat::Float32,
            std::iter::repeat_n(0.5, 2_400),
            &mut bytes,
        );
        writer.write(&bytes).unwrap();
        writer.finish(0).unwrap();
        let mut recorder = Recorder::start(&root).unwrap();
        let mut io = recorder.attach(plan(SampleRate::Hz48000));
        until(&mut recorder, |state| !state.files.is_empty());
        let mut block = |recorder: &mut Recorder| {
            recorder.poll(Instant::now(), &show());
            io.begin(FRAMES);
            io.end();
            thread::sleep(Duration::from_millis(1));
        };
        let load = RecorderRequest::Load(Some("short.wav".into()));
        assert_eq!(recorder.request(ONE, load), Some(Response::Done));
        let end = Instant::now() + Duration::from_secs(5);
        // The reader reads the whole file ahead and ends.
        while !(recorder.player.as_ref().unwrap().feed.iter())
            .any(|(_, stats)| stats.eof.load(Acquire))
        {
            assert!(Instant::now() < end, "the feed did not start");
            block(&mut recorder);
        }
        assert_eq!(
            recorder.request(ONE, RecorderRequest::Play),
            Some(Response::Done)
        );
        for _ in 0..10 {
            block(&mut recorder);
        }
        let first = Arc::clone(&recorder.player.as_ref().unwrap().feed.as_ref().unwrap().1);
        assert_eq!(
            recorder.request(ONE, RecorderRequest::Loop(true)),
            Some(Response::Done)
        );
        // The file is 2400 frames: play past its end.
        for _ in 0..120 {
            block(&mut recorder);
        }
        let player = recorder.player.as_ref().unwrap();
        assert!(player.playing);
        let (_, now) = player.feed.as_ref().unwrap();
        assert!(!Arc::ptr_eq(&first, now) && now.played.load(Relaxed) > 0);
        drop(recorder);
        clear(&root);
    }

    /// Review finding C3 (round 5): a just-written name left the names in
    /// use before a listing held it, so a take could take it again. It
    /// stays reserved until a listing read after the write comes; one that
    /// was already running does not free it.
    #[test]
    fn a_written_name_stays_reserved_until_a_later_listing() {
        let root = root("recent-name");
        let mut recorder = Recorder::start(&root).unwrap();
        recorder.event(Event::Closed(9, "take-001.wav".into()));
        let request = recorder.pokes;
        // A listing read before the take closed: the name stays reserved.
        recorder.event(Event::Listing(Vec::new(), None, request - 1));
        assert_eq!(recorder.new_base(), "take-002");
        assert!(recorder.taken("take-001.wav", false, None));
        // A listing read after it: the folder speaks for the name now.
        recorder.event(Event::Listing(Vec::new(), None, request));
        assert_eq!(recorder.new_base(), "take-001");
        drop(recorder);
        clear(&root);
    }

    /// Review finding C1 (round 5): with Loop on, the reader read later
    /// passes into the feed, so Loop off let the file play on while the
    /// position stood at the end. A feed is one pass now: Loop off during
    /// the second pass ends at its end, and the position follows the audio.
    #[test]
    fn loop_off_ends_at_the_end_of_the_pass_that_plays() {
        let root = root("loop-off");
        fs::create_dir_all(root.join("recordings")).unwrap();
        let format = Format {
            tracks: 1,
            rate: 48_000,
            sample: SampleFormat::Float32,
        };
        let path = root.join("recordings").join("short.wav");
        let mut writer = wav::Writer::new(File::create(&path).unwrap(), format).unwrap();
        let mut bytes = Vec::new();
        wav::encode(
            SampleFormat::Float32,
            std::iter::repeat_n(0.5, 2_400),
            &mut bytes,
        );
        writer.write(&bytes).unwrap();
        writer.finish(0).unwrap();
        let mut recorder = Recorder::start(&root).unwrap();
        let mut io = recorder.attach(plan(SampleRate::Hz48000));
        until(&mut recorder, |state| !state.files.is_empty());
        let mut block = |recorder: &mut Recorder| {
            recorder.poll(Instant::now(), &show());
            io.begin(FRAMES);
            io.end();
            thread::sleep(Duration::from_millis(1));
        };
        let load = RecorderRequest::Load(Some("short.wav".into()));
        assert_eq!(recorder.request(ONE, load), Some(Response::Done));
        assert_eq!(
            recorder.request(ONE, RecorderRequest::Loop(true)),
            Some(Response::Done)
        );
        let end = Instant::now() + Duration::from_secs(5);
        while recorder.player.as_ref().unwrap().feed.is_none() {
            assert!(Instant::now() < end, "the feed did not start");
            block(&mut recorder);
        }
        let first = Arc::clone(&recorder.player.as_ref().unwrap().feed.as_ref().unwrap().1);
        assert_eq!(
            recorder.request(ONE, RecorderRequest::Play),
            Some(Response::Done)
        );
        // Into the second pass.
        while recorder
            .player
            .as_ref()
            .unwrap()
            .feed
            .as_ref()
            .is_none_or(|(_, feed)| Arc::ptr_eq(feed, &first) || feed.played.load(Relaxed) == 0)
        {
            assert!(Instant::now() < end, "the second pass did not start");
            block(&mut recorder);
        }
        assert_eq!(first.played.load(Relaxed), 2_400);
        let second = Arc::clone(&recorder.player.as_ref().unwrap().feed.as_ref().unwrap().1);
        assert_eq!(
            recorder.player.as_ref().unwrap().position(),
            second.played.load(Relaxed)
        );
        assert_eq!(
            recorder.request(ONE, RecorderRequest::Loop(false)),
            Some(Response::Done)
        );
        for _ in 0..120 {
            block(&mut recorder);
        }
        let player = recorder.player.as_ref().unwrap();
        assert!(!player.playing);
        assert_eq!(second.played.load(Relaxed), 2_400);
        assert_eq!(player.position(), player.length);
        drop(recorder);
        clear(&root);
    }

    /// Review finding R1 (round 6): in the gap between the real-time side
    /// starting a loop's next pass and the control thread adopting it, Loop
    /// off withdrew the pass that played. The start and the withdraw are one
    /// atomic decision: here the pass starts between the control thread's
    /// read and its withdraw, the withdraw fails and reports the pass back,
    /// and the pass plays to its own end. A withdraw that comes first wins:
    /// the pass never plays.
    #[test]
    fn a_pass_that_started_in_the_gap_plays_to_its_end() {
        let run = |withdraw_first: bool| {
            let reads = Arc::new(AtomicUsize::new(1));
            let (mut side, mut links) = Virtual::new(FRAMES, 48_000, reads);
            let feed = |frames: usize| {
                let (mut writer, ring) = RingBuffer::new(FRAMES * 4);
                for _ in 0..frames {
                    assert!(writer.push(0.5).is_ok());
                }
                let stats = Arc::new(FeedStats::new(1, true));
                stats.eof.store(true, Release);
                (
                    writer,
                    Feed {
                        ring,
                        tracks: 1,
                        stats,
                    },
                )
            };
            let (_w1, first) = feed(FRAMES / 2);
            assert!(links.feeds.push(first).is_ok());
            let (_w2, next) = feed(FRAMES * 3);
            let stats = Arc::clone(&next.stats);
            assert!(links.follows.push(next).is_ok());
            let mut handed = Next::HandedOver(Arc::clone(&stats));
            // The control thread reads: the pass has not started.
            assert_eq!(stats.pass.load(Acquire), PASS_WAITING);
            if withdraw_first {
                assert!(handed.withdraw().is_none());
            }
            // The real-time side plays the feed's end, and the pass if it may.
            assert_no_alloc(|| side.begin(FRAMES));
            let reported = handed.withdraw();
            for _ in 0..4 {
                assert_no_alloc(|| side.begin(FRAMES));
            }
            (
                reported.is_some(),
                stats.played.load(Relaxed),
                stats.stop.load(Acquire),
            )
        };
        // The pass started first: the withdraw reports it, it plays all
        // its frames and nothing stops it.
        assert_eq!(run(false), (true, (FRAMES * 3) as u64, false));
        // The withdraw came first: the pass never plays.
        assert_eq!(run(true), (false, 0, false));
    }

    /// Review finding C2 (pass 7): the loop state read the next pass's
    /// state before the feed's end. When the real-time side started the
    /// pass between the two reads, the state was "ended" with a started
    /// pass, and the poll restarted the file. The end is read first now: a
    /// pass that starts between the reads is a take-over.
    #[test]
    fn a_pass_that_starts_between_the_reads_is_taken_over() {
        let reads = Arc::new(AtomicUsize::new(1));
        let (mut side, mut links) = Virtual::new(FRAMES, 48_000, reads);
        let feed = |frames: usize| {
            let (mut writer, ring) = RingBuffer::new(FRAMES * 4);
            for _ in 0..frames {
                assert!(writer.push(0.5).is_ok());
            }
            let stats = Arc::new(FeedStats::new(1, true));
            stats.eof.store(true, Release);
            (
                writer,
                Feed {
                    ring,
                    tracks: 1,
                    stats,
                },
            )
        };
        let (_w1, first) = feed(FRAMES / 2);
        let feed_stats = Arc::clone(&first.stats);
        assert!(links.feeds.push(first).is_ok());
        let (_w2, next) = feed(FRAMES * 3);
        let next_stats = Arc::clone(&next.stats);
        assert!(links.follows.push(next).is_ok());
        let file = RecordingFile {
            name: "short.wav".into(),
            tracks: 1,
            rate: 48_000,
            format: SampleFormat::Float32,
            frames: (FRAMES / 2) as u64,
            bytes: 0,
            lost: 0,
            kind: FileKind::Wav,
        };
        let player = Loaded {
            file,
            length: (FRAMES / 2) as u64,
            looping: true,
            playing: true,
            position: 0,
            feed: Some((0, Arc::clone(&feed_stats))),
            pending: None,
            next: Next::HandedOver(next_stats),
        };
        // The first read: the feed has not ended.
        let ended = feed_stats.ended.load(Acquire);
        // The real-time side plays the feed's end and starts the next pass.
        assert_no_alloc(|| side.begin(FRAMES));
        // The second read sees the started pass: a take-over, not a restart.
        let state = player.state_after(ended, &feed_stats);
        assert_eq!(state, LoopState::TookOver);
        assert_eq!(loop_action(state, true, true), LoopAction::TakeOver);
        assert_eq!(player.loop_state(), Some(LoopState::TookOver));
    }

    /// Review finding R1 (pass 7b): Play read the feed's end with its own
    /// reads, so a pass that the real-time side started between the
    /// request's adopt and Play's decision restarted the file. Play now
    /// decides through the loop state: it takes the pass over.
    #[test]
    fn play_in_the_gap_takes_the_started_pass_over() {
        let root = root("play-gap");
        let mut recorder = Recorder::start(&root).unwrap();
        let mut io = recorder.attach(plan(SampleRate::Hz48000));
        let feed = |frames: usize| {
            let (mut writer, ring) = RingBuffer::new(FRAMES * 4);
            for _ in 0..frames {
                assert!(writer.push(0.5).is_ok());
            }
            let stats = Arc::new(FeedStats::new(1, true));
            stats.eof.store(true, Release);
            (
                writer,
                Feed {
                    ring,
                    tracks: 1,
                    stats,
                },
            )
        };
        let (_w1, first) = feed(FRAMES / 2);
        let first_stats = Arc::clone(&first.stats);
        let (_w2, next) = feed(FRAMES * 3);
        let next_stats = Arc::clone(&next.stats);
        let links = recorder.links.as_mut().unwrap();
        assert!(links.feeds.push(first).is_ok());
        assert!(links.follows.push(next).is_ok());
        recorder.player = Some(Loaded {
            file: RecordingFile {
                name: "short.wav".into(),
                tracks: 1,
                rate: 48_000,
                format: SampleFormat::Float32,
                frames: (FRAMES / 2) as u64,
                bytes: 0,
                lost: 0,
                kind: FileKind::Wav,
            },
            length: (FRAMES / 2) as u64,
            looping: true,
            playing: true,
            position: 0,
            feed: Some((0, first_stats)),
            pending: None,
            next: Next::HandedOver(Arc::clone(&next_stats)),
        });
        // The request's adopt finds nothing started.
        recorder.player.as_mut().unwrap().adopt_started();
        // The real-time side plays the feed's end and starts the next pass.
        io.begin(FRAMES);
        io.end();
        assert!(recorder.play().is_ok());
        let player = recorder.player.as_ref().unwrap();
        assert!(player.pending.is_none(), "Play restarted the file");
        assert!(
            player
                .feed
                .as_ref()
                .is_some_and(|(_, feed)| Arc::ptr_eq(feed, &next_stats))
        );
        drop(recorder);
        clear(&root);
    }

    /// Review finding R2 (pass 7c): paused at the end of the file (a locate
    /// there), Play resumed the feed that starts at the end and played
    /// nothing. Such a feed counts as ended: Play starts from frame 0 on the
    /// first press, with the feed still pending and with it adopted.
    #[test]
    fn play_at_the_end_starts_from_the_start() {
        let root = root("play-at-end");
        fs::create_dir_all(root.join("recordings")).unwrap();
        let format = Format {
            tracks: 1,
            rate: 48_000,
            sample: SampleFormat::Float32,
        };
        let path = root.join("recordings").join("short.wav");
        let mut writer = wav::Writer::new(File::create(&path).unwrap(), format).unwrap();
        let mut bytes = Vec::new();
        wav::encode(
            SampleFormat::Float32,
            std::iter::repeat_n(0.5, 2_400),
            &mut bytes,
        );
        writer.write(&bytes).unwrap();
        writer.finish(0).unwrap();
        let mut recorder = Recorder::start(&root).unwrap();
        let mut io = recorder.attach(plan(SampleRate::Hz48000));
        until(&mut recorder, |state| !state.files.is_empty());
        let load = RecorderRequest::Load(Some("short.wav".into()));
        assert_eq!(recorder.request(ONE, load), Some(Response::Done));
        for adopted in [false, true] {
            let locate = RecorderRequest::Locate(2_400);
            assert_eq!(recorder.request(ONE, locate), Some(Response::Done));
            if adopted {
                let end = Instant::now() + Duration::from_secs(5);
                while recorder.player.as_ref().unwrap().pending.is_some() {
                    assert!(
                        Instant::now() < end,
                        "the feed did not go to the real-time side"
                    );
                    recorder.poll(Instant::now(), &show());
                    io.begin(FRAMES);
                    io.end();
                    thread::sleep(Duration::from_millis(1));
                }
                let player = recorder.player.as_ref().unwrap();
                assert_eq!(player.feed.as_ref().map(|(start, _)| *start), Some(2_400));
            }
            assert_eq!(
                recorder.request(ONE, RecorderRequest::Play),
                Some(Response::Done)
            );
            let player = recorder.player.as_ref().unwrap();
            assert_eq!(
                player.pending.as_ref().map(|(start, _)| *start),
                Some(0),
                "adopted: {adopted}"
            );
            assert_eq!(
                recorder.request(ONE, RecorderRequest::Pause),
                Some(Response::Done)
            );
        }
        drop(recorder);
        clear(&root);
    }
}
