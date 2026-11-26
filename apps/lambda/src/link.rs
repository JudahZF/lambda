//! Nonblocking engine links for the desktop UI.

use lambda_client::{Connection, ConnectionState, RemoteError};
use lambda_host::clients::ClientHandle;
use lambda_protocol::{ClientMessage, EngineMessage};
use lambda_ui::{ConnectError, EngineLink, LinkClosed, LinkState};

/// An in-process client adapted to the UI contract.
pub struct LocalLink {
    handle: ClientHandle,
    closed: bool,
}

impl LocalLink {
    /// Uses an attached host client. The UI sends its own hello.
    pub fn new(handle: ClientHandle) -> Self {
        Self {
            handle,
            closed: false,
        }
    }
}

impl EngineLink for LocalLink {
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

    fn is_local(&self) -> bool {
        true
    }
}

/// A remote engine link for the UI. [`Connection`] opens it off the UI
/// thread and opens it again after link loss; the UI then says hello and
/// resyncs. Drop cancels it without waiting for a connection deadline.
pub struct RemoteUiLink(pub Connection);

impl EngineLink for RemoteUiLink {
    fn send(&mut self, message: ClientMessage) -> Result<(), LinkClosed> {
        self.0.send(message).map_err(|_| LinkClosed)
    }

    fn poll(&mut self) -> Option<EngineMessage> {
        self.0.try_recv()
    }

    fn state(&self) -> LinkState {
        match self.0.state() {
            ConnectionState::Connecting => LinkState::Connecting,
            ConnectionState::Connected => LinkState::Connected,
            ConnectionState::Closed => LinkState::Disconnected,
        }
    }

    fn failure(&self) -> Option<ConnectError> {
        self.0.failure().map(|error| remote_error(&error))
    }

    fn opens(&self) -> u32 {
        self.0.opens()
    }
}

/// Converts remote link errors to the UI's plain error categories.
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
        RemoteError::Io(_) | RemoteError::WebSocket => ConnectError::Unreachable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    use lambda_client::{FileStore, RemoteLink};
    use lambda_host::clients::{Inbound, Inbox};
    use lambda_protocol::{ClientHello, PROTOCOL_VERSION, Refusal, RefusalReason};

    #[test]
    fn local_link_preserves_typed_messages_and_detects_shutdown() {
        let (hub, mut inbox) = Inbox::new();
        let handle = hub.attach();
        let id = handle.id();
        let mut link = LocalLink::new(handle);
        // The UI offers to restart the engine only on this link.
        assert!(link.is_local());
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
                web: None,
            },
        )
        .unwrap();
        let address = format!("127.0.0.1:{}", server.local_addr().port());
        let client_store = FileStore::new(directory.path().join("ui"));
        let (first_address, first_store) = (address.clone(), client_store.clone());
        let first = RemoteUiLink(Connection::start(move || {
            RemoteLink::connect(&first_address, None, "Test UI", &first_store)
        }));
        let prompt = server.recv_pairing_timeout(Duration::from_secs(2)).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while first.state() != LinkState::Disconnected {
            assert!(std::time::Instant::now() < deadline);
            thread::park_timeout(Duration::from_millis(2));
        }
        assert_eq!(first.failure(), Some(ConnectError::PairingRequired));
        drop(first);
        let mut link = RemoteUiLink(Connection::start(move || {
            RemoteLink::connect(&address, Some(prompt.code), "Test UI", &client_store)
        }));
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
        // The server says the access first: a code that a client asked
        // for pairs a client that only views.
        let mut received = Vec::new();
        while received.len() < replies.len() + 1 {
            if let Some(message) = link.poll() {
                received.push(message);
            }
            assert!(std::time::Instant::now() < deadline);
            thread::park_timeout(Duration::from_millis(2));
        }
        assert_eq!(
            received[0],
            EngineMessage::Access(lambda_protocol::Access::View)
        );
        assert_eq!(received[1..], replies);
        drop(link);
        server.stop().unwrap();
    }
}
