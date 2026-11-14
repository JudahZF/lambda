//! The VM screen for the clients (architecture section 8.9, "Windows plug-in VM"): the
//! guest's screen as pictures, and the clients' input for it. Installers, licence managers
//! and the editors of VM plug-ins show there.
//!
//! - **Source.** QEMU serves the screen as VNC on `vnc.sock` ([`super::rfb`]). The relay
//!   connects while a client asks for pictures, and closes the connection when the last
//!   one stops. It tries again once a second while the VM is away.
//! - **Threads.** The relay thread (`lambda-vm-screen`) owns the pixels and the write side
//!   of the connection; a reader thread per connection decodes the server's updates. The
//!   control thread never waits for them: it sends requests and takes the answers
//!   ([`ScreenHandle::take`]), as for the streamed editors.
//! - **Pictures.** The screen is one window of a picture ([`crate::plugins::picture`]). A
//!   client asks for one picture at a time; the relay answers when the screen changed. It
//!   asks QEMU for the next update only while a client waits, so a slow client slows the
//!   stream, not the VM.
//! - **Control.** The client that opened the screen last holds it: only its input reaches
//!   the guest.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_engine::control::ClientId;
use lambda_protocol::{Failure, PictureWindow, RequestId, Response, ScreenRequest};

use super::rfb::{MAX_EDGE, Rfb, Update, read_update};
use crate::plugins::picture::{Layer, Poll, Screen, Watch};

/// The wait before the relay tries the VNC socket again.
const RETRY: Duration = Duration::from_secs(1);

/// The window ID of the screen in a picture.
const WINDOW: u32 = 0;

/// An answer for the control thread to send: the client, its request and the response.
type Answer = (ClientId, RequestId, Response);

/// Work for the relay thread.
enum Event {
    /// A client's request.
    Request(ClientId, RequestId, ScreenRequest),
    /// A client went.
    Detached(ClientId),
    /// A part of a server message, from the reader of the connection with this number.
    Update(u64, Update),
    /// The connection with this number closed or failed.
    Lost(u64),
    /// The host stops.
    Quit,
}

/// The control thread's side of the relay.
#[derive(Clone, Debug)]
pub struct ScreenHandle {
    events: Sender<Event>,
    answers: Arc<Mutex<Vec<Answer>>>,
}

impl ScreenHandle {
    /// Gives the relay a client's request. Its answer comes from [`Self::take`].
    pub fn request(&self, client: ClientId, id: RequestId, request: ScreenRequest) {
        if (self.events)
            .send(Event::Request(client, id, request))
            .is_err()
        {
            let answer = (client, id, Response::Failed(Failure::NoVm));
            (self.answers.lock().unwrap_or_else(PoisonError::into_inner)).push(answer);
        }
    }

    /// A client went: its pictures end and it does not hold the screen.
    pub fn detached(&self, client: ClientId) {
        let _ = self.events.send(Event::Detached(client));
    }

    /// The answers that are ready, oldest first.
    pub fn take(&self) -> Vec<Answer> {
        std::mem::take(&mut *self.answers.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// The relay thread. Dropping it stops the thread and closes the connection.
pub(in crate::plugins) struct VmScreen {
    handle: ScreenHandle,
    thread: Option<JoinHandle<()>>,
}

impl VmScreen {
    /// Starts the relay for the VNC server at `socket`. It connects when a client asks.
    ///
    /// # Errors
    ///
    /// The thread did not start.
    pub(in crate::plugins) fn start(socket: PathBuf) -> std::io::Result<Self> {
        let (events, receiver) = mpsc::channel();
        let answers = Arc::new(Mutex::new(Vec::new()));
        let relay = Relay {
            socket,
            events: events.clone(),
            link: None,
            connections: 0,
            retry: None,
            screen: Screen::default(),
            viewers: HashMap::new(),
            holder: None,
            answers: Arc::clone(&answers),
        };
        let thread = thread::Builder::new()
            .name("lambda-vm-screen".into())
            .spawn(move || relay.run(&receiver))?;
        Ok(Self {
            handle: ScreenHandle { events, answers },
            thread: Some(thread),
        })
    }

    pub(in crate::plugins) fn handle(&self) -> ScreenHandle {
        self.handle.clone()
    }
}

impl Drop for VmScreen {
    fn drop(&mut self) {
        let _ = self.handle.events.send(Event::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One connection to the VNC server and the screen as it sent it.
struct Link {
    rfb: Rfb,
    /// The number of this connection, which its reader's events carry.
    number: u64,
    size: (u16, u16),
    /// The screen: rows of `width × 4` bytes.
    rgba: Vec<u8>,
    /// True while an update request waits for its answer.
    asked: bool,
    /// True if the next request asks for every pixel: the first one, and after a new size.
    full: bool,
}

/// The relay thread's state.
struct Relay {
    socket: PathBuf,
    /// For the reader threads.
    events: Sender<Event>,
    link: Option<Link>,
    connections: u64,
    /// When to try the socket again, after a connection that failed or went.
    retry: Option<Instant>,
    screen: Screen,
    viewers: HashMap<ClientId, Watch>,
    holder: Option<ClientId>,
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
            Event::Request(client, id, request) => self.request(client, id, request),
            Event::Detached(client) => {
                self.viewers.remove(&client);
                self.holder.take_if(|holder| *holder == client);
            }
            Event::Update(number, update) => {
                if let Some(link) = (self.link.as_mut()).filter(|link| link.number == number) {
                    link.apply(update, &mut self.screen);
                }
            }
            Event::Lost(number) => {
                if (self.link.as_ref()).is_some_and(|link| link.number == number) {
                    self.close(Some(Instant::now() + RETRY));
                }
            }
            Event::Quit => {}
        }
    }

    fn request(&mut self, client: ClientId, id: RequestId, request: ScreenRequest) {
        match request {
            ScreenRequest::Open => {
                self.holder = Some(client);
                self.answer(client, id, Response::Done);
            }
            ScreenRequest::Picture { full } => {
                let watch = (self.viewers.entry(client)).or_insert_with(|| Watch::new(None));
                if let Some(earlier) = watch.ask(id, full) {
                    self.answer(client, earlier, Response::Done);
                }
            }
            ScreenRequest::StopPicture => {
                if let Some(earlier) =
                    (self.viewers.remove(&client)).and_then(|watch| watch.asked())
                {
                    self.answer(client, earlier, Response::Done);
                }
                self.answer(client, id, Response::Done);
            }
            ScreenRequest::Input(input) => {
                let response = if self.holder == Some(client) {
                    if (self.link.as_mut()).is_some_and(|link| link.rfb.input(input).is_err()) {
                        self.close(Some(Instant::now() + RETRY));
                    }
                    Response::Done
                } else {
                    Response::Failed(Failure::NotInControl)
                };
                self.answer(client, id, response);
            }
        }
    }

    /// Closes the connection. The clients keep their last picture until a new connection
    /// sends the screen again.
    fn close(&mut self, retry: Option<Instant>) {
        self.link = None;
        self.retry = retry;
        self.screen.closed(WINDOW);
    }

    /// Connects to the VNC server and starts the reader of the connection.
    fn connect(&mut self) -> std::io::Result<()> {
        let (rfb, mut reader, size) = Rfb::connect(&self.socket)?;
        self.connections += 1;
        let number = self.connections;
        let events = self.events.clone();
        thread::Builder::new()
            .name("lambda-vm-screen-read".into())
            .spawn(move || {
                loop {
                    let read = read_update(&mut reader, |update| {
                        let _ = events.send(Event::Update(number, update));
                    });
                    if read.is_err() {
                        let _ = events.send(Event::Lost(number));
                        return;
                    }
                }
            })?;
        let mut link = Link {
            rfb,
            number,
            size: (0, 0),
            rgba: Vec::new(),
            asked: true,
            full: false,
        };
        link.resize(size);
        // `Rfb::connect` asked for the first update, with every pixel.
        link.full = false;
        self.link = Some(link);
        Ok(())
    }

    /// Keeps the connection while a client watches, asks the server for the next update
    /// while a client waits, and answers each waiting picture request that has something
    /// new and is due. Returns when to look again, or `None` to wait for an event.
    fn serve(&mut self, now: Instant) -> Option<Duration> {
        if self.viewers.is_empty() {
            if self.link.is_some() {
                self.close(None);
            }
            return None;
        }
        if self.viewers.values().all(|watch| watch.asked().is_none()) {
            return None;
        }
        if self.link.is_none() {
            if let Some(retry) = self.retry.filter(|retry| now < *retry) {
                return Some(retry - now);
            }
            if self.connect().is_err() {
                self.retry = Some(now + RETRY);
                return Some(RETRY);
            }
            self.retry = None;
        }
        let Some(link) = self.link.as_mut() else {
            return Some(RETRY);
        };
        if !link.asked {
            if link.rfb.request(!link.full, link.size).is_err() {
                self.close(Some(now + RETRY));
                return Some(RETRY);
            }
            link.asked = true;
            link.full = false;
        }
        if !self.screen.has(WINDOW) {
            return None;
        }
        let layers = [Layer {
            window: PictureWindow {
                id: WINDOW,
                x: 0,
                y: 0,
                width: link.size.0,
                height: link.size.1,
            },
            rgba: &link.rgba,
        }];
        let mut next: Option<Duration> = None;
        let mut answers = Vec::new();
        for (client, watch) in &mut self.viewers {
            match watch.poll(&self.screen, &layers, self.holder == Some(*client), now) {
                Poll::Idle => {}
                Poll::Wait(wait) => next = Some(next.map_or(wait, |next| next.min(wait))),
                Poll::Ready(id, picture) => {
                    answers.push((*client, id, Response::Picture(Box::new(picture))));
                }
            }
        }
        (self.answers.lock().unwrap_or_else(PoisonError::into_inner)).extend(answers);
        next
    }
}

impl Link {
    /// A new screen size: black pixels, until the server sends the screen again.
    fn resize(&mut self, (width, height): (u16, u16)) {
        let size = (width.min(MAX_EDGE), height.min(MAX_EDGE));
        self.size = size;
        self.rgba = vec![0; usize::from(size.0) * usize::from(size.1) * 4];
        self.full = true;
    }

    fn apply(&mut self, update: Update, screen: &mut Screen) {
        match update {
            Update::Pixels {
                x,
                y,
                width,
                height,
                rgbx,
            } => {
                let (columns, rows) = (usize::from(self.size.0), usize::from(self.size.1));
                let (x, y, width) = (usize::from(x), usize::from(y), usize::from(width));
                // A rectangle that does not fit belongs to an older screen size.
                if width == 0 || x + width > columns || y + usize::from(height) > rows {
                    return;
                }
                for (row, pixels) in rgbx.chunks_exact(width * 4).enumerate() {
                    let start = ((y + row) * columns + x) * 4;
                    self.rgba[start..start + width * 4].copy_from_slice(pixels);
                }
                let rect = (
                    u16::try_from(x).unwrap_or(u16::MAX),
                    u16::try_from(y).unwrap_or(u16::MAX),
                    u16::try_from(width).unwrap_or(u16::MAX),
                    height,
                );
                screen.changed(WINDOW, self.size.0, self.size.1, [rect]);
            }
            Update::Size { width, height } => {
                self.resize((width, height));
                screen.changed(WINDOW, self.size.0, self.size.1, []);
            }
            Update::Done => self.asked = false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    use lambda_protocol::{EditorInput, Picture};

    use super::super::rfb::tests::{raw_update, serve, socket};
    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    fn answer(handle: &ScreenHandle) -> Answer {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(answer) = handle.take().pop() {
                return answer;
            }
            assert!(Instant::now() < deadline, "the relay did not answer");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn picture(handle: &ScreenHandle) -> Picture {
        match answer(handle) {
            (_, _, Response::Picture(picture)) => *picture,
            other => panic!("{other:?}"),
        }
    }

    /// The whole relay against a VNC server: a client gets the screen as a picture, then
    /// only what changed; a new screen size gives a new window; only the holder's input
    /// reaches the guest; and the relay closes the connection when the last viewer stops.
    #[test]
    fn a_client_watches_the_vm_screen_and_only_the_holder_sends_input() {
        let path = socket("vm-screen");
        let listener = UnixListener::bind(&path).unwrap();
        // The relay sends a client at most 30 pictures a second, so the server changes
        // the screen size only when the client has the picture before it.
        let (seen, wait_seen) = mpsc::channel();
        let server = thread::spawn(move || {
            let mut stream = serve(&listener, (128, 64));
            stream
                .write_all(&raw_update((0, 0, 128, 64), [10, 20, 30]))
                .unwrap();
            // The next update request, then a change in the second tile.
            let mut request = [0; 10];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(request[..2], [3, 1], "an incremental request");
            stream
                .write_all(&raw_update((64, 0, 8, 8), [1, 2, 3]))
                .unwrap();
            stream.read_exact(&mut request).unwrap();
            // The guest changes its screen size.
            wait_seen.recv().unwrap();
            let mut resize = vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 64, 0, 64];
            resize.extend((-223_i32).to_be_bytes());
            stream.write_all(&resize).unwrap();
            stream.read_exact(&mut request).unwrap();
            assert_eq!(
                request,
                [3, 0, 0, 0, 0, 0, 0, 64, 0, 64],
                "every pixel again"
            );
            stream
                .write_all(&raw_update((0, 0, 64, 64), [7, 7, 7]))
                .unwrap();
            // The holder's key press, then the end of the connection.
            let mut rest = Vec::new();
            stream.read_to_end(&mut rest).unwrap();
            rest
        });

        let screen = VmScreen::start(path.clone()).unwrap();
        let handle = screen.handle();
        let (holder, other) = (ClientId(1), ClientId(2));
        handle.request(holder, RequestId(1), ScreenRequest::Open);
        assert_eq!(answer(&handle), (holder, RequestId(1), Response::Done));

        handle.request(holder, RequestId(2), ScreenRequest::Picture { full: false });
        let first = picture(&handle);
        assert_eq!(first.fx, None);
        assert!(first.control);
        assert_eq!((first.windows[0].width, first.windows[0].height), (128, 64));
        assert_eq!(first.rects.len(), 1, "one row of two tiles");

        handle.request(holder, RequestId(3), ScreenRequest::Picture { full: false });
        let second = picture(&handle);
        let rect = &second.rects[0];
        assert_eq!((second.rects.len(), rect.x, rect.width), (1, 64, 64));
        seen.send(()).unwrap();

        handle.request(holder, RequestId(4), ScreenRequest::Picture { full: false });
        let resized = picture(&handle);
        assert_eq!(
            (resized.windows[0].width, resized.windows[0].height),
            (64, 64)
        );

        let key = EditorInput::Key {
            keysym: 0x61,
            pressed: true,
        };
        handle.request(other, RequestId(6), ScreenRequest::Input(key.clone()));
        let refused = Response::Failed(Failure::NotInControl);
        assert_eq!(answer(&handle), (other, RequestId(6), refused));
        handle.request(holder, RequestId(7), ScreenRequest::Input(key));
        assert_eq!(answer(&handle), (holder, RequestId(7), Response::Done));

        handle.request(holder, RequestId(8), ScreenRequest::StopPicture);
        assert_eq!(answer(&handle).1, RequestId(8));
        let sent = server.join().unwrap();
        assert!(
            sent.ends_with(&[4, 1, 0, 0, 0, 0, 0, 0x61]),
            "the holder's key press came last: {sent:?}"
        );
        drop(screen);
        std::fs::remove_file(path).unwrap();
    }
}
