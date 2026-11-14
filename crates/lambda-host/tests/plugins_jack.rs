//! Plug-in racks in the real host: Superposition's workers, native and
//! Windows under Wine, on a private JACK server (see `support`; product plan
//! section 04, phase P2).
//!
//! The JACK tests need the `plugins` dev shell, which sets:
//!
//! - `LAMBDA_PLUGIN_HELPERS`: Superposition's worker, scanner and Wine bridge;
//! - `LAMBDA_TEST_VST3`: native `ZamComp.vst3` and `LambdaTestFx.vst3`;
//! - `LAMBDA_TEST_WINDOWS_VST3`: Windows builds of both;
//! - `SUPERPOSITION_WINE`: the pinned Wine.
//!
//! The child test process scans only those folders (`HOME` is a temporary
//! directory). The Wine prefix is kept between runs in
//! `LAMBDA_TEST_WINE_PREFIX` (default: `lambda-test-wine` in the temporary
//! directory), because the first `wineboot` takes a minute.
#![cfg(target_os = "linux")]

// Not every shared helper is used here.
#[allow(dead_code)]
mod support;

use std::ffi::OsString;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use lambda_host::plugin_settings::PluginSettings;
use lambda_host::{Calibration, Host, HostConfig, Paths};
use lambda_model::{
    Channel, ChannelId, ClockSource, DirectTap, Edit, FxId, FxInstance, InputPatch, InsertSlot,
    IoChannel, OutputPatch, OutputSource, ParamRef, ParamSet, ParamValue, PluginParamId,
    PluginPlatform, PluginRef, SampleRate, Show, ShowId, SourceSide, StripRef, Width,
};
use lambda_protocol::{
    EngineMessage, Limit, PluginRequest, RackFault, RackReport, RackState, Request, Response,
    StateMode, Subscribe, Transaction,
};
use quanta_audio_io::{AudioBlock, Callback, Stream, StreamConfig};
use support::{DataRoot, Jackd, TestClient, in_private_jack_with, wait_for_clock, wait_long};

/// The JACK period of these tests: Windows and mixed racks are qualified at
/// 128 frames.
const PERIOD: u32 = 128;
const NONE: u64 = u64::MAX;
/// A worker start under Wine can take tens of seconds; a new prefix more.
const START: Duration = Duration::from_mins(4);
const EVENT: Duration = Duration::from_secs(30);

/// The child's environment: only the test plug-ins, a kept Wine prefix.
fn plugin_env() -> Vec<(&'static str, OsString)> {
    let var = |name: &str| {
        std::env::var_os(name)
            .unwrap_or_else(|| panic!("{name} is not set: run in `nix develop .#plugins`"))
    };
    let home = std::env::temp_dir().join(format!("lambda-plugins-home-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let prefix = std::env::var_os("LAMBDA_TEST_WINE_PREFIX")
        .unwrap_or_else(|| std::env::temp_dir().join("lambda-test-wine").into());
    vec![
        ("LAMBDA_PLUGIN_HELPERS", var("LAMBDA_PLUGIN_HELPERS")),
        ("VST3_PATH", var("LAMBDA_TEST_VST3")),
        (
            "SUPERPOSITION_WINDOWS_VST3_PATH",
            var("LAMBDA_TEST_WINDOWS_VST3"),
        ),
        ("SUPERPOSITION_WINE", var("SUPERPOSITION_WINE")),
        ("SUPERPOSITION_WINE_PREFIX", prefix),
        ("HOME", home.into()),
    ]
}

/// The last two cores, for plug-in workers.
fn plugin_cores() -> Vec<usize> {
    let cores = thread::available_parallelism().map_or(2, std::num::NonZeroUsize::get);
    (cores.saturating_sub(2)..cores).collect()
}

/// Starts a host with plug-ins on `data`, with the plug-in cores set.
fn start_host(data: &DataRoot, show: &Show) -> Host {
    let paths = Paths::open(&lambda_host::DataDir::At(data.0.clone())).unwrap();
    PluginSettings {
        cores: plugin_cores(),
        ..PluginSettings::default()
    }
    .save(&paths)
    .unwrap();
    lambda_engine::store::ShowStore::open(paths.shows())
        .unwrap()
        .write_running(&lambda_model::cbor::encode(show))
        .unwrap();
    Host::start(HostConfig {
        plugins: Some(std::env::var_os("LAMBDA_PLUGIN_HELPERS").unwrap().into()),
        ..data.config(Calibration::Never)
    })
    .unwrap()
}

/// The plug-in of the catalogue with `name` on `platform`.
fn find(catalog: &[PluginRef], name: &str, platform: PluginPlatform) -> PluginRef {
    catalog
        .iter()
        .find(|plugin| plugin.name == name && plugin.platform == platform)
        .unwrap_or_else(|| panic!("{name} ({platform:?}) is not in the catalogue: {catalog:?}"))
        .clone()
}

/// Waits for the scan and asks the engine for its catalogue.
fn catalog(
    host: &Host,
    client: &mut TestClient<lambda_host::clients::ClientHandle>,
) -> Vec<PluginRef> {
    let plugins = host.plugins().expect("the host runs plug-ins");
    wait_long("the plug-in scan", START, || {
        plugins.scanned().then_some(())
    });
    match client.request(Request::Plugin(PluginRequest::Catalog)) {
        Response::Plugins(catalog) => catalog,
        other => panic!("no catalogue: {other:?}; notes {:?}", plugins.notes(0)),
    }
}

/// Mono channels on inputs 1.. with a post-fader direct output each, in
/// patch order; `racks[i]` are the plug-ins of channel `i`.
fn rack_edits(racks: &[Vec<FxInstance>]) -> (Vec<Edit>, Vec<ChannelId>) {
    let mut edits = Vec::new();
    let mut ids = Vec::new();
    for (index, plugins) in racks.iter().enumerate() {
        let channel = Channel::new(ChannelId::generate(), "P", Width::Mono);
        let input = IoChannel(u16::try_from(index).unwrap());
        ids.push(channel.id);
        edits.push(Edit::AddChannel {
            channel: channel.clone(),
            at: u32::try_from(index).unwrap(),
        });
        for (slot, fx) in plugins.iter().enumerate() {
            edits.push(Edit::CreateFx {
                fx: fx.clone(),
                slot: InsertSlot {
                    strip: StripRef::Channel(channel.id),
                    index: u8::try_from(slot).unwrap(),
                },
            });
        }
        edits.push(Edit::PatchInput(InputPatch {
            channel: channel.id,
            side: SourceSide::A,
            input,
        }));
        edits.push(Edit::PatchOutput(OutputPatch {
            source: OutputSource::Direct {
                channel: channel.id,
                tap: DirectTap::PostFader,
            },
            output: input,
            group: None,
        }));
    }
    (edits, ids)
}

fn plugin(plugin: &PluginRef, reserve: u32) -> FxInstance {
    let mut fx = FxInstance::plugin(FxId::generate(), Width::Mono, plugin.clone());
    if let Some(data) = fx.plugin.as_deref_mut() {
        data.reserve = reserve;
    }
    fx
}

/// Commits `edits` and returns the declared latency.
fn commit(client: &mut TestClient<lambda_host::clients::ClientHandle>, edits: Vec<Edit>) -> u32 {
    let Response::Subscribed(subscribed) = client.request(Request::Subscribe(Subscribe {
        state: StateMode::Snapshot,
        meters: Vec::new(),
        telemetry: false,
        midi: false,
        ..Subscribe::default()
    })) else {
        panic!("subscribe failed");
    };
    match client.request(Request::Transaction(Transaction {
        base: subscribed.revision,
        edits,
    })) {
        Response::Accepted(accepted) => accepted.latency,
        other => panic!("the rack show was not accepted: {other:?}"),
    }
}

fn racks(host: &Host) -> Vec<RackReport> {
    host.status().racks
}

/// Waits until every rack plays its plug-ins. On timeout, the panic gives
/// the racks and the supervisor's notes.
fn wait_running(host: &Host, count: usize) {
    let deadline = std::time::Instant::now() + START;
    loop {
        let racks = racks(host);
        if racks.len() == count && racks.iter().all(|rack| rack.state == RackState::Running) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the racks did not run: {racks:?}; notes {:?}",
            host.plugins().map(|plugins| plugins.notes(0))
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// What the probe does on each port pair.
struct ProbeState {
    channels: usize,
    /// Impulse ports: armed, sent time, received time per port.
    armed: AtomicBool,
    sent: AtomicU64,
    received: Vec<AtomicU64>,
    /// The port that carries the known signal, and its round trip.
    signal: Option<usize>,
    round_trip: AtomicU64,
    checking: AtomicBool,
    checked: AtomicU64,
    mismatched: AtomicU64,
}

/// A known signal: exact in `f32`, never silent for long.
fn known(time: u64) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let step = (time.wrapping_mul(2_654_435_761) % 65_536) as f32;
    step / 65_536.0 - 0.5
}

/// A second JACK client. It sends one impulse on every impulse port when
/// armed and finds it in the matching input; on the signal port it sends
/// [`known`] and compares every sample that comes back.
struct Probe(Arc<ProbeState>);

impl Callback for Probe {
    fn process(&mut self, mut block: AudioBlock<'_>) {
        let state = &*self.0;
        let time = block.sample_time();
        let armed = state.armed.swap(false, Ordering::AcqRel);
        for port in 0..state.channels {
            if Some(port) == state.signal {
                let round_trip = state.round_trip.load(Ordering::Acquire);
                if state.checking.load(Ordering::Acquire)
                    && let Some(input) = block.input(port)
                {
                    let mut wrong = 0;
                    for (frame, sample) in input.iter().enumerate() {
                        let expected = known(time + frame as u64 - round_trip);
                        wrong += u64::from(sample.to_bits() != expected.to_bits());
                    }
                    state
                        .checked
                        .fetch_add(input.len() as u64, Ordering::Relaxed);
                    state.mismatched.fetch_add(wrong, Ordering::Relaxed);
                }
                if let Some(output) = block.output(port) {
                    for (frame, sample) in output.iter_mut().enumerate() {
                        *sample = known(time + frame as u64);
                    }
                }
                continue;
            }
            if state.sent.load(Ordering::Acquire) != NONE
                && state.received[port].load(Ordering::Acquire) == NONE
                && let Some(frame) = block
                    .input(port)
                    .and_then(|input| input.iter().position(|&sample| sample.abs() > 0.25))
            {
                state.received[port].store(time + frame as u64, Ordering::Release);
            }
            if let Some(output) = block.output(port) {
                output.fill(0.0);
                if armed {
                    output[0] = 1.0;
                }
            }
        }
        if armed {
            state.sent.store(time, Ordering::Release);
        }
    }
}

/// Opens the probe on the engine's first `channels` inputs and outputs.
fn probe(info: &lambda_host::audio::ClockInfo, state: &Arc<ProbeState>) -> Stream {
    let channels = u16::try_from(state.channels).unwrap();
    let mut probe = Stream::open(
        StreamConfig {
            sample_rate: info.rate.hz(),
            frames_per_buffer: PERIOD,
            input_channels: channels,
            output_channels: channels,
            auto_connect: false,
            ..StreamConfig::default()
        },
        Probe(Arc::clone(state)),
    )
    .unwrap();
    let ports = probe.port_names().clone();
    for port in 0..state.channels {
        probe
            .connect(&ports.outputs[port], &info.ports.inputs[port])
            .unwrap();
        probe
            .connect(&info.ports.outputs[port], &ports.inputs[port])
            .unwrap();
    }
    probe.start().unwrap();
    probe
}

fn probe_state(channels: usize, signal: Option<usize>) -> Arc<ProbeState> {
    Arc::new(ProbeState {
        channels,
        armed: AtomicBool::new(false),
        sent: AtomicU64::new(NONE),
        received: (0..channels).map(|_| AtomicU64::new(NONE)).collect(),
        signal,
        round_trip: AtomicU64::new(0),
        checking: AtomicBool::new(false),
        checked: AtomicU64::new(0),
        mismatched: AtomicU64::new(0),
    })
}

/// Sends one impulse on every impulse port and returns each round trip.
fn impulse(state: &ProbeState) -> Vec<Option<u64>> {
    state.sent.store(NONE, Ordering::Release);
    for received in &state.received {
        received.store(NONE, Ordering::Release);
    }
    state.armed.store(true, Ordering::Release);
    thread::sleep(Duration::from_millis(500));
    let sent = state.sent.load(Ordering::Acquire);
    (0..state.channels)
        .filter(|port| Some(*port) != state.signal)
        .map(|port| {
            let received = state.received[port].load(Ordering::Acquire);
            (sent != NONE && received != NONE).then(|| received - sent)
        })
        .collect()
}

fn empty_show(device: String) -> Show {
    Show::new(
        ShowId::generate(),
        "Racks",
        SampleRate::Hz48000,
        ClockSource::Local(device),
    )
}

/// Spec (P2): a show with a native rack, a Windows rack and a mixed rack
/// plays at its declared latency. Every output, with or without a rack,
/// comes back at the declared latency plus one JACK period (the probe's
/// feedback edge), measured with an impulse.
#[test]
#[ignore = "requires jackd, the plug-in helpers, the test plug-ins and Wine (nix develop .#plugins)"]
fn native_windows_and_mixed_racks_play_at_the_declared_latency() {
    in_private_jack_with(
        "native_windows_and_mixed_racks_play_at_the_declared_latency",
        "racks",
        &plugin_env(),
        |server| {
            let (_jack, device) = Jackd::start_with(server, SampleRate::Hz48000, PERIOD);
            let data = DataRoot::new();
            // Before the host starts: it takes the plug-in cores out of
            // this thread's mask.
            let (before, cores) = (thread_ids(), plugin_cores());
            let host = start_host(&data, &empty_show(device));
            let info = wait_for_clock(&host);
            let (mut client, _) = TestClient::hello(host.attach());
            let catalog = catalog(&host, &mut client);
            let comp = find(&catalog, "ZamComp", PluginPlatform::Native);
            let windows = find(&catalog, "Lambda Test FX", PluginPlatform::Windows);
            let native = find(&catalog, "Lambda Test FX", PluginPlatform::Native);
            let (edits, _) = rack_edits(&[
                vec![plugin(&comp, 0)],
                vec![plugin(&windows, 0)],
                vec![plugin(&native, 0), plugin(&windows, 0)],
                Vec::new(),
            ]);
            let latency = commit(&mut client, edits);
            assert_eq!(
                latency,
                2 * PERIOD,
                "one block for the engine and one for a rack"
            );
            wait_running(&host, 3);

            let state = probe_state(4, None);
            let _probe = probe(&info, &state);
            thread::sleep(Duration::from_millis(500));
            let round_trips = impulse(&state);
            let expected = u64::from(latency + PERIOD);
            assert_eq!(
                round_trips,
                vec![Some(expected); 4],
                "declared {latency} frames"
            );
            let report = racks(&host);
            assert!(
                report
                    .iter()
                    .all(|rack| rack.misses == 0 && rack.faults == 0),
                "{report:?}"
            );
            let on_plugin_cores = threads_on(&cores, &before);
            assert!(on_plugin_cores.is_empty(), "{on_plugin_cores:?}");
            host.shutdown();
        },
    );
}

/// The thread IDs of this process.
fn thread_ids() -> Vec<std::ffi::OsString> {
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .flatten()
        .map(|task| task.file_name())
        .collect()
}

/// The threads of this process, other than those in `before`, that may run
/// on one of `cores`: by name, with the count of cores they may use. Every
/// thread that the host starts (the JACK process thread, the lead, the DSP
/// helpers) keeps off the plug-in cores, because a real-time thread there
/// preempts the rack worker (architecture 8.9).
fn threads_on(cores: &[usize], before: &[std::ffi::OsString]) -> Vec<String> {
    let mut found = Vec::new();
    for id in thread_ids().into_iter().filter(|id| !before.contains(id)) {
        let path = std::path::Path::new("/proc/self/task").join(id);
        let (Ok(stat), Ok(status)) = (
            std::fs::read_to_string(path.join("stat")),
            std::fs::read_to_string(path.join("status")),
        ) else {
            continue; // The thread ended.
        };
        let allowed = status
            .lines()
            .find_map(|line| line.strip_prefix("Cpus_allowed_list:"))
            .unwrap();
        let allowed: Vec<usize> = allowed
            .trim()
            .split(',')
            .flat_map(|range| {
                let (low, high) = range.split_once('-').unwrap_or((range, range));
                low.parse::<usize>().unwrap()..=high.parse::<usize>().unwrap()
            })
            .collect();
        if cores.iter().any(|core| allowed.contains(core)) {
            let name = &stat[stat.find('(').unwrap() + 1..stat.rfind(')').unwrap()];
            found.push(format!("{name}: {}", allowed.len()));
        }
    }
    found
}

/// The plug-in parameter of `fx` called `name`.
fn param(
    client: &mut TestClient<lambda_host::clients::ClientHandle>,
    fx: FxId,
    name: &str,
) -> PluginParamId {
    match client.request(Request::Plugin(PluginRequest::Params(fx))) {
        Response::PluginParams(params) => {
            params
                .iter()
                .find(|param| param.name == name && !param.read_only)
                .unwrap_or_else(|| panic!("no {name} in {params:?}"))
                .id
        }
        other => panic!("no parameters: {other:?}"),
    }
}

fn set(
    client: &mut TestClient<lambda_host::clients::ClientHandle>,
    fx: FxId,
    param: PluginParamId,
    value: f32,
) {
    let response = client.request(Request::Set(vec![ParamSet {
        target: ParamRef::Plugin(fx, param),
        value: ParamValue::Number(value),
        ramp: None,
    }]));
    assert!(
        !matches!(response, Response::Rejected(_) | Response::Failed(_)),
        "{response:?}"
    );
}

/// Spec (product plan section 04, failure and latency changes): with the
/// test plug-in in a native rack (reserve 256 frames),
///
/// - a latency change inside the reserve is silent: the rack keeps running
///   and its output keeps the declared latency;
/// - a change above the reserve sends the rack to its fallback until the
///   latency falls again;
/// - a crash and a hang each close the rack at once; the supervisor
///   replaces the worker on the lane's second bank, and wet audio returns;
/// - all the while, an output that does not depend on the rack stays
///   bit-identical to its input, delayed by the declared latency.
#[test]
#[ignore = "requires jackd, the plug-in helpers and the test plug-ins (nix develop .#plugins)"]
fn a_crash_a_hang_and_a_latency_change_follow_the_rack_rules() {
    in_private_jack_with(
        "a_crash_a_hang_and_a_latency_change_follow_the_rack_rules",
        "faults",
        &plugin_env(),
        |server| {
            let (_jack, device) = Jackd::start_with(server, SampleRate::Hz48000, PERIOD);
            let data = DataRoot::new();
            let host = start_host(&data, &empty_show(device));
            let info = wait_for_clock(&host);
            let (mut client, _) = TestClient::hello(host.attach());
            let catalog = catalog(&host, &mut client);
            let fixture = plugin(
                &find(&catalog, "Lambda Test FX", PluginPlatform::Native),
                256,
            );
            let fx = fixture.id;
            let (edits, _) = rack_edits(&[vec![fixture], Vec::new()]);
            let latency = commit(&mut client, edits);
            assert_eq!(latency, 2 * PERIOD + 256);
            wait_running(&host, 1);
            let [crash, hang, delay] =
                ["Crash", "Hang", "Latency"].map(|name| param(&mut client, fx, name));

            let state = probe_state(2, Some(1));
            let round_trip = u64::from(latency + PERIOD);
            state.round_trip.store(round_trip, Ordering::Release);
            let _probe = probe(&info, &state);
            thread::sleep(Duration::from_millis(500));
            state.checking.store(true, Ordering::Release);
            assert_eq!(impulse(&state), [Some(round_trip)], "the wet path");

            // 64 frames inside the reserve of 256: silent.
            set(&mut client, fx, delay, 64.0 / 4096.0);
            wait_long("the reported latency", EVENT, || {
                (racks(&host)[0].latency == 64).then_some(())
            });
            assert_eq!(racks(&host)[0].state, RackState::Running);
            assert_eq!(
                impulse(&state),
                [Some(round_trip)],
                "a change inside the reserve"
            );

            // 512 frames: above the reserve.
            set(&mut client, fx, delay, 512.0 / 4096.0);
            wait_long("the latency fallback", EVENT, || {
                (racks(&host)[0].state == RackState::Fallback(RackFault::Latency)).then_some(())
            });
            set(&mut client, fx, delay, 0.0);
            wait_running(&host, 1);
            assert_eq!(
                racks(&host)[0].replacements,
                0,
                "a latency change keeps the worker"
            );

            set(&mut client, fx, crash, 1.0);
            wait_long("a new worker after the crash", EVENT, || {
                let rack = &racks(&host)[0];
                (rack.replacements == 1 && rack.state == RackState::Running).then_some(())
            });
            set(&mut client, fx, crash, 0.0);
            assert_eq!(impulse(&state), [Some(round_trip)], "wet after the crash");

            set(&mut client, fx, hang, 1.0);
            wait_long("a new worker after the hang", EVENT, || {
                let rack = &racks(&host)[0];
                (rack.replacements == 2 && rack.state == RackState::Running).then_some(())
            });
            set(&mut client, fx, hang, 0.0);
            assert_eq!(impulse(&state), [Some(round_trip)], "wet after the hang");

            state.checking.store(false, Ordering::Release);
            let rack = racks(&host)[0].clone();
            assert!(rack.misses + rack.faults >= 2, "{rack:?}");
            assert!(rack.fallbacks >= 3, "{rack:?}");
            let checked = state.checked.load(Ordering::Acquire);
            assert!(checked > 48_000, "the probe checked {checked} samples");
            assert_eq!(
                state.mismatched.load(Ordering::Acquire),
                0,
                "the output without a rack changed"
            );
            host.shutdown();
        },
    );
}

/// A plug-in reference that need not be installed: admission refuses a
/// show before any worker starts.
fn listed(platform: PluginPlatform) -> PluginRef {
    PluginRef {
        class_id: "0123456789ABCDEF0123456789ABCDEF".into(),
        name: "Any".into(),
        vendor: "Tests".into(),
        version: "1".into(),
        platform,
    }
}

/// Spec (P2): a show over the limits is refused with a reason: more worker
/// processes than the cap, a mixed rack at a block size where mixed racks
/// are not qualified (64 frames), more than 64 racks, and no plug-in
/// cores. A stored show over the limits runs silent and the host report
/// gives the reasons.
#[test]
fn over_limit_rack_shows_are_refused_with_a_reason() {
    in_private_jack_with(
        "over_limit_rack_shows_are_refused_with_a_reason",
        "refuse",
        &[
            ("JACK_DEFAULT_SERVER", OsString::from("lambda-none")),
            ("VST3_PATH", OsString::new()),
            (
                "HOME",
                std::env::temp_dir()
                    .join("lambda-refuse-home")
                    .into_os_string(),
            ),
        ],
        |_| {
            let native = || plugin(&listed(PluginPlatform::Native), 0);
            let windows = || plugin(&listed(PluginPlatform::Windows), 0);
            let data = DataRoot::new();
            let paths = Paths::open(&lambda_host::DataDir::At(data.0.clone())).unwrap();
            PluginSettings {
                cores: vec![0],
                max_workers: 1,
                table: None,
                costs: Vec::new(),
            }
            .save(&paths)
            .unwrap();
            // Clockless: the block is 64 frames.
            let host = Host::start(HostConfig {
                plugins: Some(data.0.join("no-helpers")),
                ..data.config(Calibration::Never)
            })
            .unwrap();
            let (mut client, _) = TestClient::hello(host.attach());
            let mut refused = |racks: Vec<Vec<FxInstance>>| {
                let (edits, _) = rack_edits(&racks);
                match client.request(Request::Transaction(Transaction {
                    base: lambda_protocol::Revision(0),
                    edits,
                })) {
                    Response::Rejected(rejected) => rejected
                        .reasons
                        .iter()
                        .map(|reason| reason.limit)
                        .collect::<Vec<_>>(),
                    other => panic!("not refused: {other:?}"),
                }
            };
            assert_eq!(
                refused(vec![vec![native()], vec![native()]]),
                [Limit::PluginWorkers]
            );
            assert_eq!(
                refused(vec![vec![native(), windows()]]),
                [Limit::PluginPlatform, Limit::PluginWorkers]
            );
            let many = refused((0..65).map(|_| vec![native()]).collect());
            assert!(many.contains(&Limit::Racks), "{many:?}");
            host.shutdown();

            // A stored show without plug-in cores: silent, with the reason.
            PluginSettings::default().save(&paths).unwrap();
            let mut show = empty_show("none".into());
            let (edits, _) = rack_edits(&[vec![native()]]);
            show.apply(&edits).unwrap();
            lambda_engine::store::ShowStore::open(paths.shows())
                .unwrap()
                .write_running(&lambda_model::cbor::encode(&show))
                .unwrap();
            let host = Host::start(HostConfig {
                plugins: Some(data.0.join("no-helpers")),
                ..data.config(Calibration::Never)
            })
            .unwrap();
            let (mut client, _) = TestClient::hello(host.attach());
            let report = client.expect(|message| match message {
                EngineMessage::Host(report) => Some((**report).clone()),
                _ => None,
            });
            let limits: Vec<_> = report
                .unadmitted
                .iter()
                .map(|reason| reason.limit)
                .collect();
            assert_eq!(limits, [Limit::PluginCores]);
            host.shutdown();
        },
    );
}
