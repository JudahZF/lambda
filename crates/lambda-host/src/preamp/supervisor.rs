//! The supervisor of one preamp driver: its process, the threads that read
//! and write its pipes and drain its error output, the limits of plan
//! section 04, silence, restarts, and the boxes that it announced.
//!
//! **Threads.** Each process has a reader, a writer and an error thread.
//! The reader merges what it reads into a [`Mailbox`]: the newest state of
//! each input, each new or changed box, the driver's hello, the time of
//! the last message and a count of what it dropped. So a flood of states
//! keeps only the newest of each input, its memory is bounded by the
//! inputs that the driver announced, and the control thread only takes
//! the mailbox, under a lock that the reader holds for a merge only. The
//! writer takes messages from a queue of [`QUEUE`]. The error thread logs
//! each line of the error output with the driver's name, cut to
//! [`LOG_LINE`] bytes. No call of the control thread waits for the driver:
//! a stop drops the queue (so the writer closes the driver's input) and
//! hands the child to a thread that waits [`STOP_WAIT`], then kills it and
//! reaps it. A process is stopped and reaped on every path: a start that
//! is left while its thread runs (a stop, a new setting) is handed to a
//! thread that waits for it and stops what it gives, and a process that
//! drops without a stop stops then.
//!
//! **Limits.** A message over 64 KiB, or one that is not CBOR, ends the
//! reader with the reason, and the driver stops. A message of a known kind
//! that does not match the schema is dropped and counted. At most 64 boxes
//! for a driver in total, across its processes, and 128 inputs a box are
//! taken; more are left out and counted, as is a state of an input that
//! the driver did not announce. A start forgets the boxes that the show
//! does not name. Names are cut to 128 bytes.
//!
//! **Numbers.** Each set carries the next number of the supervisor, which
//! rises across the driver's processes; each state carries the driver's
//! `done` to the preamp part ([`PreampState::done`]).
//!
//! **Silence.** An input with no state for [`OFFLINE`] reads Offline. A
//! driver that sends nothing for [`SILENCE`] is stopped as one that
//! stopped: what waited in its pipe dies with it.
//!
//! **Restarts.** A driver that stops starts again after a back-off from
//! [`FIRST_BACKOFF`] to [`LAST_BACKOFF`]. After [`RESTART_LIMIT`] starts in
//! [`RESTART_WINDOW`] it stays stopped until the operator starts it. Each
//! start, on a thread of its own, copies the package to a fresh run copy,
//! hashes the copy and runs the program of the copy: a package that
//! changed since the operator turned it on does not run, and what runs is
//! what was hashed ([`package::copy_for_run`]).

use std::collections::{BTreeMap, VecDeque};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_model::{PreampTarget, PreampValue, PreampValues};
use lambda_preamp_driver::{
    self as wire, DriverMessage, HostMessage, MAX_DEVICES, MAX_INPUTS, MAX_TEXT_BYTES, Message,
    PROTOCOL,
};
use lambda_protocol::{DriverState, GainSpan, HighPassRange, PackageHash, PreampOffer};

use super::package;
use super::{PreampInfo, PreampState};

/// A driver that sends no message for this long is stopped.
pub const SILENCE: Duration = Duration::from_secs(10);
/// An input with no state for this long reads Offline.
pub const OFFLINE: Duration = Duration::from_secs(10);
/// How long a stop waits for the driver to exit after its input closes.
pub const STOP_WAIT: Duration = Duration::from_secs(1);
/// The most starts of a driver in [`RESTART_WINDOW`].
pub const RESTART_LIMIT: usize = 5;
/// The window of [`RESTART_LIMIT`].
pub const RESTART_WINDOW: Duration = Duration::from_mins(1);
/// The first back-off before a start after a stop.
pub const FIRST_BACKOFF: Duration = Duration::from_secs(1);
/// The longest back-off.
pub const LAST_BACKOFF: Duration = Duration::from_secs(30);
/// The most messages that wait for the writer thread.
pub const QUEUE: usize = 1024;
/// The most bytes of one logged line of a driver's error output.
pub const LOG_LINE: usize = 512;

/// Why the reader stops when the driver closes its output.
const CLOSED: &str = "the driver closed its output";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A box's device ID and an input number.
pub type InputKey = (String, u16);

/// The newest state of an input: its values (`None`: it does not answer),
/// its box's boot number, and its `done`.
pub type Newest = (Option<wire::Values>, Option<u64>, Option<u64>);

/// What the reader thread hands to the control thread.
#[derive(Debug, Default)]
pub struct Mailbox {
    /// The driver's hello.
    pub hello: Option<wire::DriverHello>,
    /// New or changed boxes, in order, each ID once.
    pub devices: Vec<wire::Device>,
    /// The newest state of each input, with the boot number of its box.
    pub states: BTreeMap<InputKey, Newest>,
    /// When the last message came.
    pub heard: Option<Instant>,
    /// Messages and parts of messages dropped.
    pub dropped: u64,
    /// Why the reader stopped.
    pub end: Option<String>,
}

/// Reads the driver's messages from `output` into `mailbox` until it
/// closes or breaks.
pub fn read_driver(mut output: impl Read, mailbox: &Mutex<Mailbox>) {
    // The inputs of each box that the driver announced, for the limits.
    let mut announced: Vec<(String, Vec<u16>)> = Vec::new();
    let mut hello_seen = false;
    loop {
        let message = wire::read_frame(&mut output).and_then(|bytes| DriverMessage::decode(&bytes));
        let mut mailbox = lock(mailbox);
        match message {
            Ok(message) => {
                mailbox.heard = Some(Instant::now());
                if let Some(message) = message {
                    if matches!(message, DriverMessage::Hello(_)) {
                        hello_seen = true;
                    } else if !hello_seen {
                        mailbox.end = Some("the driver sent a message before its hello".into());
                        return;
                    }
                    take(&mut mailbox, &mut announced, message);
                }
            }
            Err(wire::Error::Invalid(_)) => {
                mailbox.heard = Some(Instant::now());
                mailbox.dropped += 1;
            }
            Err(wire::Error::End) => {
                mailbox.end = Some(CLOSED.into());
                return;
            }
            Err(error) => {
                mailbox.end = Some(error.to_string());
                return;
            }
        }
    }
}

/// Cuts `text` to [`MAX_TEXT_BYTES`] at a character boundary.
fn cut(text: &mut String) {
    if text.len() > MAX_TEXT_BYTES {
        let end = (0..=MAX_TEXT_BYTES)
            .rev()
            .find(|&at| text.is_char_boundary(at))
            .unwrap_or(0);
        text.truncate(end);
    }
}

/// Merges one message into the mailbox, with the limits.
fn take(mailbox: &mut Mailbox, announced: &mut Vec<(String, Vec<u16>)>, message: DriverMessage) {
    match message {
        DriverMessage::Hello(hello) => mailbox.hello = Some(hello),
        DriverMessage::Device(mut device) => {
            let known = announced.iter().position(|(id, _)| *id == device.id);
            if device.id.is_empty()
                || device.id.len() > MAX_TEXT_BYTES
                || (known.is_none() && announced.len() >= MAX_DEVICES)
            {
                mailbox.dropped += 1;
                return;
            }
            let mut numbers = Vec::new();
            let before = device.inputs.len();
            device.inputs.retain(|input| {
                let keep = numbers.len() < MAX_INPUTS && !numbers.contains(&input.number);
                if keep {
                    numbers.push(input.number);
                }
                keep
            });
            mailbox.dropped += (before - device.inputs.len()) as u64;
            cut(&mut device.name);
            for input in &mut device.inputs {
                cut(&mut input.name);
            }
            match known {
                Some(index) => announced[index].1 = numbers,
                None => announced.push((device.id.clone(), numbers)),
            }
            mailbox.devices.retain(|old| old.id != device.id);
            mailbox.devices.push(device);
        }
        DriverMessage::State(state) => {
            // The empty state of a driver that knows no box only says that
            // it lives.
            let Some(id) = state.device else {
                return;
            };
            let Some((_, numbers)) = announced.iter().find(|(known, _)| *known == id) else {
                mailbox.dropped += 1;
                return;
            };
            for input in state.inputs {
                if !numbers.contains(&input.input) {
                    mailbox.dropped += 1;
                    continue;
                }
                (mailbox.states).insert(
                    (id.clone(), input.input),
                    (input.values, state.boot, input.done),
                );
            }
        }
    }
}

/// Writes the queued messages to the driver's input until stopped, the
/// queue closes or the pipe breaks; then the input closes.
fn write_driver(mut input: ChildStdin, queue: &Receiver<HostMessage>, stop: &AtomicBool) {
    for message in queue {
        if stop.load(Ordering::Acquire) {
            return;
        }
        if wire::write_message(&mut input, &message).is_err() {
            return;
        }
    }
}

/// Logs each line of the driver's error output, cut to [`LOG_LINE`].
fn drain_errors(name: &str, mut errors: impl Read) {
    let log = |line: &[u8]| eprintln!("preamp driver {name}: {}", String::from_utf8_lossy(line));
    let mut line = Vec::with_capacity(LOG_LINE);
    let mut chunk = [0; 1024];
    loop {
        let read = match errors.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        for &byte in &chunk[..read] {
            if byte == b'\n' {
                log(&line);
                line.clear();
            } else if line.len() < LOG_LINE {
                line.push(byte);
            }
        }
    }
    if !line.is_empty() {
        log(&line);
    }
}

/// A running driver process and its pipes. A process is always stopped
/// and reaped: by [`Process::stop`], and by its `Drop` on every other path
/// (a start result that nobody takes, a supervisor that goes).
struct Process {
    /// `None` once it is stopped.
    child: Option<Child>,
    /// `None` once its input is closed.
    to_driver: Option<SyncSender<HostMessage>>,
    /// Set before closing `to_driver` so queued writes abort instead of draining.
    stop: Arc<AtomicBool>,
    mailbox: Arc<Mutex<Mailbox>>,
    started: Instant,
    /// How long a stop waits for it to exit after its input closes.
    stop_wait: Duration,
}

impl Process {
    /// Starts `program` in `folder` with its pipes and their threads. A
    /// stop waits `stop_wait` for it to exit.
    fn spawn(
        name: &str,
        program: &Path,
        folder: &Path,
        stop_wait: Duration,
    ) -> Result<Self, String> {
        let mut child = Command::new(program)
            .current_dir(folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("the program did not start: {error}"))?;
        let started = Instant::now();
        let mailbox = Arc::new(Mutex::new(Mailbox {
            heard: Some(started),
            ..Mailbox::default()
        }));
        let (to_driver, queue) = mpsc::sync_channel(QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (Some(input), Some(output), Some(errors)) = pipes else {
            reap(child, Duration::ZERO);
            return Err("the program has no pipes".into());
        };
        let reader = Arc::clone(&mailbox);
        let writer_stop = Arc::clone(&stop);
        let owned = name.to_owned();
        let threads = [
            thread::Builder::new()
                .name(format!("lambda-driver-{name}-read"))
                .spawn(move || read_driver(output, &reader)),
            thread::Builder::new()
                .name(format!("lambda-driver-{name}-write"))
                .spawn(move || write_driver(input, &queue, &writer_stop)),
            thread::Builder::new()
                .name(format!("lambda-driver-{name}-errors"))
                .spawn(move || drain_errors(&owned, errors)),
        ];
        if threads.iter().any(Result::is_err) {
            reap(child, Duration::ZERO);
            return Err("a thread of the driver did not start".into());
        }
        Ok(Self {
            child: Some(child),
            to_driver: Some(to_driver),
            stop,
            mailbox,
            started,
            stop_wait,
        })
    }

    /// Queues one message for the driver.
    fn tell(&self, message: HostMessage) -> Result<(), TrySendError<HostMessage>> {
        match &self.to_driver {
            Some(to_driver) => to_driver.try_send(message),
            None => Err(TrySendError::Disconnected(message)),
        }
    }

    /// Stops the process without waiting: its input closes, and a thread
    /// waits its stop wait, then kills and reaps it. Returns that thread.
    fn stop(mut self) -> Option<JoinHandle<()>> {
        self.halt()
    }

    fn halt(&mut self) -> Option<JoinHandle<()>> {
        self.stop.store(true, Ordering::Release);
        self.to_driver = None;
        let child = self.child.take()?;
        let wait = self.stop_wait;
        let (give, child_of) = mpsc::channel::<Child>();
        let spawned = thread::Builder::new()
            .name("lambda-driver-stop".into())
            .spawn(move || {
                if let Ok(child) = child_of.recv() {
                    reap(child, wait);
                }
            });
        if let Ok(thread) = spawned {
            // The thread waits for the child; a send to it cannot fail.
            let _ = give.send(child);
            Some(thread)
        } else {
            // No thread: kill and reap here. A wait after a kill is short.
            reap(child, Duration::ZERO);
            None
        }
    }
}

impl Drop for Process {
    /// A process that was not stopped is stopped now, by a thread of its
    /// own: no path leaves a driver running or unreaped.
    fn drop(&mut self) {
        drop(self.halt());
    }
}

/// Waits up to `wait` for `child` to exit, then kills it, and reaps it.
fn reap(mut child: Child, wait: Duration) {
    let end = Instant::now() + wait;
    while Instant::now() < end {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// What a start of a driver needs. The executable and setting keys come
/// from the manifest inside the hash-verified run copy, never an earlier
/// scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    /// The package name.
    pub name: String,
    /// The package folder.
    pub folder: PathBuf,
    /// The driver's own directory, outside the package.
    pub state_dir: PathBuf,
    /// The directory of the driver's run copies, outside the package
    /// folder: each start copies the package here and runs the copy.
    pub run_dir: PathBuf,
    /// The hash that the operator turned the driver on with.
    pub hash: PackageHash,
    /// The stored setting values, filtered against the verified manifest.
    pub values: Vec<wire::SettingValue>,
}

/// A started process together with the hello settings resolved from its
/// hash-verified manifest.
struct Started {
    process: Process,
    settings: Vec<wire::SettingValue>,
}

/// Why a start did not give a process.
enum StartFault {
    /// The package changed since it was turned on.
    Changed,
    /// The start failed, with the reason.
    Failed(String),
}

/// Launch gate state shared between a starting thread and [`Supervisor::halt`].
/// Cancellation and the decision to spawn are one atomic transition from
/// [`LAUNCH_PENDING`] so a spawned process is always handed to `abandon` for
/// synchronous reaping, and a cancelled start never spawns.
const LAUNCH_PENDING: u8 = 0;
const LAUNCH_SPAWNING: u8 = 1;
const LAUNCH_CANCELLED: u8 = 2;

/// Copies the package to a fresh run copy, hashes the copy, checks it
/// against the approved hash, reads `driver.json` from the verified copy,
/// and starts the program that the verified manifest names. Returns `None`
/// if `gate` is cancelled before the atomic transition to spawning.
fn launch(
    launch: &Launch,
    stop_wait: Duration,
    gate: &AtomicU8,
) -> Option<Result<Started, StartFault>> {
    if gate.load(Ordering::Acquire) == LAUNCH_CANCELLED {
        return None;
    }
    let copy = match package::copy_for_run(&launch.folder, &launch.run_dir) {
        Ok(copy) => copy,
        Err(why) => return Some(Err(StartFault::Failed(why))),
    };
    let checked = package::hash(&copy).and_then(|hash| {
        if hash != launch.hash {
            return Err(String::new());
        }
        let manifest = package::manifest(&launch.name, &copy)?;
        let program = package::program(&copy, &manifest.run)?;
        let settings = (manifest.settings.iter())
            .map(|setting| {
                let value = (launch.values.iter())
                    .find(|stored| stored.key == setting.key)
                    .map_or_else(String::new, |stored| stored.value.clone());
                wire::SettingValue {
                    key: setting.key.clone(),
                    value,
                }
            })
            .collect();
        Ok((program, settings))
    });
    let (program, settings) = match checked {
        Ok(verified) => verified,
        Err(why) => {
            let _ = std::fs::remove_dir_all(&copy);
            return Some(Err(if why.is_empty() {
                StartFault::Changed
            } else {
                StartFault::Failed(why)
            }));
        }
    };
    if let Err(error) = std::fs::create_dir_all(&launch.state_dir) {
        let _ = std::fs::remove_dir_all(&copy);
        return Some(Err(StartFault::Failed(format!(
            "its state directory does not open: {error}"
        ))));
    }
    if gate
        .compare_exchange(
            LAUNCH_PENDING,
            LAUNCH_SPAWNING,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        let _ = std::fs::remove_dir_all(&copy);
        return None;
    }
    let process = match Process::spawn(&launch.name, &program, &copy, stop_wait) {
        Ok(process) => process,
        Err(why) => return Some(Err(StartFault::Failed(why))),
    };
    Some(Ok(Started { process, settings }))
}

enum Phase {
    /// A thread waits for any previous process to stop, copies and hashes
    /// the package, and starts the program.
    Starting {
        result: Receiver<Result<Started, StartFault>>,
        thread: JoinHandle<()>,
        gate: Arc<AtomicU8>,
    },
    /// The process runs; `hello` once the driver answered.
    Running { process: Process, hello: bool },
    /// It stopped; it starts again at `retry`.
    Waiting { retry: Instant, reason: String },
    /// It stopped for good, until the operator starts it.
    Stopped(String),
    /// The package changed since it was turned on.
    Changed,
    /// Turned off.
    Off,
}

/// One input of a box that the driver announced.
struct InputView {
    number: u16,
    name: String,
    offer: PreampOffer,
    /// The last state, or the announcement.
    heard: Instant,
    offline: bool,
    /// Where its audio enters this machine, as the driver last said.
    route: Option<wire::Route>,
}

/// A box that the driver announced. It stays known when the driver
/// stops.
struct BoxView {
    id: String,
    name: String,
    inputs: Vec<InputView>,
}

/// The supervisor of one driver. The control thread runs it, through
/// [`super::drivers::DriverBackend`].
pub struct Supervisor {
    launch: Launch,
    /// The supervisor's times run this many times faster: for tests.
    scale: u32,
    phase: Phase,
    /// The starts in the restart window.
    starts: VecDeque<Instant>,
    /// Every start since the host started.
    count: u64,
    backoff: Duration,
    in_control: bool,
    /// The targets of this driver that the pair owns, as last told.
    owned: Vec<PreampTarget>,
    /// The boxes that the driver announced, at most [`MAX_DEVICES`] across
    /// its processes. A start forgets those that the show does not name.
    boxes: Vec<BoxView>,
    /// The device IDs of this driver that the show names, as last told.
    named: Vec<String>,
    /// The number of the last set, for every process of the driver.
    seq: u64,
    reports: Vec<(PreampTarget, PreampState)>,
    dropped: u64,
    /// The threads that stop old processes.
    stopping: Vec<JoinHandle<()>>,
}

/// The host's offer of a driver's offer.
fn offer_of(offer: &wire::Offer) -> PreampOffer {
    PreampOffer {
        gain: (offer.gain.iter())
            .map(|span| GainSpan {
                min: span.min,
                max: span.max,
                step: span.step,
            })
            .collect(),
        pad: offer.pad,
        phantom: offer.phantom,
        high_pass: offer.high_pass.map(|range| HighPassRange {
            min_hz: range.min_hz,
            max_hz: range.max_hz,
        }),
        pad_settle_ms: offer.pad_settle_ms,
    }
}

impl Supervisor {
    /// A supervisor that starts the driver of `launch` now, after any
    /// `wait_for` reaper threads from an earlier run finish.
    pub fn start(
        launch: Launch,
        scale: u32,
        in_control: bool,
        now: Instant,
        wait_for: Vec<JoinHandle<()>>,
    ) -> Self {
        let mut supervisor = Self {
            launch,
            scale: scale.max(1),
            phase: Phase::Off,
            starts: VecDeque::new(),
            count: 0,
            backoff: FIRST_BACKOFF,
            in_control,
            owned: Vec::new(),
            boxes: Vec::new(),
            named: Vec::new(),
            seq: 0,
            reports: Vec::new(),
            dropped: 0,
            stopping: wait_for,
        };
        supervisor.begin(now);
        supervisor
    }

    /// `time` at the supervisor's scale.
    fn scaled(&self, time: Duration) -> Duration {
        time / self.scale
    }

    /// Starts a new process on a thread of its own, after any earlier
    /// process or launch of this supervisor has stopped and been reaped.
    /// The boxes that the show does not name are forgotten: a driver that
    /// gives new device IDs at each start does not pile them up.
    fn begin(&mut self, now: Instant) {
        let named = &self.named;
        self.boxes.retain(|view| named.contains(&view.id));
        self.count += 1;
        self.starts.push_back(now);
        let (give, result) = mpsc::channel();
        let launch = self.launch.clone();
        let stop_wait = self.scaled(STOP_WAIT);
        let wait_for = std::mem::take(&mut self.stopping);
        let gate = Arc::new(AtomicU8::new(LAUNCH_PENDING));
        let start_gate = Arc::clone(&gate);
        let spawned = thread::Builder::new()
            .name(format!("lambda-driver-{}-start", self.launch.name))
            .spawn(move || {
                for thread in wait_for {
                    let _ = thread.join();
                }
                if start_gate.load(Ordering::Acquire) == LAUNCH_CANCELLED {
                    return;
                }
                // Any spawned process is always sent on `give` so an
                // abandoning supervisor receives it and waits for its reap.
                if let Some(outcome) = self::launch(&launch, stop_wait, &start_gate) {
                    let _ = give.send(outcome);
                }
            });
        match spawned {
            Ok(thread) => {
                self.phase = Phase::Starting {
                    result,
                    thread,
                    gate,
                };
            }
            Err(_) => self.fault("the start thread did not start".into(), now),
        }
    }

    /// One pass at `now`: takes the start, the driver's messages, the
    /// silence and the stops, and marks the inputs Offline that are silent.
    pub fn pass(&mut self, now: Instant) {
        self.stopping.retain(|thread| !thread.is_finished());
        match &mut self.phase {
            Phase::Starting { result, .. } => match result.try_recv() {
                Ok(Ok(started)) => self.started(started, now),
                Ok(Err(StartFault::Changed)) => {
                    self.halt();
                    self.phase = Phase::Changed;
                }
                Ok(Err(StartFault::Failed(reason))) => self.fault(reason, now),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.fault("the start failed".into(), now),
            },
            Phase::Running { .. } => self.follow_process(now),
            Phase::Waiting { retry, .. } if now >= *retry => self.begin(now),
            Phase::Waiting { .. } | Phase::Stopped(_) | Phase::Changed | Phase::Off => {}
        }
        let offline = self.scaled(OFFLINE);
        for view in &mut self.boxes {
            for input in &mut view.inputs {
                if !input.offline && now.saturating_duration_since(input.heard) >= offline {
                    input.offline = true;
                    self.reports.push((
                        PreampTarget::Driver {
                            driver: self.launch.name.clone(),
                            device: view.id.clone(),
                            input: input.number,
                        },
                        PreampState::default(),
                    ));
                }
            }
        }
    }

    /// Sends the hello and the role to a new process.
    fn started(&mut self, started: Started, now: Instant) {
        let Started { process, settings } = started;
        let hello = HostMessage::Hello(wire::HostHello {
            protocols: vec![PROTOCOL],
            settings,
            state_dir: self.launch.state_dir.to_string_lossy().into_owned(),
        });
        let sent = process.tell(hello).is_ok()
            && (process.tell(HostMessage::InControl(self.in_control))).is_ok();
        self.phase = Phase::Running {
            process,
            hello: false,
        };
        if !sent {
            self.fault("the hello was not sent".into(), now);
        }
    }

    /// Takes the driver's messages, and stops a driver that ended, broke a
    /// limit or went silent.
    fn follow_process(&mut self, now: Instant) {
        let Phase::Running { process, hello } = &mut self.phase else {
            return;
        };
        let mut mailbox = lock(&process.mailbox);
        let their_hello = mailbox.hello.take();
        let devices = std::mem::take(&mut mailbox.devices);
        let newest = std::mem::take(&mut mailbox.states);
        self.dropped += std::mem::take(&mut mailbox.dropped);
        let heard = mailbox.heard;
        let end = mailbox.end.clone();
        drop(mailbox);
        let exited = (process.child.as_mut()).and_then(|child| child.try_wait().ok().flatten());
        let mut fault = match (exited, end) {
            (Some(status), end) => Some(
                end.filter(|end| end != CLOSED)
                    .unwrap_or_else(|| format!("the driver exited ({status})")),
            ),
            (None, Some(end)) => Some(end),
            (None, None) => None,
        };
        // The package name is the identity; the name in the driver's hello
        // is for its log only.
        if let Some(theirs) = their_hello {
            if theirs.protocol != PROTOCOL {
                fault.get_or_insert(format!(
                    "the driver answered with protocol {}",
                    theirs.protocol
                ));
            }
            *hello = true;
        }
        if !*hello && (!devices.is_empty() || !newest.is_empty()) {
            fault.get_or_insert("the driver sent a message before its hello".into());
        }
        let silence = SILENCE / self.scale;
        if heard.is_none_or(|heard| now.saturating_duration_since(heard) >= silence) {
            fault.get_or_insert(format!(
                "the driver sent nothing for {} s",
                SILENCE.as_secs()
            ));
        }
        if let Some(reason) = fault {
            self.fault(reason, now);
            return;
        }
        for device in devices {
            self.announce(device, now);
        }
        for ((id, number), (values, boot, done)) in newest {
            self.state(&id, number, values, boot, done, now);
        }
    }

    /// Takes a new or changed box. A new box past [`MAX_DEVICES`] boxes
    /// in total, of every process of the driver, is left out and counted.
    fn announce(&mut self, device: wire::Device, now: Instant) {
        if !self.boxes.iter().any(|view| view.id == device.id) {
            if self.boxes.len() >= MAX_DEVICES {
                self.dropped += 1;
                return;
            }
            self.boxes.push(BoxView {
                id: device.id.clone(),
                name: String::new(),
                inputs: Vec::new(),
            });
        }
        let Some(view) = self.boxes.iter_mut().find(|view| view.id == device.id) else {
            return;
        };
        view.name = device.name;
        let mut old = std::mem::take(&mut view.inputs);
        view.inputs = (device.inputs.into_iter())
            .map(|input| {
                let kept = (old.iter().position(|view| view.number == input.number))
                    .map(|at| old.swap_remove(at));
                InputView {
                    number: input.number,
                    name: input.name,
                    offer: offer_of(&input.offer),
                    heard: kept.as_ref().map_or(now, |kept| kept.heard),
                    offline: kept.is_some_and(|kept| kept.offline),
                    route: input.route,
                }
            })
            .collect();
    }

    /// Takes the newest state of one input.
    fn state(
        &mut self,
        id: &str,
        number: u16,
        values: Option<wire::Values>,
        boot: Option<u64>,
        done: Option<u64>,
        now: Instant,
    ) {
        let input = (self.boxes.iter_mut())
            .find(|view| view.id == id)
            .and_then(|view| view.inputs.iter_mut().find(|input| input.number == number));
        let Some(input) = input else {
            self.dropped += 1;
            return;
        };
        input.heard = now;
        input.offline = false;
        let values = values.map(|values| PreampValues {
            gain_db: values.gain_db,
            pad: values.pad,
            phantom: values.phantom,
            high_pass_hz: values.high_pass_hz,
        });
        self.reports.push((
            PreampTarget::Driver {
                driver: self.launch.name.clone(),
                device: id.to_owned(),
                input: number,
            },
            PreampState {
                values,
                boot,
                done,
                ..PreampState::default()
            },
        ));
    }

    /// Stops the process, if one runs or starts, and reports every input
    /// Offline with what waited voided. A start that is under way is left
    /// to a thread that waits for it and stops the process that it gives.
    fn halt(&mut self) {
        match std::mem::replace(&mut self.phase, Phase::Off) {
            Phase::Running { process, .. } => self.stopping.extend(process.stop()),
            Phase::Starting {
                result,
                thread,
                gate,
            } => {
                let _ = gate.compare_exchange(
                    LAUNCH_PENDING,
                    LAUNCH_CANCELLED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                let spawned = thread::Builder::new()
                    .name(format!("lambda-driver-{}-abandon", self.launch.name))
                    .spawn(move || {
                        let _ = thread.join();
                        if let Ok(Ok(started)) = result.try_recv()
                            && let Some(stop) = started.process.stop()
                        {
                            let _ = stop.join();
                        }
                    });
                // Without that thread, the result drops with the closure: a
                // process in it, or one sent later, drops and is stopped.
                self.stopping.extend(spawned.ok());
            }
            _ => {}
        }
        for view in &mut self.boxes {
            for input in &mut view.inputs {
                input.offline = true;
                self.reports.push((
                    PreampTarget::Driver {
                        driver: self.launch.name.clone(),
                        device: view.id.clone(),
                        input: input.number,
                    },
                    PreampState {
                        voided: true,
                        ..PreampState::default()
                    },
                ));
            }
        }
    }

    /// The driver stopped, or must stop, for `reason`: it starts again
    /// after the back-off, or stays stopped after too many starts.
    fn fault(&mut self, reason: String, now: Instant) {
        let window = self.scaled(RESTART_WINDOW);
        if let Phase::Running { process, .. } = &self.phase
            && now.saturating_duration_since(process.started) >= window
        {
            self.backoff = FIRST_BACKOFF;
        }
        self.halt();
        eprintln!("preamp driver {}: {reason}", self.launch.name);
        while (self.starts.front())
            .is_some_and(|start| now.saturating_duration_since(*start) > window)
        {
            self.starts.pop_front();
        }
        self.phase = if self.starts.len() >= RESTART_LIMIT {
            Phase::Stopped(format!(
                "{reason}; after {RESTART_LIMIT} starts in {} s it stays stopped until it is started again",
                RESTART_WINDOW.as_secs()
            ))
        } else {
            let retry = now + self.scaled(self.backoff);
            self.backoff = (self.backoff * 2).min(LAST_BACKOFF);
            Phase::Waiting { retry, reason }
        };
    }

    /// Stops the driver for good: it is turned off or goes. Returns the
    /// threads that stop its processes.
    pub fn stop(&mut self) -> Vec<JoinHandle<()>> {
        self.halt();
        self.phase = Phase::Off;
        std::mem::take(&mut self.stopping)
    }

    /// Starts the driver again now, with a fresh count of starts, unless
    /// it runs or starts. With `launch`, it starts with that one (new
    /// settings, a new hash), also when it runs: it waits until the old
    /// process is stopped and reaped before starting the replacement.
    pub fn start_again(&mut self, launch: Option<Launch>, now: Instant) {
        let busy = matches!(self.phase, Phase::Running { .. } | Phase::Starting { .. });
        if let Some(launch) = launch {
            self.launch = launch;
        } else if busy {
            return;
        }
        self.halt();
        self.starts.clear();
        self.backoff = FIRST_BACKOFF;
        self.begin(now);
    }

    /// The driver's state for the host report.
    pub fn state_of(&self) -> DriverState {
        match &self.phase {
            Phase::Starting { .. } | Phase::Running { hello: false, .. } => DriverState::Starting,
            Phase::Running { hello: true, .. } => DriverState::Running,
            Phase::Waiting { reason, .. } => {
                DriverState::Stopped(format!("{reason}; it starts again"))
            }
            Phase::Stopped(reason) => DriverState::Stopped(reason.clone()),
            Phase::Changed => DriverState::Changed,
            Phase::Off => DriverState::Off,
        }
    }

    /// True if a start found the package changed.
    pub const fn changed(&self) -> bool {
        matches!(self.phase, Phase::Changed)
    }

    /// The start count and the dropped count since the host started.
    pub const fn counts(&self) -> (u64, u64) {
        (self.count, self.dropped)
    }

    /// What a start uses now.
    pub const fn launch(&self) -> &Launch {
        &self.launch
    }

    /// Every input of every box that the driver announced.
    pub fn targets(&self) -> Vec<PreampInfo> {
        (self.boxes.iter())
            .flat_map(|view| {
                view.inputs.iter().map(|input| PreampInfo {
                    target: PreampTarget::Driver {
                        driver: self.launch.name.clone(),
                        device: view.id.clone(),
                        input: input.number,
                    },
                    name: format!("{} · {}", view.name, input.name),
                    inputs: Vec::new(),
                    offer: input.offer.clone(),
                })
            })
            .collect()
    }

    /// The inputs whose route the driver gave: where their audio enters
    /// this machine.
    pub fn routes(&self) -> Vec<(PreampTarget, wire::Route)> {
        (self.boxes.iter())
            .flat_map(|view| {
                (view.inputs.iter()).filter_map(|input| {
                    let target = PreampTarget::Driver {
                        driver: self.launch.name.clone(),
                        device: view.id.clone(),
                        input: input.number,
                    };
                    Some((target, input.route.clone()?))
                })
            })
            .collect()
    }

    /// The reports since the last call.
    pub fn take_reports(&mut self) -> Vec<(PreampTarget, PreampState)> {
        std::mem::take(&mut self.reports)
    }

    /// Queues a value for one input of a running driver, with the next set
    /// number, and returns the number. A driver whose queue is full does
    /// not read its input: it stops. `None`: nothing was queued.
    pub fn set(&mut self, target: &PreampTarget, value: PreampValue) -> Option<u64> {
        let PreampTarget::Driver {
            driver,
            device,
            input,
        } = target
        else {
            return None;
        };
        let Phase::Running {
            process,
            hello: true,
        } = &self.phase
        else {
            return None;
        };
        if *driver != self.launch.name {
            return None;
        }
        let value = match value {
            PreampValue::Gain(db) => wire::Value::Gain(db),
            PreampValue::Pad(on) => wire::Value::Pad(on),
            PreampValue::Phantom(on) => wire::Value::Phantom(on),
            PreampValue::HighPass(hz) => wire::Value::HighPass(hz),
        };
        let seq = self.seq + 1;
        let set = HostMessage::Set(wire::Set {
            device: device.clone(),
            input: *input,
            value,
            seq: Some(seq),
        });
        match process.tell(set) {
            Ok(()) => {
                self.seq = seq;
                Some(seq)
            }
            Err(TrySendError::Full(_)) => {
                self.fault("the driver does not read its input".into(), Instant::now());
                None
            }
            Err(TrySendError::Disconnected(_)) => None,
        }
    }

    /// Takes the targets that the show names: a start keeps the boxes of
    /// this driver among them.
    pub fn set_named(&mut self, targets: &[PreampTarget]) {
        self.named.clear();
        for target in targets {
            if let PreampTarget::Driver { driver, device, .. } = target
                && *driver == self.launch.name
                && !self.named.contains(device)
            {
                self.named.push(device.clone());
            }
        }
    }

    /// Takes the role and the owned targets. A change of either sends
    /// `InControl` with the role, which voids every set that waits in the
    /// driver.
    pub fn set_owned(&mut self, targets: &[PreampTarget], in_control: bool) {
        let mine = |target: &&PreampTarget| matches!(target, PreampTarget::Driver { driver, .. } if *driver == self.launch.name);
        let owned: Vec<PreampTarget> = targets.iter().filter(mine).cloned().collect();
        if owned == self.owned && in_control == self.in_control {
            return;
        }
        self.owned = owned;
        self.in_control = in_control;
        self.void_pending();
    }

    /// Sends `InControl` with the current role to void every set waiting
    /// in the driver.
    pub fn void_pending(&mut self) {
        if let Phase::Running { process, .. } = &self.phase
            && process
                .tell(HostMessage::InControl(self.in_control))
                .is_err()
        {
            self.fault("the role was not sent".into(), Instant::now());
        }
    }
}

impl Drop for Supervisor {
    /// Stops the driver and waits for its processes to end: a host that
    /// goes leaves no driver behind.
    fn drop(&mut self) {
        for thread in self.stop() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_preamp_driver::{Device, Input, InputState, Offer, State, Values, write_message};

    fn device(inputs: u16) -> DriverMessage {
        DriverMessage::Device(Device {
            id: "BOX".into(),
            name: "Box".into(),
            inputs: (0..inputs)
                .map(|number| Input {
                    number,
                    name: format!("In {number}"),
                    offer: Offer {
                        gain: Vec::new(),
                        pad: true,
                        phantom: true,
                        high_pass: None,
                        pad_settle_ms: 0,
                    },
                    route: None,
                })
                .collect(),
        })
    }

    fn state(input: u16, gain_db: f32) -> DriverMessage {
        DriverMessage::State(State {
            device: Some("BOX".into()),
            inputs: vec![InputState {
                input,
                done: Some(0),
                values: Some(Values {
                    gain_db,
                    pad: false,
                    phantom: false,
                    high_pass_hz: None,
                }),
            }],
            boot: None,
        })
    }

    /// Plan section 04, limits: a flood of states keeps one entry for
    /// each input, the newest, so memory is bounded and no final value is
    /// lost; a state of an input that the driver did not announce, inputs
    /// over 128, and a box past 64 are dropped and counted; a message over
    /// 64 KiB ends the reader with the reason.
    #[test]
    #[allow(clippy::float_cmp, reason = "the gains are whole numbers")]
    fn the_reader_keeps_the_newest_state_of_each_input_and_the_limits() {
        let mut bytes = Vec::new();
        write_message(
            &mut bytes,
            &DriverMessage::Hello(wire::DriverHello {
                protocol: PROTOCOL,
                name: "test".into(),
                version: "1".into(),
            }),
        )
        .unwrap();
        write_message(&mut bytes, &device(130)).unwrap();
        for round in 0..2000_u16 {
            for input in 0..16 {
                write_message(&mut bytes, &state(input, f32::from(round))).unwrap();
            }
        }
        write_message(&mut bytes, &state(200, 1.0)).unwrap();
        for index in 0..70 {
            let DriverMessage::Device(mut other) = device(1) else {
                unreachable!()
            };
            other.id = format!("OTHER-{index}");
            write_message(&mut bytes, &DriverMessage::Device(other)).unwrap();
        }
        bytes.extend_from_slice(&(70_000_u32).to_be_bytes());
        let mailbox = Mutex::new(Mailbox::default());
        read_driver(bytes.as_slice(), &mailbox);
        let mailbox = mailbox.into_inner().unwrap();
        assert_eq!(mailbox.states.len(), 16, "one entry for each input");
        assert!(
            (mailbox.states.values()).all(|(values, _, _)| values.unwrap().gain_db == 1999.0),
            "the newest value of each input"
        );
        assert_eq!(mailbox.devices[0].inputs.len(), MAX_INPUTS);
        assert_eq!(mailbox.devices.len(), MAX_DEVICES);
        // 2 inputs over 128, 1 unknown input, 7 boxes over 64.
        assert_eq!(mailbox.dropped, 2 + 1 + 7);
        assert!(mailbox.end.unwrap().contains("70000 bytes"));
    }

    /// A driver that sends a box before its hello ends the reader at once.
    #[test]
    fn a_driver_that_sends_device_before_hello_is_stopped() {
        let mut bytes = Vec::new();
        write_message(&mut bytes, &device(1)).unwrap();
        let mailbox = Mutex::new(Mailbox::default());
        read_driver(bytes.as_slice(), &mailbox);
        let mailbox = mailbox.into_inner().unwrap();
        assert!(mailbox.devices.is_empty());
        assert!(mailbox.end.unwrap().contains("before its hello"));
    }

    /// A cancelled launch returns `None` without spawning a process.
    #[test]
    fn a_cancelled_launch_does_not_spawn() {
        let gate = AtomicU8::new(LAUNCH_CANCELLED);
        let launch = Launch {
            name: "test".into(),
            folder: PathBuf::from("/nonexistent-driver-package"),
            run_dir: PathBuf::from("/nonexistent-run"),
            state_dir: PathBuf::from("/nonexistent-state"),
            hash: PackageHash([0; 32]),
            values: Vec::new(),
        };
        assert!(super::launch(&launch, Duration::from_millis(10), &gate).is_none());
    }
}
