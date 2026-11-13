//! Runs the running show of a data directory on its clock for a time and
//! prints what the session got: the device, rate, block, latency, DSP
//! thread priorities, clock counters and engine telemetry. For a first run
//! on a new device. It has no network listener.
//!
//! ```sh
//! mkdir -p DATA_DIR/shows
//! cargo run -p lambda-model --example starter_show -- \
//!     main-only 0 2 BuiltInSpeakerDevice DATA_DIR/shows/running.show
//! cargo run -p lambda-host --example session_report -- DATA_DIR 30 [BLOCK]
//! ```
//!
//! The data directory must already have a running show
//! (`shows/running.show`; the `starter_show` example of `lambda-model`
//! writes one). This example never makes the first show of a new data
//! directory, because that show is on the default device and has a
//! channel per input. With `BLOCK`, it then changes the block size setting
//! through the host settings request, as a client does, and runs the new
//! session for the same time.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use lambda_host::clients::ClientHandle;
use lambda_host::host::ClockStatus;
use lambda_host::{Calibration, DataDir, Host, HostConfig};
use lambda_protocol::{
    ClientHello, ClientMessage, EngineMessage, HostChange, HostRequest, PROTOCOL_VERSION, Request,
    RequestId, Response, StateMode, Subscribe,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("session_report: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let [data, seconds, rest @ ..] = args.as_slice() else {
        return Err("usage: session_report DATA_DIR SECONDS [BLOCK]".into());
    };
    let data = PathBuf::from(data);
    if !data.join("shows/running.show").is_file() {
        return Err("write a running show first (shows/running.show)".into());
    }
    let run_for = Duration::from_secs(seconds.parse().map_err(|_| "SECONDS is a number")?);
    let block = match rest {
        [] => None,
        [block] => Some(block.parse::<u16>().map_err(|_| "BLOCK is a number")?),
        _ => return Err("too many arguments".into()),
    };
    // Host::start measures a cost table first, if it has none.
    let begun = Instant::now();
    let host = Host::start(HostConfig {
        data: DataDir::At(data),
        calibration: Calibration::IfMissing,
        ..HostConfig::default()
    })
    .map_err(|e| e.to_string())?;
    let client = host.attach();
    client
        .send(ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: None,
        }))
        .map_err(|e| e.to_string())?;
    let result = report(&host, &client, run_for, None, begun).and_then(|()| {
        let Some(block) = block else {
            return Ok(());
        };
        let begun = Instant::now();
        let answer = request(
            &client,
            2,
            Request::Host(HostRequest::Change(vec![HostChange::Block(block)])),
        )?;
        println!("block {block}: {answer:?}");
        report(&host, &client, run_for, Some(host.status().run), begun)
    });
    let started = Instant::now();
    host.shutdown();
    println!("shut down in {} ms", started.elapsed().as_millis());
    result
}

/// Waits for a running clock in a session after `after`, subscribes to
/// telemetry, runs for `run_for` and prints the session. `begun` is when
/// the session was asked for.
fn report(
    host: &Host,
    client: &ClientHandle,
    run_for: Duration,
    after: Option<lambda_protocol::RunId>,
    begun: Instant,
) -> Result<(), String> {
    let started = Instant::now();
    let info = loop {
        let status = host.status();
        match status.clock {
            ClockStatus::Running(info) if Some(status.run) != after => break info,
            ClockStatus::Waiting { error, .. } if started.elapsed() > Duration::from_mins(2) => {
                return Err(format!("the clock did not run: {error}"));
            }
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    println!(
        "clock open after {} ms: {info:?}",
        begun.elapsed().as_millis()
    );
    if let Response::HostSettings { settings, .. } =
        request(client, 0, Request::Host(HostRequest::Read))?
    {
        println!(
            "settings: block {}, device blocks {:?}",
            settings.block, settings.blocks
        );
    }
    request(
        client,
        1,
        Request::Subscribe(Subscribe {
            state: StateMode::Off,
            meters: Vec::new(),
            telemetry: true,
            midi: false,
            ..Subscribe::default()
        }),
    )?;
    let (mut misses, mut underruns, mut peak_ns) = (0, 0, 0);
    let soak = Instant::now();
    while soak.elapsed() < run_for {
        if let Ok(Some(EngineMessage::Telemetry(telemetry))) =
            client.recv_timeout(Duration::from_millis(50))
        {
            misses = telemetry.deadline_misses;
            underruns = telemetry.underruns;
            peak_ns = peak_ns.max(telemetry.block.max_ns);
        }
    }
    let status = host.status();
    println!(
        "after {} s: latency {} frames, workers {}, lead {:?}, helpers {:?}, costs {:?}, \
         blocks {}, xruns {}, restarts {}, fault {:?}, unadmitted {:?}; \
         deadline misses {misses}, underruns {underruns}, peak block {peak_ns} ns",
        run_for.as_secs(),
        status.latency,
        status.workers,
        status.lead,
        status.helpers,
        status.costs,
        status.counters.blocks,
        status.counters.xruns,
        status.restarts,
        status.fault,
        status.unadmitted,
    );
    Ok(())
}

/// Sends `request` and waits for its response; drops other messages.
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
