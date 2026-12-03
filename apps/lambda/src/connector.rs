//! Remote credential storage and the Connect screen's link factory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use lambda_client::{Browser, Connection, FileStore, RemoteError, RemoteLink, wire};
use lambda_host::clients::Hub;
use lambda_model::cbor;
use serde::Serialize;

use crate::link::{EngineLink, LocalLink, RemoteUiLink};

/// A remote engine discovered on the LAN via DNS-SD.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FoundEngine {
    /// Human-readable engine name.
    pub name: String,
    /// Host and port string.
    pub address: String,
}

/// A remote engine with saved local credentials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SavedEngine {
    /// Display name for the saved engine.
    pub name: String,
    /// Host and port string.
    pub address: String,
}

struct Store {
    root: PathBuf,
    io: Mutex<()>,
    saved: Mutex<Vec<SavedEngine>>,
}

/// Makes local links and asynchronous, pinned remote links for the desktop shell.
/// Address records live apart from the host's hashed server tokens.
pub struct DesktopConnector {
    hub: Hub,
    store: Arc<Store>,
    /// DNS-SD browsing. Unit tests run without it.
    discovery: Option<Browser>,
}

impl DesktopConnector {
    /// Reads saved addresses before the GUI starts.
    ///
    /// # Errors
    /// A directory or saved address record cannot be read.
    pub fn new(hub: Hub, directory: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&directory)?;
        let mut saved = Vec::new();
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path().join("address");
            match fs::read(&path) {
                Ok(bytes) => {
                    let address: String = cbor::decode(&bytes)
                        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                    saved.push(SavedEngine {
                        name: address.clone(),
                        address,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        saved.sort_unstable_by(|a, b| a.address.cmp(&b.address));
        saved.dedup_by(|a, b| a.address == b.address);
        Ok(Self {
            hub,
            discovery: if cfg!(test) {
                None
            } else {
                Some(Browser::start()?)
            },
            store: Arc::new(Store {
                root: directory,
                io: Mutex::new(()),
                saved: Mutex::new(saved),
            }),
        })
    }

    /// Engines currently discovered via DNS-SD.
    pub fn found(&self) -> Vec<FoundEngine> {
        self.discovery
            .as_ref()
            .map(Browser::found)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|engine| {
                engine.addresses.first().map(|address| FoundEngine {
                    name: engine.name,
                    address: address.to_string(),
                })
            })
            .collect()
    }

    /// Saved remote engine addresses.
    pub fn saved(&self) -> Vec<SavedEngine> {
        self.store
            .saved
            .try_lock()
            .map(|saved| saved.clone())
            .unwrap_or_default()
    }

    /// Starts an asynchronous, pinned TLS connection to `address`.
    pub fn connect(&self, address: &str, code: Option<String>) -> Box<dyn EngineLink> {
        let address = address.trim().to_owned();
        let store = Arc::clone(&self.store);
        let mut code = code;
        Box::new(RemoteUiLink(Connection::start(move || {
            let _guard = store.io.lock().map_err(|_| RemoteError::InvalidStore)?;
            let directory = address_directory(&store.root, &address);
            let code = code
                .take()
                .map(|code| code.parse())
                .transpose()
                .map_err(|_| RemoteError::WrongPairingCode)?;
            let link = RemoteLink::connect(
                &address,
                code,
                "Lambda desktop",
                &FileStore::new(&directory),
            )?;
            write_address(&directory, &address).map_err(|_| RemoteError::InvalidStore)?;
            if let Ok(mut saved) = store.saved.lock()
                && !saved.iter().any(|saved| saved.address == address)
            {
                saved.push(SavedEngine {
                    name: address.clone(),
                    address: address.clone(),
                });
                saved.sort_unstable_by(|a, b| a.address.cmp(&b.address));
            }
            Ok(link)
        })))
    }

    /// Attaches to the in-process local engine hub.
    pub fn local(&self) -> Box<dyn EngineLink> {
        Box::new(LocalLink::new(self.hub.attach()))
    }

    /// Removes saved credentials for `address` off the caller's thread.
    pub fn forget(&self, address: &str) {
        let store = Arc::clone(&self.store);
        let address = address.trim().to_owned();
        if let Err(error) = thread::Builder::new()
            .name("lambda-forget".into())
            .spawn(move || {
                let Ok(_guard) = store.io.lock() else {
                    return;
                };
                let directory = address_directory(&store.root, &address);
                match fs::remove_dir_all(directory) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => {
                        eprintln!("Cannot forget the remote engine: {error}");
                        return;
                    }
                }
                if let Ok(mut saved) = store.saved.lock() {
                    saved.retain(|saved| saved.address != address);
                }
            })
        {
            eprintln!("Cannot start the forget operation: {error}");
        }
    }
}

/// One directory per saved engine: the SHA-256 hex of the address as entered.
fn address_directory(root: &Path, address: &str) -> PathBuf {
    root.join(wire::hex(&wire::fingerprint(address.as_bytes())))
}

fn write_address(directory: &Path, address: &str) -> io::Result<()> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&cbor::encode(&address))?;
    file.as_file().sync_all()?;
    file.persist(directory.join("address"))
        .map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_host::clients::Inbox;

    #[test]
    fn saved_addresses_reload_and_forget_removes_their_credentials() {
        let directory = tempfile::tempdir().unwrap();
        let (address, backup) = ("rack.local:5190", "rack-backup.local:5190");
        for address in [address, backup] {
            let client_dir = address_directory(directory.path(), address);
            fs::create_dir_all(&client_dir).unwrap();
            write_address(&client_dir, address).unwrap();
            fs::write(client_dir.join("test.client"), b"pin and token").unwrap();
        }
        let client_dir = address_directory(directory.path(), address);
        let (hub, _inbox) = Inbox::new();
        let connector = DesktopConnector::new(hub, directory.path().to_owned()).unwrap();
        let saved: Vec<_> = connector
            .saved()
            .into_iter()
            .map(|saved| saved.address)
            .collect();
        assert_eq!(saved, [backup, address]);
        connector.forget(address);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while connector.saved().len() > 1 {
            assert!(std::time::Instant::now() < deadline);
            thread::park_timeout(std::time::Duration::from_millis(2));
        }
        assert!(!client_dir.exists());
        assert_eq!(connector.saved()[0].address, backup);
        assert_eq!(
            address_directory(directory.path(), "../../outside")
                .parent()
                .unwrap(),
            directory.path()
        );
    }
}
