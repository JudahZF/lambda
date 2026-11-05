//! Token and certificate pin storage. The desktop keeps them in files
//! ([`FileStore`]); a mobile app can implement [`CredentialStore`] on the
//! platform keystore.

use std::fmt;
use std::io;
use std::path::PathBuf;

use lambda_protocol::ClientToken;

use crate::wire;

/// The size of a version 1 credential record.
const RECORD_BYTES: usize = 65;

/// The bearer token and the certificate pin that pairing gives a client
/// for one engine address. Debug output hides the token.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Credentials {
    pub(crate) token: ClientToken,
    pub(crate) pin: [u8; 32],
}

impl Credentials {
    /// SHA-256 of the engine's DER leaf certificate.
    pub const fn certificate_pin(&self) -> [u8; 32] {
        self.pin
    }

    /// The version 1 record: byte `1`, the 32-byte token, the 32-byte pin.
    /// It holds a secret: keep it private.
    pub fn to_bytes(&self) -> [u8; RECORD_BYTES] {
        let mut bytes = [0; RECORD_BYTES];
        bytes[0] = 1;
        bytes[1..33].copy_from_slice(&self.token.0);
        bytes[33..].copy_from_slice(&self.pin);
        bytes
    }

    /// Reads a version 1 record.
    ///
    /// # Errors
    /// `ErrorKind::InvalidData` if the record has the wrong size or version.
    pub fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid credential record");
        let record: &[u8; RECORD_BYTES] = bytes.try_into().map_err(|_| invalid())?;
        if record[0] != 1 {
            return Err(invalid());
        }
        let (token, pin) = record[1..].split_at(32);
        Ok(Self {
            token: ClientToken(token.try_into().map_err(|_| invalid())?),
            pin: pin.try_into().map_err(|_| invalid())?,
        })
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("token", &"..")
            .field("pin", &wire::hex(&self.pin))
            .finish()
    }
}

/// Keeps one [`Credentials`] record per engine address. The address is the
/// canonical `host:port` or `[IPv6]:port`.
///
/// A link loads before TLS and saves once after pairing, before it sends a
/// command. It never deletes a record: a changed pin needs the operator.
pub trait CredentialStore {
    /// The record for `address`, or `None` if this client has not paired.
    ///
    /// # Errors
    /// The store cannot be read. Use `ErrorKind::InvalidData` for a record
    /// that exists but is not valid.
    fn load(&self, address: &str) -> io::Result<Option<Credentials>>;

    /// Saves the record for `address`, replacing any old one atomically.
    ///
    /// # Errors
    /// The store cannot be written.
    fn save(&self, address: &str, credentials: &Credentials) -> io::Result<()>;
}

/// Keeps each record in `<directory>/<sha256-address-hex>.client`, mode
/// `0600` in a `0700` directory on Unix.
#[derive(Clone, Debug)]
pub struct FileStore {
    directory: PathBuf,
}

impl FileStore {
    /// A store in `directory`. The first load makes the directory.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    fn path(&self, address: &str) -> PathBuf {
        self.directory.join(format!(
            "{}.client",
            wire::hex(&wire::fingerprint(address.as_bytes()))
        ))
    }
}

impl CredentialStore for FileStore {
    fn load(&self, address: &str) -> io::Result<Option<Credentials>> {
        wire::secure_directory(&self.directory)?;
        let path = self.path(address);
        match std::fs::metadata(&path) {
            Ok(metadata) if metadata.len() != RECORD_BYTES as u64 => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid credential record",
            )),
            Ok(_) => Credentials::from_bytes(&std::fs::read(path)?).map(Some),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn save(&self, address: &str, credentials: &Credentials) -> io::Result<()> {
        wire::atomic_write(&self.path(address), &credentials.to_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file format is the documented version 1 record, so saved
    /// pairings survive an upgrade, and a bad record is an error.
    #[test]
    fn file_store_round_trips_and_rejects_invalid_records() {
        let directory = tempfile::tempdir().unwrap();
        let store = FileStore::new(directory.path().join("client"));
        assert!(store.load("rack.local:5190").unwrap().is_none());
        let credentials = Credentials {
            token: ClientToken([7; 32]),
            pin: [9; 32],
        };
        store.save("rack.local:5190", &credentials).unwrap();
        assert_eq!(store.load("rack.local:5190").unwrap(), Some(credentials));
        assert!(store.load("rack.local:5191").unwrap().is_none());
        let path = store.path("rack.local:5190");
        assert_eq!(std::fs::read(&path).unwrap()[..2], [1, 7]);
        assert!(!format!("{credentials:?}").contains("7, 7"));

        let mut wrong_version = credentials.to_bytes();
        wrong_version[0] = 2;
        std::fs::write(&path, wrong_version).unwrap();
        let error = store.load("rack.local:5190").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        std::fs::write(&path, [1; 64]).unwrap();
        let error = store.load("rack.local:5190").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
