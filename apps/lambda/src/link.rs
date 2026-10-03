//! Nonblocking engine links for the desktop UI.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use lambda_host::clients::ClientHandle;
use lambda_host::remote::{RemoteError, RemoteLink};
use lambda_protocol::{ClientMessage, EngineMessage};
use lambda_ui::{ConnectError, EngineLink, LinkClosed, LinkState};

/// An in-process client adapted to the UI contract.
pub struct LocalLink {
    handle: ClientHandle,
    closed: bool,
    midi: Arc<dyn Fn() -> Vec<lambda_host::midi::MidiEvent> + Send + Sync>,
}

impl LocalLink {
    /// Uses an attached host client. The UI sends its own hello.
    pub fn new(
        handle: ClientHandle,
        midi: Arc<dyn Fn() -> Vec<lambda_host::midi::MidiEvent> + Send + Sync>,
    ) -> Self {
        Self {
            handle,
            closed: false,
            midi,
        }
    }
}

impl EngineLink for LocalLink {
    fn reports_midi(&self) -> bool {
        true
    }

    fn poll_midi(&mut self) -> Option<lambda_model::MidiPattern> {
        (self.midi)()
            .into_iter()
            .next()
            .map(lambda_host::midi::MidiEvent::pattern)
    }

    fn send(&mut self, message: ClientMessage) -> Result<(), LinkClosed> {
        self.handle.send(message).map_err(|_| {
            self.closed = true;
            LinkClosed
        })
    }

    fn poll(&mut self) -> Option<EngineMessage> {
        if let Ok(message) = self.handle.try_recv() {
            message
        } else {
            self.closed = true;
            None
        }
    }

    fn state(&self) -> LinkState {
        if self.closed {
            LinkState::Disconnected
        } else {
            LinkState::Connected
        }
    }

    fn failure(&self) -> Option<ConnectError> {
        self.closed.then_some(ConnectError::Closed)
    }
}

const CONNECTING: u8 = 0;
const CONNECTED: u8 = 1;
const DISCONNECTED: u8 = 2;
const QUEUE: usize = 128;

struct Status {
    state: AtomicU8,
    failure: Mutex<Option<ConnectError>>,
    stop: AtomicBool,
}

impl Status {
    fn fail(&self, error: ConnectError) {
        if let Ok(mut failure) = self.failure.lock() {
            *failure = Some(error);
        }
        self.state.store(DISCONNECTED, Ordering::Release);
    }
}

/// The first wait before a dropped link opens again. It doubles up to
/// [`RECONNECT_MAX`].
const RECONNECT_FIRST: Duration = Duration::from_millis(500);
/// The longest wait between two attempts to open a dropped link again.
const RECONNECT_MAX: Duration = Duration::from_secs(5);

/// A remote connection that opens and runs off the UI thread.
/// Drop cancels it without waiting for a connection deadline.
///
/// When a link that was connected drops because of the network, it opens
/// again with backoff and shows [`LinkState::Connecting`] meanwhile; the UI
/// then says hello and resyncs. Errors that need the operator (pairing,
/// certificate, address, storage) end the link.
pub struct RemoteUiLink {
    send: mpsc::SyncSender<ClientMessage>,
    received: mpsc::Receiver<EngineMessage>,
    status: Arc<Status>,
}

impl RemoteUiLink {
    pub(crate) fn start(
        mut open: impl FnMut() -> Result<RemoteLink, RemoteError> + Send + 'static,
    ) -> Self {
        let (send, outgoing) = mpsc::sync_channel(QUEUE);
        let (incoming, received) = mpsc::sync_channel(QUEUE);
        let status = Arc::new(Status {
            state: AtomicU8::new(CONNECTING),
            failure: Mutex::new(None),
            stop: AtomicBool::new(false),
        });
        let shared = Arc::clone(&status);
        if thread::Builder::new()
            .name("lambda-ui-remote".into())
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
                            shared.state.store(CONNECTED, Ordering::Release);
                            match run(&link, &outgoing, &incoming, &shared.stop) {
                                Ok(()) => return,
                                Err(error) => remote_error(&error),
                            }
                        }
                        Err(error) => remote_error(&error),
                    };
                    let transient = matches!(
                        error,
                        ConnectError::Closed | ConnectError::Unreachable | ConnectError::TimedOut
                    );
                    if !(connected_once && transient) {
                        shared.fail(error);
                        return;
                    }
                    shared.state.store(CONNECTING, Ordering::Release);
                    if !sleep_unless_stopped(wait, &shared.stop) {
                        return;
                    }
                    wait = (wait * 2).min(RECONNECT_MAX);
                }
            })
            .is_err()
        {
            status.fail(ConnectError::Unreachable);
        }
        Self {
            send,
            received,
            status,
        }
    }
}

impl EngineLink for RemoteUiLink {
    fn send(&mut self, message: ClientMessage) -> Result<(), LinkClosed> {
        if self.state() != LinkState::Connected {
            return Err(LinkClosed);
        }
        self.send.try_send(message).map_err(|_| LinkClosed)
    }

    fn poll(&mut self) -> Option<EngineMessage> {
        self.received.try_recv().ok()
    }

    fn state(&self) -> LinkState {
        match self.status.state.load(Ordering::Acquire) {
            CONNECTING => LinkState::Connecting,
            CONNECTED => LinkState::Connected,
            _ => LinkState::Disconnected,
        }
    }

    fn failure(&self) -> Option<ConnectError> {
        self.status
            .failure
            .try_lock()
            .ok()
            .and_then(|failure| *failure)
    }
}

impl Drop for RemoteUiLink {
    fn drop(&mut self) {
        self.status.stop.store(true, Ordering::Relaxed);
    }
}

/// Waits for `wait`, or less if the link is dropped. Returns `false` when it
/// is dropped.
fn sleep_unless_stopped(wait: Duration, stop: &AtomicBool) -> bool {
    let deadline = std::time::Instant::now() + wait;
    while !stop.load(Ordering::Relaxed) {
        let now = std::time::Instant::now();
        if now >= deadline {
            return true;
        }
        thread::park_timeout((deadline - now).min(Duration::from_millis(50)));
    }
    false
}

fn run(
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

/// Converts host transport errors to the UI's plain error categories.
pub fn remote_error(error: &RemoteError) -> ConnectError {
    match error {
        RemoteError::InvalidAddress | RemoteError::InvalidClientName => {
            ConnectError::InvalidAddress
        }
        RemoteError::PairingRequired => ConnectError::PairingRequired,
        RemoteError::WrongPairingCode => ConnectError::WrongCode,
        RemoteError::PairingLocked => ConnectError::PairingLocked,
        RemoteError::PairingExpired => ConnectError::PairingExpired,
        RemoteError::CertificateChanged => ConnectError::CertificateChanged,
        RemoteError::Timeout => ConnectError::TimedOut,
        RemoteError::Tls => ConnectError::Tls,
        RemoteError::Protocol | RemoteError::FrameTooLarge => ConnectError::Protocol,
        RemoteError::InvalidStore | RemoteError::PairingStoreFailed => ConnectError::Storage,
        RemoteError::Disconnected | RemoteError::Busy => ConnectError::Closed,
        RemoteError::Io(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            ConnectError::Storage
        }
        RemoteError::Io(_) | RemoteError::WebSocket | RemoteError::Discovery(_) => {
            ConnectError::Unreachable
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_host::clients::{Inbound, Inbox};
    use lambda_protocol::{ClientHello, PROTOCOL_VERSION, Refusal, RefusalReason};

    #[test]
    fn local_link_preserves_typed_messages_and_detects_shutdown() {
        let (hub, mut inbox) = Inbox::new();
        let handle = hub.attach();
        let id = handle.id();
        let event = lambda_host::midi::MidiEvent::ProgramChange {
            channel: lambda_model::MidiChannel::new(1).unwrap(),
            program: lambda_model::U7::new(7).unwrap(),
        };
        let events = Arc::new(Mutex::new(vec![event]));
        let mut link = LocalLink::new(
            handle,
            Arc::new(move || std::mem::take(&mut *events.lock().unwrap())),
        );
        assert!(link.reports_midi());
        assert_eq!(link.poll_midi(), Some(event.pattern()));
        assert_eq!(link.poll_midi(), None);
        let hello = ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: None,
        });
        link.send(hello.clone()).unwrap();
        assert!(inbox.drain().iter().any(|message| matches!(message,
            Inbound::Message(_, message) if *message == hello)));
        let reply = EngineMessage::Refused(Refusal {
            reason: RefusalReason::Unauthorized,
            version: PROTOCOL_VERSION,
        });
        inbox.send(id, reply.clone());
        assert_eq!(link.poll(), Some(reply));
        drop(inbox);
        assert_eq!(link.poll(), None);
        assert_eq!(link.state(), LinkState::Disconnected);
    }

    #[test]
    fn dropping_a_connecting_link_does_not_wait_for_the_connection() {
        let (release, blocked) = mpsc::channel();
        let (finished, finish) = mpsc::channel();
        let link = RemoteUiLink::start(move || {
            blocked.recv().unwrap();
            finished.send(()).unwrap();
            Err(RemoteError::Timeout)
        });
        assert_eq!(link.state(), LinkState::Connecting);
        drop(link);
        release.send(()).unwrap();
        finish.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            remote_error(&RemoteError::CertificateChanged),
            ConnectError::CertificateChanged
        );
        assert_eq!(
            remote_error(&RemoteError::PairingRequired),
            ConnectError::PairingRequired
        );
    }

    /// A remote engine that restarts must not leave the desktop disconnected:
    /// the link opens again with its stored token and no new pairing code.
    #[test]
    fn a_dropped_link_opens_again_with_its_token() {
        use lambda_host::server::{Server, ServerConfig};
        let directory = tempfile::tempdir().unwrap();
        let config = |port| ServerConfig {
            bind: std::net::Ipv4Addr::LOCALHOST,
            advertise: false,
            pairing: true,
            data_dir: directory.path().join("engine"),
            port,
            engine_name: "Test".into(),
            engine_id: lambda_protocol::EngineId(lambda_model::ShowId::generate().0),
        };
        let wait_for = |link: &RemoteUiLink, state: LinkState, limit: Duration| {
            let deadline = std::time::Instant::now() + limit;
            while link.state() != state {
                assert!(
                    std::time::Instant::now() < deadline,
                    "link is {:?}, wanted {state:?}: {:?}",
                    link.state(),
                    link.failure()
                );
                thread::park_timeout(Duration::from_millis(5));
            }
        };
        let (hub, _inbox) = Inbox::new();
        let mut server = Server::start(hub, config(0)).unwrap();
        let port = server.local_addr().port();
        let address = format!("127.0.0.1:{port}");
        let store = directory.path().join("ui");
        let unpaired = RemoteUiLink::start({
            let (address, store) = (address.clone(), store.clone());
            move || RemoteLink::connect(&address, None, "Test UI", &store)
        });
        let prompt = server.recv_pairing_timeout(Duration::from_secs(2)).unwrap();
        wait_for(&unpaired, LinkState::Disconnected, Duration::from_secs(2));
        drop(unpaired);
        let mut code = Some(prompt.code);
        let link = RemoteUiLink::start(move || {
            RemoteLink::connect(&address, code.take(), "Test UI", &store)
        });
        wait_for(&link, LinkState::Connected, Duration::from_secs(2));

        server.stop().unwrap();
        drop(server);
        wait_for(&link, LinkState::Connecting, Duration::from_secs(5));
        let (hub, _inbox) = Inbox::new();
        let _server = Server::start(hub, config(port)).unwrap();
        wait_for(&link, LinkState::Connected, Duration::from_secs(15));
    }

    #[test]
    fn async_remote_link_pairs_and_preserves_messages_without_audio() {
        use lambda_host::server::{Server, ServerConfig};
        use lambda_protocol::{EngineHello, EngineId, RunId};
        let directory = tempfile::tempdir().unwrap();
        let engine = EngineId(lambda_model::ShowId::generate().0);
        let (hub, mut inbox) = Inbox::new();
        let mut server = Server::start(
            hub,
            ServerConfig {
                bind: std::net::Ipv4Addr::LOCALHOST,
                advertise: false,
                pairing: true,
                data_dir: directory.path().join("engine"),
                port: 0,
                engine_name: "Test".into(),
                engine_id: engine,
            },
        )
        .unwrap();
        let address = format!("127.0.0.1:{}", server.local_addr().port());
        let client_store = directory.path().join("ui");
        let (first_address, first_store) = (address.clone(), client_store.clone());
        let first = RemoteUiLink::start(move || {
            RemoteLink::connect(&first_address, None, "Test UI", &first_store)
        });
        let prompt = server.recv_pairing_timeout(Duration::from_secs(2)).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while first.state() != LinkState::Disconnected {
            assert!(std::time::Instant::now() < deadline);
            thread::park_timeout(Duration::from_millis(2));
        }
        assert_eq!(first.failure(), Some(ConnectError::PairingRequired));
        drop(first);
        let mut link = RemoteUiLink::start(move || {
            RemoteLink::connect(&address, Some(prompt.code), "Test UI", &client_store)
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while link.state() == LinkState::Connecting {
            assert!(std::time::Instant::now() < deadline);
            thread::park_timeout(Duration::from_millis(2));
        }
        assert_eq!(link.state(), LinkState::Connected, "{:?}", link.failure());
        link.send(ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: None,
        }))
        .unwrap();
        let id = loop {
            let received = inbox.wait(Duration::from_millis(10));
            if let Some((id, hello)) = received.iter().find_map(|message| match message {
                Inbound::Message(id, ClientMessage::Hello(hello)) => Some((*id, *hello)),
                _ => None,
            }) {
                assert!(
                    hello.token.is_none(),
                    "the server removes the authenticated token before forwarding"
                );
                break id;
            }
            assert!(std::time::Instant::now() < deadline);
        };
        let replies = [
            EngineMessage::Hello(EngineHello {
                version: PROTOCOL_VERSION,
                engine,
                run: RunId(lambda_model::ShowId::generate().0),
            }),
            EngineMessage::Refused(Refusal {
                version: PROTOCOL_VERSION,
                reason: RefusalReason::Unauthorized,
            }),
        ];
        for reply in &replies {
            inbox.send(id, reply.clone());
        }
        let mut received = Vec::new();
        while received.len() < replies.len() {
            if let Some(message) = link.poll() {
                received.push(message);
            }
            assert!(std::time::Instant::now() < deadline);
            thread::park_timeout(Duration::from_millis(2));
        }
        assert_eq!(received, replies);
        drop(link);
        server.stop().unwrap();
    }
}
