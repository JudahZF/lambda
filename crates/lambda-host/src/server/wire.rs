//! The server's TLS identity. The wire format that the server shares with
//! remote clients is in `lambda_client::wire`.

use std::fs;
use std::io;
use std::path::Path;

pub(crate) use lambda_client::wire::{
    EXPIRED, LOCKED, PAIR_CODE, PAIR_FAILED, PAIR_OK, PAIR_READY, PAIR_REQUEST, STORE_FAILED,
    WRONG_CODE, atomic_write, constant_time_eq, feed_binary, fingerprint, flush, hex, read_binary,
    secure_directory, valid_name, websocket_config, write_binary,
};

use super::ServerError;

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
