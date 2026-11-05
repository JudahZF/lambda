//! Headless Lambda engine: serve, pair, calibrate, enumerate devices and render WAV.

mod cli;
mod render;

use std::io::IsTerminal;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use lambda_host::audio::ClockError;
use lambda_host::server::{Server, ServerConfig};
use lambda_host::{Calibration, DataDir, Host, HostConfig, Paths, Settings};
use lambda_host::{ClockStatus, CostSource, HostError, InputStatus};
use sd_notify::NotifyState;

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
        cli::Command::Pair(data) => {
            let opened = lambda_host::server::local::open_pairing(&data.resolve()?)?;
            println!(
                "Pairing code {} (valid for {} seconds). Enter it on the remote UI when it asks for a code.",
                opened.code,
                opened.valid_for.as_secs()
            );
        }
        cli::Command::PairPeer(data, code) => {
            let paths = Paths::open(&data)?;
            let settings = Settings::load(&paths)?;
            let code = code
                .parse()
                .map_err(|_| "the code must be the six digits that lambda-engine pair printed")?;
            lambda_host::redundancy::pair_peer(&paths, &settings, code)?;
            println!(
                "Paired with the other engine. This engine uses the saved token from its next attempt."
            );
        }
        cli::Command::HandOver(data) => {
            lambda_host::server::local::hand_over(&data.resolve()?)?;
            println!(
                "Asked the Tunnel master to switch the group to the other engine. \
                 It takes control when it has every edit."
            );
        }
        cli::Command::Protect(protect) => {
            let paths = Paths::open(&protect.data)?;
            match protect.peer {
                None => println!(
                    "This engine's \"Lambda outputs\": {}. On the other engine, run \
                     lambda-engine protect --peer-endpoint with it.",
                    lambda_host::redundancy::own_endpoints(&paths)?.outputs
                ),
                Some(peer) => {
                    let settings = Settings::load(&paths)?;
                    let reply = lambda_host::redundancy::set_group(
                        &paths,
                        &settings,
                        peer,
                        protect.master,
                    )?;
                    println!(
                        "The Tunnel master has the protected group from media time {}.",
                        reply.at.0
                    );
                }
            }
        }
        cli::Command::Calibrate(data) => calibrate(data)?,
        cli::Command::Devices => {
            let devices = quanta_audio_io::enumerate_devices().map_err(ClockError::from)?;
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

/// Saves the explicit settings options, so the hello and the listener agree
/// next run.
fn save_settings(options: &cli::Serve) -> Result<()> {
    if options.workers.is_some()
        || options.budget.is_some()
        || options.port.is_some()
        || options.name.is_some()
        || !options.midi_inputs.is_empty()
        || !options.tunnel_interfaces.is_empty()
        || !options.aes67.is_empty()
        || options.role != lambda_host::options::RoleOptions::default()
    {
        let paths = Paths::open(&options.data)?;
        let mut settings = Settings::load(&paths)?;
        if let Some(port) = options.port {
            settings.port = port;
        }
        if let Some(name) = &options.name {
            settings.name.clone_from(name);
        }
        if !options.midi_inputs.is_empty() {
            settings.midi_inputs.clone_from(&options.midi_inputs);
        }
        if let Some(a) = options.tunnel_interfaces.first() {
            settings.tunnel_interfaces = Some(lambda_host::tunnel::Interfaces {
                a: *a,
                b: options.tunnel_interfaces.get(1).copied(),
            });
        }
        options.aes67.apply(&mut settings)?;
        if let Some(role) = options.role.role()? {
            settings.role = role;
        }
        settings.workers = options.workers.or(settings.workers);
        settings.budget_percent = options
            .budget
            .and_then(lambda_engine::cost::BudgetPercent::new)
            .or(settings.budget_percent);
        settings.save(&paths)?;
    }
    Ok(())
}

fn serve(options: cli::Serve) -> Result<()> {
    save_settings(&options)?;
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
            bind: std::net::Ipv4Addr::UNSPECIFIED,
            advertise: true,
            pairing: std::io::stdout().is_terminal(),
            data_dir: host.paths().root().to_owned(),
            port: host.settings().port,
            engine_name: host.settings().name.clone(),
            engine_id: host.settings().engine,
        },
    )?;
    server.listen_local()?;
    let port = server.local_addr().port();
    println!(
        "{} listening on port {port}. Press Ctrl-C to stop.",
        host.settings().name,
    );
    if !std::io::stdout().is_terminal() {
        println!("To pair a new client, run lambda-engine pair as this user or root.");
    }
    let status = host.status();
    if let ClockStatus::Waiting { error, .. } = status.clock {
        eprintln!("Audio is waiting: {error}. Control remains available.");
    }
    if let InputStatus::Failed(error) = status.midi {
        eprintln!("MIDI input: {error}. Missing inputs are tried again every 2 s.");
    }
    if let InputStatus::Failed(error) = status.osc {
        eprintln!("OSC input did not start: {error}.");
    }
    // Without NOTIFY_SOCKET (not under systemd), notify sends nothing.
    if let Err(error) = sd_notify::notify(&[
        NotifyState::Ready,
        NotifyState::Status(&format!("Listening on port {port}")),
    ]) {
        eprintln!("Cannot tell systemd that the engine is ready: {error}.");
    }
    let mut watchdog = Watchdog {
        // Check four times per timeout, so one slow control pass does not miss it.
        every: sd_notify::watchdog_enabled().map(|timeout| timeout / 4),
        next: Instant::now(),
        heartbeat: host.heartbeat(),
    };
    let terminal = std::io::stdout().is_terminal();
    let mut shown_code = None;
    let mut unadmitted = None;
    let mut backoff = None;
    let mut role = None;
    while !stopped.load(Ordering::Relaxed) {
        watchdog.keep_alive(&host);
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
            }
        }
        let status = host.status();
        if status.unadmitted != unadmitted {
            if let Some(reasons) = &status.unadmitted {
                eprintln!("The show cannot run on this device; audio is silent: {reasons:?}");
            }
            unadmitted = status.unadmitted;
        }
        let state = status.redundancy.as_ref().map(|report| report.state);
        if state != role {
            if let Some(state) = state {
                println!("Redundancy: {}.", role_text(state));
            }
            role = state;
        }
        report_fault(status.fault, &mut backoff)?;
        if !server.is_running() {
            return Err("the remote-control server stopped".into());
        }
    }
    let _ = sd_notify::notify(&[NotifyState::Stopping]);
    server.stop()?;
    host.shutdown();
    Ok(())
}

/// The redundancy state, for the log.
fn role_text(state: lambda_protocol::RedundancyState) -> &'static str {
    use lambda_protocol::RedundancyState;
    match state {
        RedundancyState::InControl => "in control; edits are accepted",
        RedundancyState::Following => {
            "following the other engine; edits are refused, protected flows only while ready"
        }
    }
}

/// Sends the systemd watchdog keep-alive while the host control loop runs.
/// systemd restarts the engine when the keep-alives stop.
struct Watchdog {
    /// How often to check, if systemd asks for keep-alives.
    every: Option<Duration>,
    next: Instant,
    /// [`Host::heartbeat`] at the last check.
    heartbeat: u64,
}

impl Watchdog {
    fn keep_alive(&mut self, host: &Host) {
        let Some(every) = self.every else {
            return;
        };
        let now = Instant::now();
        if now < self.next {
            return;
        }
        self.next = now + every;
        let heartbeat = host.heartbeat();
        if heartbeat != self.heartbeat {
            self.heartbeat = heartbeat;
            let _ = sd_notify::notify(&[NotifyState::Watchdog]);
        }
    }
}

/// Reports each DSP fault that the host restarts after a backoff, once.
///
/// # Errors
///
/// A halted DSP or a start failure ends `serve`. The host itself retries
/// start failures, but the headless app does not hide them.
fn report_fault(
    fault: Option<Arc<HostError>>,
    reported: &mut Option<Arc<HostError>>,
) -> Result<()> {
    let Some(error) = fault else {
        return Ok(());
    };
    if !matches!(*error, HostError::DspFault { .. }) {
        return Err(format!("the engine stopped: {error}").into());
    }
    if !reported
        .as_ref()
        .is_some_and(|old| Arc::ptr_eq(old, &error))
    {
        eprintln!("The engine stopped: {error}.");
        *reported = Some(error);
    }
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
