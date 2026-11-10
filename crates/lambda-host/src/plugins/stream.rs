//! The streamed editor (Linux): the relay between Superposition's window
//! streamer and Lambda's clients (architecture section 8.9, "Streamed
//! editors").
//!
//! - **Processes.** The workers draw their editor windows on the private
//!   Xvfb display. [`EditorStream::start`] starts `sp-window-streamer` on
//!   that display, with its socket in the temporary directory, and connects
//!   as its one controller. Without the streamer binary, or when it does
//!   not start, there is no stream: the host shows no editors.
//! - **Threads.** The relay thread (`lambda-editors`) owns the socket's
//!   write side and every window's pixels; a reader thread decodes the
//!   streamer's messages. Neither is a real-time thread, and the supervisor
//!   and the control thread never wait for them: the control thread sends
//!   [`Event`]s and takes the answers ([`StreamHandle::take`]).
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
//!   at most every [`PICTURE_INTERVAL`], with the tiles that the client has
//!   not seen ([`super::picture`]).
//! - **Control.** The client that opened the editor last holds it
//!   ([`Event::Hold`]): only its input reaches the window. A client that
//!   goes stops holding.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_engine::control::ClientId;
use lambda_model::FxId;
use lambda_protocol::{
    EditorButton, EditorInput, Failure, MAX_PICTURE_BYTES, PictureWindow, PluginRequest, RequestId,
    Response,
};
use sp_supervisor::PrivateDisplay;
use sp_window_stream::{
    ClientMessage, InputEvent, MAX_TEXT_BYTES, PROTOCOL_VERSION, PointerButton, Role,
    ServerMessage, WindowId, WindowInfo, WindowKind, WindowStreamClient, WireMessage,
};

use super::picture::{Layer, Screen, Viewer};
use super::supervisor::{Shared, lock};

/// The streamer's file name in the helper directory.
pub(super) const STREAMER: &str = "sp-window-streamer";

/// The least time between two pictures to one client: 30 a second.
const PICTURE_INTERVAL: Duration = Duration::from_millis(33);

/// How long the streamer may take to listen.
const READY_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a write of input to the streamer may block.
const WRITE_TIMEOUT: Duration = Duration::from_millis(200);

/// How long the streamer may take to stop after its stdin closes.
const STOP_TIMEOUT: Duration = Duration::from_secs(1);

/// The capture rate that the streamer may reach. Above the client rate,
/// so a client's picture is at most one capture old.
const MAX_FPS: &str = "60";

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

/// Work for the relay thread.
enum Event {
    /// A message from the streamer.
    Server(Box<ServerMessage>),
    /// The streamer's socket closed or failed.
    Lost(String),
    /// A client's request: `Picture`, `StopPicture` or `Input`.
    Request(ClientId, RequestId, PluginRequest),
    /// A client opened the editor of `fx`: it holds it now.
    Hold(ClientId, FxId),
    /// A client went.
    Detached(ClientId),
    /// The host stops.
    Quit,
}

/// The control thread's side of the relay.
#[derive(Clone, Debug)]
pub struct StreamHandle {
    events: Sender<Event>,
    answers: Arc<Mutex<Vec<Answer>>>,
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

    /// A client went: its pictures end and it holds no editor.
    pub fn detached(&self, client: ClientId) {
        let _ = self.events.send(Event::Detached(client));
    }

    /// The answers that are ready, oldest first.
    pub fn take(&self) -> Vec<Answer> {
        std::mem::take(&mut *self.answers.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn answer(&self, answer: Answer) {
        (self.answers.lock().unwrap_or_else(PoisonError::into_inner)).push(answer);
    }
}

/// The streamer process and the relay thread. Dropping it stops both.
pub(super) struct EditorStream {
    handle: StreamHandle,
    thread: Option<JoinHandle<()>>,
}

impl EditorStream {
    /// Starts `streamer` on `display` and the relay. The supervisor's
    /// `shared` holds the window owners.
    ///
    /// # Errors
    ///
    /// The streamer did not start or the relay could not connect.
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
        let (mut reader, mut writer) = match connected {
            Ok(pair) => pair,
            Err(error) => {
                stop(&mut child, &socket);
                return Err(error);
            }
        };
        let hello = ClientMessage::Hello {
            version: PROTOCOL_VERSION,
            role: Role::Controller,
            name: "lambda".to_owned(),
        };
        let sent = (hello.encode())
            .map_err(|error| error.to_string())
            .and_then(|bytes| writer.write_all(&bytes).map_err(|error| error.to_string()));
        if let Err(error) = sent.and_then(|()| {
            (writer.set_write_timeout(Some(WRITE_TIMEOUT))).map_err(|error| error.to_string())
        }) {
            stop(&mut child, &socket);
            return Err(format!(
                "the window streamer did not take the hello: {error}"
            ));
        }
        let (events, receiver) = mpsc::channel();
        let from_reader = events.clone();
        thread::Builder::new()
            .name("lambda-editors-read".into())
            .spawn(move || {
                let mut buffer = Vec::new();
                loop {
                    let event = match ServerMessage::read_from(&mut reader, &mut buffer) {
                        Ok(message) => Event::Server(Box::new(message)),
                        Err(error) => Event::Lost(error.to_string()),
                    };
                    let lost = matches!(event, Event::Lost(_));
                    if from_reader.send(event).is_err() || lost {
                        return;
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        let frames = WindowStreamClient::new().map_err(|error| error.to_string())?;
        let answers = Arc::new(Mutex::new(Vec::new()));
        let relay = Relay {
            writer,
            frames,
            screen: Screen::default(),
            viewers: HashMap::new(),
            holders: HashMap::new(),
            last_input: None,
            lost: None,
            shared,
            answers: Arc::clone(&answers),
        };
        let thread = thread::Builder::new()
            .name("lambda-editors".into())
            .spawn(move || {
                relay.run(&receiver);
                stop(&mut child, &socket);
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            handle: StreamHandle { events, answers },
            thread: Some(thread),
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
    }
}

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

/// One client's pictures.
struct Watch {
    viewer: Viewer,
    /// The picture request that waits, and whether it asks for every pixel.
    asked: Option<(RequestId, bool)>,
    /// When the client got its last picture.
    sent: Option<Instant>,
}

/// The relay thread's state.
struct Relay {
    writer: UnixStream,
    frames: WindowStreamClient,
    screen: Screen,
    viewers: HashMap<ClientId, Watch>,
    holders: HashMap<FxId, ClientId>,
    /// The instance that got the latest input: it owns a pop-up that names
    /// no parent.
    last_input: Option<FxId>,
    /// Why the streamer went, once it went.
    lost: Option<String>,
    shared: Arc<Mutex<Shared>>,
    answers: Arc<Mutex<Vec<Answer>>>,
}

impl Relay {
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
        (self.answers.lock().unwrap_or_else(PoisonError::into_inner)).push((client, id, response));
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Server(message) => {
                match &*message {
                    ServerMessage::WindowClosed(id) => self.screen.closed(id.0),
                    ServerMessage::Error { message, .. } => {
                        lock(&self.shared)
                            .notes
                            .push(format!("window streamer: {message}"));
                    }
                    _ => {}
                }
                // A frame that does not apply leaves the old pixels; the
                // next full frame of the window fixes it.
                let _ = self.frames.apply(&message);
                if let ServerMessage::Frame(frame) = &*message
                    && let Some(window) = self.frames.window_mut(frame.window)
                {
                    let dirty = window.take_dirty();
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
            Event::Lost(error) => {
                lock(&self.shared).notes.push(format!(
                    "the window streamer went: {error}; editors do not show"
                ));
                self.lost = Some(error);
                for (client, watch) in &mut self.viewers {
                    if let Some((id, _)) = watch.asked.take() {
                        let answer = (*client, id, Response::Failed(Failure::Unsupported));
                        (self.answers.lock().unwrap_or_else(PoisonError::into_inner)).push(answer);
                    }
                }
            }
            Event::Request(client, id, request) => self.request(client, id, request),
            Event::Hold(client, fx) => {
                self.holders.insert(fx, client);
            }
            Event::Detached(client) => {
                self.viewers.remove(&client);
                self.holders.retain(|_, holder| *holder != client);
            }
            Event::Quit => {}
        }
    }

    fn request(&mut self, client: ClientId, id: RequestId, request: PluginRequest) {
        if self.lost.is_some() {
            self.answer(client, id, Response::Failed(Failure::Unsupported));
            return;
        }
        match request {
            PluginRequest::Picture { fx, full } => {
                let watch = self.viewers.entry(client).or_insert_with(|| Watch {
                    viewer: Viewer::new(fx),
                    asked: None,
                    sent: None,
                });
                if watch.viewer.fx != fx {
                    watch.viewer = Viewer::new(fx);
                }
                let earlier = watch.asked.replace((id, full));
                if let Some((earlier, _)) = earlier {
                    self.answer(client, earlier, Response::Done);
                }
            }
            PluginRequest::StopPicture => {
                if let Some((earlier, _)) =
                    (self.viewers.remove(&client)).and_then(|watch| watch.asked)
                {
                    self.answer(client, earlier, Response::Done);
                }
                self.answer(client, id, Response::Done);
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
        let Some(window) = (self.frames.windows())
            .find(|window| {
                window.info().kind == WindowKind::Normal
                    && owner(window.info(), &owners) == Some(fx)
            })
            .map(|window| window.info().id)
        else {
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
        let sent = ClientMessage::Input(event)
            .encode()
            .map_err(|error| error.to_string())
            .and_then(|bytes| (self.writer.write_all(&bytes)).map_err(|error| error.to_string()));
        if let Err(error) = sent {
            lock(&self.shared)
                .notes
                .push(format!("editor input not sent: {error}"));
        }
    }

    /// Answers each waiting picture request that has something new and is
    /// due. Returns when to look again, or `None` to wait for an event.
    fn serve(&mut self, now: Instant) -> Option<Duration> {
        if self.viewers.values().all(|watch| watch.asked.is_none()) {
            return None;
        }
        let owners = lock(&self.shared).owners.clone();
        let mut next: Option<Duration> = None;
        let mut answers = Vec::new();
        for (client, watch) in &mut self.viewers {
            let Some((id, full)) = watch.asked else {
                continue;
            };
            let fx = watch.viewer.fx;
            let windows = windows(&self.frames, &owners, fx, self.last_input);
            // A window shows once its first pixels came.
            let layers: Vec<Layer<'_>> = (windows.iter())
                .filter(|window| self.screen.has(window.id))
                .filter_map(|window| {
                    let frames = self.frames.window(WindowId(window.id))?;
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
            if !full && !watch.viewer.waits(&self.screen, &layers, control) {
                continue;
            }
            let due = watch.sent.map_or(now, |sent| sent + PICTURE_INTERVAL);
            if due > now {
                let wait = due - now;
                next = Some(next.map_or(wait, |next| next.min(wait)));
                continue;
            }
            if let Some(picture) =
                (watch.viewer).picture(&self.screen, &layers, full, control, MAX_PICTURE_BYTES)
            {
                watch.asked = None;
                watch.sent = Some(now);
                answers.push((*client, id, Response::Picture(Box::new(picture))));
            }
        }
        (self.answers.lock().unwrap_or_else(PoisonError::into_inner)).extend(answers);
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
        let relay = Relay {
            writer,
            frames: WindowStreamClient::new().expect("a decoder"),
            screen: Screen::default(),
            viewers: HashMap::new(),
            holders: HashMap::new(),
            last_input: None,
            lost: None,
            shared,
            answers: Arc::new(Mutex::new(Vec::new())),
        };
        (relay, streamer)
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
        relay.handle(Event::Server(Box::new(ServerMessage::WindowOpened(info))));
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
        relay.handle(Event::Server(Box::new(ServerMessage::Frame(frame))));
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
        std::mem::take(&mut *relay.answers.lock().expect("answers"))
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
        assert_eq!(relay.serve(now + PICTURE_INTERVAL), None);
        assert!(answers(&relay).is_empty(), "nothing changed");
        relay.handle(Event::Hold(B, FX));
        let wait = relay.serve(now + Duration::from_millis(1));
        assert!(
            wait.is_some_and(|wait| wait <= PICTURE_INTERVAL),
            "not before the interval"
        );
        relay.serve(now + PICTURE_INTERVAL);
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
}
