//! The wire format that the client and the server in `lambda-host` share:
//! transport limits, the binary pairing tags, frame I/O and private file
//! helpers. `docs/remote-control.md` is the contract.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{Error, Message, protocol::WebSocketConfig};

/// Default TLS control port.
pub const DEFAULT_PORT: u16 = 5190;
/// Maximum payload of a WebSocket frame or assembled message
/// ([`lambda_protocol::MAX_MESSAGE_BYTES`], 1 MiB).
pub const MAX_FRAME_BYTES: usize = lambda_protocol::MAX_MESSAGE_BYTES;
/// The DNS-SD service type that engines advertise.
pub const SERVICE: &str = "_lambda._tcp.local.";

/// `pair-request`: `[0, client-name]`.
pub const PAIR_REQUEST: u8 = 0;
/// `pair-code`: `[1, code]`.
pub const PAIR_CODE: u8 = 1;
/// `pair-ok`: `[2, token, certificate-sha256]`.
pub const PAIR_OK: u8 = 2;
/// `pair-failed`: `[3, reason]`.
pub const PAIR_FAILED: u8 = 3;
/// `pair-ready`: `[4, maximum-window-seconds]`.
pub const PAIR_READY: u8 = 4;
/// `pair-failed` reason: the code is wrong.
pub const WRONG_CODE: u8 = 0;
/// `pair-failed` reason: pairing is disabled or locked.
pub const LOCKED: u8 = 1;
/// `pair-failed` reason: the code expired.
pub const EXPIRED: u8 = 2;
/// `pair-failed` reason: the server could not save the token.
pub const STORE_FAILED: u8 = 3;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Frames that [`feed_binary`] queues wait in a buffer of this size until
/// a flush, so that a batch shares write calls and TLS records.
const WRITE_BUFFER_BYTES: usize = 64 * 1024;

/// SHA-256 of `bytes`: certificate pins, token hashes and file names.
pub fn fingerprint(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Lower-case hex text of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(
        String::with_capacity(bytes.len() * 2),
        |mut output, byte| {
            // Formatting into a String cannot fail.
            let _ = write!(output, "{byte:02x}");
            output
        },
    )
}

/// Compares two digests with no secret-dependent early exit.
pub fn constant_time_eq(left: &[u8; 32], right: &[u8; 32]) -> bool {
    // RustCrypto's CtOutput equality uses ctutils, not ordinary array equality.
    let left = digest::CtOutput::<Sha256>::new((*left).into());
    let right = digest::CtOutput::<Sha256>::new((*right).into());
    left == right
}

/// True if `name` is a valid client or engine name: 1 to 128 bytes, no
/// control characters.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
}

/// The WebSocket limits of both ends. The write buffer holds at most
/// [`WRITE_BUFFER_BYTES`] and one message, below its maximum.
pub fn websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(8192)
        .write_buffer_size(WRITE_BUFFER_BYTES)
        .max_write_buffer_size(2 * MAX_FRAME_BYTES)
        .max_frame_size(Some(MAX_FRAME_BYTES))
        .max_message_size(Some(MAX_FRAME_BYTES))
}

/// Reads the next binary message. Answers pings and skips pongs.
///
/// # Errors
/// The socket failed or sent a message that is not binary.
pub async fn read_binary<S>(socket: &mut WebSocketStream<S>) -> Result<Vec<u8>, Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        match socket.next().await {
            Some(Ok(Message::Binary(bytes))) => return Ok(bytes.to_vec()),
            Some(Ok(Message::Ping(_))) => flush(socket).await?,
            Some(Ok(Message::Pong(_))) => {}
            Some(Err(error)) => return Err(error),
            _ => {
                return Err(Error::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected binary CBOR",
                )));
            }
        }
    }
}

/// Writes one binary message and flushes it, within the write deadline.
///
/// # Errors
/// The message is too large, the socket failed or the deadline passed.
pub async fn write_binary<S>(socket: &mut WebSocketStream<S>, bytes: Vec<u8>) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let message = binary(bytes)?;
    tokio::time::timeout(WRITE_TIMEOUT, socket.send(message))
        .await
        .map_err(|_| write_timed_out())?
}

/// Queues one binary message without a flush, within the write deadline.
/// It goes out with the next [`flush`] or [`write_binary`], or before
/// that when the write buffer fills.
///
/// # Errors
/// The message is too large, the socket failed or the deadline passed.
pub async fn feed_binary<S>(socket: &mut WebSocketStream<S>, bytes: Vec<u8>) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let message = binary(bytes)?;
    tokio::time::timeout(WRITE_TIMEOUT, socket.feed(message))
        .await
        .map_err(|_| write_timed_out())?
}

fn binary(bytes: Vec<u8>) -> Result<Message, Error> {
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(Error::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame exceeds limit",
        )));
    }
    Ok(Message::Binary(bytes.into()))
}

fn write_timed_out() -> Error {
    Error::Io(io::Error::new(
        io::ErrorKind::TimedOut,
        "WebSocket write timed out",
    ))
}

/// Flushes queued frames (such as a pong) within the write deadline.
///
/// # Errors
/// The socket failed or the deadline passed.
pub async fn flush<S>(socket: &mut WebSocketStream<S>) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    tokio::time::timeout(WRITE_TIMEOUT, socket.flush())
        .await
        .map_err(|_| {
            Error::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "WebSocket flush timed out",
            ))
        })?
}

/// Makes a private directory (mode `0700` on Unix).
///
/// # Errors
/// The directory cannot be made or its mode cannot be set.
pub fn secure_directory(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Replaces `path` atomically with a private file (mode `0600` on Unix):
/// a new file, file sync, rename and parent directory sync.
///
/// # Errors
/// A file operation failed.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing parent directory"))?;
    let temp = parent.join(format!(".{}.tmp", uuid::Uuid::now_v7()));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        fs::File::open(parent)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
