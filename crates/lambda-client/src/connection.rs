//! A remote link that opens off the caller's thread and opens again after
//! link loss. A UI thread calls it once per frame; no call blocks.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use lambda_protocol::{ClientMessage, EngineMessage};

use crate::link::{RemoteError, RemoteLink};

/// The first wait before a dropped link opens again. It doubles up to
/// [`RECONNECT_MAX`].
pub const RECONNECT_FIRST: Duration = Duration::from_millis(500);
/// The longest wait between two attempts to open a dropped link again.
pub const RECONNECT_MAX: Duration = Duration::from_secs(5);
const QUEUE: usize = 128;

/// The state of a [`Connection`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    /// The link is opening, or opening again after a loss.
    Connecting,
    /// The link is open.
    Connected,
    /// The link failed and does not open again. See [`Connection::failure`].
    Closed,
}

const CONNECTING: u8 = 0;
const CONNECTED: u8 = 1;
const CLOSED: u8 = 2;

struct Status {
    state: AtomicU8,
    /// How many times the link opened ([`Connection::opens`]).
    opens: AtomicU32,
    failure: Mutex<Option<Arc<RemoteError>>>,
    stop: AtomicBool,
}

impl Status {
    fn fail(&self, error: RemoteError) {
        if let Ok(mut failure) = self.failure.lock() {
            *failure = Some(Arc::new(error));
        }
        self.state.store(CLOSED, Ordering::Release);
    }
}

/// A remote engine link on a background thread. Drop cancels it without
/// waiting for a connection deadline.
///
/// When a link that was open drops because of the network or the engine
/// ([`RemoteError::is_transient`]), it opens again with a backoff from
/// [`RECONNECT_FIRST`] to [`RECONNECT_MAX`], with no limit on the number of
/// attempts, and shows [`ConnectionState::Connecting`] meanwhile. The caller
/// then sends a hello and subscribes again (`docs/remote-control.md`).
/// Messages that the caller queued before the loss are dropped, so the
/// hello is the first message on each new link. Other errors, and every
/// error before the first open, close the connection.
pub struct Connection {
    send: mpsc::SyncSender<ClientMessage>,
    received: mpsc::Receiver<EngineMessage>,
    status: Arc<Status>,
}

impl Connection {
    /// Starts the background thread. `open` makes one link; it is called
    /// again for each reconnect, so it must use stored credentials (a
    /// pairing code is single-use).
    pub fn start(
        mut open: impl FnMut() -> Result<RemoteLink, RemoteError> + Send + 'static,
    ) -> Self {
        let (send, outgoing) = mpsc::sync_channel(QUEUE);
        let (incoming, received) = mpsc::sync_channel(QUEUE);
        let status = Arc::new(Status {
            state: AtomicU8::new(CONNECTING),
            opens: AtomicU32::new(0),
            failure: Mutex::new(None),
            stop: AtomicBool::new(false),
        });
        let shared = Arc::clone(&status);
        let started = thread::Builder::new()
            .name("lambda-client".into())
            .spawn(move || {
                let mut connected_once = false;
                let mut wait = RECONNECT_FIRST;
                loop {
                    let error = match open() {
                        Ok(link) => {
                            if shared.stop.load(Ordering::Relaxed) {
                                return;
                            }
                            connected_once = true;
                            wait = RECONNECT_FIRST;
                            while outgoing.try_recv().is_ok() {}
                            shared.opens.fetch_add(1, Ordering::AcqRel);
                            shared.state.store(CONNECTED, Ordering::Release);
                            match pump(&link, &outgoing, &incoming, &shared.stop) {
                                Ok(()) => return,
                                Err(error) => error,
                            }
                        }
                        Err(error) => error,
                    };
                    if !(connected_once && error.is_transient()) {
                        shared.fail(error);
                        return;
                    }
                    shared.state.store(CONNECTING, Ordering::Release);
                    if !sleep_unless_stopped(wait, &shared.stop) {
                        return;
                    }
                    wait = (wait * 2).min(RECONNECT_MAX);
                }
            });
        if let Err(error) = started {
            status.fail(RemoteError::Io(error));
        }
        Self {
            send,
            received,
            status,
        }
    }

    /// Queues a message for the engine without blocking.
    ///
    /// # Errors
    /// `Disconnected` when the link is not open, `Busy` when the queue is full.
    pub fn send(&self, message: ClientMessage) -> Result<(), RemoteError> {
        if self.state() != ConnectionState::Connected {
            return Err(RemoteError::Disconnected);
        }
        self.send.try_send(message).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => RemoteError::Busy,
            mpsc::TrySendError::Disconnected(_) => RemoteError::Disconnected,
        })
    }

    /// How many times the link opened: a caller that sees it change has a
    /// new link, also when it never saw the state leave `Connected` (a
    /// loss and a reopen between two of its calls).
    pub fn opens(&self) -> u32 {
        self.status.opens.load(Ordering::Acquire)
    }

    /// Takes the next engine message, if one is waiting.
    pub fn try_recv(&self) -> Option<EngineMessage> {
        self.received.try_recv().ok()
    }

    /// The current state.
    pub fn state(&self) -> ConnectionState {
        match self.status.state.load(Ordering::Acquire) {
            CONNECTING => ConnectionState::Connecting,
            CONNECTED => ConnectionState::Connected,
            _ => ConnectionState::Closed,
        }
    }

    /// Why the connection closed, once it has.
    pub fn failure(&self) -> Option<Arc<RemoteError>> {
        self.status
            .failure
            .try_lock()
            .ok()
            .and_then(|failure| failure.clone())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.status.stop.store(true, Ordering::Relaxed);
    }
}

/// Waits for `wait`, or less if the connection is dropped. Returns `false`
/// when it is dropped.
fn sleep_unless_stopped(wait: Duration, stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + wait;
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        thread::park_timeout((deadline - now).min(Duration::from_millis(50)));
    }
    false
}

/// Moves messages between the caller's queues and one link until the link
/// fails (`Err`) or the caller drops the connection (`Ok`).
fn pump(
    link: &RemoteLink,
    outgoing: &mpsc::Receiver<ClientMessage>,
    incoming: &mpsc::SyncSender<EngineMessage>,
    stop: &AtomicBool,
) -> Result<(), RemoteError> {
    let mut waiting_send = None;
    let mut waiting_receive = None;
    while !stop.load(Ordering::Relaxed) {
        for _ in 0..QUEUE {
            let Some(message) = waiting_send.take().or_else(|| outgoing.try_recv().ok()) else {
                break;
            };
            match link.send(message.clone()) {
                Ok(()) => {}
                Err(RemoteError::Busy) => {
                    waiting_send = Some(message);
                    break;
                }
                Err(error) => return Err(error),
            }
        }
        for _ in 0..QUEUE {
            let message = match waiting_receive.take() {
                Some(message) => Some(message),
                None => link.try_recv()?,
            };
            let Some(message) = message else {
                break;
            };
            match incoming.try_send(message) {
                Ok(()) => {}
                Err(mpsc::TrySendError::Full(message)) => {
                    waiting_receive = Some(message);
                    break;
                }
                Err(mpsc::TrySendError::Disconnected(_)) => return Ok(()),
            }
        }
        thread::park_timeout(Duration::from_millis(2));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Leaving the Connect screen must not freeze the UI for a connection
    /// deadline.
    #[test]
    fn dropping_a_connecting_link_does_not_wait_for_the_connection() {
        let (release, blocked) = mpsc::channel::<()>();
        let (finished, finish) = mpsc::channel();
        let connection = Connection::start(move || {
            blocked.recv().unwrap();
            finished.send(()).unwrap();
            Err(RemoteError::Timeout)
        });
        assert_eq!(connection.state(), ConnectionState::Connecting);
        drop(connection);
        release.send(()).unwrap();
        finish.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    /// A first open that fails, even for a network reason, is shown to the
    /// operator instead of retried in the background.
    #[test]
    fn a_failed_first_open_closes_with_its_error() {
        let connection = Connection::start(|| Err(RemoteError::Timeout));
        let deadline = Instant::now() + Duration::from_secs(2);
        while connection.state() != ConnectionState::Closed {
            assert!(Instant::now() < deadline);
            thread::park_timeout(Duration::from_millis(2));
        }
        assert!(matches!(
            connection.failure().as_deref(),
            Some(RemoteError::Timeout)
        ));
        let hello = ClientMessage::Hello(lambda_protocol::ClientHello {
            version: lambda_protocol::PROTOCOL_VERSION,
            token: None,
        });
        assert!(matches!(
            connection.send(hello),
            Err(RemoteError::Disconnected)
        ));
    }
}
