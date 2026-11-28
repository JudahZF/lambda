//! Worker pool telemetry. Workers write atomics; the control thread reads
//! them. No allocation and no lock on the worker side.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use super::CachePadded;

/// Block and worker times of a pool.
#[derive(Debug)]
pub struct Telemetry {
    blocks: AtomicU64,
    last_block_ns: AtomicU64,
    peak_block_ns: AtomicU64,
    /// The times of each worker, each on its own cache lines: every worker
    /// writes its entry at the end of each block. Index 0 is the lead.
    workers: Box<[CachePadded<WorkerTimes>]>,
}

/// The times of one worker. Only that worker writes them.
#[derive(Debug, Default)]
struct WorkerTimes {
    /// Total task time.
    busy_ns: AtomicU64,
    /// The longest task time of one block since the last read.
    peak_busy_ns: AtomicU64,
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
    /// Longest task time per block for each worker since the previous read.
    pub peak_busy: Vec<Duration>,
}

impl Telemetry {
    pub(super) fn new(workers: usize) -> Self {
        Self {
            blocks: AtomicU64::new(0),
            last_block_ns: AtomicU64::new(0),
            peak_block_ns: AtomicU64::new(0),
            workers: (0..workers).map(|_| CachePadded::default()).collect(),
        }
    }

    /// Adds task time to a worker. Only that worker calls it.
    pub(super) fn add_busy(&self, worker: usize, busy: Duration) {
        if let Some(times) = self.workers.get(worker) {
            let ns = nanos(busy);
            times.busy_ns.fetch_add(ns, Relaxed);
            times.peak_busy_ns.fetch_max(ns, Relaxed);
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
            peak_busy: (self.workers.iter())
                .map(|times| Duration::from_nanos(times.peak_busy_ns.swap(0, Relaxed)))
                .collect(),
            busy: (self.workers.iter())
                .map(|times| Duration::from_nanos(times.busy_ns.load(Relaxed)))
                .collect(),
        }
    }
}

/// Nanoseconds, saturated to `u64` (584 years).
fn nanos(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_peak_is_not_the_mean_and_resets_on_read() {
        let telemetry = Telemetry::new(1);
        telemetry.add_busy(0, Duration::from_nanos(10));
        telemetry.end_block(Duration::from_nanos(20));
        telemetry.add_busy(0, Duration::from_nanos(100));
        telemetry.end_block(Duration::from_nanos(120));
        let reading = telemetry.read();
        assert_eq!(reading.busy, vec![Duration::from_nanos(110)]);
        assert_eq!(reading.peak_busy, vec![Duration::from_nanos(100)]);
        assert_eq!(telemetry.read().peak_busy, vec![Duration::ZERO]);
    }
}
