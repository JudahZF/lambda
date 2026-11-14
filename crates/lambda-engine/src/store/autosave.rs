//! Autosave: writes the running show on a storage thread, 1 s after the
//! first unsaved commit. Continuous controls cannot postpone a save.

use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_model::{Show, cbor};

use super::ShowStore;

/// The maximum debounce time from the first unsaved commit to the autosave.
pub const AUTOSAVE_DELAY: Duration = Duration::from_secs(1);

/// The autosave of the running show. The control thread owns it;
/// a storage thread does the file I/O. Call [`Self::flush`] at shutdown
/// to save a commit that is still inside the debounce interval.
#[derive(Debug)]
pub struct Autosave {
    /// Show documents for the storage thread, which encodes them. Only the
    /// newest one matters. A document's plug-in states share their bytes
    /// with the engine's store, so a copy is cheap.
    documents: Option<Sender<Show>>,
    thread: Option<JoinHandle<()>>,
    /// When a save is due, if a commit is not saved yet.
    due: Option<Instant>,
    /// Saves that failed, from the storage thread.
    failures: Arc<AtomicU64>,
    /// A failed write requests a new snapshot of the latest show.
    retry: Arc<AtomicBool>,
}

impl Autosave {
    /// Starts the storage thread for `store`.
    ///
    /// # Errors
    ///
    /// The OS did not make the thread.
    pub fn start(store: ShowStore) -> io::Result<Self> {
        let (documents, receiver) = mpsc::channel::<Show>();
        let failures = Arc::new(AtomicU64::new(0));
        let worker_failures = Arc::clone(&failures);
        let retry = Arc::new(AtomicBool::new(false));
        let worker_retry = Arc::clone(&retry);
        let thread = thread::Builder::new()
            .name("lambda-storage".into())
            .spawn(move || {
                while let Ok(mut document) = receiver.recv() {
                    // A slow disk need not write obsolete snapshots.
                    for newer in receiver.try_iter() {
                        document = newer;
                    }
                    if store.write_running(&cbor::encode(&document)).is_err() {
                        worker_failures.fetch_add(1, Relaxed);
                        worker_retry.store(true, Relaxed);
                    }
                }
            })?;
        Ok(Self {
            documents: Some(documents),
            thread: Some(thread),
            due: None,
            failures,
            retry,
        })
    }

    /// Records a commit at `now`. The save is due [`AUTOSAVE_DELAY`]
    /// after the first unsaved commit, using the latest show at that time.
    pub fn committed(&mut self, now: Instant) {
        self.due.get_or_insert(now + AUTOSAVE_DELAY);
    }

    /// If a save is due, sends the show document that `document` makes to
    /// storage. Does not wait for encoding or file I/O. The control thread
    /// calls it on each tick.
    pub fn poll(&mut self, now: Instant, document: impl FnOnce() -> Show) {
        if self.retry.swap(false, Relaxed) {
            self.committed(now);
        }
        if self.due.is_some_and(|due| now >= due) {
            self.submit(document());
        }
    }

    /// Saves `show` now if a commit is not saved, then stops storage
    /// and waits for all submitted writes. Failures are counted, not raised.
    pub fn flush(mut self, show: &Show) {
        if self.due.is_some() || self.retry.swap(false, Relaxed) {
            self.submit(show.clone());
        }
        self.stop();
    }

    /// Saves that failed since start, including a failed storage hand-off.
    pub fn failures(&self) -> u64 {
        self.failures.load(Relaxed)
    }

    fn submit(&mut self, show: Show) {
        if let Some(documents) = &self.documents
            && documents.send(show).is_ok()
        {
            self.due = None;
        } else {
            self.failures.fetch_add(1, Relaxed);
        }
    }

    fn stop(&mut self) {
        // Closing the sender lets storage finish its queue, then exit.
        self.documents.take();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            self.failures.fetch_add(1, Relaxed);
        }
    }
}

impl Drop for Autosave {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::test_support::{TestStore, show};

    #[test]
    fn several_commits_within_one_second_submit_one_latest_document() {
        let (sender, receiver) = mpsc::channel();
        let mut autosave = Autosave {
            documents: Some(sender),
            thread: None,
            due: None,
            failures: Arc::new(AtomicU64::new(0)),
            retry: Arc::new(AtomicBool::new(false)),
        };
        let start = Instant::now();
        let mut current = show("First");
        for millis in [0, 300, 600, 900] {
            let now = start + Duration::from_millis(millis);
            current.name = format!("At {millis}");
            autosave.committed(now);
            autosave.poll(now, || current.clone());
        }
        autosave.poll(start + Duration::from_millis(999), || current.clone());
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        autosave.poll(start + Duration::from_secs(1), || current.clone());
        assert_eq!(receiver.try_recv().unwrap(), current);
        autosave.poll(start + Duration::from_secs(4), || current.clone());
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        autosave.flush(&current);
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn continuous_commits_save_the_latest_show_without_waiting_for_idle() {
        let (sender, receiver) = mpsc::channel();
        let mut autosave = Autosave {
            documents: Some(sender),
            thread: None,
            due: None,
            failures: Arc::new(AtomicU64::new(0)),
            retry: Arc::new(AtomicBool::new(false)),
        };
        let start = Instant::now();
        let mut current = show("Continuous");
        let mut saved = 0;
        for millis in (0..=10_000).step_by(300) {
            let now = start + Duration::from_millis(millis);
            current.name = format!("At {millis}");
            autosave.committed(now);
            autosave.poll(now, || current.clone());
            if let Ok(document) = receiver.try_recv() {
                assert_eq!(document, current);
                saved += 1;
            }
        }
        assert!(saved >= 6, "continuous sets must not starve autosave");
    }

    #[test]
    fn a_failed_write_retries_the_latest_show_without_another_commit() {
        let test = TestStore::new();
        let mut autosave = Autosave::start(test.store.clone()).unwrap();
        std::fs::remove_dir_all(&test.directory).unwrap();
        let start = Instant::now();
        let mut current = show("Failed");
        autosave.committed(start);
        autosave.poll(start + AUTOSAVE_DELAY, || current.clone());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !autosave.retry.load(Relaxed) {
            assert!(
                Instant::now() < deadline,
                "storage did not report the failure"
            );
            std::thread::yield_now();
        }
        assert_eq!(autosave.failures(), 1);
        std::fs::create_dir_all(&test.directory).unwrap();
        current.name = "Latest".into();
        autosave.poll(start + Duration::from_secs(2), || current.clone());
        autosave.poll(start + Duration::from_secs(3), || current.clone());
        autosave.flush(&current);
        assert_eq!(test.store.load_running().unwrap(), Some(current));
    }

    #[test]
    fn flush_waits_for_storage_and_saves_the_pending_commit() {
        let test = TestStore::new();
        let mut current = show("Initial");
        let mut autosave = Autosave::start(test.store.clone()).unwrap();
        let start = Instant::now();
        autosave.committed(start);
        autosave.poll(start + AUTOSAVE_DELAY, || current.clone());
        current.name = "Final".into();
        autosave.committed(start + AUTOSAVE_DELAY);
        let failures = Arc::clone(&autosave.failures);
        autosave.flush(&current);
        assert_eq!(failures.load(Relaxed), 0);
        assert_eq!(test.store.load_running().unwrap(), Some(current));
    }

    #[test]
    fn storage_failures_are_counted_and_do_not_panic() {
        let test = TestStore::new();
        let mut autosave = Autosave::start(test.store.clone()).unwrap();
        std::fs::remove_dir_all(&test.directory).unwrap();
        autosave.committed(Instant::now());
        let failures = Arc::clone(&autosave.failures);
        autosave.flush(&show("Unsaved"));
        assert_eq!(failures.load(Relaxed), 1);
    }
}
