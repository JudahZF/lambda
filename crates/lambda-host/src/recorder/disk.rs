//! The recorder's disk threads: the writer of a take, the reader of a
//! feed, the folder listing and the file worker of transfers, deletes and
//! renames. Each reports to the control thread through [`Event`]s; none
//! blocks the real-time side, and the control thread does no file I/O for
//! them.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering::{Relaxed, Release};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use lambda_engine::control::ClientId;
use lambda_protocol::{
    Chunk, FileKind, MAX_CHUNK, RECORDER_RESERVE_BYTES, RecordingFile, RequestId, Response,
};
use rtrb::{Consumer, Producer};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Async, FixedAsync, Indexing, Resampler, SincInterpolationParameters};

use super::rt::{FeedStats, TakeStats};
use super::source::{self, Info, Source};
use super::wav::{self, Format, Writer};

/// How often a disk thread looks at its ring.
const POLL: Duration = Duration::from_millis(20);
/// How often the writer updates the header and checks the free space.
const UPDATE: Duration = Duration::from_secs(1);
/// The most frames that the reader reads at once.
const READ_FRAMES: usize = 4096;

/// The client and the request that a file job answers.
pub(super) type Asker = (ClientId, RequestId);

/// What a disk thread tells the control thread.
#[derive(Debug)]
pub(super) enum Event {
    /// Take `0` closed its file, named `1`.
    Closed(u64, String),
    /// Something went wrong, in words.
    Failed(String),
    /// The folder now: its files by name and the free bytes, read after the
    /// request with this number came (0: the first listing).
    Listing(Vec<RecordingFile>, Option<u64>, u64),
    /// A file job ended with this answer.
    Answered {
        /// Who asked.
        to: Asker,
        /// The answer.
        response: Response,
        /// The job changed the folder (a delete, a rename, the last part
        /// of an upload) or failed so: the answer is also the notice.
        public: bool,
        /// The upload with this ID ended, done or failed.
        upload: Option<u64>,
        /// The folder names that a delete or a rename changed, or tried to.
        names: Vec<String>,
    },
}

/// The free bytes on the disk of `path`, if the system says.
pub(super) fn free_bytes(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        let stat = rustix::fs::statvfs(path).ok()?;
        Some(stat.f_bavail.saturating_mul(stat.f_frsize))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Moves `from` to `to`, never over a file that is there.
fn publish(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(io::Error::from)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        if to.exists() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        fs::rename(from, to)
    }
}

/// Starts the writer of take `id`: the new file `path` in `format`, from
/// `ring` until the real-time side drops the ring's other end and the
/// ring is empty. At its end the file keeps the frames that the take lost.
pub(super) fn write(
    id: u64,
    path: PathBuf,
    format: Format,
    ring: Consumer<f32>,
    stats: Arc<TakeStats>,
    events: Sender<Event>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("lambda-recorder".into())
        .spawn(move || {
            if let Err(error) = run_writer(&path, format, ring, &stats, &events) {
                stats.stop.store(true, Release);
                let _ = events.send(Event::Failed(format!("The recording stopped: {error}")));
            }
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            let _ = events.send(Event::Closed(id, name.unwrap_or_default()));
        })
        .map(drop)
}

fn run_writer(
    path: &Path,
    format: Format,
    mut ring: Consumer<f32>,
    stats: &TakeStats,
    events: &Sender<Event>,
) -> io::Result<()> {
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let mut writer = Writer::new(file, format)?;
    let tracks = usize::from(format.tracks);
    let folder = path.parent().unwrap_or(path);
    let mut bytes = Vec::new();
    let mut update = Instant::now() + UPDATE;
    loop {
        // Read before the drain: the real-time side wrote its last block before
        // it dropped its end.
        let abandoned = ring.is_abandoned();
        let whole = ring.slots() - ring.slots() % tracks;
        if whole > 0 {
            let chunk = ring
                .read_chunk(whole)
                .map_err(|_| io::Error::other("the ring lost samples"))?;
            bytes.clear();
            let (first, second) = chunk.as_slices();
            wav::encode(format.sample, first, &mut bytes);
            wav::encode(format.sample, second, &mut bytes);
            chunk.commit_all();
            writer.write(&bytes)?;
        }
        if abandoned && ring.is_empty() {
            return writer.finish(stats.dropped.load(Relaxed));
        }
        if Instant::now() >= update {
            writer.update()?;
            update = Instant::now() + UPDATE;
            if free_bytes(folder).is_some_and(|free| free < RECORDER_RESERVE_BYTES)
                && !stats.stop.swap(true, Release)
            {
                let _ = events.send(Event::Failed(
                    "The recording stopped: the disk has less than 1 GiB free".into(),
                ));
            }
        }
        thread::sleep(POLL);
    }
}

/// A feed to read: the file, its facts, the engine rate, and the frame of
/// the file to start at.
pub(super) struct Reading {
    pub path: PathBuf,
    pub info: Info,
    pub rate: u32,
    pub start: u64,
}

/// Starts the reader of a feed into `ring` until the real-time side drops
/// the ring's other end. A file at another rate than the engine goes
/// through a resampler here, never in the real-time path.
pub(super) fn read(
    reading: Reading,
    ring: Producer<f32>,
    stats: Arc<FeedStats>,
    events: Sender<Event>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("lambda-player".into())
        .spawn(move || {
            if let Err(error) = run_reader(&reading, ring, &stats) {
                let name = reading.path.file_name().map(|name| name.to_string_lossy());
                let name = name.unwrap_or_default();
                let _ = events.send(Event::Failed(format!("{name} did not play: {error}")));
            }
            // A reader that stopped gives no more frames: the feed ends.
            stats.eof.store(true, Release);
            stats.ready.store(true, Release);
        })
        .map(drop)
}

/// The resampler from `from` Hz to `to` Hz for `tracks`: rubato's
/// asynchronous sinc resampler with its default filter, 256 taps with a
/// Blackman-Harris window and an automatic cutoff, and cubic interpolation
/// between 128 sinc phases.
fn resampler(from: u32, to: u32, tracks: usize) -> io::Result<Async<f32>> {
    let ratio = f64::from(to) / f64::from(from);
    let parameters = SincInterpolationParameters::default();
    Async::new_sinc(
        ratio,
        1.0,
        &parameters,
        READ_FRAMES,
        tracks,
        FixedAsync::Input,
    )
    .map_err(io::Error::other)
}

fn run_reader(reading: &Reading, mut ring: Producer<f32>, stats: &FeedStats) -> io::Result<()> {
    let Reading {
        path, info, rate, ..
    } = reading;
    let tracks = usize::from(info.format.tracks);
    let mut source = Source::open(path, info, reading.start)?;
    let mut resampler = (info.format.rate != *rate)
        .then(|| resampler(info.format.rate, *rate, tracks))
        .transpose()?;
    let room = resampler
        .as_ref()
        .map_or(READ_FRAMES, Resampler::output_frames_max);
    let mut input = vec![0.0; READ_FRAMES * tracks];
    let mut output = vec![0.0; room * tracks];
    // The resampler's first output frames are its delay: drop them, so the
    // file starts at its start.
    let mut delay = resampler.as_ref().map_or(0, Resampler::output_delay);
    // The frames that the file gives at the engine rate, from where it
    // reads: the resampler's last chunk and its flush give more, which go.
    let frames_from =
        |from: u64| super::scale(info.frames - from.min(info.frames), info.format.rate, *rate);
    let mut left = frames_from(reading.start);
    // The file frames read and the engine frames given since the last open.
    let mut read_frames: u64 = 0;
    let mut pushed: u64 = 0;
    // At the end of the file without a loop: the resampler gives its delay
    // from chunks of silence.
    let mut ending = false;
    while !ring.is_abandoned() {
        if ring.slots() / tracks < room {
            // The ring is full: the real-time side can start.
            stats.ready.store(true, Release);
            thread::sleep(POLL);
            continue;
        }
        let want = resampler
            .as_ref()
            .map_or(READ_FRAMES, Resampler::input_frames_next);
        let read = if ending {
            0
        } else {
            source.read(&mut input[..want * tracks], tracks)?
        };
        read_frames = read_frames.saturating_add(read as u64);
        if read == 0 && !ending {
            // The file may have become shorter since the listing: from here
            // on, what it gave counts.
            left = super::scale(read_frames, info.format.rate, *rate).saturating_sub(pushed);
            // A feed is one pass: a loop's next pass is a feed of its own.
            ending = resampler.is_some() && left > 0;
            if !ending {
                return Ok(());
            }
        }
        let (samples, frames) = match &mut resampler {
            None => (&input[..read * tracks], read),
            Some(resampler) => {
                let input = InterleavedSlice::new(&input[..], tracks, READ_FRAMES)
                    .map_err(io::Error::other)?;
                let mut out = InterleavedSlice::new_mut(&mut output[..], tracks, room)
                    .map_err(io::Error::other)?;
                let indexing = Indexing {
                    input_offset: 0,
                    output_offset: 0,
                    partial_len: (read < want).then_some(read),
                    active_channels_mask: None,
                };
                let (_, written) = resampler
                    .process_into_buffer(&input, &mut out, Some(&indexing))
                    .map_err(io::Error::other)?;
                let skip = delay.min(written);
                delay -= skip;
                (&output[skip * tracks..written * tracks], written - skip)
            }
        };
        let frames = frames.min(usize::try_from(left).unwrap_or(usize::MAX));
        left -= frames as u64;
        pushed = pushed.saturating_add(frames as u64);
        ring.push_entire_slice(&samples[..frames * tracks])
            .map_err(|_| io::Error::other("the ring has no room"))?;
        if ending && left == 0 {
            return Ok(());
        }
    }
    Ok(())
}

/// Starts the folder listing: it reads `folder` now and after each
/// request on the returned sender, a number that the listing gives back
/// with the folder it read after that request came. It ends when the
/// sender drops.
pub(super) fn list(folder: PathBuf, events: Sender<Event>) -> io::Result<Sender<u64>> {
    let (poke, requests): (Sender<u64>, Receiver<u64>) = mpsc::channel();
    thread::Builder::new()
        .name("lambda-recordings".into())
        .spawn(move || {
            let mut served = 0;
            loop {
                let listing = Event::Listing(files(&folder), free_bytes(&folder), served);
                let Some(request) = (events.send(listing).ok()).and_then(|()| requests.recv().ok())
                else {
                    return;
                };
                // Requests that came meanwhile need no listing of their own.
                served = requests.try_iter().fold(request, u64::max);
            }
        })?;
    Ok(poke)
}

/// The WAV and FLAC files of `folder` that the player plays, by name.
fn files(folder: &Path) -> Vec<RecordingFile> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<RecordingFile> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            let kind = source::kind(&name).filter(|_| !name.starts_with('.'))?;
            let info = source::probe(&entry.path(), kind).ok()?;
            Some(RecordingFile {
                bytes: entry.metadata().ok()?.len(),
                name,
                tracks: info.format.tracks,
                rate: info.format.rate,
                format: info.format.sample,
                frames: info.frames,
                lost: info.lost,
                kind,
            })
        })
        .collect();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

/// A job of the file worker.
pub(super) enum Job {
    /// Read the part of `path` from `offset`.
    Read {
        to: Asker,
        path: PathBuf,
        offset: u64,
    },
    /// Write the part of an upload at `offset` of the part file `part`;
    /// offset 0 starts it. With `publish`, it is the last part: check
    /// that the player plays the file, then move it there.
    Write {
        to: Asker,
        upload: u64,
        name: String,
        part: PathBuf,
        offset: u64,
        data: Vec<u8>,
        publish: Option<(PathBuf, FileKind)>,
    },
    /// Remove the part file of an upload that ended without its end: one
    /// that failed, expired or started again.
    Drop(PathBuf),
    /// Delete `path`.
    Delete { to: Asker, path: PathBuf },
    /// Move `from` to `into`, never over a file.
    Rename {
        to: Asker,
        from: PathBuf,
        into: PathBuf,
    },
}

/// Starts the file worker: it does the jobs of the returned sender in
/// order. It ends when the sender drops.
pub(super) fn worker(events: Sender<Event>) -> io::Result<Sender<Job>> {
    let (jobs, inbox): (Sender<Job>, Receiver<Job>) = mpsc::channel();
    thread::Builder::new()
        .name("lambda-recordings-io".into())
        .spawn(move || {
            for job in inbox {
                if let Some(event) = run_job(job)
                    && events.send(event).is_err()
                {
                    return;
                }
            }
        })?;
    Ok(jobs)
}

/// Does one job; the event that answers it.
fn run_job(job: Job) -> Option<Event> {
    let name = |path: &Path| {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        name.unwrap_or_default()
    };
    let answer = |to, result: Result<Response, String>, public, upload, names| Event::Answered {
        to,
        response: result.unwrap_or_else(Response::HostRefused),
        public,
        upload,
        names,
    };
    match job {
        Job::Read { to, path, offset } => Some(answer(
            to,
            read_part(&path, offset),
            false,
            None,
            Vec::new(),
        )),
        Job::Write {
            to,
            upload,
            name,
            part,
            offset,
            data,
            publish,
        } => {
            let last = publish.is_some();
            // A failed part leaves the part file: the control thread ends
            // the upload and removes it, the one path that does.
            let result = write_part(&part, offset, &data, publish.as_ref())
                .map(|()| Response::Done)
                .map_err(|why| format!("{name}: {why}"));
            let ended = (last || result.is_err()).then_some(upload);
            let public = ended.is_some();
            Some(answer(to, result, public, ended, Vec::new()))
        }
        Job::Drop(part) => {
            let _ = fs::remove_file(part);
            None
        }
        Job::Delete { to, path } => {
            let file = name(&path);
            let result = fs::remove_file(&path)
                .map(|()| Response::Done)
                .map_err(|error| format!("{file} was not deleted: {error}"));
            Some(answer(to, result, true, None, vec![file]))
        }
        Job::Rename { to, from, into } => {
            let (from_name, into_name) = (name(&from), name(&into));
            let result = publish(&from, &into)
                .map(|()| Response::Done)
                .map_err(|error| {
                    if error.kind() == io::ErrorKind::AlreadyExists {
                        format!("The folder has a file named {into_name}")
                    } else {
                        format!("{from_name} was not renamed: {error}")
                    }
                });
            Some(answer(to, result, true, None, vec![from_name, into_name]))
        }
    }
}

/// At most [`MAX_CHUNK`] bytes of `path` from `offset`.
fn read_part(path: &Path, offset: u64) -> Result<Response, String> {
    let read = || -> io::Result<Chunk> {
        let mut file = File::open(path)?;
        let total = file.metadata()?.len();
        let offset = offset.min(total);
        file.seek(SeekFrom::Start(offset))?;
        let size = usize::try_from(total - offset).map_or(MAX_CHUNK, |left| left.min(MAX_CHUNK));
        let mut data = vec![0; size];
        file.read_exact(&mut data)?;
        Ok(Chunk {
            offset,
            total,
            data,
        })
    };
    read()
        .map(Response::RecordingChunk)
        .map_err(|error| format!("It did not read: {error}"))
}

/// Writes `data` at `offset` of the part file; after the last part, checks
/// the file and moves it to its place.
fn write_part(
    part: &Path,
    offset: u64,
    data: &[u8],
    publish_to: Option<&(PathBuf, FileKind)>,
) -> Result<(), String> {
    let written = || -> io::Result<()> {
        let mut file = if offset == 0 {
            File::create(part)?
        } else {
            OpenOptions::new().append(true).open(part)?
        };
        file.write_all(data)?;
        if publish_to.is_some() {
            file.sync_all()?;
        }
        Ok(())
    };
    written().map_err(|error| format!("it was not written: {error}"))?;
    let Some((place, kind)) = publish_to else {
        return Ok(());
    };
    let info =
        source::probe(part, *kind).map_err(|why| format!("the player does not play it: {why}"))?;
    // The listing keeps a take with no audio (its name stays in use), but
    // the player does not load one, so an upload of one is refused.
    if info.frames == 0 {
        return Err("it has no audio".into());
    }
    publish(part, place).map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            "the folder has a file of that name now".to_owned()
        } else {
            format!("it was not moved into the folder: {error}")
        }
    })
}
