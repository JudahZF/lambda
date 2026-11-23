//! Plug-in racks with Superposition's real workers on macOS and Linux, with
//! no audio device (product plan section 04; architecture sections 5.1 and
//! 8.9).
//!
//! The offline engine runs the real plug-in supervisor and lane. The test
//! is the clock: it renders one block per block period, in real time, so a
//! worker has a whole period for each block as with a device. Outputs are
//! exact frames, so the latency check is exact. No audio server or device
//! is used (not Core Audio, not JACK).
//!
//! The tests need the `plugins` dev shell, which sets:
//!
//! - `LAMBDA_PLUGIN_HELPERS`: Superposition's native worker and scanner;
//! - `LAMBDA_TEST_VST3`: a folder with only the test plug-ins (native
//!   `LambdaTestFx.vst3` and `ZamComp.vst3`).
//!
//! The supervisor scans only `LAMBDA_TEST_VST3`
//! (`SupervisorConfig::folders`): the standard folders hold the user's own
//! plug-ins. Each test checks that the catalogue holds only that folder's
//! bundles. On Linux the workers are not pinned to plug-in cores.
#![cfg(any(target_os = "macos", target_os = "linux"))]

#[allow(dead_code, reason = "this test starts no private jackd")]
mod support;

use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use lambda_engine::FxKinds;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels};
use lambda_engine::rack::{Qualification, RackConfig, RackHost, RackRules};
use lambda_host::plugins::check::rack_show;
use lambda_host::plugins::{PluginHost, SupervisorConfig};
use lambda_model::{
    Edit, FxId, FxInstance, ParamRef, ParamSet, ParamValue, PluginParamId, PluginPlatform,
    PluginRef, PluginState, SampleRate, Width,
};
use lambda_protocol::{PluginRequest, RackReport, RackState, Request, Response, Transaction};
use support::{DataRoot, wait_long};

/// Racks are qualified up to 256 frames; 128 frames gives a paced test
/// thread at normal priority room for its own wake-up.
const BLOCK: u16 = 128;
const FRAMES: usize = BLOCK as usize;
/// One block for the engine and one for the rack.
const LATENCY: usize = 2 * FRAMES;
/// Long enough for a scan, a worker start or a replacement.
const EVENT: Duration = Duration::from_secs(30);

/// The DC inputs: the rack channel and the channel without a rack.
const RACK_IN: f32 = 0.5;
const PLAIN_IN: f32 = 0.125;
/// Gain values of the test plug-in, normalized (its range is 0 to 2).
const HALF: f32 = 0.25;
const UNITY: f32 = 0.5;

fn var(name: &str) -> PathBuf {
    std::env::var_os(name)
        .unwrap_or_else(|| panic!("{name} is not set: run in `nix develop .#plugins`"))
        .into()
}

/// The plug-in of the catalogue with `name` on `platform`.
fn find(catalog: &[PluginRef], name: &str, platform: PluginPlatform) -> PluginRef {
    catalog
        .iter()
        .find(|plugin| plugin.name == name && plugin.platform == platform)
        .unwrap_or_else(|| panic!("{name} ({platform:?}) is not in the catalogue: {catalog:?}"))
        .clone()
}

/// One rig at a time. A rig is paced in real time by its test thread at
/// normal priority, and its workers must answer inside one block period;
/// rigs that run side by side take the CPU from each other, and a worker's
/// first block then misses.
static ONE_RIG: Mutex<()> = Mutex::new(());

/// The engine, its plug-in supervisor and the pace of its blocks. Fields
/// drop in order: the engine closes its lanes, then the supervisor stops
/// every worker, then the data directory goes, then the next rig may start.
struct Rig {
    offline: Offline,
    host: PluginHost,
    fx: FxId,
    /// A second Lambda Test FX after `fx` in the same rack, if asked for.
    neighbour: Option<FxId>,
    params: [PluginParamId; 3],
    /// When the next block is due.
    next: Instant,
    /// The test thread's real-time time constraint, as a device callback has.
    _policy: sp_shared_memory_os::AudioThreadPolicy,
    _data: DataRoot,
    _one: MutexGuard<'static, ()>,
}

/// Starts the supervisor on the test folder and an engine with one rack:
/// channel A (input 1) through Lambda Test FX to output 1, and channel B
/// (input 2) without a rack to output 2. The plug-in has `state` and no
/// values. With `neighbour`, a second Lambda Test FX with no state and no
/// values follows it in the rack. Returns when the rack plays.
fn start(state: PluginState, neighbour: bool) -> Rig {
    let one = ONE_RIG.lock().unwrap_or_else(PoisonError::into_inner);
    let data = DataRoot::new();
    let dir = data.0.join("plugins");
    std::fs::create_dir_all(&dir).unwrap();
    let folder = var("LAMBDA_TEST_VST3");
    let host = PluginHost::start(SupervisorConfig {
        helpers: var("LAMBDA_PLUGIN_HELPERS"),
        folders: Some(vec![folder.clone()]),
        dir: dir.clone(),
        #[cfg(target_os = "linux")]
        cores: Vec::new(),
        #[cfg(target_os = "linux")]
        vm: None,
        window_cap: None,
    })
    .unwrap();
    let mut handle = host.handle();
    wait_long("the plug-in scan", EVENT, || handle.scanned().then_some(()));
    assert_scanned_only(&dir.join("catalog.json"), &folder);

    let plugin = find(&handle.catalog(), "Lambda Test FX", PluginPlatform::Native);
    let params = handle
        .params(FxId::generate(), &plugin)
        .expect("the scan lists its parameters");
    let params = ["Gain", "Crash", "Hang"].map(|name| {
        (params.iter())
            .find(|param| param.name == name && !param.read_only)
            .unwrap_or_else(|| panic!("no {name} in {params:?}"))
            .id
    });
    let (mut show, fx) = rack_show(plugin.clone(), SampleRate::Hz48000);
    let neighbour = neighbour.then(|| {
        let second = FxInstance::plugin(FxId::generate(), Width::Mono, plugin);
        let id = second.id;
        show.channels[0].inserts[1] = Some(id);
        show.fx.push(second);
        id
    });
    if let Some(data) = (show.fx.iter_mut())
        .find(|instance| instance.id == fx)
        .and_then(|instance| instance.plugin.as_deref_mut())
    {
        data.state = state;
    }
    let rules = RackRules {
        qualified: vec![Qualification {
            platform: PluginPlatform::Native,
            block: BlockFrames::new(BLOCK).unwrap(),
            floor: Duration::ZERO,
        }],
        mixed: Vec::new(),
        vm: Vec::new(),
        max_workers: 16,
        worker_cores: true,
        costs: Vec::new(),
        versions: None,
    };
    let offline = Offline::with_racks(
        show,
        OfflineConfig {
            block: BlockFrames::new(BLOCK).unwrap(),
            io: IoChannels {
                inputs: 2,
                outputs: 2,
            },
            workers: NonZeroU16::MIN,
            fx: FxKinds::default(),
        },
        Some(RackConfig {
            host: Box::new(host.handle()),
            rules,
            editors: None,
        }),
    )
    .expect("the rack show is admitted");
    assert_eq!(offline.control().latency(), u32::try_from(LATENCY).unwrap());
    // A device callback has this policy, and so does the thread that wakes
    // the workers. A waker at normal priority wakes a new worker late
    // (5 to 10 ms on Apple Silicon), and its first block misses. On Linux
    // it is `SCHED_FIFO` if the limits permit it, else normal priority.
    let mut policy = sp_shared_memory_os::AudioThreadPolicy::new().unwrap();
    policy.enter(u32::from(BLOCK), 48_000).unwrap();
    let mut rig = Rig {
        offline,
        host,
        fx,
        neighbour,
        params,
        next: Instant::now(),
        _policy: policy,
        _data: data,
        _one: one,
    };
    rig.until("the rack plays", |_, report| {
        report.state == RackState::Running
    });
    let report = rig.report();
    assert_eq!((report.misses, report.replacements), (0, 0), "{report:?}");
    rig
}

/// Spec (safety): the scan visited only the `.vst3` bundles of `folder`.
/// The catalogue keeps every bundle that a scan visited, also a failed one.
fn assert_scanned_only(catalog: &std::path::Path, folder: &std::path::Path) {
    let mut expected: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "vst3")
        })
        .map(|path| std::fs::canonicalize(path).unwrap())
        .collect();
    expected.sort();
    let catalog = sp_supervisor::PluginCatalog::open(catalog).unwrap();
    let mut scanned: Vec<PathBuf> = catalog.entries().map(|scan| scan.bundle.clone()).collect();
    scanned.sort();
    assert!(
        !expected.is_empty(),
        "no test plug-ins in {}",
        folder.display()
    );
    assert_eq!(scanned, expected, "the scan visited other bundles");
    assert!(
        catalog
            .entries()
            .all(sp_supervisor::CachedScan::is_supported),
        "a test plug-in did not load: {:?}",
        catalog.entries().collect::<Vec<_>>()
    );
}

impl Rig {
    /// Renders one block when it is due. A late test thread does not catch
    /// up with a burst: an early read would be a miss that a device never
    /// makes.
    fn block(&mut self, inputs: [&[f32]; 2]) -> [Vec<f32>; 2] {
        let period = Duration::from_secs_f64(f64::from(BLOCK) / 48_000.0);
        let now = Instant::now();
        if now < self.next {
            thread::sleep(self.next - now);
        } else if now > self.next + period {
            self.next = now;
        }
        self.next += period;
        let mut outputs = [vec![0.0; FRAMES], vec![0.0; FRAMES]];
        let [a, b] = &mut outputs;
        self.offline
            .render_block(&inputs, &mut [a.as_mut_slice(), b.as_mut_slice()]);
        outputs
    }

    /// Renders DC blocks until `done` holds for a rack output block and the
    /// rack report. The output without a rack stays exact all the while.
    /// Returns the rack states that the report showed on the way.
    fn until(
        &mut self,
        what: &str,
        mut done: impl FnMut(&[f32], &RackReport) -> bool,
    ) -> Vec<RackState> {
        let (rack, plain) = ([RACK_IN; FRAMES], [PLAIN_IN; FRAMES]);
        let deadline = Instant::now() + EVENT;
        let mut states = Vec::new();
        for block in 0_u64.. {
            let [out, other] = self.block([&rack, &plain]);
            let report = self.report();
            if states.last() != Some(&report.state) {
                states.push(report.state);
            }
            // The first blocks hold the engine's start latency.
            if block > 4 {
                assert!(
                    other.iter().all(|s| s.to_bits() == PLAIN_IN.to_bits()),
                    "the output without a rack changed: {other:?}"
                );
            }
            if done(&out, &report) {
                return states;
            }
            assert!(
                Instant::now() < deadline,
                "{what}: the rack output is {:?}; {report:?}; notes {:?}",
                &out[..4],
                self.host.handle().notes(0)
            );
        }
        unreachable!()
    }

    /// Renders until the rack output is `value` for a whole block.
    fn until_level(&mut self, what: &str, value: f32) -> Vec<RackState> {
        self.until(what, |out, _| {
            out.iter().all(|s| s.to_bits() == value.to_bits())
        })
    }

    /// Renders from the fallback (the dry level) until a new worker plays
    /// `wet` for a whole block. On the way the output only fades down from
    /// the dry level to `wet`, with no step. The test plug-in at its default
    /// gain (unity) is as loud as the dry signal, so a new worker that
    /// played its defaults first would show as a step down from the dry
    /// level after the fade.
    fn recover(&mut self, what: &str, wet: f32) {
        let mut last = RACK_IN;
        self.until(what, |out, _| {
            for &sample in out {
                assert!(
                    (wet..=last).contains(&sample) && last - sample < (RACK_IN - wet) / 2.0,
                    "{what}: the output went from {last} to {sample}: {out:?}"
                );
                last = sample;
            }
            out.iter().all(|s| s.to_bits() == wet.to_bits())
        });
    }

    fn report(&self) -> RackReport {
        self.offline.control().racks().remove(0)
    }

    /// The plug-in's state, saved from its worker into the show.
    fn save(&mut self) -> PluginState {
        match (self.offline).request(Request::Plugin(PluginRequest::State(self.fx))) {
            Response::PluginState(state) => state,
            other => panic!("no state: {other:?}"),
        }
    }

    /// The show's state of the plug-in with its bytes, as a show file
    /// holds it: a response names a state by reference only, and another
    /// engine does not have those bytes.
    fn stored_state(&self) -> PluginState {
        let document = self.offline.control().document();
        let instance = document.fx(self.fx).expect("the show has the plug-in");
        let data = instance.plugin.as_deref().expect("a plug-in instance");
        assert!(data.state.bytes().is_some(), "the document holds the bytes");
        data.state.clone()
    }

    /// Sets parameter `param` (Gain, Crash, Hang) of plug-in `fx`.
    fn set(&mut self, fx: FxId, param: usize, value: f32) {
        let response = self.offline.request(Request::Set(vec![ParamSet {
            target: ParamRef::Plugin(fx, self.params[param]),
            value: ParamValue::Number(value),
            ramp: None,
        }]));
        assert!(matches!(response, Response::Committed(_)), "{response:?}");
    }
}

/// Spec (P2 on macOS): a native rack plays through the plug-in at its
/// declared latency (one block plus its reserve), measured in frames with
/// an impulse. A value reaches the worker; a state saved from the worker
/// restores the plug-in when it goes back.
#[test]
#[ignore = "requires the plug-in helpers and the test plug-ins (nix develop .#plugins)"]
fn a_native_rack_plays_the_plugin_at_its_declared_latency_with_its_value_and_state() {
    let mut rig = start(PluginState::default(), false);
    // Half gain tells the wet path from the dry fallback.
    rig.set(rig.fx, 0, HALF);
    rig.until_level("half gain", RACK_IN * 0.5);

    // An impulse on both channels, at frame 5 of a block, after the DC has
    // left the engine.
    let silence = [0.0; FRAMES];
    for _ in 0..=LATENCY / FRAMES {
        rig.block([&silence, &silence]);
    }
    let mut impulse = [0.0; FRAMES];
    impulse[5] = RACK_IN;
    let mut outputs = [Vec::new(), Vec::new()];
    for block in 0..LATENCY / FRAMES + 8 {
        let input: &[f32] = if block == 4 { &impulse } else { &silence };
        let [a, b] = rig.block([input, input]);
        outputs[0].extend(a);
        outputs[1].extend(b);
    }
    let arrival = |samples: &[f32]| {
        (samples.iter().enumerate())
            .filter(|(_, sample)| **sample != 0.0)
            .map(|(frame, sample)| (frame, *sample))
            .collect::<Vec<_>>()
    };
    let sent = 4 * FRAMES + 5;
    assert_eq!(
        arrival(&outputs[0]),
        [(sent + LATENCY, RACK_IN * 0.5)],
        "the wet path at the declared latency"
    );
    assert_eq!(arrival(&outputs[1]), [(sent + LATENCY, RACK_IN)]);

    // The worker's state comes back and restores the plug-in. A state
    // request also stores the state in the show, so the second request
    // makes the first state a change.
    rig.set(rig.fx, 0, UNITY);
    rig.until_level("unity gain", RACK_IN);
    let saved = rig.save();
    rig.set(rig.fx, 0, HALF);
    rig.until_level("half gain again", RACK_IN * 0.5);
    assert_ne!(rig.save(), saved, "the state holds the gain");
    let revision = rig.offline.control().revision();
    let response = rig.offline.request(Request::Transaction(Transaction {
        base: revision,
        edits: vec![Edit::SetPluginState {
            fx: rig.fx,
            state: saved,
        }],
    }));
    assert!(matches!(response, Response::Accepted(_)), "{response:?}");
    rig.until_level("the saved state at unity gain", RACK_IN);
    let report = rig.report();
    assert_eq!(
        (
            report.state,
            report.misses,
            report.faults,
            report.replacements
        ),
        (RackState::Running, 0, 0, 0),
        "{report:?}"
    );
}

/// Spec (product plan section 04, failure; architecture 8.9, values and
/// states): a crash and a hang of the test plug-in each send the rack to
/// its fallback at once, the dry signal; the report counts the fault; the
/// supervisor replaces the worker, and wet audio from the new worker
/// returns at the show's half gain with no second write of the value. The
/// output without a rack stays exact throughout.
///
/// The show keeps Crash and Hang at 1, so each new worker gets them before
/// its first block. The test plug-in ignores them there (it acts only on a
/// change after its first block), so one new worker per fault is enough.
/// The new worker's own values prove it: the plug-in reports Crash (and
/// after the hang also Hang) on in a read newer than the fallback, so the
/// replacement restored them and the plug-in kept playing with them; a
/// replacement that restored Gain only would report 0.
#[test]
#[ignore = "requires the plug-in helpers and the test plug-ins (nix develop .#plugins)"]
fn a_crash_and_a_hang_fall_back_to_the_dry_signal_and_the_new_worker_plays_the_show_values() {
    let mut rig = start(PluginState::default(), false);
    let wet = RACK_IN * 0.5;
    rig.set(rig.fx, 0, HALF);
    rig.until_level("half gain", wet);
    let mut handle = rig.host.handle();
    for (round, param) in [(1, 1), (2, 2)] {
        let before = rig.report();
        rig.set(rig.fx, param, 1.0);
        let states = rig.until_level("the dry fallback", RACK_IN);
        assert!(
            states
                .iter()
                .any(|state| matches!(state, RackState::Fallback(_))),
            "{states:?}"
        );
        // Reads newer than this mark come from the new worker.
        let (_, since) = handle.live(rig.fx, 0).expect("the plug-in has a live view");
        rig.recover("half gain from the new worker", wet);
        let restored = rig.params[1..=param].to_vec();
        let fx = rig.fx;
        let mut seen = Vec::new();
        rig.until("the new worker's Crash and Hang values", |_, _| {
            let (live, _) = handle.live(fx, since).expect("the plug-in has a live view");
            seen.extend(live.texts.iter().map(|text| (text.id, text.value)));
            restored.iter().all(|id| {
                seen.iter()
                    .any(|&(read, value)| read == *id && value >= 0.5)
            })
        });
        let report = rig.report();
        assert_eq!(
            (report.state, report.replacements),
            (RackState::Running, round),
            "{report:?}"
        );
        assert!(
            report.misses + report.faults > before.misses + before.faults,
            "the fault is not counted: {report:?}"
        );
        assert!(report.fallbacks > before.fallbacks, "{report:?}");
    }
}

/// Spec (architecture 8.9, values and states): a new worker restores the
/// plug-in's state. The show holds a state saved at half gain and no gain
/// value, so only the state sets the gain. The first worker and the worker
/// that replaces it after a crash both play at half gain.
#[test]
#[ignore = "requires the plug-in helpers and the test plug-ins (nix develop .#plugins)"]
fn a_new_worker_restores_the_saved_state() {
    let wet = RACK_IN * 0.5;
    let saved = {
        let mut rig = start(PluginState::default(), false);
        rig.set(rig.fx, 0, HALF);
        rig.until_level("half gain", wet);
        rig.save();
        rig.stored_state()
    };
    let mut rig = start(saved, false);
    rig.until_level("the saved state at half gain", wet);
    rig.set(rig.fx, 1, 1.0);
    rig.until_level("the dry fallback", RACK_IN);
    rig.recover("the saved state from the new worker", wet);
    let report = rig.report();
    assert_eq!(
        (report.state, report.replacements),
        (RackState::Running, 1),
        "{report:?}"
    );
}

/// Spec (architecture 5.1 and 8.9, "Slots that are off"; the faults and
/// console features plan, item A2): in a rack of two test plug-ins, a
/// disable of the first turns its slot off in the running worker. The rack
/// stays (no miss, fault, fallback or replacement), the latency does not
/// move, and the second plug-in's output continues with no dry block: on
/// the way the output never reaches the dry level. A gain set while the
/// first plug-in is disabled is not heard; after the enable the plug-in
/// plays it (the supervisor writes it after the activation).
#[test]
#[ignore = "requires the plug-in helpers and the test plug-ins (nix develop .#plugins)"]
fn a_disable_keeps_the_rack_and_the_enable_plays_the_value_set_meanwhile() {
    let mut rig = start(PluginState::default(), true);
    let (first, second) = (rig.fx, rig.neighbour.expect("two plug-ins"));
    rig.set(first, 0, HALF);
    rig.set(second, 0, HALF);
    rig.until_level("both at half gain", RACK_IN * 0.25);
    assert_eq!(rig.report().fx, [first, second]);

    let disabled = |rig: &mut Rig, disabled: bool| {
        let response = rig.offline.request(Request::Transaction(Transaction {
            base: rig.offline.control().revision(),
            edits: vec![Edit::SetFxDisabled {
                fx: first,
                disabled,
            }],
        }));
        let Response::Accepted(accepted) = response else {
            panic!("{response:?}");
        };
        assert_eq!(accepted.latency, u32::try_from(LATENCY).unwrap());
    };
    // Below the dry level all the way: no block of the dry fallback.
    let below = |rig: &mut Rig, what: &str, level: f32| {
        rig.until(what, |out, _| {
            assert!(out.iter().all(|s| *s <= level), "{what}: {out:?}");
            out.iter().all(|s| s.to_bits() == level.to_bits())
        });
    };
    disabled(&mut rig, true);
    below(&mut rig, "the second plug-in alone", RACK_IN * 0.5);
    rig.set(first, 0, 0.75);
    for _ in 0..20 {
        let [out, _] = rig.block([&[RACK_IN; FRAMES], &[PLAIN_IN; FRAMES]]);
        assert!(
            out.iter().all(|s| *s == RACK_IN * 0.5),
            "the value of a disabled plug-in is not heard"
        );
    }
    disabled(&mut rig, false);
    below(
        &mut rig,
        "the value set while disabled",
        RACK_IN * 1.5 * 0.5,
    );

    let report = rig.report();
    assert_eq!(report.fx, [first, second], "the same rack");
    assert_eq!(
        (
            report.state,
            report.misses,
            report.faults,
            report.fallbacks,
            report.replacements
        ),
        (RackState::Running, 0, 0, 0, 0),
        "{report:?}"
    );
}
