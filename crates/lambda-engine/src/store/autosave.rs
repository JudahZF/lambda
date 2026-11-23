//! Autosave: writes the running show on a storage thread, 1 s after the
//! first unsaved commit. Continuous controls cannot postpone a save.

use std::io;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_model::{Show, cbor};

use super::ShowStore;

/// The maximum debounce time from the first unsaved commit to the autosave.
pub const AUTOSAVE_DELAY: Duration = Duration::from_secs(1);

/// The one show document that waits for the storage thread. A newer one
/// replaces it, so a slow disk holds at most one document besides the one
/// it writes.
#[derive(Debug, Default)]
struct Slot {
    document: Option<Show>,
    /// No more documents come: the thread writes what waits, then ends.
    closed: bool,
}

/// The slot and the signal that it changed.
#[derive(Debug, Default)]
struct Pending {
    slot: Mutex<Slot>,
    changed: Condvar,
}

impl Pending {
    fn lock(&self) -> std::sync::MutexGuard<'_, Slot> {
        // A slot holds no invariant that a panic can break.
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The autosave of the running show. The control thread owns it;
/// a storage thread does the file I/O. Call [`Self::flush`] at shutdown
/// to save a commit that is still inside the debounce interval.
#[derive(Debug)]
pub struct Autosave {
    /// The newest document for the storage thread, which encodes it. A
    /// document's plug-in states share their bytes with the engine's
    /// store, so a copy is cheap.
    pending: Arc<Pending>,
    thread: Option<JoinHandle<()>>,
    /// When a save is due, if a commit is not saved yet.
    due: Option<Instant>,
    /// Saves that failed, from the storage thread, and documents that the
    /// engine could not make.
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
        let pending = Arc::new(Pending::default());
        let failures = Arc::new(AtomicU64::new(0));
        let retry = Arc::new(AtomicBool::new(false));
        let (worker_pending, worker_failures, worker_retry) = (
            Arc::clone(&pending),
            Arc::clone(&failures),
            Arc::clone(&retry),
        );
        let thread = thread::Builder::new()
            .name("lambda-storage".into())
            .spawn(move || {
                loop {
                    let document = {
                        let mut slot = worker_pending.lock();
                        loop {
                            if let Some(document) = slot.document.take() {
                                break document;
                            }
                            if slot.closed {
                                return;
                            }
                            slot = (worker_pending.changed.wait(slot))
                                .unwrap_or_else(PoisonError::into_inner);
                        }
                    };
                    if store.write_running(&cbor::encode(&document)).is_err() {
                        worker_failures.fetch_add(1, Relaxed);
                        worker_retry.store(true, Relaxed);
                    }
                }
            })?;
        Ok(Self {
            pending,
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

    /// If a save is due, gives the show document that `document` makes to
    /// storage. Does not wait for encoding or file I/O. The control thread
    /// calls it on each tick. A document that the engine cannot make (a
    /// state's bytes are missing) is a failure: the file keeps the last
    /// good show, and the save is due again after [`AUTOSAVE_DELAY`].
    pub fn poll(&mut self, now: Instant, document: impl FnOnce() -> Option<Show>) {
        if self.retry.swap(false, Relaxed) {
            self.committed(now);
        }
        if self.due.is_some_and(|due| now >= due) {
            if let Some(document) = document() {
                self.submit(document);
            } else {
                self.failures.fetch_add(1, Relaxed);
                self.due = Some(now + AUTOSAVE_DELAY);
            }
        }
    }

    /// Saves `show` now if a commit is not saved, then stops storage and
    /// waits for the last write. `None`: the engine could not make the
    /// document, a failure. Failures are counted, not raised.
    pub fn flush(mut self, show: Option<Show>) {
        if self.due.is_some() || self.retry.swap(false, Relaxed) {
            match show {
                Some(show) => self.submit(show),
                None => {
                    self.failures.fetch_add(1, Relaxed);
                }
            }
        }
        self.stop();
    }

    /// Saves that failed since start, including a failed storage hand-off.
    pub fn failures(&self) -> u64 {
        self.failures.load(Relaxed)
    }

    /// Puts `show` in the slot, in place of a document that storage has
    /// not started.
    fn submit(&mut self, show: Show) {
        let mut slot = self.pending.lock();
        if slot.closed {
            self.failures.fetch_add(1, Relaxed);
            return;
        }
        slot.document = Some(show);
        drop(slot);
        self.pending.changed.notify_one();
        self.due = None;
    }

    fn stop(&mut self) {
        // Closing the slot lets storage write what waits, then exit.
        self.pending.lock().closed = true;
        self.pending.changed.notify_one();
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

    /// An autosave with no storage thread: the test reads the slot.
    fn detached() -> Autosave {
        Autosave {
            pending: Arc::new(Pending::default()),
            thread: None,
            due: None,
            failures: Arc::new(AtomicU64::new(0)),
            retry: Arc::new(AtomicBool::new(false)),
        }
    }

    fn take(autosave: &Autosave) -> Option<Show> {
        autosave.pending.lock().document.take()
    }

    #[test]
    fn several_commits_within_one_second_submit_one_latest_document() {
        let mut autosave = detached();
        let start = Instant::now();
        let mut current = show("First");
        for millis in [0, 300, 600, 900] {
            let now = start + Duration::from_millis(millis);
            current.name = format!("At {millis}");
            autosave.committed(now);
            autosave.poll(now, || Some(current.clone()));
        }
        autosave.poll(start + Duration::from_millis(999), || Some(current.clone()));
        assert_eq!(take(&autosave), None);
        autosave.poll(start + Duration::from_secs(1), || Some(current.clone()));
        assert_eq!(take(&autosave), Some(current.clone()));
        autosave.poll(start + Duration::from_secs(4), || Some(current.clone()));
        assert_eq!(take(&autosave), None);
        autosave.flush(Some(current));
    }

    #[test]
    fn continuous_commits_save_the_latest_show_without_waiting_for_idle() {
        let mut autosave = detached();
        let start = Instant::now();
        let mut current = show("Continuous");
        let mut saved = 0;
        for millis in (0..=10_000).step_by(300) {
            let now = start + Duration::from_millis(millis);
            current.name = format!("At {millis}");
            autosave.committed(now);
            autosave.poll(now, || Some(current.clone()));
            if let Some(document) = take(&autosave) {
                assert_eq!(document, current);
                saved += 1;
            }
        }
        assert!(saved >= 6, "continuous sets must not starve autosave");
    }

    /// Review finding 8: while storage is slow, a newer document replaces
    /// the one that waits, so the writer never holds more than one besides
    /// the one that it writes.
    #[test]
    fn a_stalled_writer_holds_only_the_newest_document() {
        let mut autosave = detached();
        let start = Instant::now();
        let mut current = show("Stalled");
        for second in 0..60 {
            let now = start + Duration::from_secs(second);
            current.name = format!("At {second}");
            autosave.committed(now);
            autosave.poll(now + AUTOSAVE_DELAY, || Some(current.clone()));
        }
        assert_eq!(take(&autosave), Some(current));
        assert_eq!(take(&autosave), None, "one slot, not a queue");
    }

    /// Review finding 1: a document that the engine cannot make is a
    /// failure, and the file keeps the last good show.
    #[test]
    fn a_document_without_its_state_bytes_is_never_written() {
        let test = TestStore::new();
        let good = show("Good");
        let mut autosave = Autosave::start(test.store.clone()).unwrap();
        let start = Instant::now();
        autosave.committed(start);
        autosave.poll(start + AUTOSAVE_DELAY, || Some(good.clone()));
        autosave.committed(start + AUTOSAVE_DELAY);
        autosave.poll(start + 2 * AUTOSAVE_DELAY, || None);
        assert_eq!(autosave.failures(), 1);
        autosave.poll(start + 2 * AUTOSAVE_DELAY, || None);
        assert_eq!(autosave.failures(), 1, "due again after the delay");
        autosave.flush(None);
        assert_eq!(test.store.load_running().unwrap(), Some(good));
    }

    #[test]
    fn a_failed_write_retries_the_latest_show_without_another_commit() {
        let test = TestStore::new();
        let mut autosave = Autosave::start(test.store.clone()).unwrap();
        std::fs::remove_dir_all(&test.directory).unwrap();
        let start = Instant::now();
        let mut current = show("Failed");
        autosave.committed(start);
        autosave.poll(start + AUTOSAVE_DELAY, || Some(current.clone()));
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
        autosave.poll(start + Duration::from_secs(2), || Some(current.clone()));
        autosave.poll(start + Duration::from_secs(3), || Some(current.clone()));
        autosave.flush(Some(current.clone()));
        assert_eq!(test.store.load_running().unwrap(), Some(current));
    }

    #[test]
    fn flush_waits_for_storage_and_saves_the_pending_commit() {
        let test = TestStore::new();
        let mut current = show("Initial");
        let mut autosave = Autosave::start(test.store.clone()).unwrap();
        let start = Instant::now();
        autosave.committed(start);
        autosave.poll(start + AUTOSAVE_DELAY, || Some(current.clone()));
        current.name = "Final".into();
        autosave.committed(start + AUTOSAVE_DELAY);
        let failures = Arc::clone(&autosave.failures);
        autosave.flush(Some(current.clone()));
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
        autosave.flush(Some(show("Unsaved")));
        assert_eq!(failures.load(Relaxed), 1);
    }
}
