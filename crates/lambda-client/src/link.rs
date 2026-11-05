//! A remote engine link with persistent bearer credentials and a TLS pin.
//! The caller sends a Lambda hello, as it does on an in-process client link.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lambda_model::cbor;
use lambda_protocol::{ClientMessage, ClientToken, EngineMessage};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use tokio::net::TcpStream;
use tokio::sync::{mpsc as async_mpsc, oneshot};
use tokio::time::Instant;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

use crate::pairing::PairingCode;
use crate::store::{CredentialStore, Credentials};
use crate::wire::{self, MAX_FRAME_BYTES};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const QUEUE_SIZE: usize = 128;
/// The link sends a WebSocket ping this often.
pub const PING_INTERVAL: Duration = Duration::from_secs(2);
/// The link closes when nothing arrives for this long, so a silent network
/// loss (such as Wi-Fi) ends the link without a TCP timeout.
pub const SILENCE_LIMIT: Duration = Duration::from_secs(6);

/// A remote connection, pairing, or credential-store failure.
#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    /// A socket, file, runtime, or thread operation failed.
    #[error("remote I/O: {0}")]
    Io(#[from] std::io::Error),
    /// The address must be a hostname or IP address with an optional port.
    #[error("invalid remote engine address")]
    InvalidAddress,
    /// The client name is empty, too long, or contains control characters.
    #[error("invalid client name")]
    InvalidClientName,
    /// No credentials exist. Read the code on the engine and connect again.
    #[error("pairing is required; read the code on the engine")]
    PairingRequired,
    /// The engine rejected the supplied code.
    #[error("the pairing code is wrong")]
    WrongPairingCode,
    /// The current engine code reached its failed-attempt limit.
    #[error("pairing is locked until a local operator reset")]
    PairingLocked,
    /// The engine's code expired.
    #[error("the pairing code expired")]
    PairingExpired,
    /// The engine could not save the new token.
    #[error("the engine could not save the pairing token")]
    PairingStoreFailed,
    /// The server's certificate differs from the stored pin. Never retry unpinned.
    #[error("the pinned server certificate changed")]
    CertificateChanged,
    /// TLS failed for a reason other than a pin mismatch.
    #[error("TLS handshake failed")]
    Tls,
    /// A WebSocket operation failed.
    #[error("WebSocket transport failed")]
    WebSocket,
    /// The peer sent invalid CBOR or an invalid pairing response.
    #[error("invalid remote-control message")]
    Protocol,
    /// A stored token or certificate pin is invalid.
    #[error("invalid remote client credential store")]
    InvalidStore,
    /// Connection or pairing did not finish within the deadline.
    #[error("remote connection timed out")]
    Timeout,
    /// The link closed and no received message remains.
    #[error("the remote engine disconnected")]
    Disconnected,
    /// The outbound queue is full. Retry after the link makes progress.
    #[error("the remote send queue is full")]
    Busy,
    /// An encoded message exceeds the frame cap.
    #[error("the remote message exceeds the frame limit")]
    FrameTooLarge,
}

impl RemoteError {
    /// True if a link that was open can try again without the operator: the
    /// network or the engine went away. Pairing, pin, address and storage
    /// errors need the operator.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Io(error) => error.kind() != std::io::ErrorKind::PermissionDenied,
            Self::Timeout | Self::Disconnected | Self::Busy | Self::WebSocket => true,
            Self::InvalidAddress
            | Self::InvalidClientName
            | Self::PairingRequired
            | Self::WrongPairingCode
            | Self::PairingLocked
            | Self::PairingExpired
            | Self::PairingStoreFailed
            | Self::CertificateChanged
            | Self::Tls
            | Self::Protocol
            | Self::InvalidStore
            | Self::FrameTooLarge => false,
        }
    }
}

/// Reads a store error: an invalid record is `InvalidStore`.
fn store_error(error: std::io::Error) -> RemoteError {
    if error.kind() == std::io::ErrorKind::InvalidData {
        RemoteError::InvalidStore
    } else {
        RemoteError::Io(error)
    }
}

struct Address {
    host: String,
    port: u16,
    authority: String,
}

impl Address {
    fn parse(address: &str) -> Result<Self, RemoteError> {
        let request = format!("wss://{address}/control")
            .into_client_request()
            .map_err(|_| RemoteError::InvalidAddress)?;
        let uri = request.uri();
        if uri.path() != "/control" || uri.query().is_some() || address.contains('@') {
            return Err(RemoteError::InvalidAddress);
        }
        let host = uri
            .host()
            .ok_or(RemoteError::InvalidAddress)?
            .trim_matches(['[', ']'])
            .to_owned();
        let port = uri.port_u16().unwrap_or(wire::DEFAULT_PORT);
        let authority = if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        Ok(Self {
            host,
            port,
            authority,
        })
    }
}

/// A background TLS WebSocket connection. Dropping it closes and joins the worker.
/// Send a Lambda hello first; the stored token replaces its token field.
pub struct RemoteLink {
    send: async_mpsc::Sender<ClientMessage>,
    received: mpsc::Receiver<EngineMessage>,
    fingerprint: [u8; 32],
    stop: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl RemoteLink {
    /// Connects to `host[:port]` (default 5190), or `[IPv6]:port`.
    /// First call with no code requests a code and returns `PairingRequired`.
    /// Repeat with that code. A saved token and pin bypass pairing thereafter.
    /// `store` holds the token and pin; this call saves them after pairing,
    /// before it returns the link.
    ///
    /// # Errors
    /// Reports address, storage, TLS, pin, transport, timeout, or pairing errors.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "Accept both address strings and SocketAddr values."
    )]
    pub fn connect<S: CredentialStore + ?Sized>(
        address: impl ToString,
        pairing: Option<PairingCode>,
        client_name: impl Into<String>,
        store: &S,
    ) -> Result<Self, RemoteError> {
        let address = Address::parse(&address.to_string())?;
        let name = client_name.into();
        if !wire::valid_name(&name) {
            return Err(RemoteError::InvalidClientName);
        }
        let authority = address.authority.clone();
        let saved = store.load(&authority).map_err(store_error)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (send, outgoing) = async_mpsc::channel(QUEUE_SIZE);
        let (incoming, received) = mpsc::sync_channel(QUEUE_SIZE);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let (stop, shutdown) = oneshot::channel();
        let worker = thread::Builder::new()
            .name("lambda-remote".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let result = tokio::time::timeout(
                        CONNECT_TIMEOUT,
                        establish(address, saved, pairing, name),
                    )
                    .await;
                    match result {
                        Ok(Ok((socket, credentials))) => {
                            // The caller saves new credentials before it can send.
                            if ready_tx.send(Ok(credentials)).is_ok() {
                                run(socket, credentials.token, outgoing, incoming, shutdown).await;
                            }
                        }
                        Ok(Err(error)) => {
                            let _ = ready_tx.send(Err(error));
                        }
                        Err(_) => {
                            let _ = ready_tx.send(Err(RemoteError::Timeout));
                        }
                    }
                });
            })?;
        let result = match ready_rx.recv_timeout(CONNECT_TIMEOUT + Duration::from_secs(2)) {
            Ok(Ok(credentials)) if saved == Some(credentials) => Ok(credentials),
            Ok(Ok(credentials)) => store
                .save(&authority, &credentials)
                .map(|()| credentials)
                .map_err(store_error),
            Ok(Err(error)) => Err(error),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(RemoteError::Timeout),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(RemoteError::Disconnected),
        };
        match result {
            Ok(credentials) => Ok(Self {
                send,
                received,
                fingerprint: credentials.pin,
                stop: Some(stop),
                worker: Some(worker),
            }),
            Err(error) => {
                let _ = stop.send(());
                let _ = worker.join();
                Err(error)
            }
        }
    }

    /// Sends one message without blocking. A full queue returns `Busy`.
    ///
    /// # Errors
    /// The message exceeds the frame cap, the queue is full, or the link closed.
    pub fn send(&self, message: ClientMessage) -> Result<(), RemoteError> {
        if cbor::encode(&message).len() > MAX_FRAME_BYTES {
            return Err(RemoteError::FrameTooLarge);
        }
        self.send.try_send(message).map_err(|error| match error {
            async_mpsc::error::TrySendError::Full(_) => RemoteError::Busy,
            async_mpsc::error::TrySendError::Closed(_) => RemoteError::Disconnected,
        })
    }

    /// Takes the next engine message, if one is waiting.
    ///
    /// # Errors
    /// The link closed and no message remains.
    pub fn try_recv(&self) -> Result<Option<EngineMessage>, RemoteError> {
        match self.received.try_recv() {
            Ok(message) => Ok(Some(message)),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err(RemoteError::Disconnected),
        }
    }

    /// Waits for the next engine message, up to the supplied timeout.
    ///
    /// # Errors
    /// The link closed and no message remains.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Option<EngineMessage>, RemoteError> {
        match self.received.recv_timeout(timeout) {
            Ok(message) => Ok(Some(message)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(RemoteError::Disconnected),
        }
    }

    /// The verified SHA-256 certificate pin for this connection.
    pub fn certificate_fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }
}

impl Drop for RemoteLink {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

type Socket = WebSocketStream<tokio_rustls::client::TlsStream<TcpStream>>;

async fn establish(
    address: Address,
    saved: Option<Credentials>,
    pairing: Option<PairingCode>,
    client_name: String,
) -> Result<(Socket, Credentials), RemoteError> {
    let mismatch = Arc::new(AtomicBool::new(false));
    let provider = rustls::crypto::ring::default_provider();
    let verifier = PinVerifier {
        pin: saved.map(|credentials| credentials.pin),
        mismatch: Arc::clone(&mismatch),
        algorithms: provider.signature_verification_algorithms,
    };
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|_| RemoteError::Tls)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let socket = TcpStream::connect((address.host.as_str(), address.port)).await?;
    let server_name =
        ServerName::try_from(address.host.clone()).map_err(|_| RemoteError::InvalidAddress)?;
    let stream = TlsConnector::from(Arc::new(tls))
        .connect(server_name, socket)
        .await
        .map_err(|_| {
            if mismatch.load(Ordering::Relaxed) {
                RemoteError::CertificateChanged
            } else {
                RemoteError::Tls
            }
        })?;
    let certificate = stream
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|certificates| certificates.first())
        .ok_or(RemoteError::Tls)?;
    let fingerprint = wire::fingerprint(certificate.as_ref());
    let path = if saved.is_some() { "control" } else { "pair" };
    let request = format!("wss://{}/{path}", address.authority);
    let (mut websocket, _) = tokio_tungstenite::client_async_with_config(
        request,
        stream,
        Some(wire::websocket_config()),
    )
    .await
    .map_err(|_| RemoteError::WebSocket)?;
    if let Some(credentials) = saved {
        return Ok((websocket, credentials));
    }
    wire::write_binary(
        &mut websocket,
        cbor::encode(&(wire::PAIR_REQUEST, client_name)),
    )
    .await
    .map_err(|_| RemoteError::WebSocket)?;
    let response = wire::read_binary(&mut websocket)
        .await
        .map_err(|_| RemoteError::WebSocket)?;
    let (tag, lifetime): (u8, u16) = cbor::decode(&response).map_err(|_| RemoteError::Protocol)?;
    if tag == wire::PAIR_FAILED && lifetime == u16::from(wire::LOCKED) {
        return Err(RemoteError::PairingLocked);
    }
    if tag != wire::PAIR_READY {
        return Err(RemoteError::Protocol);
    }
    let code = pairing.ok_or(RemoteError::PairingRequired)?;
    wire::write_binary(
        &mut websocket,
        cbor::encode(&(wire::PAIR_CODE, code.to_string())),
    )
    .await
    .map_err(|_| RemoteError::WebSocket)?;
    let response = wire::read_binary(&mut websocket)
        .await
        .map_err(|_| RemoteError::WebSocket)?;
    if let Ok((wire::PAIR_FAILED, reason)) = cbor::decode::<(u8, u8)>(&response) {
        return Err(match reason {
            wire::WRONG_CODE => RemoteError::WrongPairingCode,
            wire::LOCKED => RemoteError::PairingLocked,
            wire::EXPIRED => RemoteError::PairingExpired,
            wire::STORE_FAILED => RemoteError::PairingStoreFailed,
            _ => RemoteError::Protocol,
        });
    }
    let (tag, token, pin): (u8, ClientToken, ClientToken) =
        cbor::decode(&response).map_err(|_| RemoteError::Protocol)?;
    if tag != wire::PAIR_OK {
        return Err(RemoteError::Protocol);
    }
    if !wire::constant_time_eq(&pin.0, &fingerprint) {
        return Err(RemoteError::CertificateChanged);
    }
    Ok((
        websocket,
        Credentials {
            token,
            pin: fingerprint,
        },
    ))
}

async fn run(
    mut socket: Socket,
    token: ClientToken,
    mut outgoing: async_mpsc::Receiver<ClientMessage>,
    incoming: mpsc::SyncSender<EngineMessage>,
    mut stop: oneshot::Receiver<()>,
) {
    let mut ping = tokio::time::interval(PING_INTERVAL);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            _ = &mut stop => break,
            message = outgoing.recv() => {
                let Some(mut message) = message else { break };
                if let ClientMessage::Hello(hello) = &mut message {
                    hello.token = Some(token);
                }
                if wire::write_binary(&mut socket, cbor::encode(&message)).await.is_err() { break }
            }
            _ = ping.tick() => {
                // The server answers every ping, so silence means the network is gone.
                if heard.elapsed() > SILENCE_LIMIT { break }
                let sent = tokio::time::timeout(PING_INTERVAL, socket.send(Message::Ping(Vec::new().into()))).await;
                if !matches!(sent, Ok(Ok(()))) { break }
            }
            message = socket.next() => {
                heard = Instant::now();
                match message {
                    Some(Ok(Message::Binary(bytes))) => {
                        match cbor::decode::<EngineMessage>(&bytes) {
                            Ok(message) => {
                                // A stalled consumer closes the link instead of growing memory without bound.
                                if incoming.try_send(message).is_err() { break }
                            }
                            Err(cbor::CborError::UnknownValue) => {},
                            Err(_) => break,
                        }
                    }
                    Some(Ok(Message::Ping(_))) => { if wire::flush(&mut socket).await.is_err() { break } }
                    Some(Ok(Message::Pong(_))) => {},
                    _ => break,
                }
            }
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), socket.close(None)).await;
}

#[derive(Debug)]
struct PinVerifier {
    pin: Option<[u8; 32]>,
    mismatch: Arc<AtomicBool>,
    algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self.pin.is_some_and(|pin| {
            !wire::constant_time_eq(&pin, &wire::fingerprint(certificate.as_ref()))
        }) {
            self.mismatch.store(true, Ordering::Relaxed);
            return Err(rustls::Error::General("pinned certificate changed".into()));
        }
        // First-use trust is restricted to pairing. TLS signatures still prove
        // possession of this certificate's private key in the methods below.
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, signature, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}
