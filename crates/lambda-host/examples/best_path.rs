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

use std::env;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use lambda_engine::store::ShowStore;
use lambda_host::host::ClockStatus;
use lambda_host::{Calibration, DataDir, Host, HostConfig, Paths};
use lambda_model::{
    Channel, ChannelId, ClockSource, DirectTap, FxId, FxInstance, FxKind, InputPatch, InsertCount,
    IoChannel, OutputPatch, OutputSource, SampleRate, Show, ShowId, SourceSide, Width, cbor,
};
use lambda_protocol::{
    ClientHello, ClientMessage, EngineMessage, PROTOCOL_VERSION, Request, RequestId, StateMode,
    Subscribe,
};
use quanta_audio_io::{AudioBlock, Callback, Stream, StreamConfig};

const NONE: u64 = u64::MAX;
const RATE: u32 = 96_000;

/// One impulse in flight, in the probe's sample times.
struct Impulse {
    armed: AtomicBool,
    sent: AtomicU64,
    received: AtomicU64,
}

/// A JACK client that sends an armed impulse and finds it in its input.
struct Probe(Arc<Impulse>);

impl Callback for Probe {
    fn process(&mut self, mut block: AudioBlock<'_>) {
        let impulse = &*self.0;
        let time = block.sample_time();
        if impulse.sent.load(Ordering::Acquire) != NONE
            && impulse.received.load(Ordering::Acquire) == NONE
            && let Some(frame) = block
                .input(0)
                .and_then(|input| input.iter().position(|&sample| sample > 0.25))
        {
            impulse
                .received
                .store(time + frame as u64, Ordering::Release);
        }
        if let Some(output) = block.output(0) {
            output.fill(0.0);
            if impulse.armed.swap(false, Ordering::AcqRel) {
                output[0] = 1.0;
                impulse.sent.store(time, Ordering::Release);
            }
        }
    }
}

/// The best-path show on the JACK server `server`.
fn best_path_show(server: &str) -> Show {
    let mut show = Show::new(
        ShowId::generate(),
        "Best-path latency",
        SampleRate::Hz96000,
        ClockSource::Local(server.to_owned()),
    );
    let channel_id = ChannelId::generate();
    let saturation = FxInstance::new(FxId::generate(), FxKind::ToneSaturation, Width::Mono);
    let mut channel = Channel::new(channel_id, "Path", Width::Mono, InsertCount::Four);
    channel.inserts[0] = Some(saturation.id);
    show.channels.push(channel);
    show.fx.push(saturation);
    show.patch.inputs.push(InputPatch {
        channel: channel_id,
        side: SourceSide::A,
        input: IoChannel(0),
    });
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Direct {
            channel: channel_id,
            tap: DirectTap::PostFader,
        },
        output: IoChannel(0),
    });
    show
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
    let [server, seconds] = args.as_slice() else {
        return Err("usage: best_path <jack-server> <seconds>".into());
    };
    let run_for = Duration::from_secs(seconds.parse().map_err(|_| "seconds must be a number")?);
    if env::var("JACK_DEFAULT_SERVER").ok().as_deref() != Some(server.as_str()) {
        return Err("set JACK_DEFAULT_SERVER to the private server name".into());
    }

    let data = env::temp_dir().join(format!("lambda-best-path-{}", std::process::id()));
    let paths = Paths::open(&DataDir::At(data.clone())).map_err(|e| e.to_string())?;
    ShowStore::open(paths.shows())
        .and_then(|store| store.write_running(&cbor::encode(&best_path_show(server))))
        .map_err(|e| e.to_string())?;
    let host = Host::start(HostConfig {
        data: DataDir::At(data.clone()),
        calibration: Calibration::IfMissing,
        plugins: None,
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
    let status = host.status();
    if let Some(reasons) = &status.unadmitted {
        return Err(format!("the show was not admitted: {reasons:?}"));
    }

    let client = host.attach();
    let post = |message| client.send(message).map_err(|e| e.to_string());
    post(ClientMessage::Hello(ClientHello {
        version: PROTOCOL_VERSION,
        token: None,
    }))?;
    post(ClientMessage::Request(
        RequestId(0),
        Request::Subscribe(Subscribe {
            state: StateMode::Off,
            meters: Vec::new(),
            telemetry: true,
            midi: false,
        }),
    ))?;

    let impulse = Arc::new(Impulse {
        armed: AtomicBool::new(false),
        sent: AtomicU64::new(NONE),
        received: AtomicU64::new(NONE),
    });
    let mut probe = Stream::open(
        StreamConfig {
            sample_rate: RATE,
            frames_per_buffer: info.block.get().into(),
            input_channels: 1,
            output_channels: 1,
            auto_connect: false,
            ..StreamConfig::default()
        },
        Probe(Arc::clone(&impulse)),
    )
    .map_err(|e| e.to_string())?;
    let ports = probe.port_names().clone();
    probe
        .connect(&ports.outputs[0], &info.ports.inputs[0])
        .and_then(|()| probe.connect(&info.ports.outputs[0], &ports.inputs[0]))
        .and_then(|()| probe.start())
        .map_err(|e| e.to_string())?;
    // A new path fades in; let it settle before the first impulse.
    thread::sleep(Duration::from_millis(300));

    let mut latencies: Vec<u64> = Vec::new();
    let mut lost_impulses = 0_u64;
    let mut deadline_misses = 0_u64;
    let mut underruns = 0_u64;
    let mut peak_block_ns = 0_u32;
    let soak = Instant::now();
    while soak.elapsed() < run_for {
        impulse.sent.store(NONE, Ordering::Release);
        impulse.received.store(NONE, Ordering::Release);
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
        ) {
            (sent, received) if sent != NONE && received != NONE => {
                latencies.push(received - sent - period);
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
    #[allow(clippy::cast_precision_loss)]
    let ms = |frames: u64| frames as f64 * 1000.0 / f64::from(RATE);
    println!(
        "{{\"rate\":{RATE},\"block\":{period},\"declared_latency_frames\":{},\
         \"measured_frames_min\":{shortest},\"measured_frames_max\":{longest},\
         \"measured_ms_max\":{:.4},\"impulses\":{},\"lost_impulses\":{lost_impulses},\
         \"deadline_misses\":{deadline_misses},\"underruns\":{underruns},\
         \"peak_block_ns\":{peak_block_ns},\"xruns\":{},\"restarts\":{},\
         \"fault\":{},\"workers\":{},\"lead_priority\":\"{:?}\",\"seconds\":{}}}",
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
