//! The local socket: `lambda-engine pair` opens pairing on a running engine
//! through it, and `lambda-engine hand-over` hands control to the other
//! engine of a protected group. It is `<data>/local.sock`, mode `0600`, and
//! it accepts a peer only if the peer's user (`SO_PEERCRED`) is the engine's
//! user or root.
//!
//! One request line, one reply line, then the engine closes. ASCII, each line
//! ends with `\n`:
//!
//! | Request | Reply |
//! | --- | --- |
//! | `pair` | `code DDDDDD SECONDS`: a live code and its time left; or `locked` |
//! | `hand-over` | `done`; `not-protected`; `not-in-control`; `no-master`; or `not-ready REASONS` |
//! | other | `unknown` |
//!
//! A peer of another user gets `refused`. A failure in the engine gets
//! `failed`. See `docs/remote-control.md`, "Pairing on a service" and
//! "Hand-over".

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener as StdUnixListener, UnixStream as StdUnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use lambda_protocol::{
    ClientHello, ClientMessage, EngineMessage, Failure, NotReady, PROTOCOL_VERSION, Request,
    RequestId, Response,
};

use super::{PairingCode, PairingState, ServerError};
use crate::clients::Hub;

/// The file name of the local socket in the data directory.
pub const SOCKET_NAME: &str = "local.sock";
/// The longest request line, with its `\n`.
const MAX_LINE: u64 = 64;
/// The longest reply line, with its `\n`.
const MAX_REPLY: u64 = 4096;
/// One exchange must finish in this time, on both sides.
const TIMEOUT: Duration = Duration::from_secs(5);

/// A code that [`open_pairing`] got from the engine.
#[derive(Debug)]
pub struct OpenPairing {
    /// Give these digits to the remote operator. Never log them.
    pub code: PairingCode,
    /// Time left to enter the code on the remote client.
    pub valid_for: Duration,
}

/// [`open_pairing`] did not get a code.
#[derive(Debug, thiserror::Error)]
pub enum LocalError {
    /// No engine listens on the socket of this data directory.
    #[error("no engine runs with the data directory {0}")]
    NotRunning(PathBuf),
    /// The engine accepts only its own user and root.
    #[error("only the engine's user or root can pair; run this command as one of them")]
    Refused,
    /// Five wrong codes locked pairing.
    #[error(
        "pairing is locked after {} wrong codes; restart the engine to unlock it",
        super::MAX_PAIRING_ATTEMPTS
    )]
    Locked,
    /// The engine could not make a code.
    #[error("the engine could not open pairing")]
    Failed,
    /// The socket failed.
    #[error("local socket: {0}")]
    Io(#[from] io::Error),
    /// The engine sent a reply that this version does not know.
    #[error("the engine sent an unknown reply")]
    Protocol,
    /// The engine has no redundancy role.
    #[error("this engine has no redundancy role")]
    NotProtected,
    /// The engine follows the other engine of its group.
    #[error("this engine follows the other engine; run hand-over on the engine in control")]
    NotInControl,
    /// The other engine is not ready, for this reason.
    #[error("the other engine is not ready: {0}")]
    NotReady(String),
    /// The engine could not send the request to the Tunnel master.
    #[error("the engine could not send the request to the Tunnel master")]
    NoMaster,
}

/// Opens pairing on the engine that serves `data_dir` and returns its code.
/// The engine keeps a live code; else it makes a new one for
/// [`super::PAIRING_LIFETIME`]. The lock after five wrong codes still applies.
///
/// # Errors
///
/// See [`LocalError`].
pub fn open_pairing(data_dir: &Path) -> Result<OpenPairing, LocalError> {
    let reply = exchange(data_dir, b"pair\n")?;
    let mut words = reply.split(' ');
    match (words.next(), words.next(), words.next(), words.next()) {
        (Some("code"), Some(code), Some(seconds), None) => Ok(OpenPairing {
            code: code.parse().map_err(|_| LocalError::Protocol)?,
            valid_for: Duration::from_secs(seconds.parse().map_err(|_| LocalError::Protocol)?),
        }),
        (Some("locked"), None, ..) => Err(LocalError::Locked),
        (Some(other), None, ..) => Err(common(other)),
        _ => Err(LocalError::Protocol),
    }
}

/// Asks the engine that serves `data_dir` to hand control to the other
/// engine of its protected group: the engine asks the Tunnel master to
/// switch the group (`Request::HandOver`). The switch itself comes later.
///
/// # Errors
///
/// See [`LocalError`]: also when the engine has no role, follows, or the
/// other engine is not ready.
pub fn hand_over(data_dir: &Path) -> Result<(), LocalError> {
    let reply = exchange(data_dir, b"hand-over\n")?;
    match reply.split_once(' ') {
        None if reply == "done" => Ok(()),
        None if reply == "not-protected" => Err(LocalError::NotProtected),
        None if reply == "not-in-control" => Err(LocalError::NotInControl),
        None if reply == "no-master" => Err(LocalError::NoMaster),
        Some(("not-ready", reasons)) => Err(LocalError::NotReady(reasons.to_owned())),
        None => Err(common(&reply)),
        Some(_) => Err(LocalError::Protocol),
    }
}

/// The error of a reply that every request can get.
fn common(reply: &str) -> LocalError {
    match reply {
        "refused" => LocalError::Refused,
        "failed" => LocalError::Failed,
        _ => LocalError::Protocol,
    }
}

/// Sends one request line to the engine of `data_dir` and returns its reply
/// line, without the `\n`.
fn exchange(data_dir: &Path, request: &[u8]) -> Result<String, LocalError> {
    let mut stream =
        StdUnixStream::connect(data_dir.join(SOCKET_NAME)).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
                LocalError::NotRunning(data_dir.to_owned())
            }
            io::ErrorKind::PermissionDenied => LocalError::Refused,
            _ => LocalError::Io(error),
        })?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.write_all(request)?;
    let mut reply = String::new();
    BufReader::new(stream.take(MAX_REPLY)).read_line(&mut reply)?;
    reply
        .strip_suffix('\n')
        .map(str::to_owned)
        .ok_or(LocalError::Protocol)
}

/// Binds the socket with mode `0600`. Removes a stale socket that no engine
/// listens on.
pub(super) fn bind(path: &Path) -> Result<StdUnixListener, ServerError> {
    match StdUnixStream::connect(path) {
        Ok(_) => return Err(ServerError::LocalSocketInUse(path.to_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
            if !fs::symlink_metadata(path)?.file_type().is_socket() {
                return Err(ServerError::LocalSocketInUse(path.to_owned()));
            }
            fs::remove_file(path)?;
        }
        Err(error) => return Err(error.into()),
    }
    let listener = StdUnixListener::bind(path)?;
    // A peer that connects before this still has to pass the credential check.
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Answers one peer at a time until the server runtime stops.
pub(super) async fn serve(listener: StdUnixListener, pairing: Arc<Mutex<PairingState>>, hub: Hub) {
    let Ok(listener) = UnixListener::from_std(listener) else {
        return;
    };
    let owner = rustix::process::geteuid().as_raw();
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let _ = tokio::time::timeout(TIMEOUT, answer(stream, &pairing, &hub, owner)).await;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

async fn answer(
    mut stream: UnixStream,
    pairing: &Mutex<PairingState>,
    hub: &Hub,
    owner: u32,
) -> io::Result<()> {
    let user = stream.peer_cred()?.uid();
    if user != owner && user != 0 {
        return stream.write_all(b"refused\n").await;
    }
    let mut request = Vec::new();
    tokio::io::BufReader::new((&mut stream).take(MAX_LINE))
        .read_until(b'\n', &mut request)
        .await?;
    let reply = if request == b"pair\n" {
        match pairing.lock().map(|mut state| state.open()) {
            Ok(Ok(Some(challenge))) => format!(
                "code {} {}\n",
                challenge.code,
                challenge
                    .expires
                    .saturating_duration_since(Instant::now())
                    .as_secs()
            ),
            Ok(Ok(None)) => "locked\n".into(),
            Ok(Err(_)) | Err(_) => "failed\n".into(),
        }
    } else if request == b"hand-over\n" {
        let hub = hub.clone();
        tokio::task::spawn_blocking(move || ask_hand_over(&hub))
            .await
            .unwrap_or_else(|_| "failed\n".into())
    } else {
        "unknown\n".into()
    };
    stream.write_all(reply.as_bytes()).await
}

/// Sends `HandOver` to the engine as an in-process client and gives the
/// reply line. Blocking, at most [`TIMEOUT`] less a second.
fn ask_hand_over(hub: &Hub) -> String {
    let deadline = Instant::now() + TIMEOUT.saturating_sub(Duration::from_secs(1));
    let client = hub.attach();
    let request = RequestId(1);
    let mut greeted = false;
    let sent = client.send(ClientMessage::Hello(ClientHello {
        version: PROTOCOL_VERSION,
        token: None,
    }));
    if sent.is_err() {
        return "failed\n".into();
    }
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(Some(message)) = client.recv_timeout(left) else {
            return "failed\n".into();
        };
        match message {
            EngineMessage::Hello(_) if !greeted => {
                greeted = true;
                if client
                    .send(ClientMessage::Request(request, Request::HandOver))
                    .is_err()
                {
                    return "failed\n".into();
                }
            }
            EngineMessage::Response(id, response) if id == request => {
                return match *response {
                    Response::Done => "done\n".into(),
                    Response::Failed(Failure::NotProtected) => "not-protected\n".into(),
                    Response::Failed(Failure::NotInControl) => "not-in-control\n".into(),
                    Response::Failed(Failure::NoMaster) => "no-master\n".into(),
                    Response::PeerNotReady(reasons) => format!("not-ready {}\n", text(&reasons)),
                    _ => "failed\n".into(),
                };
            }
            _ => {}
        }
    }
}

/// The reasons why the other engine is not ready, as one line of text.
fn text(reasons: &[NotReady]) -> String {
    if reasons.is_empty() {
        return "it does not follow this engine".into();
    }
    let reasons: Vec<String> = reasons
        .iter()
        .map(|reason| match reason {
            NotReady::Link(why) => format!("no link to this engine ({why})"),
            NotReady::Syncing => "it waits for this engine's show".into(),
            NotReady::Diverged(why) => format!("a change did not apply ({why})"),
            NotReady::Inventory => "it runs other FX kinds or plug-ins".into(),
            NotReady::Latency { control, own } => {
                format!("its declared latency is {own} samples, this engine's {control}")
            }
            NotReady::Inputs => "its clock, engine or show does not run".into(),
            NotReady::States(count) => format!("it fetches {count} plug-in states"),
            NotReady::GroupLatency { control, own, .. } => {
                format!("an alignment group's latency is {own} samples, this engine's {control}")
            }
        })
        .collect();
    reasons.join("; ").replace(['\n', '\r'], " ")
}
