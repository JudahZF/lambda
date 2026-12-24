//! DSP worker pool: determinism, layer order, the layer-done hook, worker
//! count changes, panics and shutdown (architecture section 5).

use std::collections::HashSet;
use std::num::NonZeroU16;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::{Arc, mpsc};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use atomic_refcell::AtomicRefCell;
use lambda_engine::exec::{Pool, PoolConfig, Priority, Program, StartError, Task, WorkerHooks};

fn config(workers: u16) -> PoolConfig {
    PoolConfig {
        workers: NonZeroU16::new(workers).expect("at least one worker"),
        realtime: None,
    }
}

/// A small deterministic random number from a few keys.
fn hash(keys: &[u64]) -> u64 {
    keys.iter().fold(0x9E37_79B9_7F4A_7C15, |state, &key| {
        let mut x = state ^ key.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 31;
        x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 29)
    })
}

/// Busy-waits, as a task with a cost.
fn spin_for(time: Duration) {
    let start = Instant::now();
    while start.elapsed() < time {
        std::hint::spin_loop();
    }
}

type Buffer = AtomicRefCell<Vec<f32>>;

const FRAMES: usize = 32;
const SOURCES: usize = 40;
const BUSES: usize = 6;

/// A mixer-shaped program. Layer 0 renders sources, layer 1 sums sources
/// into buses, layer 2 sums buses into two groups, layer 3 sums the groups
/// into the output. Each sum has a fixed order, and the values have mixed
/// magnitudes, so another order gives other bits.
struct Mix {
    workers: usize,
    block: AtomicU64,
    sources: Vec<Buffer>,
    buses: Vec<Buffer>,
    groups: Vec<Buffer>,
    output: Buffer,
}

impl Mix {
    fn new(workers: usize) -> Self {
        let buffers = |count| (0..count).map(|_| Buffer::new(vec![0.0; FRAMES])).collect();
        Self {
            workers,
            block: AtomicU64::new(0),
            sources: buffers(SOURCES),
            buses: buffers(BUSES),
            groups: buffers(2),
            output: Buffer::new(vec![0.0; FRAMES]),
        }
    }
}

fn sum_into(out: &Buffer, inputs: impl Iterator<Item = (usize, f32)>, from: &[Buffer]) {
    let mut out = out.borrow_mut();
    out.fill(0.0);
    for (input, gain) in inputs {
        for (sample, &x) in out.iter_mut().zip(from[input].borrow().iter()) {
            *sample += x * gain;
        }
    }
}

impl Program for Mix {
    fn layers(&self) -> &[usize] {
        &[SOURCES, BUSES, 2, 1]
    }

    fn workers(&self) -> usize {
        self.workers
    }

    fn run(&self, task: Task) {
        let block = self.block.load(Relaxed);
        match task.layer {
            0 => {
                let scale = [1e-4, 1.0, 3e3, 0.37][task.index % 4];
                for (frame, sample) in self.sources[task.index].borrow_mut().iter_mut().enumerate()
                {
                    let bits = hash(&[block, task.index as u64, frame as u64]);
                    *sample = f32::from(u16::try_from(bits >> 48).unwrap_or(0)) / 65536.0 * scale
                        - scale / 2.0;
                }
            }
            1 => {
                let order = (0..SOURCES).rev().filter(|i| i % BUSES != task.index);
                sum_into(
                    &self.buses[task.index],
                    order.map(|i| (i, 0.71)),
                    &self.sources,
                );
            }
            2 => {
                let order = (0..BUSES).filter(|b| b % 2 == task.index);
                sum_into(
                    &self.groups[task.index],
                    order.map(|b| (b, 1.3)),
                    &self.buses,
                );
            }
            _ => sum_into(&self.output, [(1, 0.5), (0, 1.0)].into_iter(), &self.groups),
        }
    }
}

fn render(workers: u16, blocks: u64) -> Vec<u32> {
    let program = Arc::new(Mix::new(usize::from(workers)));
    let mut pool = Pool::start(config(workers), (), Arc::clone(&program)).expect("pool starts");
    let mut bits = Vec::new();
    for block in 0..blocks {
        program.block.store(block, Relaxed);
        pool.run_block();
        bits.extend(program.output.borrow().iter().map(|x| x.to_bits()));
    }
    bits
}

/// Spec: the output is bit-identical for any worker count.
#[test]
fn output_is_bit_identical_for_any_worker_count() {
    let one = render(1, 200);
    assert!(one.iter().any(|&x| x != 0), "the program renders signal");
    assert_eq!(one, render(2, 200), "2 workers");
    assert_eq!(one, render(8, 200), "8 workers");
}

/// Writes the block number into its own cell, after it checks that every
/// cell of the layer before has this block's number. Tasks have random
/// costs, so workers reach the barriers in random order.
struct Stamps {
    workers: usize,
    layers: Vec<usize>,
    block: AtomicU64,
    cells: Vec<Vec<AtomicRefCell<u64>>>,
    errors: AtomicUsize,
}

impl Program for Stamps {
    fn layers(&self) -> &[usize] {
        &self.layers
    }

    fn workers(&self) -> usize {
        self.workers
    }

    fn run(&self, task: Task) {
        let block = self.block.load(Relaxed);
        let cost = hash(&[block, task.layer as u64, task.index as u64]) % 40;
        spin_for(Duration::from_micros(cost));
        if let Some(previous) = task.layer.checked_sub(1) {
            let stale = self.cells[previous]
                .iter()
                .filter(|stamp| *stamp.borrow() != block)
                .count();
            self.errors.fetch_add(stale, Relaxed);
        }
        let mut own = self.cells[task.layer][task.index].borrow_mut();
        // A task that runs twice, or not at all, leaves a wrong stamp.
        if *own + 1 != block {
            self.errors.fetch_add(1, Relaxed);
        }
        *own = block;
    }
}

/// Spec: layer k+1 starts only after every task of layer k has finished.
#[test]
fn every_task_sees_all_results_of_the_layer_before() {
    let layers = vec![7, 3, 12, 1, 5, 9];
    let program = Arc::new(Stamps {
        workers: 8,
        cells: layers
            .iter()
            .map(|&tasks| (0..tasks).map(|_| AtomicRefCell::new(0)).collect())
            .collect(),
        layers,
        block: AtomicU64::new(0),
        errors: AtomicUsize::new(0),
    });
    let mut pool = Pool::start(config(8), (), Arc::clone(&program)).expect("pool starts");
    for block in 1..=2000 {
        program.block.store(block, Relaxed);
        pool.run_block();
    }
    assert_eq!(program.errors.load(Relaxed), 0);
    let reading = pool.telemetry().read();
    assert_eq!(reading.blocks, 2000);
    assert!(reading.peak_block >= reading.last_block);
    assert!(
        reading.busy.iter().all(|&busy| busy > Duration::ZERO),
        "every worker ran tasks: {reading:?}"
    );
}

/// Counts finished tasks per layer and checks each layer-done call.
struct LayerHook {
    layers: Vec<usize>,
    /// Tasks finished in each layer, this block.
    finished: Vec<AtomicUsize>,
    /// Layer-done calls per layer, all blocks.
    calls: Vec<AtomicUsize>,
    errors: AtomicUsize,
}

impl Program for LayerHook {
    fn layers(&self) -> &[usize] {
        &self.layers
    }

    fn workers(&self) -> usize {
        8
    }

    fn run(&self, task: Task) {
        spin_for(Duration::from_micros(
            u64::try_from(task.index % 3).unwrap_or(0),
        ));
        self.finished[task.layer].fetch_add(1, Relaxed);
    }

    fn layer_done(&self, layer: usize) {
        // Every task of this layer has finished; none of a later layer can
        // have been claimed by this thread yet.
        if self.finished[layer].swap(0, Relaxed) != self.layers[layer] {
            self.errors.fetch_add(1, Relaxed);
        }
        self.calls[layer].fetch_add(1, Relaxed);
    }
}

/// Spec: after each layer, the thread that completes it runs the hook once
/// (the worker of its last task, or the lead after the last layer), when every
/// task of the layer has finished.
#[test]
fn the_layer_hook_runs_once_per_layer_after_its_tasks() {
    let layers = vec![9, 1, 16, 4];
    let program = Arc::new(LayerHook {
        finished: layers.iter().map(|_| AtomicUsize::new(0)).collect(),
        calls: layers.iter().map(|_| AtomicUsize::new(0)).collect(),
        layers,
        errors: AtomicUsize::new(0),
    });
    let mut pool = Pool::start(config(8), (), Arc::clone(&program)).expect("pool starts");
    for block in 1..=500 {
        pool.run_block();
        // The last layer's hook ran on the lead before `run_block` returned.
        assert_eq!(program.calls[3].load(Relaxed), block);
    }
    assert_eq!(program.errors.load(Relaxed), 0);
    assert!(program.calls.iter().all(|calls| calls.load(Relaxed) == 500));
}

/// Records which thread ran each task, and how often.
struct Census {
    workers: usize,
    ran_on: Vec<AtomicRefCell<Option<ThreadId>>>,
    runs: AtomicUsize,
}

impl Census {
    fn new(workers: usize) -> Self {
        Self {
            workers,
            ran_on: (0..32).map(|_| AtomicRefCell::new(None)).collect(),
            runs: AtomicUsize::new(0),
        }
    }

    fn threads(&self) -> HashSet<ThreadId> {
        self.ran_on
            .iter()
            .filter_map(|cell| *cell.borrow())
            .collect()
    }
}

impl Program for Census {
    fn layers(&self) -> &[usize] {
        &[16, 16]
    }

    fn workers(&self) -> usize {
        self.workers
    }

    fn run(&self, task: Task) {
        spin_for(Duration::from_micros(20));
        *self.ran_on[task.layer * 16 + task.index].borrow_mut() = Some(thread::current().id());
        self.runs.fetch_add(1, Relaxed);
    }
}

/// Spec: each program states its worker count; the others stay asleep.
/// Installing a program gives the old one back.
#[test]
fn worker_count_can_change_between_blocks() {
    let mut current = Arc::new(Census::new(1));
    let mut pool = Pool::start(config(6), (), Arc::clone(&current)).expect("pool starts");
    let lead = thread::current().id();
    for workers in [1, 6, 3, 1, 2, 6, 4, 1, 5] {
        let next = Arc::new(Census::new(workers));
        let old = pool.install(Arc::clone(&next));
        assert!(
            Arc::ptr_eq(&old, &current),
            "install gives back the old program"
        );
        current = next;
        pool.run_block();

        assert_eq!(current.runs.load(Relaxed), 32, "every task ran once");
        let threads = current.threads();
        assert!(threads.len() <= workers, "{workers} workers, {threads:?}");
        if workers == 1 {
            assert_eq!(threads, HashSet::from([lead]), "one worker is the lead");
        }
    }
}

/// Lead tasks wait until a helper starts its task; helper tasks panic.
struct HelperPanics {
    lead: ThreadId,
    helper_started: AtomicBool,
}

impl Program for HelperPanics {
    fn layers(&self) -> &[usize] {
        &[2]
    }

    fn workers(&self) -> usize {
        2
    }

    fn run(&self, _task: Task) {
        if thread::current().id() == self.lead {
            let start = Instant::now();
            while !self.helper_started.load(Relaxed) && start.elapsed() < Duration::from_secs(5) {
                std::hint::spin_loop();
            }
        } else {
            self.helper_started.store(true, Relaxed);
            panic!("a borrow conflict on a helper");
        }
    }
}

/// Real-time rule: a borrow conflict panics. A panic on a helper must reach
/// the lead, not leave it waiting forever.
#[test]
#[should_panic(expected = "a DSP worker panicked")]
fn a_helper_panic_reaches_the_lead() {
    let program = Arc::new(HelperPanics {
        lead: thread::current().id(),
        helper_started: AtomicBool::new(false),
    });
    let mut pool = Pool::start(config(2), (), program).expect("pool starts");
    pool.run_block();
}

/// Omits the required block closure, and says that a helper came.
struct SkipsBlock(Arc<AtomicBool>);

impl WorkerHooks for SkipsBlock {
    type Guard<'a> = ();

    fn start(&self, _worker: usize) {}

    fn block(&self, _block: impl FnOnce()) {
        self.0.store(true, Relaxed);
    }
}

/// One task, which waits until a helper is in the block.
struct WaitsForHelper(Arc<AtomicBool>);

impl Program for WaitsForHelper {
    fn layers(&self) -> &[usize] {
        &[1]
    }

    fn workers(&self) -> usize {
        2
    }

    fn run(&self, _task: Task) {
        while !self.0.load(Relaxed) {
            thread::yield_now();
        }
    }
}

/// Regression: an omitted block closure must break the pool, not hang the
/// lead at the end of the block. Later block calls must also panic.
#[test]
fn an_omitted_block_closure_breaks_the_pool() {
    let (done_tx, done_rx) = mpsc::sync_channel(1);
    let runner = thread::spawn(move || {
        let came = Arc::new(AtomicBool::new(false));
        let program = Arc::new(WaitsForHelper(Arc::clone(&came)));
        let mut pool = Pool::start(config(2), SkipsBlock(came), program).expect("pool starts");
        for _ in 0..2 {
            let payload = panic::catch_unwind(AssertUnwindSafe(|| pool.run_block()))
                .expect_err("a broken pool must panic");
            assert_eq!(
                payload.downcast_ref::<&str>(),
                Some(&"a DSP worker panicked")
            );
        }
        drop(pool);
        done_tx.send(()).expect("the test waits for completion");
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("an omitted block closure must not hang the lead");
    runner.join().expect("the block caller did not panic");
}

/// Counts helper starts and stops.
struct Lifecycle {
    started: Arc<AtomicUsize>,
    stopped: Arc<AtomicUsize>,
}

/// Counts a stop when the helper thread drops it.
struct StopGuard(Arc<AtomicUsize>);

impl Drop for StopGuard {
    fn drop(&mut self) {
        self.0.fetch_add(1, Relaxed);
    }
}

impl WorkerHooks for Lifecycle {
    type Guard<'a> = StopGuard;

    fn start(&self, _worker: usize) -> StopGuard {
        self.started.fetch_add(1, Relaxed);
        StopGuard(Arc::clone(&self.stopped))
    }
}

/// Starts worker 1, then panics when worker 2 starts.
struct StartPanics(Arc<AtomicUsize>);

impl WorkerHooks for StartPanics {
    type Guard<'a> = StopGuard;

    fn start(&self, worker: usize) -> StopGuard {
        assert_ne!(worker, 2, "a start hook panicked");
        StopGuard(Arc::clone(&self.0))
    }
}

/// Regression: a start hook panic returns an error and joins the helpers
/// that started before it.
#[test]
fn a_start_hook_panic_joins_started_helpers() {
    let stopped = Arc::new(AtomicUsize::new(0));
    let hooks = StartPanics(Arc::clone(&stopped));
    let (result_tx, result_rx) = mpsc::sync_channel(1);
    let starter = thread::spawn(move || {
        let result = Pool::start(config(4), hooks, Arc::new(Census::new(4)));
        result_tx
            .send(result)
            .expect("the test waits for the result");
    });
    let result = result_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("a failed start must not wait forever");
    starter.join().expect("the start caller did not panic");
    assert!(matches!(result, Err(StartError::Stopped { worker: 2 })));
    assert_eq!(stopped.load(Relaxed), 1, "worker 1's guard was dropped");
}

/// Spec: shutdown stops and joins every helper, also helpers that a
/// program left asleep.
#[test]
fn shutdown_joins_every_helper() {
    let started = Arc::new(AtomicUsize::new(0));
    let stopped = Arc::new(AtomicUsize::new(0));
    let hooks = Lifecycle {
        started: Arc::clone(&started),
        stopped: Arc::clone(&stopped),
    };
    let mut pool = Pool::start(config(5), hooks, Arc::new(Census::new(3))).expect("pool starts");
    assert_eq!(started.load(Relaxed), 4, "start waits for every helper");
    assert_eq!(pool.priorities(), [const { Priority::Normal }; 4]);
    for _ in 0..10 {
        pool.run_block();
    }
    drop(pool);
    assert_eq!(stopped.load(Relaxed), 4);
}
