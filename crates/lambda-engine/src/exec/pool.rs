//! The worker pool: helper threads, block calls, task claims and layer
//! order.
//!
//! A block waits for its tasks, never for a helper: a helper that wakes
//! late, or not at all, only leaves more tasks to the workers that run.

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

/// How long before the expected time of a block a helper wakes, and how long
/// after it the helper stays awake. It covers the timer, the exit from a
/// shallow idle state and the jitter of the audio clock's callback.
const EARLY: Duration = Duration::from_micros(30);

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

/// When a helper expects the next block, from the times of the last ones.
#[derive(Default)]
struct Rhythm {
    last: Option<Instant>,
    /// The mean time between blocks, once two came.
    gap: Option<Duration>,
    /// True if the last gap was far from the mean.
    odd: bool,
    next: Option<Instant>,
}

impl Rhythm {
    /// Takes the time of a block. One gap far from the mean, such as a
    /// missed block, does not change it; a second one in a row replaces it.
    fn beat(&mut self, now: Instant) {
        if let Some(gap) = self.last.map(|last| now - last) {
            self.gap = match self.gap {
                Some(mean) if gap.abs_diff(mean) < mean / 4 => {
                    self.odd = false;
                    Some((mean * 7 + gap) / 8)
                }
                Some(mean) if !self.odd => {
                    self.odd = true;
                    Some(mean)
                }
                _ => {
                    self.odd = false;
                    Some(gap)
                }
            };
        }
        self.last = Some(now);
        self.next = self.gap.map(|gap| now + gap);
    }
}

/// [`Shared::inside`]: the block is over, and no helper can enter it.
const CLOSED: u64 = 1 << (ACTIVE_BITS - 1);
/// [`Shared::inside`]: the bits of the helper count.
const INSIDE_MASK: u64 = CLOSED - 1;

/// State that the lead and the helpers share. Each atomic that workers
/// write or spin on has its own cache lines ([`CachePadded`]), so that the
/// task claims of one worker do not slow the waits of another.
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
    /// The helpers in the block: the sequence number of the block above
    /// [`ACTIVE_BITS`], then [`CLOSED`], then the helper count. A helper
    /// counts itself in before it touches the program or the task counters,
    /// and cannot once the lead has closed the block.
    inside: CachePadded<AtomicU64>,
    /// Task claims in this block. Claim `n` is task `n` of the block,
    /// counted through the layers in run order.
    claimed: CachePadded<AtomicUsize>,
    /// Tasks of this block that have finished. No task of a layer starts
    /// before every task of the earlier layers is in this count.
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
                inside: CachePadded::default(),
                claimed: CachePadded::default(),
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
        self.unpark(self.active);
    }

    /// Wakes the helpers of a block with `active` workers. A helper that is
    /// awake takes no system call.
    fn unpark(&self, active: usize) {
        for helper in self.helpers.iter().take(active - 1) {
            helper.thread().unpark();
        }
    }

    /// Runs one block of the installed program. It wakes the helpers that
    /// the program needs, runs tasks on the calling thread, and returns when
    /// every task has finished, no helper is in the block and the lead has run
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

        // No helper is in a block, so the lead alone writes the block state.
        shared.claimed.store(0, Relaxed);
        shared.finished.store(0, Relaxed);
        self.sequence += 1;
        shared.inside.store(self.sequence << ACTIVE_BITS, Release);
        let active_bits = u64::try_from(active).unwrap_or(ACTIVE_MASK);
        shared
            .call
            .store(self.sequence << ACTIVE_BITS | active_bits, Release);
        self.unpark(active);

        let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
            let busy = shared.run_tasks(&program)?;
            let tasks = program.layers().iter().sum();
            shared.spin_until(|| shared.finished.load(Acquire) == tasks)?;
            // A helper that comes from now on does not enter, so the lead
            // waits only for helpers that are on their way out.
            shared.inside.fetch_or(CLOSED, AcqRel);
            shared.spin_until(|| shared.inside.load(Acquire) & INSIDE_MASK == 0)?;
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
        let mut rhythm = Rhythm::default();
        loop {
            if self.stop.load(Acquire) {
                return;
            }
            let call = self.call.load(Acquire);
            if call == seen {
                self.wait_call(seen, &mut rhythm);
                continue;
            }
            seen = call;
            let active = usize::from((call & ACTIVE_MASK) as u16);
            if worker >= active {
                rhythm = Rhythm::default();
                continue;
            }
            rhythm.beat(Instant::now());
            if !self.enter(call >> ACTIVE_BITS) {
                continue;
            }
            let mut ran = false;
            let run = panic::catch_unwind(AssertUnwindSafe(|| {
                hooks.block(|| {
                    ran = true;
                    self.run_helper(worker);
                });
            }));
            if run.is_err() || !ran {
                self.panicked.store(true, Release);
                return;
            }
        }
    }

    /// Counts a helper into block `sequence`. False if the lead has closed
    /// that block: the helper came too late for it.
    fn enter(&self, sequence: u64) -> bool {
        self.inside
            .fetch_update(AcqRel, Acquire, |inside| {
                (inside & !INSIDE_MASK == sequence << ACTIVE_BITS).then_some(inside + 1)
            })
            .is_ok()
    }

    /// Waits for a block call after `seen`. The helper sleeps until shortly
    /// before the block that `rhythm` expects, then waits awake, so that the
    /// lead makes no system call to wake it. If the block does not come then,
    /// or none is expected, the helper sleeps until the lead wakes it. A
    /// block that the lead has announced keeps it awake for at most
    /// [`WARM_WAIT`]. Can return early.
    fn wait_call(&self, seen: u64, rhythm: &mut Rhythm) {
        let now = Instant::now();
        let until = if self.announced.load(Acquire) > seen >> ACTIVE_BITS {
            now + WARM_WAIT
        } else {
            match rhythm.next {
                Some(next) if now + EARLY < next => {
                    return thread::park_timeout(next - (now + EARLY));
                }
                Some(next) if now < next + EARLY => next + EARLY,
                _ => return thread::park(),
            }
        };
        let mut spins: u32 = 0;
        while self.call.load(Acquire) == seen
            && !self.stop.load(Relaxed)
            && !self.panicked.load(Relaxed)
        {
            spins = spins.wrapping_add(1);
            if spins.is_multiple_of(SPINS_PER_CLOCK_READ) && Instant::now() > until {
                // Late: sleep until the lead wakes this helper.
                rhythm.next = None;
                return thread::park();
            }
            if spins < SPINS_BEFORE_YIELD {
                hint::spin_loop();
            } else {
                thread::yield_now();
            }
        }
    }

    /// Runs tasks of the block on a helper that has entered it, then leaves
    /// the block.
    fn run_helper(&self, worker: usize) {
        let program = self.program.borrow();
        let outcome = self.run_tasks(&program);
        // Release the program before the lead can see this helper leave.
        drop(program);
        if let Ok(busy) = outcome {
            self.telemetry.add_busy(worker, busy);
            self.inside.fetch_sub(1, Release);
        }
    }

    /// Claims and runs tasks in run order until every task of the block is
    /// claimed. A task waits until every task of the earlier layers has
    /// finished. The worker that finishes the last task of a layer runs
    /// [`Program::layer_done`] for it, but the lead does it for the last
    /// layer. Returns the time spent in tasks.
    fn run_tasks(&self, program: &P) -> Result<Duration, Aborted> {
        let mut busy = Duration::ZERO;
        // The first task of the layer, counted through the block.
        let mut first = 0;
        let mut layers = program.layers().iter().copied().enumerate().peekable();
        let mut now = Instant::now();
        loop {
            let claim = self.claimed.fetch_add(1, Relaxed);
            while let Some((_, tasks)) = layers.next_if(|&(_, tasks)| claim >= first + tasks) {
                first += tasks;
            }
            let Some(&(layer, tasks)) = layers.peek() else {
                return Ok(busy);
            };
            if self.finished.load(Acquire) < first {
                self.spin_until(|| self.finished.load(Acquire) >= first)?;
                now = Instant::now();
            }
            program.run(Task {
                layer,
                index: claim - first,
            });
            let end = Instant::now();
            busy += end - now;
            now = end;
            let last = self.finished.fetch_add(1, AcqRel) + 1 == first + tasks;
            if last && layer + 1 < program.layers().len() {
                program.layer_done(layer);
            }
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    /// Two tasks. With `meet`, each waits until both have started, so two
    /// workers must be in the block.
    struct Pair {
        meet: bool,
        started: AtomicUsize,
    }

    impl Pair {
        fn new(meet: bool) -> Arc<Self> {
            Arc::new(Self {
                meet,
                started: AtomicUsize::new(0),
            })
        }
    }

    impl Program for Pair {
        fn layers(&self) -> &[usize] {
            &[2]
        }

        fn workers(&self) -> usize {
            2
        }

        fn run(&self, _task: Task) {
            self.started.fetch_add(1, Relaxed);
            let start = Instant::now();
            while self.meet && self.started.load(Relaxed) < 2 {
                assert!(start.elapsed() < Duration::from_secs(5), "no helper came");
                thread::yield_now();
            }
        }
    }

    /// Spec: a block does not wait for a helper that is late. The helper
    /// cannot enter a closed block, nor the next one with the old call, so it
    /// never sees a program that the lead swaps. It joins the next block.
    #[test]
    fn a_late_helper_misses_its_block_and_joins_the_next() {
        let config = PoolConfig {
            workers: NonZeroU16::MIN,
            realtime: None,
        };
        let first = Pair::new(false);
        let mut pool = Pool::start(config, (), Arc::clone(&first)).expect("pool starts");
        // Worker 1 exists for the pool, but its thread does not run yet.
        pool.size = 2;
        pool.run_block();
        assert_eq!(first.started.load(Relaxed), 2, "the lead ran every task");
        assert!(!pool.shared.enter(1), "block 1 is closed");

        let second = Pair::new(true);
        drop(pool.install(Arc::clone(&second)));
        assert_eq!(
            Arc::strong_count(&first),
            1,
            "nothing holds the old program"
        );
        pool.shared.inside.store(2 << ACTIVE_BITS, Release);
        assert!(!pool.shared.enter(1), "the old call does not open block 2");

        let shared = Arc::clone(&pool.shared);
        pool.helpers
            .push(thread::spawn(move || shared.serve(&(), 1)));
        pool.run_block();
        assert_eq!(second.started.load(Relaxed), 2, "both workers ran a task");
    }

    /// A missed block does not move the expected time of the later ones; a
    /// new block period does from its second block on.
    #[test]
    fn the_expected_block_follows_the_period_and_not_one_gap() {
        let period = Duration::from_millis(1);
        let mut now = Instant::now();
        let mut rhythm = Rhythm::default();
        rhythm.beat(now);
        assert_eq!(rhythm.next, None, "one block has no period");
        for gap in [1, 1, 2, 1] {
            now += period * gap;
            rhythm.beat(now);
            assert_eq!(rhythm.next, Some(now + period));
        }
        for _ in 0..2 {
            now += period / 2;
            rhythm.beat(now);
        }
        assert_eq!(rhythm.next, Some(now + period / 2));
    }
}
