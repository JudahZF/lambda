//! Real-time rule: no allocation and no free on any DSP worker in steady
//! state (architecture section 4). The allocator of this test binary aborts
//! the process if a guarded thread calls it.

use std::num::NonZeroU16;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use atomic_refcell::AtomicRefCell;
use lambda_engine::exec::{Pool, PoolConfig, Program, Task, WorkerHooks};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

/// Guards each helper block against allocation.
struct NoAlloc;

impl WorkerHooks for NoAlloc {
    type Guard<'a> = ();

    fn start(&self, _worker: usize) {}

    fn block(&self, block: impl FnOnce()) {
        assert_no_alloc(block);
    }
}

const FRAMES: usize = 64;
const SOURCES: usize = 24;

/// Layer 0 fills sources; layer 1 sums them into one output.
struct Sum {
    workers: usize,
    block: AtomicU64,
    sources: Vec<AtomicRefCell<[f32; FRAMES]>>,
    output: AtomicRefCell<[f32; FRAMES]>,
}

impl Sum {
    fn new(workers: usize) -> Self {
        Self {
            workers,
            block: AtomicU64::new(0),
            sources: (0..SOURCES)
                .map(|_| AtomicRefCell::new([0.0; FRAMES]))
                .collect(),
            output: AtomicRefCell::new([0.0; FRAMES]),
        }
    }
}

impl Program for Sum {
    fn layers(&self) -> &[usize] {
        &[SOURCES, 1]
    }

    fn workers(&self) -> usize {
        self.workers
    }

    fn run(&self, task: Task) {
        let block = self.block.load(Relaxed);
        if task.layer == 0 {
            let value = f32::from(u16::try_from(block % 1000).unwrap_or(0)) * 1e-3;
            self.sources[task.index].borrow_mut().fill(value);
        } else {
            let mut output = self.output.borrow_mut();
            output.fill(0.0);
            for source in &self.sources {
                for (out, x) in output.iter_mut().zip(source.borrow().iter()) {
                    *out += x;
                }
            }
        }
    }
}

#[test]
fn workers_do_not_allocate_in_steady_state() {
    let programs = [Arc::new(Sum::new(4)), Arc::new(Sum::new(2))];
    let config = PoolConfig {
        workers: NonZeroU16::new(4).expect("four workers"),
        realtime: None,
    };
    let mut pool = Pool::start(config, NoAlloc, Arc::clone(&programs[0])).expect("pool starts");
    pool.run_block();

    for block in 1..=1000 {
        // Switch programs, and so the worker count, every 100 blocks.
        let program = &programs[usize::from(block % 200 >= 100)];
        program.block.store(block, Relaxed);
        let old = assert_no_alloc(|| {
            let old = pool.install(Arc::clone(program));
            pool.run_block();
            old
        });
        drop(old);
    }
    assert_eq!(pool.telemetry().read().blocks, 1001);
}
