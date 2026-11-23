//! Real-time rule for racks (architecture section 4): the I/O side, the
//! lead and every pool helper run under `assert_no_alloc` while a rack
//! plays, crashes, hangs, gets new workers and reports a latency change.
//! An allocation or a free there aborts the test binary.

use std::num::NonZeroU16;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use lambda_dsp::{SampleRate, Width};
use lambda_engine::cost::{BudgetPercent, CostModel, Policy, WorkerChoice};
use lambda_engine::exec::WorkerHooks;
use lambda_engine::plan::{BlockFrames, IoChannels, PlanConfig};
use lambda_engine::rack::fake::{FakeRacks, fake_catalog};
use lambda_engine::rack::{Qualification, RackConfig, RackRules};
use lambda_engine::runtime::Step;
use lambda_engine::{EngineConfig, start};
use lambda_model::{
    Channel, ChannelId, ClockSource, DirectTap, FxId, FxInstance, InputPatch, IoChannel,
    OutputPatch, OutputSource, Show, ShowId, SourceSide,
};
use lambda_protocol::{EngineId, RackState};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const BLOCK: u16 = 64;
const FRAMES: usize = BLOCK as usize;

static HELPER_BLOCKS: AtomicU64 = AtomicU64::new(0);

/// Guards each helper block against allocation.
struct NoAlloc;

impl WorkerHooks for NoAlloc {
    type Guard<'a> = ();

    fn start(&self, _worker: usize) {}

    fn block(&self, block: impl FnOnce()) {
        HELPER_BLOCKS.fetch_add(1, Relaxed);
        assert_no_alloc(block);
    }
}

/// Nine mono channels (two layer-0 tasks), each with one native plug-in,
/// to direct outputs.
fn show() -> (Show, Vec<FxId>) {
    let mut show = Show::new(
        ShowId::generate(),
        "Rack RT",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let mut ids = Vec::new();
    for index in 0..9_u16 {
        let mut channel = Channel::new(ChannelId::generate(), "P", Width::Mono);
        let mut fx = FxInstance::plugin(FxId::generate(), Width::Mono, fake_catalog()[0].clone());
        fx.plugin.as_mut().unwrap().reserve = 16;
        channel.inserts[1] = Some(fx.id);
        ids.push(fx.id);
        show.fx.push(fx);
        show.patch.inputs.push(InputPatch {
            channel: channel.id,
            side: SourceSide::A,
            input: IoChannel(index % 2),
        });
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Direct {
                channel: channel.id,
                tap: DirectTap::PreFader,
            },
            output: IoChannel(index),
            group: None,
        });
        show.channels.push(channel);
    }
    (show, ids)
}

#[test]
fn racks_play_fail_and_recover_without_allocation_on_the_real_time_side() {
    let block = BlockFrames::new(BLOCK).unwrap();
    let plan = PlanConfig {
        rate: SampleRate::Hz48000,
        block,
        io: IoChannels {
            inputs: 2,
            outputs: 9,
        },
    };
    let fake = FakeRacks::new();
    let (show, ids) = show();
    let config = EngineConfig {
        engine: EngineId(show.id.0),
        plan,
        fx: lambda_engine::FxKinds::default(),
        aes67: false,
        policy: Policy {
            pool: NonZeroU16::new(2).unwrap(),
            workers: WorkerChoice::All,
            budget: BudgetPercent::DEFAULT,
        },
        realtime: None,
        costs: CostModel::free(plan.rate, plan.block),
        backends: Vec::new(),
        store: None,
        history: 16,
        racks: Some(RackConfig {
            host: Box::new(fake.clone()),
            rules: RackRules {
                qualified: vec![Qualification {
                    platform: fake_catalog()[0].platform,
                    block,
                    floor: Duration::ZERO,
                }],
                mixed: Vec::new(),
                vm: Vec::new(),
                max_workers: 9,
                worker_cores: true,
                costs: Vec::new(),
                versions: None,
            },
            editors: None,
        }),
    };
    let mut engine = start(config, show, NoAlloc).expect("the engine starts");
    let input = [vec![0.5_f32; FRAMES], vec![-0.25_f32; FRAMES]];
    let mut outputs = vec![vec![0.0_f32; FRAMES]; 9];
    let mut out = Vec::new();
    let now = Instant::now();
    let mut run = |engine: &mut lambda_engine::Engine, blocks: usize| {
        for _ in 0..blocks {
            let ins = [input[0].as_slice(), input[1].as_slice()];
            let mut outs: Vec<&mut [f32]> = outputs.iter_mut().map(Vec::as_mut_slice).collect();
            assert_no_alloc(|| engine.io.process_planar(&ins, &mut outs));
            let step = assert_no_alloc(|| engine.lead.step());
            assert_eq!(step, Step::Ran);
            engine.control.tick(now, &mut out);
            out.clear();
        }
    };
    let rack = |n: usize| fake.rack(ids[n]).expect("an open rack");

    run(&mut engine, 20);
    rack(0).crash();
    rack(4).hang();
    rack(8).set_latency(40);
    run(&mut engine, 6);
    let reports = engine.control.racks();
    assert!(matches!(reports[0].state, RackState::Fallback(_)));
    assert!(matches!(reports[4].state, RackState::Fallback(_)));
    assert!(matches!(reports[8].state, RackState::Fallback(_)));
    rack(0).replace();
    rack(4).replace();
    rack(8).set_latency(8);
    run(&mut engine, 10);
    let reports = engine.control.racks();
    assert!(
        reports
            .iter()
            .all(|report| report.state == RackState::Running)
    );
    assert_eq!(reports[0].replacements + reports[4].replacements, 2);
    assert!(
        HELPER_BLOCKS.load(Relaxed) > 0,
        "the helper ran guarded blocks"
    );
    engine.control.shutdown();
}
