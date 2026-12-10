//! The streamed editor: the relay between Superposition's window stream
//! and Lambda's clients (architecture section 8.9, "Streamed editors").
//! One session implementation serves both sources of pictures:
//!
//! - **Linux.** The workers draw their editor windows on the private Xvfb
//!   display. [`EditorStream::start`] starts `sp-window-streamer` on that
//!   display, with its socket in the temporary directory, and connects as
//!   its one controller. Without the streamer binary, or when it does not
//!   start, there is no stream: the host shows no editors.
//! - **macOS.** Each worker streams its own editor windows, which stay off
//!   the desktop. [`EditorStream::listen`] listens on a socket in the data
//!   directory, which the supervisor gives the workers; each worker that
//!   connects serves one session. The relay says hello on a worker's
//!   session only while a client watches, and hangs up when none does, so
//!   an idle worker pictures nothing; the worker connects again.
//! - **Threads.** The relay thread (`lambda-editors`) owns each session's
//!   write side and every window's pixels; a reader thread per session
//!   decodes its messages. Neither is a real-time thread, and the supervisor
//!   and the control thread never wait for them: the control thread sends
//!   [`Event`]s and takes the answers ([`StreamHandle::take`]). The relay
//!   wakes the control thread when answers wait ([`StreamHandle::wake_with`]),
//!   so they go out at once, not at its next tick.
//! - **Windows.** A normal window belongs to the plug-in instance whose
//!   worker (`_NET_WM_PID`) and slot (`_SUPERPOSITION_SLOT`) it carries
//!   ([`Owner`]); without a matching worker, the rack index and the slot
//!   decide when only one instance matches. A pop-up (a menu, a drop-down)
//!   belongs to the window that it is transient for, else to the editor of
//!   its process (the one that got the latest input, when that process
//!   has two), else to the instance that got the latest input. A picture holds the editor window and its
//!   pop-ups at their place relative to it.
//! - **Pictures.** A client asks for one picture at a time
//!   (`PluginRequest::Picture`). The relay answers when something changed,
//!   at most every [`EDITOR_INTERVAL`], with the tiles that the client has
//!   not seen ([`super::picture`]).
//! - **Control.** The client that opened the editor last holds it
//!   ([`Event::Hold`]): only its input reaches the window. A client that
//!   goes stops holding.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
#[cfg(target_os = "linux")]
use std::io::{BufRead, BufReader};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::{Child, Command, Stdio};
#[cfg(target_os = "linux")]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_engine::control::ClientId;
use lambda_model::FxId;
use lambda_protocol::{
    EditorButton, EditorInput, Failure, PictureWindow, PluginRequest, RequestId, Response,
};
#[cfg(target_os = "linux")]
use sp_supervisor::PrivateDisplay;
use sp_window_stream::{
    ClientMessage, InputEvent, MAX_TEXT_BYTES, PROTOCOL_VERSION, PointerButton, Role,
    ServerMessage, WindowId, WindowInfo, WindowKind, WindowStreamClient, WireMessage,
};

use super::picture::{Layer, Poll, Screen, Viewer, Watch};
use super::supervisor::{Shared, lock};
use crate::clients::Waker;

#[cfg(target_os = "linux")]
/// The streamer's file name in the helper directory.
pub(super) const STREAMER: &str = "sp-window-streamer";

#[cfg(target_os = "linux")]
/// How long the streamer may take to listen.
const READY_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a worker's editor may stay one flat colour from its first
/// picture before the relay takes it as one that the stream cannot
/// picture (macOS: the window server gave no picture of it, and the worker's
/// own copy of the window holds no OpenGL or Metal content).
const FLAT_LIMIT: Duration = Duration::from_secs(2);

/// How long a write of input to the streamer may block.
const WRITE_TIMEOUT: Duration = Duration::from_millis(200);

#[cfg(target_os = "linux")]
/// How long the streamer may take to stop after its stdin closes.
const STOP_TIMEOUT: Duration = Duration::from_secs(1);

#[cfg(target_os = "linux")]
/// The capture rate that the streamer may reach. Above the client rate,
/// so a client's picture is at most one capture old.
const MAX_FPS: &str = "60";

/// The least time between two pictures of an editor for one client: 100 a
/// second. It is shorter than the 1/60 s between the streamer's captures of
/// one window on Linux (`--max-fps 60`), so a window that changes all the time is never
/// held back, and a change that comes soon after a picture waits at most
/// this long. It still bounds the encoding when an editor and its pop-ups
/// change at once.
pub(super) const EDITOR_INTERVAL: Duration = Duration::from_millis(10);

/// An answer for the control thread to send: the client, its request and
/// the response.
pub type Answer = (ClientId, RequestId, Response);

/// The worker and slot of one running plug-in instance, for the window
/// map. The supervisor keeps them in [`Shared::owners`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Owner {
    pub(super) pid: u32,
    pub(super) rack: u32,
    pub(super) slot: u32,
    pub(super) fx: FxId,
}

/// One session with a source of pictures: the streamer (Linux) or one
/// worker (macOS). Window IDs are unique across sessions: the streamer has
/// one, and a worker's window is its macOS window number.
struct Link {
    writer: UnixStream,
    frames: WindowStreamClient,
    /// True once the relay said hello on it.
    greeted: bool,
}

/// Work for the relay thread.
enum Event {
    /// A message on session `link`.
    Server(u64, Box<ServerMessage>),
    /// Session `link` closed or failed.
    Lost(u64, String),
    /// A worker connected: its session and the write side.
    Joined(u64, UnixStream),
    /// A client's request: `Picture`, `StopPicture` or `Input`.
    Request(ClientId, RequestId, PluginRequest),
    /// A client opened the editor of `fx`: it holds it now.
    Hold(ClientId, FxId),
    /// The editor of `fx` closed: nobody holds it.
    Release(FxId),
    /// A client went.
    Detached(ClientId),
    /// The host stops.
    Quit,
}

/// The answers that wait for the control thread, and its waker.
#[derive(Debug, Default)]
struct Ready {
    answers: Vec<Answer>,
    waker: Option<Waker>,
}

/// The relay's answers, shared with the control thread's handle.
#[derive(Clone, Debug, Default)]
struct Answers(Arc<Mutex<Ready>>);

impl Answers {
    fn lock(&self) -> std::sync::MutexGuard<'_, Ready> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds `answers`. The first that waits wakes the control thread; later
    /// ones go with it.
    fn push(&self, answers: impl IntoIterator<Item = Answer>) {
        let mut ready = self.lock();
        let idle = ready.answers.is_empty();
        ready.answers.extend(answers);
        if idle
            && !ready.answers.is_empty()
            && let Some(waker) = &ready.waker
        {
            waker.wake();
        }
    }

    fn take(&self) -> Vec<Answer> {
        std::mem::take(&mut self.lock().answers)
    }
}

/// The control thread's side of the relay.
#[derive(Clone, Debug)]
pub struct StreamHandle {
    events: Sender<Event>,
    answers: Answers,
}

impl StreamHandle {
    /// Gives the relay a client's `Picture`, `StopPicture` or `Input`
    /// request. Its answer comes from [`StreamHandle::take`].
    pub fn request(&self, client: ClientId, id: RequestId, request: PluginRequest) {
        if self
            .events
            .send(Event::Request(client, id, request))
            .is_err()
        {
            self.answer((client, id, Response::Failed(Failure::Unsupported)));
        }
    }

    /// A client opened the editor of `fx`: from now on it holds it.
    pub fn hold(&self, client: ClientId, fx: FxId) {
        let _ = self.events.send(Event::Hold(client, fx));
    }

    /// The editor of `fx` closed, for every client: nobody holds it.
    pub fn release(&self, fx: FxId) {
        let _ = self.events.send(Event::Release(fx));
    }

    /// A client went: its pictures end and it holds no editor.
    pub fn detached(&self, client: ClientId) {
        let _ = self.events.send(Event::Detached(client));
    }

    /// The answers that are ready, oldest first.
    pub fn take(&self) -> Vec<Answer> {
        self.answers.take()
    }

    /// From now on, answers that wait wake the control thread with
    /// `waker`.
    pub fn wake_with(&self, waker: Waker) {
        self.answers.lock().waker = Some(waker);
    }

    fn answer(&self, answer: Answer) {
        self.answers.push([answer]);
    }
}

/// The relay thread and its source: the streamer process, or the socket
/// that the workers connect to. Dropping it stops both.
pub(super) struct EditorStream {
    handle: StreamHandle,
    thread: Option<JoinHandle<()>>,
    /// The workers' socket, while it listens.
    listening: Option<(PathBuf, Arc<AtomicBool>)>,
}

impl EditorStream {
    /// Linux: starts `streamer` on `display` and the relay. The supervisor's
    /// `shared` holds the window owners.
    ///
    /// # Errors
    ///
    /// The streamer did not start or the relay could not connect.
    #[cfg(target_os = "linux")]
    pub(super) fn start(
        streamer: &Path,
        display: &PrivateDisplay,
        shared: Arc<Mutex<Shared>>,
    ) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let socket = std::env::temp_dir().join(format!(
            "lambda-editors-{}-{}.sock",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut child = spawn(streamer, display, &socket)?;
        let connected = UnixStream::connect(&socket)
            .and_then(|stream| Ok((stream.try_clone()?, stream)))
            .map_err(|error| format!("cannot connect to the window streamer: {error}"));
        let (reader, mut writer) = match connected {
            Ok(pair) => pair,
            Err(error) => {
                stop(&mut child, &socket);
                return Err(error);
            }
        };
        if let Err(error) = hello(&mut writer) {
            stop(&mut child, &socket);
            return Err(format!(
                "the window streamer did not take the hello: {error}"
            ));
        }
        let (events, receiver) = mpsc::channel();
        read(0, reader, events.clone())?;
        let link = Link {
            writer,
            frames: WindowStreamClient::new().map_err(|error| error.to_string())?,
            greeted: true,
        };
        let relay = Relay::new(BTreeMap::from([(0, link)]), false, shared);
        let handle = relay.stream_handle(events);
        let thread = thread::Builder::new()
            .name("lambda-editors".into())
            .spawn(move || {
                relay.run(&receiver);
                stop(&mut child, &socket);
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            handle,
            thread: Some(thread),
            listening: None,
        })
    }

    /// Listens for workers at `socket` and starts the relay: each worker
    /// that connects serves the session of its own editor windows. The
    /// supervisor's `shared` holds the window owners.
    ///
    /// # Errors
    ///
    /// The socket did not bind or a thread did not start.
    #[cfg_attr(
        all(target_os = "linux", not(test)),
        expect(dead_code, reason = "macOS listens for workers; Linux tests it")
    )]
    pub(super) fn listen(socket: &Path, shared: Arc<Mutex<Shared>>) -> Result<Self, String> {
        // A socket file of an earlier run binds no more.
        let _ = std::fs::remove_file(socket);
        let listener = UnixListener::bind(socket)
            .map_err(|error| format!("cannot listen at {}: {error}", socket.display()))?;
        let (events, receiver) = mpsc::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let joined = events.clone();
        let stopping = Arc::clone(&stopped);
        thread::Builder::new()
            .name("lambda-editors-accept".into())
            .spawn(move || {
                for (link, stream) in (1..).zip(listener.incoming()) {
                    if stopping.load(Ordering::Acquire) {
                        return;
                    }
                    let Ok(stream) = stream else { continue };
                    let Ok(reader) = stream.try_clone() else {
                        continue;
                    };
                    if read(link, reader, joined.clone()).is_err()
                        || joined.send(Event::Joined(link, stream)).is_err()
                    {
                        return;
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        let relay = Relay::new(BTreeMap::new(), true, shared);
        let handle = relay.stream_handle(events);
        let thread = thread::Builder::new()
            .name("lambda-editors".into())
            .spawn(move || relay.run(&receiver))
            .map_err(|error| error.to_string())?;
        Ok(Self {
            handle,
            thread: Some(thread),
            listening: Some((socket.to_owned(), stopped)),
        })
    }

    pub(super) fn handle(&self) -> StreamHandle {
        self.handle.clone()
    }
}

impl Drop for EditorStream {
    fn drop(&mut self) {
        let _ = self.handle.events.send(Event::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if let Some((socket, stopped)) = self.listening.take() {
            // A connection wakes the accept thread, which then ends.
            stopped.store(true, Ordering::Release);
            let _ = UnixStream::connect(&socket);
            let _ = std::fs::remove_file(socket);
        }
    }
}

/// Says hello on a session as its one controller.
fn hello(writer: &mut UnixStream) -> Result<(), String> {
    let hello = ClientMessage::Hello {
        version: PROTOCOL_VERSION,
        role: Role::Controller,
        name: "lambda".to_owned(),
    };
    (hello.encode())
        .map_err(|error| error.to_string())
        .and_then(|bytes| writer.write_all(&bytes).map_err(|error| error.to_string()))?;
    (writer.set_write_timeout(Some(WRITE_TIMEOUT))).map_err(|error| error.to_string())
}

/// Starts the thread that decodes the messages of session `link` into
/// `events`, until it closes.
fn read(link: u64, mut reader: UnixStream, events: Sender<Event>) -> Result<(), String> {
    thread::Builder::new()
        .name("lambda-editors-read".into())
        .spawn(move || {
            let mut buffer = Vec::new();
            loop {
                let event = match ServerMessage::read_from(&mut reader, &mut buffer) {
                    Ok(message) => Event::Server(link, Box::new(message)),
                    Err(error) => Event::Lost(link, error.to_string()),
                };
                let lost = matches!(event, Event::Lost(..));
                if events.send(event).is_err() || lost {
                    return;
                }
            }
        })
        .map(drop)
        .map_err(|error| error.to_string())
}

#[cfg(target_os = "linux")]
/// Starts the streamer on `display`, listening at `socket`, and waits until
/// it listens.
fn spawn(streamer: &Path, display: &PrivateDisplay, socket: &Path) -> Result<Child, String> {
    let mut child = Command::new(streamer)
        .arg("--listen")
        .arg(socket)
        .arg("--display")
        .arg(display.name())
        .arg("--max-fps")
        .arg(MAX_FPS)
        .env("XAUTHORITY", display.authority())
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| format!("cannot start {}: {error}", streamer.display()))?;
    let Some(stdout) = child.stdout.take() else {
        stop(&mut child, socket);
        return Err("the window streamer has no output".to_owned());
    };
    let (ready, listening) = mpsc::channel();
    let watcher = thread::Builder::new()
        .name("lambda-editors-out".into())
        .spawn(move || {
            let mut lines = BufReader::new(stdout).lines();
            let up = lines.any(|line| line.is_ok_and(|line| line.starts_with("listening")));
            let _ = ready.send(up);
            // Drain it, so the streamer never blocks on a full pipe.
            lines.for_each(drop);
        });
    if watcher.is_ok() && listening.recv_timeout(READY_TIMEOUT) == Ok(true) {
        return Ok(child);
    }
    stop(&mut child, socket);
    Err("the window streamer did not start".to_owned())
}

#[cfg(target_os = "linux")]
/// Stops the streamer: closing its stdin ends it; a kill after
/// [`STOP_TIMEOUT`] covers a hung one.
fn stop(child: &mut Child, socket: &Path) {
    drop(child.stdin.take());
    let deadline = Instant::now() + STOP_TIMEOUT;
    while child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let _ = std::fs::remove_file(socket);
}

/// The relay thread's state.
struct Relay {
    links: BTreeMap<u64, Link>,
    /// The sessions are the workers' (macOS): greeted only while a client
    /// watches, and one that goes is one worker gone. Else the one session
    /// is the streamer's, always greeted, and its loss ends every editor.
    workers: bool,
    screen: Screen,
    viewers: HashMap<ClientId, Watch>,
    holders: HashMap<FxId, ClientId>,
    /// The instance that got the latest input: it owns a pop-up that names
    /// no parent.
    last_input: Option<FxId>,
    /// Why the streamer went, once it went.
    lost: Option<String>,
    /// Workers: each window that is one flat colour so far, and when its
    /// first picture came.
    flat: HashMap<u32, Instant>,
    /// Workers: the windows whose picture is drawn.
    drawn: HashSet<u32>,
    /// Workers: the windows that the stream cannot picture; their editors
    /// show on the engine's screen.
    unpictured: HashSet<u32>,
    shared: Arc<Mutex<Shared>>,
    answers: Answers,
}

impl Relay {
    fn new(links: BTreeMap<u64, Link>, workers: bool, shared: Arc<Mutex<Shared>>) -> Self {
        Self {
            links,
            workers,
            screen: Screen::default(),
            viewers: HashMap::new(),
            holders: HashMap::new(),
            last_input: None,
            lost: None,
            flat: HashMap::new(),
            drawn: HashSet::new(),
            unpictured: HashSet::new(),
            shared,
            answers: Answers::default(),
        }
    }

    /// The control thread's handle, which sends `events`.
    fn stream_handle(&self, events: Sender<Event>) -> StreamHandle {
        StreamHandle {
            events,
            answers: self.answers.clone(),
        }
    }

    fn run(mut self, events: &Receiver<Event>) {
        let mut wait = None;
        loop {
            let first = match wait {
                None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(wait) => events.recv_timeout(wait),
            };
            let first = match first {
                Ok(event) => Some(event),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            for event in first
                .into_iter()
                .chain(std::iter::from_fn(|| events.try_recv().ok()))
            {
                if matches!(event, Event::Quit) {
                    return;
                }
                self.handle(event);
            }
            wait = self.serve(Instant::now());
        }
    }

    fn answer(&self, client: ClientId, id: RequestId, response: Response) {
        self.answers.push([(client, id, response)]);
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Server(link, message) => {
                let Some(session) = self.links.get_mut(&link) else {
                    return;
                };
                match &*message {
                    ServerMessage::WindowClosed(id) => {
                        self.screen.closed(id.0);
                        self.flat.remove(&id.0);
                        self.drawn.remove(&id.0);
                        self.unpictured.remove(&id.0);
                    }
                    ServerMessage::Error { message, .. } => {
                        lock(&self.shared)
                            .notes
                            .push(format!("window stream: {message}"));
                    }
                    _ => {}
                }
                // A frame that does not apply leaves the old pixels; the
                // next full frame of the window fixes it.
                let _ = session.frames.apply(&message);
                if let ServerMessage::Frame(frame) = &*message
                    && let Some(window) = session.frames.window_mut(frame.window)
                {
                    let dirty = window.take_dirty();
                    let id = frame.window.0;
                    if self.workers && !self.drawn.contains(&id) {
                        let rgba = window.rgba();
                        if rgba.chunks_exact(4).all(|pixel| pixel == &rgba[..4]) {
                            self.flat.entry(id).or_insert_with(Instant::now);
                        } else {
                            self.flat.remove(&id);
                            self.drawn.insert(id);
                        }
                    }
                    self.screen.changed(
                        frame.window.0,
                        frame.width,
                        frame.height,
                        dirty
                            .iter()
                            .map(|rect| (rect.x, rect.y, rect.width, rect.height)),
                    );
                }
            }
            // A worker went, or the relay hung up on it: its windows go.
            Event::Lost(link, _) if self.workers => self.hang_up(link),
            Event::Lost(_, error) => {
                lock(&self.shared).notes.push(format!(
                    "the window streamer went: {error}; editors do not show"
                ));
                self.lost = Some(error);
                self.answers
                    .push((self.viewers.iter_mut()).filter_map(|(client, watch)| {
                        Some((
                            *client,
                            watch.answered()?,
                            Response::Failed(Failure::Unsupported),
                        ))
                    }));
            }
            Event::Joined(link, writer) => {
                let frames = match WindowStreamClient::new() {
                    Ok(frames) => frames,
                    Err(error) => {
                        lock(&self.shared)
                            .notes
                            .push(format!("window stream: {error}"));
                        return;
                    }
                };
                self.links.insert(
                    link,
                    Link {
                        writer,
                        frames,
                        greeted: false,
                    },
                );
                self.greet();
            }
            Event::Request(client, id, request) => self.request(client, id, request),
            Event::Hold(client, fx) => {
                self.holders.insert(fx, client);
                self.greet();
            }
            Event::Release(fx) => {
                self.holders.remove(&fx);
                self.greet();
            }
            Event::Detached(client) => {
                self.viewers.remove(&client);
                self.holders.retain(|_, holder| *holder != client);
                self.greet();
            }
            Event::Quit => {}
        }
    }

    /// With the workers' sessions: says hello on each one while a client
    /// watches or holds an open editor, and hangs up on each greeted one when
    /// none does. A hold greets at the open, so the worker pictures the
    /// window as soon as it is there, before the client asks for a picture.
    fn greet(&mut self) {
        if !self.workers {
            return;
        }
        let watching = !self.viewers.is_empty() || !self.holders.is_empty();
        let mut gone = Vec::new();
        for (link, session) in &mut self.links {
            if watching && !session.greeted {
                session.greeted = true;
                if hello(&mut session.writer).is_err() {
                    gone.push(*link);
                }
            } else if !watching && session.greeted {
                gone.push(*link);
            }
        }
        for link in gone {
            self.hang_up(link);
        }
    }

    /// Ends session `link`: its windows go. A worker connects again.
    fn hang_up(&mut self, link: u64) {
        if let Some(session) = self.links.remove(&link) {
            let _ = session.writer.shutdown(std::net::Shutdown::Both);
            for window in session.frames.windows() {
                let id = window.info().id.0;
                self.screen.closed(id);
                self.flat.remove(&id);
                self.drawn.remove(&id);
                self.unpictured.remove(&id);
            }
        }
    }

    fn request(&mut self, client: ClientId, id: RequestId, request: PluginRequest) {
        if self.lost.is_some() {
            self.answer(client, id, Response::Failed(Failure::Unsupported));
            return;
        }
        match request {
            PluginRequest::Picture { fx, full } => {
                let watch = (self.viewers.entry(client))
                    .or_insert_with(|| Watch::new(Some(fx)).every(EDITOR_INTERVAL));
                if watch.viewer.fx != Some(fx) {
                    watch.viewer = Viewer::new(Some(fx));
                }
                if let Some(earlier) = watch.ask(id, full) {
                    self.answer(client, earlier, Response::Done);
                }
                self.greet();
            }
            PluginRequest::StopPicture => {
                if let Some(earlier) =
                    (self.viewers.remove(&client)).and_then(|watch| watch.asked())
                {
                    self.answer(client, earlier, Response::Done);
                }
                self.answer(client, id, Response::Done);
                self.greet();
            }
            PluginRequest::Input(fx, input) => {
                let response = if self.holders.get(&fx) == Some(&client) {
                    self.input(fx, input);
                    Response::Done
                } else {
                    Response::Failed(Failure::NotInControl)
                };
                self.answer(client, id, response);
            }
            _ => self.answer(client, id, Response::Failed(Failure::Unsupported)),
        }
    }

    /// Sends input to the editor window of `fx`, if it is open. Positions
    /// are from the editor window's corner; the streamer injects at screen
    /// positions, so a position over a pop-up reaches the pop-up.
    fn input(&mut self, fx: FxId, input: EditorInput) {
        let owners = lock(&self.shared).owners.clone();
        let Some((link, window)) = (self.links.iter()).find_map(|(link, session)| {
            (session.frames.windows())
                .find(|window| {
                    window.info().kind == WindowKind::Normal
                        && owner(window.info(), &owners) == Some(fx)
                })
                .map(|window| (*link, window.info().id))
        }) else {
            return;
        };
        self.last_input = Some(fx);
        let button = |button| match button {
            EditorButton::Left => PointerButton::Left,
            EditorButton::Middle => PointerButton::Middle,
            EditorButton::Right => PointerButton::Right,
        };
        let event = match input {
            EditorInput::Move { x, y } => InputEvent::PointerMove { window, x, y },
            EditorInput::Button {
                x,
                y,
                button: which,
                pressed,
            } => InputEvent::PointerButton {
                window,
                x,
                y,
                button: button(which),
                pressed,
            },
            EditorInput::Scroll { x, y, dx, dy } => InputEvent::Scroll {
                window,
                x,
                y,
                dx,
                dy,
            },
            EditorInput::Key { keysym: 0, .. } => return,
            EditorInput::Key { keysym, pressed } => InputEvent::Key {
                window,
                keysym,
                pressed,
            },
            EditorInput::Text(mut text) => {
                let end = (0..=MAX_TEXT_BYTES.min(text.len()))
                    .rev()
                    .find(|end| text.is_char_boundary(*end))
                    .unwrap_or(0);
                text.truncate(end);
                if text.is_empty() {
                    return;
                }
                InputEvent::Text { window, text }
            }
        };
        let Some(session) = self.links.get_mut(&link) else {
            return;
        };
        let sent = ClientMessage::Input(event)
            .encode()
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                (session.writer.write_all(&bytes)).map_err(|error| error.to_string())
            });
        if let Err(error) = sent {
            lock(&self.shared)
                .notes
                .push(format!("editor input not sent: {error}"));
        }
    }

    /// Answers each waiting picture request that has something new and is
    /// due. Returns when to look again, or `None` to wait for an event.
    fn serve(&mut self, now: Instant) -> Option<Duration> {
        if self.viewers.values().all(|watch| watch.asked().is_none()) {
            return None;
        }
        let owners = lock(&self.shared).owners.clone();
        let mut next: Option<Duration> = None;
        let mut answers = Vec::new();
        for (client, watch) in &mut self.viewers {
            let (Some(_), Some(fx)) = (watch.asked(), watch.viewer.fx) else {
                continue;
            };
            // The session that has the editor window of `fx`.
            let Some((frames, windows)) = (self.links.values()).find_map(|session| {
                let windows = windows(&session.frames, &owners, fx, self.last_input);
                (!windows.is_empty()).then_some((&session.frames, windows))
            }) else {
                continue;
            };
            // A worker's editor that stays one flat colour cannot be
            // pictured: it shows on the engine's screen, and no picture
            // comes.
            let editor = windows[0].id;
            if self.unpictured.contains(&editor) {
                continue;
            }
            if let Some(since) = self.flat.get(&editor) {
                let wait = FLAT_LIMIT.saturating_sub(now.saturating_duration_since(*since));
                if wait.is_zero() {
                    self.unpictured.insert(editor);
                    lock(&self.shared).unpictured.push(fx);
                    lock(&self.shared).notes.push(
                        "the window stream got only one flat colour of an editor for 2 s: it \
                         shows on the engine's screen"
                            .to_owned(),
                    );
                    continue;
                }
                next = Some(next.map_or(wait, |next| next.min(wait)));
            }
            // A window shows once its first pixels came.
            let layers: Vec<Layer<'_>> = (windows.iter())
                .filter(|window| self.screen.has(window.id))
                .filter_map(|window| {
                    let frames = frames.window(WindowId(window.id))?;
                    Some(Layer {
                        window: *window,
                        rgba: frames.rgba(),
                    })
                })
                .collect();
            if layers
                .first()
                .is_none_or(|layer| layer.window.id != windows[0].id)
            {
                continue;
            }
            let control = self.holders.get(&fx) == Some(client);
            match watch.poll(&self.screen, &layers, control, now) {
                Poll::Idle => {}
                Poll::Wait(wait) => next = Some(next.map_or(wait, |next| next.min(wait))),
                Poll::Ready(id, picture) => {
                    answers.push((*client, id, Response::Picture(Box::new(picture))));
                }
            }
        }
        self.answers.push(answers);
        next
    }
}

/// The instance that a normal window belongs to.
fn owner(info: &WindowInfo, owners: &[Owner]) -> Option<FxId> {
    let slot = info.slot?;
    if let Some(pid) = info.pid
        && let Some(owner) = (owners.iter()).find(|owner| owner.pid == pid && owner.slot == slot)
    {
        return Some(owner.fx);
    }
    let rack = info.rack?;
    let mut matching = (owners.iter()).filter(|owner| owner.rack == rack && owner.slot == slot);
    match (matching.next(), matching.next()) {
        (Some(owner), None) => Some(owner.fx),
        _ => None,
    }
}

/// The windows of the editor of `fx`: its normal window first, then its
/// pop-ups, at their place relative to it. Empty while it has no window.
fn windows(
    frames: &WindowStreamClient,
    owners: &[Owner],
    fx: FxId,
    last_input: Option<FxId>,
) -> Vec<PictureWindow> {
    let Some(editor) = (frames.windows())
        .map(sp_window_stream::StreamedWindow::info)
        .filter(|info| info.kind == WindowKind::Normal && owner(info, owners) == Some(fx))
        .max_by_key(|info| info.id)
    else {
        return Vec::new();
    };
    let place = |info: &WindowInfo| PictureWindow {
        id: info.id.0,
        x: info.x.saturating_sub(editor.x),
        y: info.y.saturating_sub(editor.y),
        width: info.width,
        height: info.height,
    };
    let mut list = vec![place(editor)];
    list.extend(
        (frames.windows())
            .map(sp_window_stream::StreamedWindow::info)
            .filter(|info| {
                info.kind == WindowKind::Popup
                    && match (info.transient_for, info.pid) {
                        (Some(parent), _) => {
                            parent == editor.id
                                || (frames.window(parent))
                                    .is_some_and(|parent| owner(parent.info(), owners) == Some(fx))
                        }
                        // The editor's own process opened it; a worker
                        // with two open editors gives it to the one that
                        // got the latest input.
                        (None, Some(pid)) if Some(pid) == editor.pid => {
                            last_input.is_none_or(|last| last == fx)
                                || !(frames.windows()).any(|other| {
                                    let other = other.info();
                                    other.kind == WindowKind::Normal
                                        && other.pid == Some(pid)
                                        && owner(other, owners) == last_input
                                })
                        }
                        (None, _) => last_input == Some(fx),
                    }
            })
            .map(place),
    );
    list
}

#[cfg(target_os = "linux")]
/// The streamer beside the worker in the helper directory, if it is there.
pub(super) fn streamer(helpers: &Path) -> Option<PathBuf> {
    Some(helpers.join(STREAMER)).filter(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use sp_window_stream::{FrameUpdate, Rect, TileEncoder};

    use super::*;

    const FX: FxId = FxId(uuid::Uuid::from_u128(1));
    const OTHER: FxId = FxId(uuid::Uuid::from_u128(2));
    const A: ClientId = ClientId(1);
    const B: ClientId = ClientId(2);

    /// A relay with a socket pair in place of the streamer, and the
    /// streamer's end.
    fn relay() -> (Relay, UnixStream) {
        let (writer, streamer) = UnixStream::pair().expect("a socket pair");
        let shared = Arc::new(Mutex::new(Shared::default()));
        lock(&shared).owners = vec![Owner {
            pid: 40,
            rack: 0,
            slot: 0,
            fx: FX,
        }];
        let link = Link {
            writer,
            frames: WindowStreamClient::new().expect("a decoder"),
            greeted: true,
        };
        (
            Relay::new(BTreeMap::from([(0, link)]), false, shared),
            streamer,
        )
    }

    /// The streamer opens the editor window of [`FX`] (64 × 32, grey) and
    /// sends its keyframe.
    fn open_editor(relay: &mut Relay) {
        let info = WindowInfo {
            id: WindowId(0x40_0001),
            kind: WindowKind::Normal,
            title: "ZamComp".into(),
            x: 100,
            y: 50,
            width: 64,
            height: 32,
            rack: Some(0),
            slot: Some(0),
            pid: Some(40),
            transient_for: None,
        };
        relay.handle(Event::Server(
            0,
            Box::new(ServerMessage::WindowOpened(info)),
        ));
        let rect = Rect {
            x: 0,
            y: 0,
            width: 64,
            height: 32,
        };
        let tile = (TileEncoder::new().expect("an encoder"))
            .encode(&[0x80; 64 * 32 * 4], 64 * 4, rect)
            .expect("a tile");
        let frame = FrameUpdate {
            window: WindowId(0x40_0001),
            sequence: 1,
            width: 64,
            height: 32,
            keyframe: true,
            complete: true,
            tiles: vec![tile],
        };
        relay.handle(Event::Server(0, Box::new(ServerMessage::Frame(frame))));
    }

    fn input(relay: &mut Relay, client: ClientId, id: u32) {
        let input = EditorInput::Move { x: 3, y: 4 };
        relay.handle(Event::Request(
            client,
            RequestId(id),
            PluginRequest::Input(FX, input),
        ));
    }

    fn answers(relay: &Relay) -> Vec<Answer> {
        relay.answers.take()
    }

    /// Spec: only the client that opened the editor last may send input;
    /// another client's open takes it over, and a client that goes holds
    /// nothing. The input reaches the editor's window.
    #[test]
    fn only_the_holder_sends_input() {
        let (mut relay, mut streamer) = relay();
        open_editor(&mut relay);
        input(&mut relay, A, 1);
        relay.handle(Event::Hold(A, FX));
        input(&mut relay, A, 2);
        input(&mut relay, B, 3);
        relay.handle(Event::Hold(B, FX));
        input(&mut relay, A, 4);
        input(&mut relay, B, 5);
        relay.handle(Event::Detached(B));
        input(&mut relay, B, 6);
        let refused = Response::Failed(Failure::NotInControl);
        assert_eq!(
            answers(&relay),
            [
                (A, RequestId(1), refused.clone()),
                (A, RequestId(2), Response::Done),
                (B, RequestId(3), refused.clone()),
                (A, RequestId(4), refused.clone()),
                (B, RequestId(5), Response::Done),
                (B, RequestId(6), refused),
            ]
        );
        let mut buffer = Vec::new();
        let sent = ClientMessage::read_from(&mut streamer, &mut buffer).expect("an input");
        assert_eq!(
            sent,
            ClientMessage::Input(InputEvent::PointerMove {
                window: WindowId(0x40_0001),
                x: 3,
                y: 4
            })
        );
    }

    /// Spec: an answer wakes the control thread from its idle wait, so it
    /// goes out at once, not at the next tick.
    #[test]
    fn an_answer_wakes_the_control_thread() {
        let (mut relay, _streamer) = relay();
        let (hub, mut inbox) = crate::clients::Inbox::new();
        relay
            .stream_handle(mpsc::channel().0)
            .wake_with(hub.waker());
        input(&mut relay, A, 1);
        let start = Instant::now();
        assert!(inbox.wait(Duration::from_secs(5)).is_empty());
        assert!(start.elapsed() < Duration::from_secs(1), "woken");
        assert_eq!(answers(&relay).len(), 1);
    }

    /// Spec: a picture request waits until the window has something new for
    /// the client, at most one picture each interval; a new request answers
    /// the waiting one with Done, and a stop ends it.
    #[test]
    fn a_picture_request_waits_for_a_change() {
        let (mut relay, _streamer) = relay();
        let now = Instant::now();
        let ask = |relay: &mut Relay, id, fx| {
            relay.handle(Event::Request(
                A,
                RequestId(id),
                PluginRequest::Picture { fx, full: false },
            ));
        };
        ask(&mut relay, 1, FX);
        assert_eq!(relay.serve(now), None, "no window yet");
        open_editor(&mut relay);
        relay.handle(Event::Hold(A, FX));
        relay.serve(now);
        let first = answers(&relay);
        let [(A, RequestId(1), Response::Picture(picture))] = first.as_slice() else {
            panic!("one picture");
        };
        assert!(picture.control);
        assert_eq!(
            (picture.windows[0].width, picture.windows[0].height),
            (64, 32)
        );
        let pixels: usize = (picture.rects.iter())
            .map(|rect| usize::from(rect.width) * usize::from(rect.height))
            .sum();
        assert_eq!(pixels, 64 * 32, "the whole window");
        ask(&mut relay, 2, FX);
        assert_eq!(relay.serve(now + EDITOR_INTERVAL), None);
        assert!(answers(&relay).is_empty(), "nothing changed");
        relay.handle(Event::Hold(B, FX));
        let wait = relay.serve(now + Duration::from_millis(1));
        assert!(
            wait.is_some_and(|wait| wait <= EDITOR_INTERVAL),
            "not before the interval"
        );
        relay.serve(now + EDITOR_INTERVAL);
        let second = answers(&relay);
        let [(A, RequestId(2), Response::Picture(picture))] = second.as_slice() else {
            panic!("the control change");
        };
        assert!(!picture.control && picture.rects.is_empty());
        ask(&mut relay, 3, OTHER);
        ask(&mut relay, 4, FX);
        relay.handle(Event::Request(A, RequestId(5), PluginRequest::StopPicture));
        assert_eq!(
            answers(&relay),
            [
                (A, RequestId(3), Response::Done),
                (A, RequestId(4), Response::Done),
                (A, RequestId(5), Response::Done),
            ]
        );
    }

    fn info(
        kind: WindowKind,
        pid: Option<u32>,
        rack: Option<u32>,
        slot: Option<u32>,
    ) -> WindowInfo {
        WindowInfo {
            id: WindowId(3),
            kind,
            title: String::new(),
            x: 0,
            y: 0,
            width: 10,
            height: 10,
            rack,
            slot,
            pid,
            transient_for: None,
        }
    }

    /// Spec: a window belongs to the instance of its worker and slot; with
    /// no matching worker, the rack and slot decide only when one instance
    /// matches (two segments of a mixed rack share the rack index).
    #[test]
    fn a_window_maps_to_its_worker_and_slot() {
        let fx = |n| FxId(uuid::Uuid::from_u128(n));
        let owners = [
            Owner {
                pid: 10,
                rack: 0,
                slot: 0,
                fx: fx(1),
            },
            Owner {
                pid: 10,
                rack: 0,
                slot: 1,
                fx: fx(2),
            },
            Owner {
                pid: 11,
                rack: 0,
                slot: 0,
                fx: fx(3),
            },
            Owner {
                pid: 12,
                rack: 4,
                slot: 0,
                fx: fx(4),
            },
        ];
        let normal = WindowKind::Normal;
        assert_eq!(
            owner(&info(normal, Some(10), Some(0), Some(1)), &owners),
            Some(fx(2))
        );
        assert_eq!(
            owner(&info(normal, Some(11), Some(0), Some(0)), &owners),
            Some(fx(3))
        );
        assert_eq!(
            owner(&info(normal, Some(99), Some(4), Some(0)), &owners),
            Some(fx(4))
        );
        assert_eq!(
            owner(&info(normal, None, Some(0), Some(0)), &owners),
            None,
            "two match"
        );
        assert_eq!(
            owner(&info(normal, Some(10), None, None), &owners),
            None,
            "no slot"
        );
    }

    /// Spec (macOS): a worker's editor whose picture stays one flat colour
    /// for [`FLAT_LIMIT`] cannot be pictured: the relay
    /// asks the supervisor to show it on the engine's screen, and answers
    /// no more pictures of it. Before that limit, its picture comes.
    #[test]
    fn a_flat_worker_editor_goes_to_the_engines_screen() {
        let (relay, _worker) = relay();
        let (links, shared) = (relay.links, relay.shared);
        let mut relay = Relay::new(links, true, Arc::clone(&shared));
        let ask = |relay: &mut Relay, id| {
            relay.handle(Event::Request(
                A,
                RequestId(id),
                PluginRequest::Picture {
                    fx: FX,
                    full: false,
                },
            ));
        };
        relay.handle(Event::Hold(A, FX));
        ask(&mut relay, 1);
        open_editor(&mut relay);
        relay.serve(Instant::now());
        assert!(
            matches!(
                answers(&relay).as_slice(),
                [(A, RequestId(1), Response::Picture(_))]
            ),
            "a flat picture comes before the limit"
        );
        assert!(lock(&shared).unpictured.is_empty());
        ask(&mut relay, 2);
        relay.serve(Instant::now() + FLAT_LIMIT);
        assert!(answers(&relay).is_empty(), "no picture after the limit");
        assert_eq!(lock(&shared).unpictured, [FX], "to the engine's screen");
        relay.serve(Instant::now() + FLAT_LIMIT * 2);
        assert_eq!(lock(&shared).unpictured, [FX], "once");
    }

    /// Spec (macOS): each worker connects to the host's socket and serves
    /// the session of its own editor windows. The relay says hello only
    /// while a client holds an open editor or watches a picture: already at
    /// the open, so the worker pictures the window before the client asks.
    /// Then the worker's picture reaches the client as the editor's picture,
    /// and the holder's input goes back to that worker. When no client holds
    /// or watches, the relay hangs up. Here a fake worker serves
    /// Superposition's session code, with no window.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one scenario, step by step")]
    fn a_workers_picture_reaches_the_client_and_input_goes_back() {
        use sp_window_stream::{SourceAction, WindowSource};

        let dir = std::env::temp_dir().join(format!("lambda-editors-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("a directory");
        let socket = dir.join("editors.sock");
        let shared = Arc::new(Mutex::new(Shared::default()));
        lock(&shared).owners = vec![Owner {
            pid: 40,
            rack: 0,
            slot: 0,
            fx: FX,
        }];
        let stream = EditorStream::listen(&socket, shared).expect("the socket listens");
        let handle = stream.handle();
        let mut worker = UnixStream::connect(&socket).expect("the worker connects");
        worker
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("a timeout");
        let mut source = WindowSource::new().expect("a source");
        let mut buffer = Vec::new();
        let serve = |worker: &mut UnixStream, out: &mut Vec<ServerMessage>| {
            for message in out.drain(..) {
                message.write_to(worker).expect("the worker writes");
            }
        };
        let answer = |id: u32| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some((_, _, response)) =
                    (handle.take().into_iter()).find(|(_, asked, _)| *asked == RequestId(id))
                {
                    return response;
                }
                assert!(Instant::now() < deadline, "no answer to request {id}");
                thread::sleep(Duration::from_millis(5));
            }
        };

        // A client opens the editor: the relay greets. Then it watches.
        handle.hold(A, FX);
        let hello = ClientMessage::read_from(&mut worker, &mut buffer).expect("a hello");
        handle.request(
            A,
            RequestId(1),
            PluginRequest::Picture { fx: FX, full: true },
        );
        let mut out = Vec::new();
        assert!(matches!(
            source.receive(hello, &mut out),
            SourceAction::None
        ));
        let window = WindowId(77);
        let info = WindowInfo {
            id: window,
            kind: WindowKind::Normal,
            title: "Editor".into(),
            x: 0,
            y: 0,
            width: 2,
            height: 1,
            rack: Some(0),
            slot: Some(0),
            pid: Some(40),
            transient_for: None,
        };
        source.set_windows(vec![info], &mut out);
        source
            .update_frame(window, 2, 1, vec![10, 20, 30, 0, 40, 50, 60, 0], &mut out)
            .expect("a frame");
        serve(&mut worker, &mut out);
        let Response::Picture(picture) = answer(1) else {
            panic!("not a picture");
        };
        assert_eq!(
            (picture.windows[0].width, picture.windows[0].height),
            (2, 1)
        );
        assert!(picture.control, "the client that opened it holds it");

        // The holder's click goes back to the worker's window.
        let click = EditorInput::Button {
            x: 1,
            y: 0,
            button: EditorButton::Left,
            pressed: true,
        };
        handle.request(A, RequestId(2), PluginRequest::Input(FX, click));
        assert_eq!(answer(2), Response::Done);
        let input = ClientMessage::read_from(&mut worker, &mut buffer).expect("the input");
        let SourceAction::Input(event) = source.receive(input, &mut out) else {
            panic!("not an input");
        };
        assert_eq!(
            event,
            InputEvent::PointerButton {
                window,
                x: 1,
                y: 0,
                button: PointerButton::Left,
                pressed: true,
            }
        );

        // The editor closes and nobody watches: the relay hangs up, so the
        // worker pictures nothing.
        handle.release(FX);
        handle.request(A, RequestId(3), PluginRequest::StopPicture);
        assert_eq!(answer(3), Response::Done);
        assert!(ClientMessage::read_from(&mut worker, &mut buffer).is_err());
        drop(stream);
        let _ = std::fs::remove_dir_all(dir);
    }
}
