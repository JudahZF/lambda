//! The worker pool: helper threads, block calls, task claims and layer
//! barriers.

use std::hint;
use std::num::NonZeroU16;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use atomic_refcell::AtomicRefCell;

use super::priority::{self, Priority, RealTime};
use super::telemetry::Telemetry;
use super::{CachePadded, Program, Task, WorkerHooks};

/// The low bits of a block call hold the active worker count.
const ACTIVE_BITS: u32 = 16;
const ACTIVE_MASK: u64 = (1 << ACTIVE_BITS) - 1;

/// Spins at a wait before a worker also yields its core. Without real-time
/// priority, more workers than free cores would otherwise stall a layer for
/// a whole time slice.
const SPINS_BEFORE_YIELD: u32 = 1 << 12;

/// The longest time that a helper waits awake for a block that the lead
/// has announced ([`Pool::wake_helpers`]) before it sleeps again. The
/// block normally comes after the lead's serial work, a few microseconds;
/// this bound only stops a helper from spinning when it does not.
const WARM_WAIT: Duration = Duration::from_micros(250);

/// Spins between two clock reads in a warm wait.
const SPINS_PER_CLOCK_READ: u32 = 1 << 6;

/// How to start a pool.
#[derive(Clone, Copy, Debug)]
pub struct PoolConfig {
    /// The worker count, with the lead.
    pub workers: NonZeroU16,
    /// Real-time priority for the helper threads. `None` keeps normal
    /// priority, for example for offline renders. When this is `Some`, the
    /// lead thread must run at real-time priority at or above the helpers;
    /// promote it with [`exec::promote`](super::promote).
    pub realtime: Option<RealTime>,
}

/// A pool did not start.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// The OS did not make a helper thread.
    #[error("could not start DSP worker {worker}: {source}")]
    Spawn {
        /// The worker, from 1.
        worker: usize,
        /// What the OS said.
        source: std::io::Error,
    },
    /// A helper thread stopped before it was ready: its start hook panicked.
    #[error("DSP worker {worker} stopped during start")]
    Stopped {
        /// The worker, from 1.
        worker: usize,
    },
}

/// A wait ended because the pool stops or a worker panicked.
struct Aborted;

/// State that the lead and the helpers share. Each atomic that workers
/// write or spin on has its own cache lines ([`CachePadded`]), so that the
/// task claims of one worker do not slow the barrier spins of another.
struct Shared<P> {
    /// The program. The lead writes it only between blocks.
    program: AtomicRefCell<Arc<P>>,
    /// The block call: a sequence number above [`ACTIVE_BITS`] and the active
    /// worker count below. One value, so that a helper reads a consistent
    /// pair.
    call: CachePadded<AtomicU64>,
    /// The sequence number of the next block call that the lead has
    /// announced ([`Pool::wake_helpers`]). A helper that wakes and finds
    /// this above the call that it saw waits awake for the call.
    announced: CachePadded<AtomicU64>,
    /// The next unclaimed task of the current layer.
    claim: CachePadded<AtomicUsize>,
    /// Workers at the current barrier.
    arrived: CachePadded<AtomicUsize>,
    /// Increments when a barrier opens.
    generation: CachePadded<AtomicUsize>,
    /// Helpers that finished the block.
    finished: CachePadded<AtomicUsize>,
    stop: CachePadded<AtomicBool>,
    panicked: CachePadded<AtomicBool>,
    telemetry: Arc<Telemetry>,
}

/// A fixed pool of DSP workers. The owner is the lead worker: it calls
/// [`Pool::run_block`] once per block and takes part in the work.
///
/// Dropping the pool stops and joins the helpers, and frees the installed
/// program. Drop it off the real-time path.
pub struct Pool<P: Program> {
    shared: Arc<Shared<P>>,
    /// Helper threads. Entry `i` is worker `i + 1`.
    helpers: Vec<JoinHandle<()>>,
    priorities: Vec<Priority>,
    size: u16,
    sequence: u64,
    /// The active worker count of the last block (of the installed program
    /// before the first one): the helpers that [`Pool::wake_helpers`] wakes.
    active: usize,
}

impl<P: Program> Pool<P> {
    /// Starts the helper threads and installs `program`. Each helper
    /// promotes itself, runs [`WorkerHooks::start`] and is ready before this
    /// returns.
    ///
    /// # Errors
    ///
    /// A helper thread did not start. The helpers that started are joined.
    pub fn start<H: WorkerHooks>(
        config: PoolConfig,
        hooks: H,
        program: Arc<P>,
    ) -> Result<Self, StartError> {
        let size = config.workers.get();
        let helpers = usize::from(size) - 1;
        let active = program.workers().clamp(1, usize::from(size));
        let mut pool = Self {
            shared: Arc::new(Shared {
                program: AtomicRefCell::new(program),
                call: CachePadded::default(),
                announced: CachePadded::default(),
                claim: CachePadded::default(),
                arrived: CachePadded::default(),
                generation: CachePadded::default(),
                finished: CachePadded::default(),
                stop: CachePadded::default(),
                panicked: CachePadded::default(),
                telemetry: Arc::new(Telemetry::new(usize::from(size))),
            }),
            helpers: Vec::with_capacity(helpers),
            priorities: Vec::with_capacity(helpers),
            size,
            sequence: 0,
            active,
        };
        let hooks = Arc::new(hooks);
        for worker in 1..=helpers {
            let shared = Arc::clone(&pool.shared);
            let hooks = Arc::clone(&hooks);
            let (ready_tx, ready_rx) = mpsc::sync_channel(1);
            let handle = thread::Builder::new()
                .name(format!("lambda-dsp-{worker}"))
                .spawn(move || {
                    let promotion = priority::promote(config.realtime);
                    let _guard = hooks.start(worker);
                    if ready_tx.send(promotion.priority.clone()).is_ok() {
                        drop(ready_tx);
                        shared.serve(&*hooks, worker);
                    }
                })
                .map_err(|source| StartError::Spawn { worker, source })?;
            pool.helpers.push(handle);
            let priority = ready_rx
                .recv()
                .map_err(|_| StartError::Stopped { worker })?;
            pool.priorities.push(priority);
        }
        Ok(pool)
    }

    /// Replaces the program for the next block and gives the old one back.
    /// Send the old program to the control thread to be freed: never drop
    /// it on a real-time thread.
    #[must_use = "free the old program off the real-time path"]
    pub fn install(&mut self, program: Arc<P>) -> Arc<P> {
        std::mem::replace(&mut *self.shared.program.borrow_mut(), program)
    }

    /// Announces the next block to the helpers that the last block used, and
    /// wakes them. Call it when the next [`Pool::run_block`] is certain,
    /// before the serial work that comes first: the helpers then wake while
    /// the lead works, and wait awake (for at most a short time) for the
    /// block. [`Pool::run_block`] still wakes every helper that its program
    /// needs, so the block runs correctly without this call, or after it
    /// when the program changes. No allocation, no lock.
    pub fn wake_helpers(&self) {
        self.shared.announced.store(self.sequence + 1, Release);
        let helpers = self.active.min(self.helpers.len() + 1) - 1;
        for helper in &self.helpers[..helpers] {
            helper.thread().unpark();
        }
    }

    /// Runs one block of the installed program. It wakes the helpers that
    /// the program needs, runs tasks on the calling thread, and returns when
    /// every task of the last layer has finished and the lead has run
    /// [`Program::layer_done`] for the last layer. No allocation, no lock.
    ///
    /// # Panics
    ///
    /// If a task or helper block hook panics, or a block hook does not call
    /// its closure. The pool is then broken, and each later call panics too.
    pub fn run_block(&mut self) {
        let shared = &*self.shared;
        assert!(!shared.panicked.load(Acquire), "a DSP worker panicked");
        let start = Instant::now();
        let program = shared.program.borrow();
        let active = program.workers().clamp(1, usize::from(self.size));
        self.active = active;

        // The helpers sleep, so the lead alone writes the block state.
        shared.claim.store(0, Relaxed);
        shared.finished.store(0, Relaxed);
        self.sequence += 1;
        let active_bits = u64::try_from(active).unwrap_or(ACTIVE_MASK);
        shared
            .call
            .store(self.sequence << ACTIVE_BITS | active_bits, Release);
        for helper in &self.helpers[..active - 1] {
            helper.thread().unpark();
        }

        let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
            let busy = shared.run_layers(&program, active)?;
            shared.spin_until(|| shared.finished.load(Acquire) == active - 1)?;
            if let Some(last) = program.layers().len().checked_sub(1) {
                program.layer_done(last);
            }
            Ok::<_, Aborted>(busy)
        }));
        match outcome {
            Ok(Ok(busy)) => {
                shared.telemetry.add_busy(0, busy);
                shared.telemetry.end_block(start.elapsed());
            }
            Ok(Err(Aborted)) => panic!("a DSP worker panicked"),
            Err(payload) => {
                shared.panicked.store(true, Release);
                panic::resume_unwind(payload);
            }
        }
    }

    /// The worker count, with the lead.
    pub fn size(&self) -> usize {
        usize::from(self.size)
    }

    /// The priority that each helper thread got. Entry `i` is worker
    /// `i + 1`. The pool does not promote the lead: its owner does.
    pub fn priorities(&self) -> &[Priority] {
        &self.priorities
    }

    /// The pool telemetry. Clone it for the control thread.
    pub fn telemetry(&self) -> &Arc<Telemetry> {
        &self.shared.telemetry
    }
}

impl<P: Program> Drop for Pool<P> {
    fn drop(&mut self) {
        self.shared.stop.store(true, Release);
        for helper in &self.helpers {
            helper.thread().unpark();
        }
        for helper in self.helpers.drain(..) {
            // A helper that panicked has already set the panic flag.
            let _ = helper.join();
        }
    }
}

impl<P: Program> Shared<P> {
    /// The helper loop: sleeps until a block call, runs the block if the
    /// call includes this worker, and returns when the pool stops.
    fn serve(&self, hooks: &impl WorkerHooks, worker: usize) {
        let mut seen = 0;
        loop {
            if self.stop.load(Acquire) {
                return;
            }
            let call = self.call.load(Acquire);
            if call == seen {
                if !self.wait_announced(seen) {
                    thread::park();
                }
                continue;
            }
            seen = call;
            let active = usize::from((call & ACTIVE_MASK) as u16);
            if worker >= active {
                continue;
            }
            let mut ran = false;
            let run = panic::catch_unwind(AssertUnwindSafe(|| {
                hooks.block(|| {
                    ran = true;
                    self.run_helper(worker, active);
                });
            }));
            if run.is_err() || !ran {
                self.panicked.store(true, Release);
                return;
            }
        }
    }

    /// Waits awake for a new block call if the lead has announced one after
    /// `seen`, for at most [`WARM_WAIT`]. Returns true if the call changed.
    /// Returns false at once if no block is announced: then the helper
    /// sleeps.
    fn wait_announced(&self, seen: u64) -> bool {
        if self.announced.load(Acquire) <= seen >> ACTIVE_BITS {
            return false;
        }
        let start = Instant::now();
        let mut spins: u32 = 0;
        loop {
            if self.call.load(Acquire) != seen {
                return true;
            }
            if self.stop.load(Relaxed) || self.panicked.load(Relaxed) {
                return false;
            }
            spins = spins.wrapping_add(1);
            if spins.is_multiple_of(SPINS_PER_CLOCK_READ) && start.elapsed() > WARM_WAIT {
                return false;
            }
            if spins < SPINS_BEFORE_YIELD {
                hint::spin_loop();
            } else {
                thread::yield_now();
            }
        }
    }

    /// Runs one block on a helper, then tells the lead.
    fn run_helper(&self, worker: usize, active: usize) {
        let program = self.program.borrow();
        let outcome = self.run_layers(&program, active);
        // Release the program before the lead can see this helper finish.
        drop(program);
        if let Ok(busy) = outcome {
            self.telemetry.add_busy(worker, busy);
            self.finished.fetch_add(1, Release);
        }
    }

    /// Claims and runs tasks layer by layer, with a barrier between layers.
    /// Returns the time spent in tasks.
    fn run_layers(&self, program: &P, active: usize) -> Result<Duration, Aborted> {
        let mut busy = Duration::ZERO;
        let layers = program.layers();
        for (layer, &tasks) in layers.iter().enumerate() {
            loop {
                let index = self.claim.fetch_add(1, Relaxed);
                if index >= tasks {
                    break;
                }
                let task_start = Instant::now();
                program.run(Task { layer, index });
                busy += task_start.elapsed();
            }
            if layer + 1 < layers.len() {
                self.barrier(active, || program.layer_done(layer))?;
            }
        }
        Ok(busy)
    }

    /// Waits until all `active` workers arrive. The last one to arrive
    /// resets the task claim for the next layer (every worker has made its
    /// last claim of this layer before it arrives), opens the barrier, then
    /// runs `done`.
    fn barrier(&self, active: usize, done: impl FnOnce()) -> Result<(), Aborted> {
        let generation = self.generation.load(Acquire);
        if self.arrived.fetch_add(1, AcqRel) + 1 == active {
            self.arrived.store(0, Relaxed);
            self.claim.store(0, Relaxed);
            self.generation.fetch_add(1, Release);
            done();
            Ok(())
        } else {
            self.spin_until(|| self.generation.load(Acquire) != generation)
        }
    }

    /// Spins until `done` is true, or until the pool stops or a worker
    /// panics.
    fn spin_until(&self, mut done: impl FnMut() -> bool) -> Result<(), Aborted> {
        let mut spins = 0;
        while !done() {
            if self.stop.load(Relaxed) || self.panicked.load(Relaxed) {
                return Err(Aborted);
            }
            if spins < SPINS_BEFORE_YIELD {
                spins += 1;
                hint::spin_loop();
            } else {
                thread::yield_now();
            }
        }
        Ok(())
    }
}
