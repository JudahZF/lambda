//! Shared transport limits, binary pairing tags, and private file helpers.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{Error, Message, protocol::WebSocketConfig};

use super::{MAX_FRAME_BYTES, ServerError};

pub(crate) const PAIR_REQUEST: u8 = 0;
pub(crate) const PAIR_CODE: u8 = 1;
pub(crate) const PAIR_OK: u8 = 2;
pub(crate) const PAIR_FAILED: u8 = 3;
pub(crate) const PAIR_READY: u8 = 4;
pub(crate) const WRONG_CODE: u8 = 0;
pub(crate) const LOCKED: u8 = 1;
pub(crate) const EXPIRED: u8 = 2;
pub(crate) const STORE_FAILED: u8 = 3;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn fingerprint(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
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

pub(crate) fn constant_time_eq(left: &[u8; 32], right: &[u8; 32]) -> bool {
    // RustCrypto's CtOutput equality uses ctutils, not ordinary array equality.
    let left = sha2::digest::CtOutput::<Sha256>::new((*left).into());
    let right = sha2::digest::CtOutput::<Sha256>::new((*right).into());
    left == right
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
}

pub(crate) fn websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(8192)
        .write_buffer_size(0)
        .max_write_buffer_size(2 * MAX_FRAME_BYTES)
        .max_frame_size(Some(MAX_FRAME_BYTES))
        .max_message_size(Some(MAX_FRAME_BYTES))
}

pub(crate) async fn read_binary<S>(socket: &mut WebSocketStream<S>) -> Result<Vec<u8>, Error>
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

pub(crate) async fn write_binary<S>(
    socket: &mut WebSocketStream<S>,
    bytes: Vec<u8>,
) -> Result<(), Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(Error::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame exceeds limit",
        )));
    }
    tokio::time::timeout(WRITE_TIMEOUT, socket.send(Message::Binary(bytes.into())))
        .await
        .map_err(|_| {
            Error::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "WebSocket write timed out",
            ))
        })?
}

pub(crate) async fn flush<S>(socket: &mut WebSocketStream<S>) -> Result<(), Error>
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

pub(crate) fn secure_directory(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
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

pub(crate) fn load_identity(directory: &Path) -> Result<(Vec<u8>, Vec<u8>), ServerError> {
    let path = directory.join("identity.der");
    match fs::metadata(&path) {
        Ok(metadata) if metadata.len() > 16 * 1024 => return Err(ServerError::InvalidStore),
        Ok(_) => {
            let bytes = fs::read(&path)?;
            let size: [u8; 4] = bytes
                .get(..4)
                .ok_or(ServerError::InvalidStore)?
                .try_into()
                .map_err(|_| ServerError::InvalidStore)?;
            let end = 4 + usize::try_from(u32::from_be_bytes(size))
                .map_err(|_| ServerError::InvalidStore)?;
            let cert = bytes.get(4..end).ok_or(ServerError::InvalidStore)?.to_vec();
            let key = bytes.get(end..).ok_or(ServerError::InvalidStore)?.to_vec();
            if cert.is_empty() || key.is_empty() {
                return Err(ServerError::InvalidStore);
            }
            return Ok((cert, key));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let identity =
        rcgen::generate_simple_self_signed(vec!["lambda.local".into(), "localhost".into()])?;
    let certificate = identity.cert.der().to_vec();
    let key = identity.signing_key.serialize_der();
    let size = u32::try_from(certificate.len()).map_err(|_| ServerError::InvalidStore)?;
    let mut bytes = size.to_be_bytes().to_vec();
    bytes.extend_from_slice(&certificate);
    bytes.extend_from_slice(&key);
    atomic_write(&path, &bytes)?;
    Ok((certificate, key))
}
