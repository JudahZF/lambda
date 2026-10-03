//! Worker pool telemetry. Workers write atomics; the control thread reads
//! them. No allocation and no lock on the worker side.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// Block and worker times of a pool.
#[derive(Debug)]
pub struct Telemetry {
    blocks: AtomicU64,
    last_block_ns: AtomicU64,
    peak_block_ns: AtomicU64,
    /// Total task time of each worker. Index 0 is the lead.
    busy_ns: Box<[AtomicU64]>,
}

/// One read of [`Telemetry`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TelemetryReading {
    /// Blocks run since the pool started.
    pub blocks: u64,
    /// The time of the last block, from its start to the end of its last
    /// layer.
    pub last_block: Duration,
    /// The longest block time since the previous read.
    pub peak_block: Duration,
    /// Total time that each worker spent in tasks since the pool started.
    /// Index 0 is the lead.
    pub busy: Vec<Duration>,
}

impl Telemetry {
    pub(super) fn new(workers: usize) -> Self {
        Self {
            blocks: AtomicU64::new(0),
            last_block_ns: AtomicU64::new(0),
            peak_block_ns: AtomicU64::new(0),
            busy_ns: (0..workers).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    /// Adds task time to a worker. Only that worker calls it.
    pub(super) fn add_busy(&self, worker: usize, busy: Duration) {
        if let Some(total) = self.busy_ns.get(worker) {
            total.fetch_add(nanos(busy), Relaxed);
        }
    }

    /// Records the time of one block. Only the lead calls it.
    pub(super) fn end_block(&self, time: Duration) {
        let ns = nanos(time);
        self.last_block_ns.store(ns, Relaxed);
        self.peak_block_ns.fetch_max(ns, Relaxed);
        self.blocks.fetch_add(1, Relaxed);
    }

    /// Reads the values and resets the peak. Call it from one thread only
    /// (the control thread), so that no peak is lost.
    pub fn read(&self) -> TelemetryReading {
        TelemetryReading {
            blocks: self.blocks.load(Relaxed),
            last_block: Duration::from_nanos(self.last_block_ns.load(Relaxed)),
            peak_block: Duration::from_nanos(self.peak_block_ns.swap(0, Relaxed)),
            busy: self
                .busy_ns
                .iter()
                .map(|ns| Duration::from_nanos(ns.load(Relaxed)))
                .collect(),
        }
    }
}

/// Nanoseconds, saturated to `u64` (584 years).
fn nanos(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)
}
