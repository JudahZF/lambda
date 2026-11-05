//! The local socket: `lambda-engine pair` opens pairing on a running engine
//! through it. It is `<data>/local.sock`, mode `0600`, and it accepts a peer
//! only if the peer's user (`SO_PEERCRED`) is the engine's user or root.
//!
//! One request line, one reply line, then the engine closes. ASCII, each line
//! ends with `\n`:
//!
//! | Request | Reply |
//! | --- | --- |
//! | `pair` | `code DDDDDD SECONDS`: a live code and its time left; or `locked` |
//! | other | `unknown` |
//!
//! A peer of another user gets `refused`. A failure in the engine gets
//! `failed`. See `docs/remote-control.md`, "Pairing on a service".

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener as StdUnixListener, UnixStream as StdUnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use super::{PairingCode, PairingState, ServerError};

/// The file name of the local socket in the data directory.
pub const SOCKET_NAME: &str = "local.sock";
/// The longest request line, with its `\n`.
const MAX_LINE: u64 = 64;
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
}

/// Opens pairing on the engine that serves `data_dir` and returns its code.
/// The engine keeps a live code; else it makes a new one for
/// [`super::PAIRING_LIFETIME`]. The lock after five wrong codes still applies.
///
/// # Errors
///
/// See [`LocalError`].
pub fn open_pairing(data_dir: &Path) -> Result<OpenPairing, LocalError> {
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
    stream.write_all(b"pair\n")?;
    let mut reply = String::new();
    BufReader::new(stream.take(MAX_LINE)).read_line(&mut reply)?;
    let mut words = reply
        .strip_suffix('\n')
        .ok_or(LocalError::Protocol)?
        .split(' ');
    match (words.next(), words.next(), words.next(), words.next()) {
        (Some("code"), Some(code), Some(seconds), None) => Ok(OpenPairing {
            code: code.parse().map_err(|_| LocalError::Protocol)?,
            valid_for: Duration::from_secs(seconds.parse().map_err(|_| LocalError::Protocol)?),
        }),
        (Some("locked"), None, ..) => Err(LocalError::Locked),
        (Some("refused"), None, ..) => Err(LocalError::Refused),
        (Some("failed"), None, ..) => Err(LocalError::Failed),
        _ => Err(LocalError::Protocol),
    }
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
pub(super) async fn serve(listener: StdUnixListener, pairing: Arc<Mutex<PairingState>>) {
    let Ok(listener) = UnixListener::from_std(listener) else {
        return;
    };
    let owner = rustix::process::geteuid().as_raw();
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let _ = tokio::time::timeout(TIMEOUT, answer(stream, &pairing, owner)).await;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

async fn answer(
    mut stream: UnixStream,
    pairing: &Mutex<PairingState>,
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
    } else {
        "unknown\n".into()
    };
    stream.write_all(reply.as_bytes()).await
}
