//! Remote credential storage and the Connect screen's link factory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use lambda_host::clients::Hub;
use lambda_host::remote::{RemoteError, RemoteLink};
use lambda_model::cbor;
use lambda_ui::{Connector, EngineLink, FoundEngine, PairingCode, SavedEngine};
use sha2::{Digest, Sha256};

use crate::link::{LocalLink, RemoteUiLink};

struct Store {
    root: PathBuf,
    io: Mutex<()>,
    saved: Mutex<Vec<SavedEngine>>,
}

/// Makes local links and asynchronous, pinned remote links for the UI.
/// Address records live apart from the host's hashed server tokens.
pub struct DesktopConnector {
    hub: Hub,
    midi: Arc<dyn Fn() -> Vec<lambda_host::midi::MidiEvent> + Send + Sync>,
    store: Arc<Store>,
    discovery: Discovery,
}

impl DesktopConnector {
    /// Reads saved addresses before the GUI starts. UI methods do no file I/O.
    ///
    /// # Errors
    /// A directory or saved address record cannot be read.
    pub fn new(
        hub: Hub,
        directory: PathBuf,
        midi: Arc<dyn Fn() -> Vec<lambda_host::midi::MidiEvent> + Send + Sync>,
    ) -> io::Result<Self> {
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
            midi,
            discovery: Discovery::start(!cfg!(test))?,
            store: Arc::new(Store {
                root: directory,
                io: Mutex::new(()),
                saved: Mutex::new(saved),
            }),
        })
    }
}

struct Discovery {
    found: Arc<Mutex<Vec<FoundEngine>>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Discovery {
    fn start(enabled: bool) -> io::Result<Self> {
        let found = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        if !enabled {
            return Ok(Self {
                found,
                stop,
                worker: None,
            });
        }
        let results = Arc::clone(&found);
        let stopped = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("lambda-discovery".into())
            .spawn(move || {
                while !stopped.load(Ordering::Acquire) {
                    if let Ok(engines) = RemoteLink::discover(Duration::from_secs(2)) {
                        let engines = engines
                            .into_iter()
                            .filter_map(|engine| {
                                engine.addresses.first().map(|address| FoundEngine {
                                    name: engine.name.clone(),
                                    address: address.to_string(),
                                })
                            })
                            .collect();
                        if let Ok(mut found) = results.lock() {
                            *found = engines;
                        }
                    }
                    for _ in 0..80 {
                        if stopped.load(Ordering::Acquire) {
                            return;
                        }
                        thread::park_timeout(Duration::from_millis(100));
                    }
                }
            })?;
        Ok(Self {
            found,
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

impl Connector for DesktopConnector {
    fn found(&mut self) -> Vec<FoundEngine> {
        self.discovery
            .found
            .try_lock()
            .map(|found| found.clone())
            .unwrap_or_default()
    }

    fn saved(&self) -> Vec<SavedEngine> {
        self.store
            .saved
            .try_lock()
            .map(|saved| saved.clone())
            .unwrap_or_default()
    }

    fn connect(&mut self, address: &str, code: Option<PairingCode>) -> Box<dyn EngineLink> {
        let address = address.trim().to_owned();
        let store = Arc::clone(&self.store);
        // The code is used once; reconnects use the stored token.
        let mut code = code;
        Box::new(RemoteUiLink::start(move || {
            // Serialize credential changes with Forget, never on the UI thread.
            let _guard = store.io.lock().map_err(|_| RemoteError::InvalidStore)?;
            let directory = address_directory(&store.root, &address);
            let code = code
                .take()
                .map(|code| code.to_string().parse())
                .transpose()
                .map_err(|_| RemoteError::WrongPairingCode)?;
            let link = RemoteLink::connect(&address, code, "Lambda desktop", &directory)?;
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
        }))
    }

    fn local(&mut self) -> Box<dyn EngineLink> {
        Box::new(LocalLink::new(self.hub.attach(), Arc::clone(&self.midi)))
    }

    fn forget(&mut self, address: &str) {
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

fn address_directory(root: &Path, address: &str) -> PathBuf {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let hash = Sha256::digest(address.as_bytes());
    let mut name = String::with_capacity(64);
    for byte in hash {
        name.push(char::from(HEX[usize::from(byte >> 4)]));
        name.push(char::from(HEX[usize::from(byte & 15)]));
    }
    root.join(name)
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
        let address = "rack.local:5190";
        let client_dir = address_directory(directory.path(), address);
        fs::create_dir_all(&client_dir).unwrap();
        write_address(&client_dir, address).unwrap();
        fs::write(client_dir.join("test.client"), b"pin and token").unwrap();
        let (hub, _inbox) = Inbox::new();
        let mut connector =
            DesktopConnector::new(hub, directory.path().to_owned(), Arc::new(Vec::new)).unwrap();
        assert_eq!(connector.saved()[0].address, address);
        connector.forget(address);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !connector.saved().is_empty() {
            assert!(std::time::Instant::now() < deadline);
            thread::park_timeout(std::time::Duration::from_millis(2));
        }
        assert!(!client_dir.exists());
        assert_eq!(
            address_directory(directory.path(), "../../outside")
                .parent()
                .unwrap(),
            directory.path()
        );
    }
}
