//! Temporary show stores for persistence tests.

use std::fs;
use std::path::PathBuf;

use lambda_dsp::SampleRate;
use lambda_model::{ClockSource, Show, ShowId};

use super::ShowStore;

/// A temporary store, removed after a test.
pub(crate) struct TestStore {
    /// The directory for inspecting files.
    pub(crate) directory: PathBuf,
    /// The store under test.
    pub(crate) store: ShowStore,
}

impl TestStore {
    /// Makes a unique store without shared test state.
    pub(crate) fn new() -> Self {
        let directory =
            std::env::temp_dir().join(format!("lambda-store-test-{}", ShowId::generate()));
        let store = ShowStore::open(&directory).unwrap();
        Self { directory, store }
    }
}

impl Drop for TestStore {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

/// Makes a valid empty show for persistence tests.
pub(crate) fn show(name: impl Into<String>) -> Show {
    Show::new(
        ShowId::generate(),
        name,
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    )
}
