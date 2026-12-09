//! TLS WebSocket control server. Pairing precedes the Lambda hello on `/pair`.
//! See `docs/remote-control.md` for the wire format and trust rules.

#[cfg(unix)]
pub mod local;
mod web;
pub(crate) mod wire;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use lambda_model::cbor;
use lambda_protocol::{
    Access, ClientMessage, ClientToken, ClientsRequest, EngineId, EngineMessage, Failure,
    MAX_MIX_BUSES, PairedClient, PairedId, PairingOffer, Refusal, RefusalReason, Request, Response,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, oneshot, watch};
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{
    Message,
    handshake::server::{Request as Upgrade, Response as UpgradeResponse},
};

use crate::clients::Hub;

pub use lambda_client::wire::{DEFAULT_PORT, MAX_FRAME_BYTES};
pub use lambda_client::{InvalidPairingCode, PairingCode};

/// A pairing code remains valid for five minutes.
pub const PAIRING_LIFETIME: Duration = Duration::from_mins(5);
/// Five failed codes lock pairing until a local operator reset.
pub const MAX_PAIRING_ATTEMPTS: u8 = 5;
const MAX_PENDING: usize = 8;
const MAX_PAIRING: usize = 2;
const REMOTE_BACKLOG: std::num::NonZeroUsize = std::num::NonZeroUsize::new(128).unwrap();
const MAX_SESSIONS: usize = 64;
const MAX_TOKENS: usize = 4096;
/// The most engine messages that a session sends in one flush, so that it
/// also reads its socket during a long burst.
const BATCH: usize = 64;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// A random code for one pairing window.
fn generate_code() -> Result<PairingCode, ServerError> {
    let mut digits = [0; 6];
    for digit in &mut digits {
        loop {
            let mut random = [0];
            getrandom::fill(&mut random)?;
            if random[0] < 250 {
                *digit = b'0' + random[0] % 10;
                break;
            }
        }
    }
    PairingCode::try_from(digits).map_err(|_| ServerError::WorkerFailed)
}

/// A pairing request for the desktop UI or the headless terminal.
#[derive(Debug)]
pub struct PairingPrompt {
    /// Untrusted client name. Display as plain text, not terminal commands.
    pub client_name: String,
    /// Show these digits to the operator. Never include them in routine logs.
    pub code: PairingCode,
    /// Time left to submit this code.
    pub valid_for: Duration,
    /// What the client that pairs with this code may change.
    pub access: Access,
}

/// Persistent identity and listening settings for one engine.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// Host data directory. TLS identity and hashed tokens are stored below it.
    pub data_dir: PathBuf,
    /// TCP port. Zero chooses a free port, useful in tests.
    pub port: u16,
    /// IPv4 listener address. Tests use loopback.
    pub bind: std::net::Ipv4Addr,
    /// Advertise the listener through DNS-SD.
    pub advertise: bool,
    /// Allow new pairing only when a local operator can read the code.
    pub pairing: bool,
    /// Human-readable engine name.
    pub engine_name: String,
    /// Stable engine identity.
    pub engine_id: EngineId,
    /// The directory of the web client's files, served on the same port.
    /// `None`: requests that are not WebSocket upgrades get 404.
    pub web: Option<PathBuf>,
}

/// A server startup, storage, or shutdown error. Secrets are never displayed.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    /// A socket, file, runtime, or thread operation failed.
    #[error("server I/O: {0}")]
    Io(#[from] std::io::Error),
    /// The control port could not be bound.
    #[error("cannot bind port {port}: {source}; if it is in use, choose another with --port")]
    Bind {
        /// The requested control port.
        port: u16,
        /// The socket error.
        source: std::io::Error,
    },
    /// The TLS identity could not be generated.
    #[error("certificate generation failed: {0}")]
    Certificate(#[from] rcgen::Error),
    /// TLS configuration or a handshake failed.
    #[error("TLS failed: {0}")]
    Tls(#[from] rustls::Error),
    /// The operating system random source failed.
    #[error("the random source failed")]
    Random(#[from] getrandom::Error),
    /// A persistent identity or token file is invalid.
    #[error("invalid server identity or token store")]
    InvalidStore,
    /// A WebSocket operation failed.
    #[error("WebSocket transport failed")]
    WebSocket,
    /// An access that a client cannot have.
    #[error("{0}")]
    Access(&'static str),
    /// A peer did not follow the documented wire format.
    #[error("invalid remote-control message")]
    Protocol,
    /// A handshake or write did not finish within its deadline.
    #[error("remote-control operation timed out")]
    Timeout,
    /// A server thread panicked or a state lock was poisoned.
    #[error("server worker failed")]
    WorkerFailed,
    /// DNS-SD could not start or advertise.
    #[error("mDNS failed: {0}")]
    Discovery(#[from] mdns_sd::Error),
    /// Another engine listens on the local socket, or the path is not a socket.
    #[error("{0} is in use: another engine runs with this data directory, or it is not a socket")]
    LocalSocketInUse(PathBuf),
}

/// A live pairing code and the access of the client that it pairs.
#[derive(Clone)]
struct Challenge {
    code: PairingCode,
    expires: Instant,
    access: Access,
}

/// One paired client: its token digest, its name and access, and its
/// sessions now.
struct Paired {
    hash: [u8; 32],
    name: String,
    access: Access,
    sessions: u16,
    /// When a session of it last opened or closed, in this run.
    seen: Option<Instant>,
    /// A change closes the client's sessions; dropping it at revoke too.
    kick: watch::Sender<()>,
}

impl Paired {
    fn new(hash: [u8; 32], name: String, access: Access) -> Self {
        Self {
            hash,
            name,
            access,
            sessions: 0,
            seen: None,
            kick: watch::Sender::new(()),
        }
    }

    fn id(&self) -> PairedId {
        id_of(&self.hash)
    }
}

/// The ID of the client with token digest `hash`.
fn id_of(hash: &[u8; 32]) -> PairedId {
    let mut first = [0; 8];
    first.copy_from_slice(&hash[..8]);
    PairedId(u64::from_be_bytes(first))
}

/// The pairing window, the paired clients and their access.
pub(crate) struct PairingState {
    /// Remote requests may make a code. When false, only a code that the
    /// local socket or a full client opened can pair.
    enabled: bool,
    failures: u8,
    challenge: Option<Challenge>,
    clients: Vec<Paired>,
    clients_dir: PathBuf,
    prompts: mpsc::SyncSender<PairingPrompt>,
}

impl PairingState {
    fn request(&mut self, client_name: String) -> Result<bool, ServerError> {
        let now = Instant::now();
        let live = self
            .challenge
            .as_ref()
            .is_some_and(|challenge| challenge.expires > now);
        if self.failures >= MAX_PAIRING_ATTEMPTS || !(self.enabled || live) {
            return Ok(false);
        }
        // A code that a remote request makes pairs a client that only
        // views; the operator gives it more in the client list.
        let challenge = self.live_challenge(now, None)?;
        let _ = self.prompts.try_send(PairingPrompt {
            client_name,
            code: challenge.code,
            valid_for: challenge.expires.saturating_duration_since(now),
            access: challenge.access,
        });
        Ok(true)
    }

    /// Opens pairing for a local operator or a full client, also when
    /// `enabled` is false, for a client with `access`. A live code for the
    /// same access stays; else a new code replaces it. `None` while
    /// pairing is locked.
    fn open(&mut self, access: Access) -> Result<Option<Challenge>, ServerError> {
        if self.failures >= MAX_PAIRING_ATTEMPTS {
            return Ok(None);
        }
        self.live_challenge(Instant::now(), Some(access)).map(Some)
    }

    /// The live challenge, or a new one if there is none or if `access`
    /// differs from its access. A new challenge without `access` pairs a
    /// view client.
    fn live_challenge(
        &mut self,
        now: Instant,
        access: Option<Access>,
    ) -> Result<Challenge, ServerError> {
        let challenge = match &self.challenge {
            Some(challenge)
                if challenge.expires > now
                    && access
                        .as_ref()
                        .is_none_or(|access| *access == challenge.access) =>
            {
                challenge.clone()
            }
            _ => Challenge {
                code: generate_code()?,
                expires: now + PAIRING_LIFETIME,
                access: access.unwrap_or(Access::View),
            },
        };
        Ok(self.challenge.insert(challenge).clone())
    }

    fn submit(&mut self, input: &str, name: String) -> Result<ClientToken, u8> {
        // `request` checks `enabled` before a client can submit.
        if self.failures >= MAX_PAIRING_ATTEMPTS {
            return Err(wire::LOCKED);
        }
        let challenge = self.challenge.as_ref().ok_or(wire::EXPIRED)?;
        if challenge.expires <= Instant::now() {
            return Err(wire::EXPIRED);
        }
        let correct = input.parse::<PairingCode>().is_ok_and(|code| {
            wire::constant_time_eq(
                &wire::fingerprint(&code.digits()),
                &wire::fingerprint(&challenge.code.digits()),
            )
        });
        if !correct {
            self.failures += 1;
            return Err(if self.failures >= MAX_PAIRING_ATTEMPTS {
                wire::LOCKED
            } else {
                wire::WRONG_CODE
            });
        }
        if self.clients.len() >= MAX_TOKENS {
            return Err(wire::STORE_FAILED);
        }
        let mut token = [0; 32];
        getrandom::fill(&mut token).map_err(|_| wire::STORE_FAILED)?;
        let hash = wire::fingerprint(&token);
        let paired = Paired::new(hash, name, challenge.access.clone());
        // The access first: a token file without one would load as full.
        self.store(&paired).map_err(|_| wire::STORE_FAILED)?;
        wire::atomic_write(&self.token_path(&hash), &hash).map_err(|_| wire::STORE_FAILED)?;
        self.clients.push(paired);
        // A successful code is single-use. Other pending sessions cannot reuse it.
        self.challenge = None;
        self.failures = 0;
        Ok(ClientToken(token))
    }

    /// The index of the client with `token`. The search compares every
    /// digest in constant time and does not stop at a match.
    fn authorized(&self, token: ClientToken) -> Option<usize> {
        let candidate = wire::fingerprint(&token.0);
        self.clients
            .iter()
            .enumerate()
            .fold(None, |found, (index, client)| {
                let equal = wire::constant_time_eq(&client.hash, &candidate);
                if equal { Some(index) } else { found }
            })
    }

    fn token_path(&self, hash: &[u8; 32]) -> PathBuf {
        self.clients_dir.join(format!("{}.token", wire::hex(hash)))
    }

    /// Writes the name and access of `client` next to its token.
    fn store(&self, client: &Paired) -> std::io::Result<()> {
        let path = self.token_path(&client.hash).with_extension("access");
        wire::atomic_write(&path, &cbor::encode(&(&client.name, &client.access)))
    }

    /// The answer to a request about the paired clients. Changes close the
    /// client's sessions, so that it connects again with its new access.
    fn answer(&mut self, request: ClientsRequest) -> Response {
        let index =
            |state: &Self, id: PairedId| state.clients.iter().position(|client| client.id() == id);
        match request {
            ClientsRequest::List => {}
            ClientsRequest::Pair(access) => {
                if let Err(reason) = check(&access) {
                    return Response::HostRefused(reason.into());
                }
                return match self.open(access) {
                    Ok(Some(challenge)) => Response::PairingCode(PairingOffer {
                        code: challenge.code.to_string(),
                        seconds: u32::try_from(
                            challenge
                                .expires
                                .saturating_duration_since(Instant::now())
                                .as_secs(),
                        )
                        .unwrap_or(u32::MAX),
                        access: challenge.access,
                    }),
                    Ok(None) => Response::HostRefused(format!(
                        "pairing is locked after {MAX_PAIRING_ATTEMPTS} wrong codes; reset \
                         pairing or restart the engine"
                    )),
                    Err(_) => Response::Failed(Failure::Storage),
                };
            }
            ClientsRequest::SetAccess { client, access } => {
                if let Err(reason) = check(&access) {
                    return Response::HostRefused(reason.into());
                }
                let Some(index) = index(self, client) else {
                    return Response::HostRefused("no paired client has this ID".into());
                };
                let old = std::mem::replace(&mut self.clients[index].access, access);
                if self.store(&self.clients[index]).is_err() {
                    self.clients[index].access = old;
                    return Response::Failed(Failure::Storage);
                }
                self.clients[index].kick.send_replace(());
            }
            ClientsRequest::Revoke(client) => {
                let Some(index) = index(self, client) else {
                    return Response::HostRefused("no paired client has this ID".into());
                };
                let hash = self.clients[index].hash;
                // The token goes first: without it the client cannot connect.
                if std::fs::remove_file(self.token_path(&hash)).is_err() {
                    return Response::Failed(Failure::Storage);
                }
                let _ = std::fs::remove_file(self.token_path(&hash).with_extension("access"));
                // Dropping the sender closes the client's sessions.
                self.clients.remove(index);
            }
        }
        let now = Instant::now();
        Response::Clients(
            self.clients
                .iter()
                .map(|client| PairedClient {
                    id: client.id(),
                    name: client.name.clone(),
                    access: client.access.clone(),
                    sessions: client.sessions,
                    seen: client
                        .seen
                        .map(|seen| now.saturating_duration_since(seen).as_secs()),
                })
                .collect(),
        )
    }
}

/// Why `access` cannot be given: a mix with no bus or too many.
const fn check(access: &Access) -> Result<(), &'static str> {
    match access {
        Access::Mix(buses) if buses.is_empty() => Err("a mix client needs at least one bus"),
        Access::Mix(buses) if buses.len() > MAX_MIX_BUSES => {
            Err("a mix client has at most 64 buses")
        }
        _ => Ok(()),
    }
}

/// Answers a request about the paired clients from the control loop: the
/// local UI and full remote clients send them.
pub(crate) fn answer_clients(state: &Mutex<PairingState>, request: ClientsRequest) -> Response {
    state
        .lock()
        .map_or(Response::Failed(Failure::Storage), |mut state| {
            state.answer(request)
        })
}

/// One open session of a paired client. Dropping it counts the session
/// closed.
struct Session {
    access: Access,
    kick: watch::Receiver<()>,
    pairing: Arc<Mutex<PairingState>>,
    hash: [u8; 32],
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(mut state) = self.pairing.lock()
            && let Some(client) = state.clients.iter_mut().find(|c| c.hash == self.hash)
        {
            client.sessions = client.sessions.saturating_sub(1);
            client.seen = Some(Instant::now());
        }
    }
}

/// Owns the listener, session tasks, and pairing notification channel.
pub struct Server {
    address: SocketAddr,
    fingerprint: [u8; 32],
    pairing: Arc<Mutex<PairingState>>,
    prompts: mpsc::Receiver<PairingPrompt>,
    shutdown: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<Result<(), ServerError>>>,
    advertisement: Option<crate::discovery::Advertisement>,
    runtime: tokio::runtime::Handle,
    data_dir: PathBuf,
    /// The bound local socket, removed at stop.
    local: Option<PathBuf>,
    /// For the local socket's requests to the engine.
    hub: Hub,
}

impl Server {
    /// Starts TLS and one background Tokio runtime. No audio device is opened.
    ///
    /// # Errors
    /// Reports listener, identity, token-store, runtime, or thread failures.
    pub fn start(hub: Hub, config: ServerConfig) -> Result<Self, ServerError> {
        let ServerConfig {
            data_dir,
            port,
            engine_name,
            engine_id,
            bind,
            advertise,
            pairing: enabled,
            web,
        } = config;
        let files = Arc::new(match web {
            Some(dir) => web::WebFiles::load(&dir)?,
            None => web::WebFiles::default(),
        });
        let tls_dir = data_dir.join("tls");
        let clients_dir = data_dir.join("clients");
        wire::secure_directory(&tls_dir)?;
        wire::secure_directory(&clients_dir)?;
        let (certificate, key) = wire::load_identity(&tls_dir)?;
        let fingerprint = wire::fingerprint(&certificate);
        let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(certificate)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)),
        )?;
        let clients = paired_clients(&clients_dir)?;
        let (prompt_tx, prompts) = mpsc::sync_channel(16);
        let pairing = Arc::new(Mutex::new(PairingState {
            challenge: None,
            enabled,
            failures: 0,
            clients,
            clients_dir,
            prompts: prompt_tx,
        }));
        hub.serve_clients(&pairing);
        let listener = std::net::TcpListener::bind((bind, port))
            .map_err(|source| ServerError::Bind { port, source })?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let advertisement = if advertise {
            Some(crate::discovery::Advertisement::start(
                &engine_name,
                engine_id,
                address.port(),
            )?)
        } else {
            None
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (shutdown, stop) = oneshot::channel();
        let (state, local_hub) = (Arc::clone(&pairing), hub.clone());
        let handle = runtime.handle().clone();
        let worker = thread::Builder::new()
            .name("lambda-websocket".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let listener = TcpListener::from_std(listener)?;
                    serve(
                        listener,
                        hub,
                        TlsAcceptor::from(Arc::new(tls)),
                        state,
                        fingerprint,
                        files,
                        stop,
                    )
                    .await
                })
            })?;
        Ok(Self {
            address,
            fingerprint,
            pairing,
            prompts,
            shutdown: Some(shutdown),
            worker: Some(worker),
            advertisement,
            runtime: handle,
            data_dir,
            local: None,
            hub: local_hub,
        })
    }

    /// Listens on the local socket (`<data>/local.sock`), so that the engine's
    /// user or root can open pairing with [`local::open_pairing`], also when
    /// [`ServerConfig::pairing`] is false, and hand control to the other
    /// engine with [`local::hand_over`]. It stops with the server.
    ///
    /// # Errors
    /// Another engine listens there, or the socket could not be bound.
    #[cfg(unix)]
    pub fn listen_local(&mut self) -> Result<(), ServerError> {
        let path = self.data_dir.join(local::SOCKET_NAME);
        let listener = local::bind(&path)?;
        self.local = Some(path);
        self.runtime.spawn(local::serve(
            listener,
            Arc::clone(&self.pairing),
            self.hub.clone(),
        ));
        Ok(())
    }

    /// True while the listener thread runs.
    pub fn is_running(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
    }

    /// Bound address. The unspecified address means all IPv4 interfaces.
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    /// SHA-256 of the DER certificate, for an operator's out-of-band check.
    pub fn certificate_fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// Takes the next pairing prompt without waiting.
    pub fn try_pairing(&self) -> Option<PairingPrompt> {
        self.prompts.try_recv().ok()
    }

    /// Waits for a pairing prompt, up to the supplied timeout.
    pub fn recv_pairing_timeout(&self, timeout: Duration) -> Option<PairingPrompt> {
        self.prompts.recv_timeout(timeout).ok()
    }

    /// Sets the access that the live code gives, with no new code: the
    /// local operator chooses it in the pairing prompt before the client
    /// enters the code. Returns the access now, or `None` with no live
    /// code. A remote client cannot reach this.
    ///
    /// # Errors
    /// A mix with no bus or too many buses, or a poisoned state lock.
    pub fn set_pairing_access(&self, access: Access) -> Result<Option<Access>, ServerError> {
        check(&access).map_err(ServerError::Access)?;
        let mut state = self.pairing.lock().map_err(|_| ServerError::WorkerFailed)?;
        let now = Instant::now();
        Ok(state
            .challenge
            .as_mut()
            .filter(|challenge| challenge.expires > now)
            .map(|challenge| {
                challenge.access = access;
                challenge.access.clone()
            }))
    }

    /// Invalidates the current code and resets its attempt limit. Only the local
    /// operator should call this; a remote request cannot reset a live code.
    ///
    /// # Errors
    /// The server state lock was poisoned.
    pub fn reset_pairing(&self) -> Result<(), ServerError> {
        let mut state = self.pairing.lock().map_err(|_| ServerError::WorkerFailed)?;
        state.challenge = None;
        state.failures = 0;
        Ok(())
    }

    /// Stops accepting and closes all sessions. It is safe to call twice.
    ///
    /// # Errors
    /// The listener worker failed or panicked.
    pub fn stop(&mut self) -> Result<(), ServerError> {
        self.advertisement.take();
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        let joined = match self.worker.take() {
            Some(worker) => worker
                .join()
                .map_err(|_| ServerError::WorkerFailed)
                .and_then(|result| result),
            None => Ok(()),
        };
        if let Some(path) = self.local.take() {
            let _ = std::fs::remove_file(path);
        }
        joined
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// The paired clients in `clients_dir`: one 32-byte `.token` file each,
/// with its name and access in a `.access` file. A token without one, from
/// a version before access, is a full client with no name.
fn paired_clients(clients_dir: &std::path::Path) -> Result<Vec<Paired>, ServerError> {
    let mut clients = Vec::new();
    for entry in std::fs::read_dir(clients_dir)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "token")
        {
            if std::fs::metadata(&path)?.len() != 32 {
                return Err(ServerError::InvalidStore);
            }
            let hash = std::fs::read(&path)?
                .try_into()
                .map_err(|_| ServerError::InvalidStore)?;
            let (name, access) = match std::fs::read(path.with_extension("access")) {
                Ok(bytes) if bytes.len() <= 64 * 1024 => {
                    cbor::decode(&bytes).map_err(|_| ServerError::InvalidStore)?
                }
                Ok(_) => return Err(ServerError::InvalidStore),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    (String::new(), Access::Full)
                }
                Err(error) => return Err(error.into()),
            };
            check(&access).map_err(|_| ServerError::InvalidStore)?;
            clients.push(Paired::new(hash, name, access));
            if clients.len() > MAX_TOKENS {
                return Err(ServerError::InvalidStore);
            }
        }
    }
    Ok(clients)
}

#[allow(
    clippy::result_large_err,
    reason = "Tungstenite requires an HTTP error response from its handshake callback."
)]
async fn serve(
    listener: TcpListener,
    hub: Hub,
    tls: TlsAcceptor,
    pairing: Arc<Mutex<PairingState>>,
    fingerprint: [u8; 32],
    files: Arc<web::WebFiles>,
    mut stop: oneshot::Receiver<()>,
) -> Result<(), ServerError> {
    let pending = Arc::new(Semaphore::new(MAX_PENDING));
    let control_pending = Arc::new(Semaphore::new(MAX_PENDING));
    let pair_pending = Arc::new(Semaphore::new(MAX_PAIRING));
    let active = Arc::new(Semaphore::new(MAX_SESSIONS));
    let mut sessions = JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = sessions.join_next(), if !sessions.is_empty() => {},
            accepted = listener.accept() => {
                let (socket, _) = match accepted {
                    Ok(accepted) => accepted,
                    Err(error) => {
                        if !matches!(error.kind(), std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::Interrupted) {
                            tokio::select! {
                                _ = &mut stop => break,
                                () = tokio::time::sleep(Duration::from_millis(100)) => {}
                            }
                        }
                        continue;
                    }
                };
                let Ok(pending) = Arc::clone(&pending).try_acquire_owned() else { continue };
                let Ok(active) = Arc::clone(&active).try_acquire_owned() else { continue };
                let tls = tls.clone();
                let hub = hub.clone();
                let pairing = Arc::clone(&pairing);
                let control_pending = Arc::clone(&control_pending);
                let pair_pending = Arc::clone(&pair_pending);
                let files = Arc::clone(&files);
                sessions.spawn(async move {
                    let _active = active;
                    let handshake = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
                        let mut stream = tls.accept(socket).await.map_err(|_| ServerError::Protocol)?;
                        let head = web::read_head(&mut stream).await.map_err(|_| ServerError::Protocol)?;
                        if !head.upgrade {
                            let _ = web::answer(&mut stream, &head, &files).await;
                            return Ok(None);
                        }
                        let stream = web::Prefixed::new(head.bytes, stream);
                        let mut pair = false;
                        let websocket = tokio_tungstenite::accept_hdr_async_with_config(
                            stream,
                            |request: &Upgrade, response: UpgradeResponse| {
                                match request.uri().path() {
                                    "/pair" => pair = true,
                                    "/control" => {},
                                    _ => {
                                        let mut error = tokio_tungstenite::tungstenite::http::Response::new(None);
                                        *error.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::NOT_FOUND;
                                        return Err(error);
                                    }
                                }
                                Ok(response)
                            },
                            Some(wire::websocket_config()),
                        ).await.map_err(|_| ServerError::WebSocket)?;
                        Ok::<_, ServerError>(Some((websocket, pair)))
                    }).await;
                    if let Ok(Ok(Some((mut websocket, pair)))) = handshake {
                        let budget = if pair { pair_pending } else { control_pending };
                        let Ok(auth_permit) = budget.try_acquire_owned() else { return };
                        drop(pending);
                        let authenticated = authenticate(&mut websocket, pair, &pairing, fingerprint).await;
                        if let Ok((hello, session)) = authenticated {
                            drop(auth_permit);
                            let access = EngineMessage::Access(session.access.clone());
                            if wire::write_binary(&mut websocket, cbor::encode(&access)).await.is_err() {
                                return;
                            }
                            let handle = hub.attach_bounded(REMOTE_BACKLOG);
                            if handle.send(hello).is_ok() {
                                let _ = bridge(websocket, handle, session).await;
                            }
                        }
                    }
                });
            }
        }
    }
    sessions.abort_all();
    while sessions.join_next().await.is_some() {}
    Ok(())
}

type Socket = WebSocketStream<web::Prefixed<tokio_rustls::server::TlsStream<TcpStream>>>;

async fn read_handshake(socket: &mut Socket, timeout: Duration) -> Result<Vec<u8>, ServerError> {
    tokio::time::timeout(timeout, wire::read_binary(socket))
        .await
        .map_err(|_| ServerError::Timeout)?
        .map_err(|_| ServerError::Protocol)
}

// Recover only the envelope. Unknown values in known requests receive a response.
fn unknown_message(bytes: &[u8]) -> Result<Option<lambda_protocol::RequestId>, ServerError> {
    let mut decoder = minicbor::Decoder::new(bytes);
    let length = decoder
        .array()
        .map_err(|_| ServerError::Protocol)?
        .ok_or(ServerError::Protocol)?;
    let tag = decoder.u32().map_err(|_| ServerError::Protocol)?;
    let request = if tag == 1 && length == 3 {
        Some(decoder.decode().map_err(|_| ServerError::Protocol)?)
    } else if tag >= 2 {
        None
    } else {
        return Err(ServerError::Protocol);
    };
    let remaining = length
        .checked_sub(if request.is_some() { 2 } else { 1 })
        .ok_or(ServerError::Protocol)?;
    for _ in 0..remaining {
        decoder.skip().map_err(|_| ServerError::Protocol)?;
    }
    if decoder.position() != bytes.len() {
        return Err(ServerError::Protocol);
    }
    Ok(request)
}

fn decode_hello(bytes: &[u8]) -> Result<lambda_protocol::ClientHello, ServerError> {
    let mut decoder = minicbor::Decoder::new(bytes);
    if decoder.array().map_err(|_| ServerError::Protocol)? != Some(2)
        || decoder.u8().map_err(|_| ServerError::Protocol)? != 0
    {
        return Err(ServerError::Protocol);
    }
    let hello = decoder.decode().map_err(|_| ServerError::Protocol)?;
    if decoder.position() != bytes.len() {
        return Err(ServerError::Protocol);
    }
    Ok(hello)
}

/// Pairs on `/pair`, then checks the hello's token. Returns the hello for
/// the hub, without the token, and the client's session.
async fn authenticate(
    socket: &mut Socket,
    pair: bool,
    pairing: &Arc<Mutex<PairingState>>,
    fingerprint: [u8; 32],
) -> Result<(ClientMessage, Session), ServerError> {
    if pair {
        let request = read_handshake(socket, HANDSHAKE_TIMEOUT).await?;
        let (tag, name): (u8, String) =
            cbor::decode(&request).map_err(|_| ServerError::Protocol)?;
        if tag != wire::PAIR_REQUEST || !wire::valid_name(&name) {
            return Err(ServerError::Protocol);
        }
        let ready = pairing
            .lock()
            .map_err(|_| ServerError::WorkerFailed)?
            .request(name.clone())?;
        if !ready {
            wire::write_binary(socket, cbor::encode(&(wire::PAIR_FAILED, wire::LOCKED)))
                .await
                .map_err(|_| ServerError::WebSocket)?;
            let _ = socket.close(None).await;
            return Err(ServerError::Protocol);
        }
        wire::write_binary(socket, cbor::encode(&(wire::PAIR_READY, 300_u16)))
            .await
            .map_err(|_| ServerError::WebSocket)?;
        let submission = read_handshake(socket, PAIRING_LIFETIME).await?;
        let (tag, code): (u8, String) =
            cbor::decode(&submission).map_err(|_| ServerError::Protocol)?;
        if tag != wire::PAIR_CODE {
            return Err(ServerError::Protocol);
        }
        let result = pairing
            .lock()
            .map_err(|_| ServerError::WorkerFailed)?
            .submit(&code, name);
        match result {
            Ok(token) => {
                wire::write_binary(
                    socket,
                    cbor::encode(&(wire::PAIR_OK, token, ClientToken(fingerprint))),
                )
                .await
                .map_err(|_| ServerError::WebSocket)?;
            }
            Err(reason) => {
                wire::write_binary(socket, cbor::encode(&(wire::PAIR_FAILED, reason)))
                    .await
                    .map_err(|_| ServerError::WebSocket)?;
                let _ = socket.close(None).await;
                return Err(ServerError::Protocol);
            }
        }
    }
    let bytes = read_handshake(socket, HANDSHAKE_TIMEOUT).await?;
    let mut hello = decode_hello(&bytes)?;
    let session = hello.token.and_then(|token| {
        let mut state = pairing.lock().ok()?;
        let index = state.authorized(token)?;
        let client = &mut state.clients[index];
        client.sessions = client.sessions.saturating_add(1);
        client.seen = Some(Instant::now());
        Some(Session {
            access: client.access.clone(),
            kick: client.kick.subscribe(),
            pairing: Arc::clone(pairing),
            hash: client.hash,
        })
    });
    let Some(session) = session else {
        let refused = EngineMessage::Refused(Refusal {
            version: lambda_protocol::PROTOCOL_VERSION,
            reason: RefusalReason::Unauthorized,
        });
        let _ = wire::write_binary(socket, cbor::encode(&refused)).await;
        let _ = socket.close(None).await;
        return Err(ServerError::Protocol);
    };
    // The hub is a trusted, in-process link. Do not expose bearer tokens there.
    hello.token = None;
    Ok((ClientMessage::Hello(hello), session))
}

/// Carries one session's messages between the socket and the hub. Every
/// request is checked against the client's access here, before the hub:
/// a refused one gets its failure from the bridge and never reaches the
/// engine. A change of the client's access, or its revocation, closes the
/// session.
///
/// The hub wakes the bridge when it queues a message for the client. The
/// bridge then sends the messages that wait, in order and up to [`BATCH`],
/// and flushes them once.
async fn bridge(
    mut socket: Socket,
    handle: crate::clients::ClientHandle,
    mut session: Session,
) -> Result<(), ServerError> {
    // True when the last batch was full: more may wait without a new wake.
    let mut full = false;
    loop {
        let ready = handle.ready();
        tokio::select! {
            message = socket.next() => {
                match message {
                    Some(Ok(Message::Binary(bytes))) => {
                        match cbor::decode::<ClientMessage>(&bytes) {
                            Ok(ClientMessage::Request(id, request)) if !session.access.allows(&request) => {
                                let refused = EngineMessage::Response(id, Box::new(Response::Failed(session.access.refusal())));
                                wire::write_binary(&mut socket, cbor::encode(&refused)).await.map_err(|_| ServerError::WebSocket)?;
                            }
                            Ok(ClientMessage::Request(id, mut request)) => {
                                // Only what the access may receive (`Access::limit`).
                                if let Request::Subscribe(subscribe) = &mut request {
                                    session.access.limit(subscribe);
                                }
                                handle.send(ClientMessage::Request(id, request)).map_err(|_| ServerError::WorkerFailed)?;
                            }
                            // The transport answers, so a ping also works while the engine is down.
                            Ok(ClientMessage::Ping) => {
                                wire::write_binary(&mut socket, cbor::encode(&EngineMessage::Pong)).await.map_err(|_| ServerError::WebSocket)?;
                            }
                            Err(cbor::CborError::UnknownValue) => {
                                if let Some(id) = unknown_message(&bytes)? {
                                    let response = EngineMessage::Response(id, Box::new(lambda_protocol::Response::Failed(lambda_protocol::Failure::Unsupported)));
                                    wire::write_binary(&mut socket, cbor::encode(&response)).await.map_err(|_| ServerError::WebSocket)?;
                                }
                            },
                            _ => return Err(ServerError::Protocol),
                        }
                    }
                    Some(Ok(Message::Ping(_))) => {
                        wire::flush(&mut socket).await.map_err(|_| ServerError::WebSocket)?;
                    }
                    Some(Ok(Message::Pong(_))) => {},
                    Some(Ok(Message::Close(_))) | None => return Ok(()),
                    _ => return Err(ServerError::WebSocket),
                }
            }
            _ = session.kick.changed() => {
                let _ = socket.close(None).await;
                return Ok(());
            }
            () = async { if !full { ready.await } } => {
                let mut sent = 0;
                let mut refused = false;
                while sent < BATCH && !refused {
                    let Some(message) = handle.try_recv().map_err(|_| ServerError::WorkerFailed)? else { break };
                    refused = matches!(message, EngineMessage::Refused(_));
                    let mut bytes = cbor::encode(&message);
                    // An answer that does not fit one message fails; the
                    // client stays connected.
                    if let EngineMessage::Response(id, _) = &message && bytes.len() > MAX_FRAME_BYTES {
                        bytes = cbor::encode(&EngineMessage::Response(*id, Box::new(lambda_protocol::Response::Failed(lambda_protocol::Failure::TooLarge))));
                    }
                    wire::feed_binary(&mut socket, bytes).await.map_err(|_| ServerError::WebSocket)?;
                    sent += 1;
                }
                full = sent == BATCH;
                if sent > 0 {
                    wire::flush(&mut socket).await.map_err(|_| ServerError::WebSocket)?;
                }
                if refused {
                    let _ = socket.close(None).await;
                    return Ok(());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authentication_accepts_only_a_complete_hello_envelope() {
        let hello = lambda_protocol::ClientHello {
            version: lambda_protocol::PROTOCOL_VERSION,
            token: None,
        };
        let bytes = cbor::encode(&ClientMessage::Hello(hello));
        assert_eq!(decode_hello(&bytes).unwrap(), hello);
        let mut trailing = bytes;
        trailing.push(0);
        assert!(matches!(
            decode_hello(&trailing),
            Err(ServerError::Protocol)
        ));
        // Reject a request envelope without examining its (invalid) body.
        for bytes in [&[0x83, 0x01, 0x00, 0xff][..], &[0x9f, 0x00, 0xff][..]] {
            assert!(matches!(decode_hello(bytes), Err(ServerError::Protocol)));
        }
    }

    /// An expired correct code must not mint a token or reset its own deadline.
    #[test]
    fn an_expired_code_is_rejected_before_any_storage() {
        let (prompts, _receiver) = mpsc::sync_channel(1);
        let mut state = PairingState {
            enabled: true,
            failures: 4,
            challenge: Some(Challenge {
                code: "123456".parse().unwrap(),
                expires: Instant::now().checked_sub(Duration::from_secs(1)).unwrap(),
                access: Access::Full,
            }),
            clients: Vec::new(),
            clients_dir: PathBuf::new(),
            prompts,
        };
        assert_eq!(state.submit("123456", String::new()), Err(wire::EXPIRED));
        assert!(state.clients.is_empty());
        state.request("Test client".into()).unwrap();
        assert!(state.challenge.as_ref().unwrap().expires > Instant::now());
        assert_eq!(state.failures, 4);
        let correct = state.challenge.as_ref().unwrap().code.to_string();
        let wrong = if correct == "000000" {
            "000001"
        } else {
            "000000"
        };
        assert_eq!(state.submit(wrong, String::new()), Err(wire::LOCKED));
        assert!(!state.request("Another client".into()).unwrap());
    }
    /// A token stored before access existed has no `.access` file: it
    /// loads as a full client, so an upgrade locks no one out.
    #[test]
    fn an_old_token_loads_as_full() {
        let dir = std::env::temp_dir().join(format!("lambda-old-token-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{}.token", wire::hex(&[1; 32]))), [1; 32]).unwrap();
        let clients = paired_clients(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let [client] = clients.as_slice() else {
            panic!("one client");
        };
        assert_eq!(
            (client.access.clone(), client.name.as_str()),
            (Access::Full, "")
        );
    }

    #[test]
    fn locked_pairing_stays_locked_after_expiry() {
        let (prompts, receiver) = mpsc::sync_channel(1);
        let mut state = PairingState {
            enabled: true,
            failures: MAX_PAIRING_ATTEMPTS,
            challenge: Some(Challenge {
                code: "123456".parse().unwrap(),
                expires: Instant::now().checked_sub(Duration::from_secs(1)).unwrap(),
                access: Access::Full,
            }),
            clients: Vec::new(),
            clients_dir: PathBuf::new(),
            prompts,
        };
        state.request("Remote client".into()).unwrap();
        assert_eq!(state.submit("123456", String::new()), Err(wire::LOCKED));
        assert_eq!(state.failures, MAX_PAIRING_ATTEMPTS);
        assert!(receiver.try_recv().is_err());
        assert!(state.clients.is_empty());
    }
}
