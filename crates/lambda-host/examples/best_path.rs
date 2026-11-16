//! Measures the best-path latency and soaks it (Lambda PC product plan,
//! sections 05 and 09).
//!
//! The show is one mono channel at 96 kHz on a local JACK clock: input 1,
//! a tone saturation in the first insert, a post-fader direct output on
//! output 1. A probe client sends one impulse each second through the
//! engine and times it. JACK delays the feedback edge of the probe's cycle
//! by one period, so the engine handoff-to-handoff latency is the round trip
//! less one period. The run also reads engine telemetry (deadline misses,
//! underruns, peak block time) and the host counters (xruns, restarts,
//! faults), and prints one JSON summary on stdout.
//!
//! Start a private real-time JACK server first, and give its name to the
//! example in `JACK_DEFAULT_SERVER`. Never use the user's server:
//!
//! ```sh
//! jackd -R -P 80 -n lambda-meas -d dummy -r 96000 -p 32 -C 2 -P 2 -w 333 &
//! JACK_DEFAULT_SERVER=lambda-meas cargo run --release -p lambda-host \
//!     --example best_path -- lambda-meas 600
//! ```
//!
//! The arguments are the JACK server name and the run time in seconds. The
//! host measures a cost table for this machine at the first start, so
//! admission is real.
//!
//! With `--rack native:NAME` (or `windows:NAME`), the channel gets one rack
//! with that plug-in after the saturation (product plan section 09, the P2
//! latency gate). The host starts the plug-in supervisor with the helpers
//! of `plugins::helper_dir` (`LAMBDA_PLUGIN_HELPERS`), scans the plug-in
//! folders (`VST3_PATH`, `~/.vst3`), and finds the plug-in by name.
//! `--plugin-cores LIST` sets the plug-in cores (default: the last core).
//! The JSON then has a `rack` object: the rack's state, reported latency,
//! and its misses, faults, fallbacks and replacements during the soak; the
//! `start_` counts are those before the soak began. The P2 gate plug-in is
//! `ZamComp` (zam-plugins), which reports zero latency:
//!
//! ```sh
//! nix develop .#plugins -c env JACK_DEFAULT_SERVER=lambda-meas \
//!     VST3_PATH=$LAMBDA_TEST_VST3 cargo run --release -p lambda-host \
//!     --example best_path -- lambda-meas 28800 --rack native:ZamComp
//! ```
//!
//! Other options: `--vst3-folder DIR` (repeat) scans only those folders,
//! `--qualify PLATFORM:BLOCK:FLOOR_US` (repeat) replaces the qualification
//! table, and `--rate HZ` sets the show rate (96 kHz by default on Linux).
//!
//! `--rack-window US` measures a shorter rack window than the show has: it
//! caps the window of each rack (`HostConfig::rack_window_cap`), and a
//! worker that completes later than that after the publication is a rack
//! miss, with the fallback and the replacement of a real miss. Use it to
//! find the shortest clean window for the qualification table.
//!
//! `--show front-of-house` runs the front-of-house starter show instead: 8
//! mono channels with the Standard template and their faders off, and 7
//! buses (Main, 4 auxes, a reverb and a delay return). Main has a
//! compressor on insert 1, and the rack goes on Main insert 2. The probe's
//! path is channel 1, to its pre-fader direct output. No bus is patched to
//! an output, so nothing that the channels hear comes back.
//!
//! # macOS
//!
//! The first argument is the UID of a loopback device with at least 63
//! channels, such as `BlackHole 64ch` (`lambda-engine devices` prints it). The
//! example refuses the system's default input or output device. The show
//! plays input 61 on output 63, at 48 kHz by default; `--block N` sets the
//! block size. The probe opens the same device: it sends the impulse on
//! output 61 (to the engine) and on output 62 (the device's own loop), and
//! finds it on inputs 62 and 63. Each path has its own device delay, so the
//! engine's latency is the engine path less twice the device loop. No input
//! is patched to an output of the same channel, so nothing loops. The
//! impulse is −40 dBFS, once a second. A rack run needs `--vst3-folder`:
//! the standard folders of macOS hold the user's own plug-ins.
//!
//! ```sh
//! nix develop .#plugins -c cargo run --release -p lambda-host --example best_path -- \
//!     $BLACKHOLE_UID 60 --block 64 --rack "native:Lambda Test FX" \
//!     --vst3-folder $LAMBDA_TEST_VST3 --qualify native:64:0
//! ```

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use lambda_engine::plan::BlockFrames;
use lambda_engine::store::ShowStore;
use lambda_host::clients::ClientHandle;
use lambda_host::host::ClockStatus;
use lambda_host::plugin_settings::{PluginSettings, QualifiedBlock, parse_cores, parse_row};
use lambda_host::{Calibration, DataDir, Host, HostConfig, Paths};
use lambda_model::{
    BusPreset, Channel, ChannelId, ClockSource, DirectTap, FxId, FxInstance, FxKind, InputPatch,
    IoChannel, OutputPatch, OutputSource, PluginPlatform, SampleRate, Show, ShowId, SourceSide,
    Starter, Width, cbor,
};
#[cfg(unix)]
use lambda_model::{Edit, InsertSlot, StripRef};
use lambda_protocol::{
    ClientHello, ClientMessage, EngineMessage, PROTOCOL_VERSION, Request, RequestId, StateMode,
    Subscribe,
};
#[cfg(unix)]
use lambda_protocol::{PluginRequest, RackState, Response, Transaction};
use quanta_audio_io::{AudioBlock, Callback, Stream, StreamConfig};

const NONE: u64 = u64::MAX;

/// The probe's channels and level. On JACK the probe connects to the
/// engine's first port pair. On a macOS loopback device all clients share
/// the channels: the engine reads `to_engine` and plays `from_engine`.
struct Wiring {
    /// The impulse level, and the level that counts as its arrival.
    level: f32,
    threshold: f32,
    /// The engine's input and output.
    to_engine: usize,
    from_engine: usize,
    /// The device's own loop, without the engine (macOS).
    direct: Option<usize>,
    /// The probe's channel count.
    channels: u16,
}

#[cfg(target_os = "linux")]
const WIRING: Wiring = Wiring {
    level: 1.0,
    threshold: 0.25,
    to_engine: 0,
    from_engine: 0,
    direct: None,
    channels: 1,
};

/// Channels 61, 62 and 63, at −40 dBFS: away from the first channels that
/// other apps use.
#[cfg(not(target_os = "linux"))]
const WIRING: Wiring = Wiring {
    level: 0.01,
    threshold: 0.0025,
    to_engine: 60,
    from_engine: 62,
    direct: Some(61),
    channels: 63,
};

/// One impulse in flight, in the probe's sample times.
struct Impulse {
    armed: AtomicBool,
    sent: AtomicU64,
    received: AtomicU64,
    /// When it came back through the device's own loop (macOS).
    direct: AtomicU64,
}

/// A client that sends an armed impulse and finds it in its inputs.
struct Probe(Arc<Impulse>);

impl Probe {
    /// Stores the first frame of `input` at or above the threshold in `found`.
    fn find(block: &AudioBlock<'_>, input: usize, found: &AtomicU64) {
        if found.load(Ordering::Acquire) == NONE
            && let Some(frame) = block
                .input(input)
                .and_then(|samples| samples.iter().position(|&s| s > WIRING.threshold))
        {
            found.store(block.sample_time() + frame as u64, Ordering::Release);
        }
    }
}

impl Callback for Probe {
    fn process(&mut self, mut block: AudioBlock<'_>) {
        let impulse = &*self.0;
        let time = block.sample_time();
        if impulse.sent.load(Ordering::Acquire) != NONE {
            Self::find(&block, WIRING.from_engine, &impulse.received);
            if let Some(direct) = WIRING.direct {
                Self::find(&block, direct, &impulse.direct);
            }
        }
        let armed = impulse.armed.swap(false, Ordering::AcqRel);
        for channel in 0..block.output_channels() {
            if let Some(output) = block.output(channel) {
                output.fill(0.0);
                if armed && (channel == WIRING.to_engine || Some(channel) == WIRING.direct) {
                    output[0] = WIRING.level;
                }
            }
        }
        if armed {
            impulse.sent.store(time, Ordering::Release);
        }
    }
}

/// The best-path show at `rate` on the device `device` (a JACK server on
/// Linux): the probe's engine input to its engine output. With
/// `front_of_house`, the front-of-house starter show with a compressor on
/// Main insert 1, and the path through channel 1.
fn best_path_show(device: &str, rate: SampleRate, front_of_house: bool) -> Result<Show, String> {
    let mut show = Show::new(
        ShowId::generate(),
        "Best-path latency",
        rate,
        ClockSource::Local(device.to_owned()),
    );
    let (channel_id, tap) = if front_of_house {
        // No I/O counts: no channel input and no bus output is patched.
        Starter::FrontOfHouse
            .edits(0, 0)
            .and_then(|edits| show.apply(&edits))
            .map_err(|e| e.to_string())?;
        let compressor = FxInstance::new(FxId::generate(), FxKind::Compressor, Width::Stereo);
        let main = (show.buses.iter_mut())
            .find(|bus| bus.preset == BusPreset::Main)
            .ok_or("the starter show has no Main bus")?;
        main.inserts[0] = Some(compressor.id);
        show.fx.push(compressor);
        let channel = show
            .channels
            .first()
            .ok_or("the starter show has no channel")?;
        // Its fader is off.
        (channel.id, DirectTap::PreFader)
    } else {
        let channel_id = ChannelId::generate();
        let saturation = FxInstance::new(FxId::generate(), FxKind::ToneSaturation, Width::Mono);
        let mut channel = Channel::new(channel_id, "Path", Width::Mono);
        channel.inserts[0] = Some(saturation.id);
        show.channels.push(channel);
        show.fx.push(saturation);
        (channel_id, DirectTap::PostFader)
    };
    let channel = |index: usize| IoChannel(u16::try_from(index).unwrap_or(0));
    show.patch.inputs.push(InputPatch {
        channel: channel_id,
        side: SourceSide::A,
        input: channel(WIRING.to_engine),
    });
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Direct {
            channel: channel_id,
            tap,
        },
        output: channel(WIRING.from_engine),
        group: None,
    });
    show.validate().map_err(|e| e.to_string())?;
    Ok(show)
}

/// The options after the device and the run time.
struct Options {
    /// The rack's plug-in: platform and name.
    rack: Option<(PluginPlatform, String)>,
    /// The plug-in cores (Linux).
    cores: Vec<usize>,
    /// The only folders that the plug-in scan visits, if any.
    folders: Vec<PathBuf>,
    /// Qualification rows that replace the default table, if any.
    qualify: Vec<QualifiedBlock>,
    rate: SampleRate,
    /// The block size of a local device (macOS); JACK sets its own.
    block: Option<BlockFrames>,
    /// The measurement cap on the rack window.
    rack_window: Option<Duration>,
    /// The front-of-house show, with the rack on Main.
    front_of_house: bool,
}

fn options(args: &[String]) -> Result<Options, String> {
    let cores = thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let mut options = Options {
        rack: None,
        cores: vec![cores.saturating_sub(1)],
        folders: Vec::new(),
        qualify: Vec::new(),
        rate: if cfg!(target_os = "linux") {
            SampleRate::Hz96000
        } else {
            SampleRate::Hz48000
        },
        block: None,
        rack_window: None,
        front_of_house: false,
    };
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let value = args.next().ok_or(format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--rack" => {
                let (platform, name) = match value.split_once(':') {
                    Some(("native", name)) => (PluginPlatform::Native, name),
                    Some(("windows", name)) => (PluginPlatform::Windows, name),
                    _ => return Err("--rack needs native:NAME or windows:NAME".into()),
                };
                options.rack = Some((platform, name.to_owned()));
            }
            "--plugin-cores" => options.cores = parse_cores(value)?,
            "--vst3-folder" => options.folders.push(PathBuf::from(value)),
            "--qualify" => options.qualify.push(parse_row(value)?),
            "--rate" => {
                options.rate = match value.as_str() {
                    "48000" => SampleRate::Hz48000,
                    "96000" => SampleRate::Hz96000,
                    _ => return Err("--rate needs 48000 or 96000".into()),
                };
            }
            "--block" => {
                options.block = Some(
                    value
                        .parse()
                        .ok()
                        .and_then(BlockFrames::new)
                        .ok_or("--block needs 1 to 1024 frames")?,
                );
            }
            "--rack-window" => {
                options.rack_window = Some(Duration::from_micros(
                    value
                        .parse()
                        .map_err(|_| "--rack-window needs microseconds")?,
                ));
            }
            "--show" => {
                if value != "front-of-house" {
                    return Err("--show needs front-of-house".into());
                }
                options.front_of_house = true;
            }
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    Ok(options)
}

/// Sends `request` and waits for its response; drops other messages.
#[cfg(unix)]
fn request(client: &ClientHandle, id: u32, request: Request) -> Result<Response, String> {
    client
        .send(ClientMessage::Request(RequestId(id), request))
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if let Ok(Some(EngineMessage::Response(to, response))) =
            client.recv_timeout(Duration::from_millis(50))
            && to == RequestId(id)
        {
            return Ok(*response);
        }
    }
    Err(format!("no response to request {id}"))
}

/// Adds the rack after the saturation, once the plug-in scan found the
/// plug-in, and waits until it plays. Plug-ins run on Linux and macOS only.
#[cfg(not(unix))]
fn add_rack(
    _: &Host,
    _: &ClientHandle,
    _: &(PluginPlatform, String),
    _: bool,
) -> Result<(), String> {
    Err("plug-in racks run on Linux and macOS only".into())
}

/// Adds the rack after the saturation, once the plug-in scan found the
/// plug-in, and waits until it plays. With `on_main`, the rack is a stereo
/// rack on Main insert 2 instead.
#[cfg(unix)]
fn add_rack(
    host: &Host,
    client: &ClientHandle,
    (platform, name): &(PluginPlatform, String),
    on_main: bool,
) -> Result<(), String> {
    let plugins = host.plugins().ok_or("the host runs no plug-ins")?;
    let started = Instant::now();
    while !plugins.scanned() {
        if started.elapsed() > Duration::from_mins(5) {
            return Err("the plug-in scan did not end".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
    let Response::Subscribed(subscribed) = request(
        client,
        1,
        Request::Subscribe(Subscribe {
            state: StateMode::Snapshot,
            meters: Vec::new(),
            telemetry: false,
            midi: false,
            ..Subscribe::default()
        }),
    )?
    else {
        return Err("subscribe failed".into());
    };
    let show = subscribed.snapshot.ok_or("no snapshot")?;
    let Response::Plugins(catalog) = request(client, 2, Request::Plugin(PluginRequest::Catalog))?
    else {
        return Err("no plug-in catalogue".into());
    };
    let plugin = (catalog.iter())
        .find(|plugin| plugin.name == *name && plugin.platform == *platform)
        .ok_or_else(|| {
            format!(
                "{name} ({platform:?}) is not in the catalogue {catalog:?}; notes {:?}",
                plugins.notes(0)
            )
        })?;
    let (strip, width) = if on_main {
        let main = (show.buses.iter())
            .find(|bus| bus.preset == BusPreset::Main)
            .ok_or("no Main bus")?;
        (StripRef::Bus(main.id), Width::Stereo)
    } else {
        let channel = show.channels.first().ok_or("no channel")?;
        (StripRef::Channel(channel.id), Width::Mono)
    };
    let edits = vec![Edit::CreateFx {
        fx: FxInstance::plugin(FxId::generate(), width, plugin.clone()),
        slot: InsertSlot { strip, index: 1 },
    }];
    let transaction = Transaction {
        base: subscribed.revision,
        edits,
    };
    match request(client, 3, Request::Transaction(transaction))? {
        Response::Accepted(_) => {}
        other => return Err(format!("the rack was not accepted: {other:?}")),
    }
    let started = Instant::now();
    loop {
        let racks = host.status().racks;
        if racks
            .first()
            .is_some_and(|rack| rack.state == RackState::Running)
        {
            return Ok(());
        }
        if started.elapsed() > Duration::from_mins(5) {
            return Err(format!(
                "the rack did not run: {racks:?}; notes {:?}",
                plugins.notes(0)
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// The probe's device: JACK on Linux. On macOS the loopback device with UID
/// `uid`; it must have the probe's channels and must not be the system's
/// default input or output, so that no signal reaches a loudspeaker.
fn loopback(uid: &str) -> Result<Option<quanta_audio_io::DeviceId>, String> {
    if cfg!(target_os = "linux") {
        return Ok(None);
    }
    let devices = quanta_audio_io::enumerate_devices().map_err(|e| e.to_string())?;
    let device = (devices.iter())
        .find(|device| device.uid == uid)
        .ok_or_else(|| format!("no device with UID {uid}"))?;
    if device.is_default_input || device.is_default_output {
        return Err(format!(
            "{} is a default device: use another loopback",
            device.name
        ));
    }
    let channels = u32::from(WIRING.channels);
    if device.input_channels < channels || device.output_channels < channels {
        return Err(format!(
            "{} has fewer than {channels} channels",
            device.name
        ));
    }
    Ok(Some(device.id))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("best_path: {error}");
            ExitCode::FAILURE
        }
    }
}

#[allow(clippy::too_many_lines)]
fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let [server, seconds, rest @ ..] = args.as_slice() else {
        return Err("usage: best_path <jack-server | device-uid> <seconds> \
                    [--rack native|windows:NAME] [--plugin-cores LIST] [--vst3-folder DIR] \
                    [--qualify PLATFORM:BLOCK:FLOOR_US] [--rate HZ] [--block N] \
                    [--rack-window US] [--show front-of-house]"
            .into());
    };
    let options = options(rest)?;
    let run_for = Duration::from_secs(seconds.parse().map_err(|_| "seconds must be a number")?);
    if cfg!(target_os = "linux")
        && env::var("JACK_DEFAULT_SERVER").ok().as_deref() != Some(server.as_str())
    {
        return Err("set JACK_DEFAULT_SERVER to the private server name".into());
    }
    let device = loopback(server)?;
    if cfg!(target_os = "macos") && options.rack.is_some() && options.folders.is_empty() {
        return Err(
            "on macOS a rack run needs --vst3-folder: the standard folders \
                    hold the user's own plug-ins"
                .into(),
        );
    }

    let data = env::temp_dir().join(format!("lambda-best-path-{}", std::process::id()));
    let paths = Paths::open(&DataDir::At(data.clone())).map_err(|e| e.to_string())?;
    PluginSettings {
        cores: if cfg!(target_os = "linux") {
            options.cores.clone()
        } else {
            Vec::new()
        },
        table: (!options.qualify.is_empty()).then(|| options.qualify.clone()),
        ..PluginSettings::default()
    }
    .save(&paths)
    .map_err(|e| e.to_string())?;
    if let Some(block) = options.block {
        let mut settings = lambda_host::Settings::load(&paths).map_err(|e| e.to_string())?;
        settings.block = block;
        settings.save(&paths).map_err(|e| e.to_string())?;
    }
    let show = best_path_show(server, options.rate, options.front_of_house)?;
    ShowStore::open(paths.shows())
        .and_then(|store| store.write_running(&cbor::encode(&show)))
        .map_err(|e| e.to_string())?;
    let host = Host::start(HostConfig {
        data: DataDir::At(data.clone()),
        calibration: Calibration::IfMissing,
        #[cfg(unix)]
        plugins: options
            .rack
            .is_some()
            .then(lambda_host::plugins::helper_dir),
        #[cfg(not(unix))]
        plugins: None,
        vst3_folders: (!options.folders.is_empty()).then(|| options.folders.clone()),
        rack_window_cap: options.rack_window,
        fake_preamps: None,
        phonon_draft: false,
        driver_time_scale: 0,
    })
    .map_err(|e| e.to_string())?;

    let started = Instant::now();
    let info = loop {
        match host.status().clock {
            ClockStatus::Running(info) => break info,
            ClockStatus::Waiting { error, .. } if started.elapsed() > Duration::from_mins(1) => {
                return Err(format!("the clock did not run: {error}"));
            }
            ClockStatus::Waiting { .. } => thread::sleep(Duration::from_millis(20)),
        }
    };
    let period = u64::from(info.block.get());

    let client = host.attach();
    let post = |message| client.send(message).map_err(|e| e.to_string());
    post(ClientMessage::Hello(ClientHello {
        version: PROTOCOL_VERSION,
        token: None,
    }))?;
    if let Some(rack) = &options.rack {
        add_rack(&host, &client, rack, options.front_of_house)?;
    }
    let status = host.status();
    if let Some(reasons) = &status.unadmitted {
        return Err(format!("the show was not admitted: {reasons:?}"));
    }
    // Counters before the soak: a worker's first blocks can miss.
    let start = status.racks.first().cloned();
    post(ClientMessage::Request(
        RequestId(0),
        Request::Subscribe(Subscribe {
            state: StateMode::Off,
            meters: Vec::new(),
            telemetry: true,
            midi: false,
            ..Subscribe::default()
        }),
    ))?;

    let impulse = Arc::new(Impulse {
        armed: AtomicBool::new(false),
        sent: AtomicU64::new(NONE),
        received: AtomicU64::new(NONE),
        direct: AtomicU64::new(NONE),
    });
    let mut probe = Stream::open(
        StreamConfig {
            device,
            sample_rate: info.rate.hz(),
            frames_per_buffer: info.block.get().into(),
            input_channels: WIRING.channels,
            output_channels: WIRING.channels,
            auto_connect: false,
        },
        Probe(Arc::clone(&impulse)),
    )
    .map_err(|e| e.to_string())?;
    let ports = probe.port_names().clone();
    if cfg!(target_os = "linux") {
        probe
            .connect(&ports.outputs[0], &info.ports.inputs[0])
            .and_then(|()| probe.connect(&info.ports.outputs[0], &ports.inputs[0]))
            .map_err(|e| e.to_string())?;
    }
    probe.start().map_err(|e| e.to_string())?;
    // A new path fades in; let it settle before the first impulse.
    thread::sleep(Duration::from_millis(300));

    let mut latencies: Vec<u64> = Vec::new();
    let mut loops: Vec<u64> = Vec::new();
    let mut lost_impulses = 0_u64;
    let mut deadline_misses = 0_u64;
    let mut underruns = 0_u64;
    let mut peak_block_ns = 0_u32;
    let soak = Instant::now();
    while soak.elapsed() < run_for {
        impulse.sent.store(NONE, Ordering::Release);
        impulse.received.store(NONE, Ordering::Release);
        impulse.direct.store(NONE, Ordering::Release);
        impulse.armed.store(true, Ordering::Release);
        let sent_at = Instant::now();
        while sent_at.elapsed() < Duration::from_secs(1) {
            if let Ok(Some(EngineMessage::Telemetry(telemetry))) =
                client.recv_timeout(Duration::from_millis(50))
            {
                deadline_misses = telemetry.deadline_misses;
                underruns = telemetry.underruns;
                peak_block_ns = peak_block_ns.max(telemetry.block.max_ns);
            }
        }
        match (
            impulse.sent.load(Ordering::Acquire),
            impulse.received.load(Ordering::Acquire),
            impulse.direct.load(Ordering::Acquire),
        ) {
            (sent, received, _) if WIRING.direct.is_none() && sent != NONE && received != NONE => {
                latencies.push(received - sent - period);
            }
            // The engine path has the device loop twice: to the engine and back.
            (sent, received, direct)
                if sent != NONE && received != NONE && direct != NONE && direct > sent =>
            {
                let device = direct - sent;
                loops.push(device);
                latencies.push((received - sent).saturating_sub(2 * device));
            }
            _ => lost_impulses += 1,
        }
    }
    drop(probe);
    let status = host.status();
    host.shutdown();
    let _ = std::fs::remove_dir_all(&data);

    let shortest = latencies.iter().min().copied().unwrap_or(0);
    let longest = latencies.iter().max().copied().unwrap_or(0);
    let rate = info.rate.hz();
    #[allow(clippy::cast_precision_loss)]
    let ms = |frames: u64| frames as f64 * 1000.0 / f64::from(rate);
    // The device loop of each impulse (macOS): its range.
    let device_loop = match (loops.iter().min(), loops.iter().max()) {
        (Some(min), Some(max)) => {
            format!(",\"device_loop_frames_min\":{min},\"device_loop_frames_max\":{max}")
        }
        _ => String::new(),
    };
    // The rack counters during the soak, and before it (`start_*`).
    let rack = match (&options.rack, status.racks.first(), start) {
        (Some((platform, name)), Some(rack), Some(start)) => format!(
            ",\"rack\":{{\"plugin\":\"{name}\",\"platform\":\"{platform:?}\",\
             \"state\":\"{:?}\",\"latency_frames\":{},\"misses\":{},\"faults\":{},\
             \"fallbacks\":{},\"replacements\":{},\"start_misses\":{},\"start_faults\":{},\
             \"start_replacements\":{},\"window_cap_us\":{}}}",
            rack.state,
            rack.latency,
            rack.misses - start.misses,
            rack.faults - start.faults,
            rack.fallbacks - start.fallbacks,
            rack.replacements - start.replacements,
            start.misses,
            start.faults,
            start.replacements,
            options
                .rack_window
                .map_or_else(|| "null".to_owned(), |cap| cap.as_micros().to_string()),
        ),
        _ => String::new(),
    };
    println!(
        "{{\"rate\":{rate},\"block\":{period},\"declared_latency_frames\":{},\
         \"measured_frames_min\":{shortest},\"measured_frames_max\":{longest},\
         \"measured_ms_max\":{:.4},\"impulses\":{},\"lost_impulses\":{lost_impulses},\
         \"deadline_misses\":{deadline_misses},\"underruns\":{underruns},\
         \"peak_block_ns\":{peak_block_ns},\"xruns\":{},\"restarts\":{},\
         \"fault\":{},\"workers\":{},\"lead_priority\":\"{:?}\",\"seconds\":{}{device_loop}{rack}}}",
        status.latency,
        ms(longest),
        latencies.len(),
        status.counters.xruns,
        status.restarts,
        status.fault.is_some(),
        status.workers,
        status.lead,
        run_for.as_secs(),
    );
    Ok(())
}
