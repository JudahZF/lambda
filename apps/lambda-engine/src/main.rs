//! Headless Lambda engine: serve, calibrate, enumerate devices and render WAV.

mod cli;
mod render;

use std::io::IsTerminal;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use lambda_host::server::{Server, ServerConfig};
use lambda_host::{Calibration, DataDir, Host, HostConfig, Paths, Settings};
use lambda_host::{ClockStatus, CostSource, InputStatus};

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> ExitCode {
    let command = match cli::parse(std::env::args_os().skip(1)) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{error}\nUse lambda-engine --help for usage.");
            return ExitCode::from(2);
        }
    };
    match run(command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Lambda engine: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: cli::Command) -> Result<()> {
    match command {
        cli::Command::Help => println!("{}", cli::HELP),
        cli::Command::Serve(options) => serve(options)?,
        cli::Command::Calibrate(data) => calibrate(data)?,
        cli::Command::Devices => {
            let devices = quanta_audio_io::enumerate_devices()?;
            if devices.is_empty() {
                println!("No audio devices found.");
            }
            for device in devices {
                println!(
                    "{} [{}]: {} inputs, {} outputs",
                    device.name, device.uid, device.input_channels, device.output_channels
                );
                for rate in device.sample_rates {
                    println!("  Rate: {} to {} Hz", rate.minimum, rate.maximum);
                }
                if let Some(block) = device.buffer_sizes {
                    println!("  Block: {} to {} frames", block.minimum, block.maximum);
                }
            }
        }
        cli::Command::Midi => {
            let ports = lambda_host::midi::input_ports()?;
            if ports.is_empty() {
                println!("No MIDI inputs found.");
            }
            for port in ports {
                println!("{port}");
            }
        }
        cli::Command::Render(options) => {
            let rendered = render::render(&options)?;
            println!(
                "Rendered {} frames, {} outputs; engine latency {} frames.",
                rendered.frames, rendered.channels, rendered.latency
            );
        }
    }
    Ok(())
}

fn serve(options: cli::Serve) -> Result<()> {
    // Explicit settings options persist, so the hello and listener agree next run.
    if options.port.is_some()
        || options.name.is_some()
        || !options.midi_inputs.is_empty()
        || !options.tunnel_interfaces.is_empty()
    {
        let paths = Paths::open(&options.data)?;
        let mut settings = Settings::load(&paths)?;
        if let Some(port) = options.port {
            settings.port = port;
        }
        if let Some(name) = options.name {
            settings.name = name;
        }
        if !options.midi_inputs.is_empty() {
            settings.midi_inputs = options.midi_inputs;
        }
        if let Some(a) = options.tunnel_interfaces.first() {
            settings.tunnel_interfaces = Some(lambda_host::tunnel::Interfaces {
                a: *a,
                b: options.tunnel_interfaces.get(1).copied(),
            });
        }
        settings.save(&paths)?;
    }
    let stopped = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&stopped);
    ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))?;
    let host = Host::start(HostConfig {
        data: options.data,
        calibration: Calibration::IfMissing,
    })?;
    let mut server = Server::start(
        host.hub(),
        ServerConfig {
            data_dir: host.paths().root().to_owned(),
            port: host.settings().port,
            engine_name: host.settings().name.clone(),
            engine_id: host.settings().engine,
        },
    )?;
    println!(
        "{} listening on port {}. Press Ctrl-C to stop.",
        host.settings().name,
        server.local_addr().port()
    );
    let status = host.status();
    if let ClockStatus::Waiting { error, .. } = status.clock {
        eprintln!("Audio is waiting: {error}. Control remains available.");
    }
    if let InputStatus::Failed(error) = status.midi {
        eprintln!("MIDI input did not start: {error}.");
    }
    if let InputStatus::Failed(error) = status.osc {
        eprintln!("OSC input did not start: {error}.");
    }
    let terminal = std::io::stdout().is_terminal();
    let mut shown_code = None;
    let mut unadmitted = None;
    while !stopped.load(Ordering::Relaxed) {
        if let Some(prompt) = server.recv_pairing_timeout(Duration::from_millis(100))
            && shown_code != Some(prompt.code)
        {
            shown_code = Some(prompt.code);
            if terminal {
                println!(
                    "Pairing request from {}: code {} (valid for {} seconds).",
                    prompt.client_name,
                    prompt.code,
                    prompt.valid_for.as_secs()
                );
            } else {
                eprintln!(
                    "Pairing requested. Read the code in the desktop engine window, or restart lambda-engine serve in an interactive terminal. Codes are not written to logs."
                );
            }
        }
        let status = host.status();
        if status.unadmitted != unadmitted {
            if let Some(reasons) = &status.unadmitted {
                eprintln!("The show cannot run on this device; audio is silent: {reasons:?}");
            }
            unadmitted = status.unadmitted;
        }
        if let Some(error) = status.fault {
            return Err(format!("the engine stopped: {error}").into());
        }
        if !server.is_running() {
            return Err("the remote-control server stopped".into());
        }
    }
    server.stop()?;
    host.shutdown();
    Ok(())
}

fn calibrate(data: DataDir) -> Result<()> {
    let host = Host::start(HostConfig {
        data,
        calibration: Calibration::Always,
    })?;
    let status = host.status();
    let clock = match status.clock {
        ClockStatus::Running(clock) => clock,
        ClockStatus::Waiting { error, .. } => {
            return Err(format!("cannot calibrate without a clock: {error}").into());
        }
    };
    let path = host
        .paths()
        .calibration_table(status.plan.rate, status.plan.block, status.workers);
    if status.costs != CostSource::Measured {
        return Err("the calibration was not measured and stored".into());
    }
    host.shutdown();
    println!(
        "Calibrated {} at {} Hz, {} frames, {} workers. Stored {}.",
        clock.device,
        status.plan.rate.hz(),
        status.plan.block.get(),
        status.workers,
        path.display()
    );
    Ok(())
}
