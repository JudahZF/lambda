//! The DSP worker pool. It runs a layered [`Program`] once per block on a
//! fixed set of real-time worker threads (architecture section 5).
//!
//! - The thread that calls [`Pool::run_block`] is the lead worker (worker 0)
//!   and runs tasks too. Helper threads sleep between blocks. They wake
//!   shortly before the block that they expect, or when the lead wakes them.
//! - Workers claim the tasks of a block with one atomic counter, in run
//!   order. A task spins until every task of the earlier layers has
//!   finished, so it sees their results. A block waits for its tasks and not
//!   for its helpers: one that wakes late does not hold the others.
//! - After each layer, [`Program::layer_done`] runs once on the thread that
//!   finishes the last task of the layer, or on the lead after the last
//!   layer.
//! - The program reaches the helpers through a slot that only the lead
//!   writes, between blocks. [`Pool::install`] gives the old program back,
//!   so that the caller can free it off the real-time path.
//!
//! - [`Pool::wake_helpers`] wakes the helpers early, before the lead's
//!   serial work for a block, so their wake latency overlaps that work.
//!
//! The pool does not know what a task does. Programs share buffers between
//! tasks through `AtomicRefCell`: the layer schedule guarantees that borrows
//! never conflict, and a conflict panics.

mod pool;
mod priority;
mod telemetry;

pub use pool::{Pool, PoolConfig, StartError};
pub use priority::{Period, Priority, Promotion, RealTime, promote};
pub use telemetry::{Telemetry, TelemetryReading};

/// A value on its own 128 bytes: two cache lines on x86 (whose adjacent
/// line prefetcher pulls lines in pairs) and one on Apple Silicon. Atomics
/// that different threads write go in one each, so that a write by one
/// thread does not invalidate the line that another thread spins on.
#[derive(Debug, Default)]
#[repr(align(128))]
pub(crate) struct CachePadded<T>(pub(crate) T);

impl<T> std::ops::Deref for CachePadded<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

/// One task of a program: a layer and the index of the task in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Task {
    /// The layer, from 0.
    pub layer: usize,
    /// The task in the layer, from 0.
    pub index: usize,
}

/// A layered program that the pool runs once per block.
pub trait Program: Send + Sync + 'static {
    /// The task count of each layer, in run order.
    fn layers(&self) -> &[usize];

    /// The worker count that this program needs, with the lead. The pool
    /// uses at least 1 and at most its size. The other workers stay asleep.
    fn workers(&self) -> usize;

    /// Runs one task. Any worker can run any task of the current layer, in
    /// any order. Every task of the earlier layers has finished.
    fn run(&self, task: Task);

    /// Runs once per block after every task of `layer` has finished, on the
    /// thread that finished the last one, or on the lead after the last layer
    /// (before [`Pool::run_block`] returns). The next layer may already run on
    /// other workers. An empty layer before the last one gets no call. It must
    /// not block, allocate or lock. The default does nothing.
    fn layer_done(&self, layer: usize) {
        let _ = layer;
    }
}

/// Code that the host runs on each helper thread.
pub trait WorkerHooks: Send + Sync + 'static {
    /// A value that lives until the helper thread stops, for example an
    /// audio workgroup membership.
    type Guard<'a>
    where
        Self: 'a;

    /// Runs once on each helper thread at start, after priority promotion.
    /// `worker` is from 1; the lead is worker 0.
    fn start(&self, worker: usize) -> Self::Guard<'_>;

    /// Runs one block on a helper thread. It must call `block` once. A helper
    /// that wakes after the other workers finished the block skips it, with
    /// no call. The default only calls `block`.
    fn block(&self, block: impl FnOnce()) {
        block();
    }
}

/// No hooks.
impl WorkerHooks for () {
    type Guard<'a> = ();

    fn start(&self, _worker: usize) {}
}
