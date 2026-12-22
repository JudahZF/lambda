//! Headless Lambda engine: serve, pair, calibrate, enumerate devices and render WAV.

mod cli;
#[cfg(all(
    target_os = "linux",
    target_arch = "x86_64",
    not(target_feature = "avx2")
))]
mod cpu;
mod render;

use std::io::IsTerminal;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use lambda_host::audio::ClockError;
use lambda_host::plugin_settings::{PluginSettings, TableText};
use lambda_host::server::{Server, ServerConfig};
use lambda_host::{Calibration, DataDir, Host, HostConfig, Paths, Settings};
use lambda_host::{ClockStatus, CostSource, HostError, InputStatus};
use sd_notify::NotifyState;

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> ExitCode {
    #[cfg(all(
        target_os = "linux",
        target_arch = "x86_64",
        not(target_feature = "avx2")
    ))]
    cpu::use_v3_build();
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
        cli::Command::Serve(options) => serve(*options)?,
        cli::Command::Pair(data, client) => pair(&data, &client)?,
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
            for (kind, ports) in [
                ("inputs", lambda_host::midi::input_ports()?),
                ("outputs", lambda_host::midi::output_ports()?),
            ] {
                if ports.is_empty() {
                    println!("No MIDI {kind} found.");
                } else {
                    println!("MIDI {kind}:");
                }
                for port in ports {
                    println!("  {port}");
                }
            }
        }
        cli::Command::Render(options) => {
            let rendered = render::render(&options)?;
            println!(
                "Rendered {} frames, {} outputs; engine latency {} frames.",
                rendered.frames, rendered.channels, rendered.latency
            );
        }
        #[cfg(unix)]
        cli::Command::PluginsCheck(options) => plugins_check(&options)?,
        #[cfg(not(unix))]
        cli::Command::PluginsCheck(_) => return Err("plug-ins run on Linux and macOS only".into()),
    }
    Ok(())
}

/// `plugins check`: runs the check, prints the table and writes the report.
#[cfg(unix)]
fn plugins_check(options: &cli::PluginsCheck) -> Result<()> {
    use lambda_host::plugins::check::{self, CheckConfig};

    let config = CheckConfig {
        folder: options.folder.clone(),
        helpers: lambda_host::plugins::helper_dir(),
        rate: lambda_model::SampleRate::try_from(options.rate)?,
        blocks: (options.blocks.iter())
            .map(|&block| {
                lambda_engine::plan::BlockFrames::new(block)
                    .ok_or_else(|| format!("block size {block} is not valid"))
            })
            .collect::<std::result::Result<_, _>>()?,
        block_count: options.block_count,
        timeout: Duration::from_secs(options.timeout_seconds),
    };
    // The Wine scanner scans the prefix and the folders of this variable
    // only. The check sets it for itself in a child process: a process
    // cannot change its own environment without `unsafe`.
    if check::needs_windows_path(&config) {
        let mut paths = vec![std::fs::canonicalize(&config.folder)?];
        if let Some(more) = std::env::var_os(check::WINDOWS_VST3_PATH) {
            paths.extend(std::env::split_paths(&more));
        }
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(std::env::args_os().skip(1))
            .env(check::WINDOWS_VST3_PATH, std::env::join_paths(paths)?)
            .status()?;
        return if status.success() {
            Ok(())
        } else {
            Err(format!("the check stopped: {status}").into())
        };
    }
    eprintln!("Checking the plug-ins in {} ...", config.folder.display());
    let report = check::run(&config, |entry| {
        let name = entry.plugin.as_ref().map_or_else(
            || entry.bundle.display().to_string(),
            |plugin| plugin.name.clone(),
        );
        eprintln!("  {name}: {:.1} s", entry.seconds);
    })?;
    print!("{}", report.table());
    if let Some(path) = &options.report {
        std::fs::write(path, serde_json::to_string_pretty(&report)?)?;
        println!("Report: {}", path.display());
    }
    Ok(())
}

/// Saves the explicit plug-in options in the plug-in settings, and returns
/// the settings in use.
fn save_plugin_settings(options: &cli::Serve) -> Result<PluginSettings> {
    if options.plugin_cores.is_some() && !cfg!(target_os = "linux") {
        return Err("--plugin-cores is for Linux: this system has no core pinning".into());
    }
    let paths = Paths::open(&options.data)?;
    let mut settings = PluginSettings::load(&paths)?;
    if options.plugin_cores.is_some()
        || options.plugin_workers.is_some()
        || !options.qualify.is_empty()
        || options.plugin_costs.is_some()
    {
        if let Some(cores) = &options.plugin_cores {
            settings.cores.clone_from(cores);
        }
        if let Some(workers) = options.plugin_workers {
            settings.max_workers = workers;
        }
        if !options.qualify.is_empty() {
            settings.table = Some(options.qualify.clone());
        }
        if let Some((path, force)) = &options.plugin_costs {
            let import = settings
                .import_report(path, *force)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let from = if import.foreign {
                ", from another machine (marked foreign)"
            } else {
                ""
            };
            println!(
                "Imported {} plug-in costs from {}{from}.",
                import.stored,
                path.display()
            );
        }
        settings.save(&paths)?;
    }
    Ok(settings)
}

/// Prints the plug-in supervisor's messages after the first `shown`.
fn print_notes(host: &Host, shown: &mut usize) {
    #[cfg(unix)]
    if let Some(plugins) = host.plugins() {
        for note in plugins.notes(*shown) {
            println!("Plug-ins: {note}.");
            *shown += 1;
        }
    }
    #[cfg(not(unix))]
    let _ = (host, shown);
}

/// Prints the qualification table, and the plug-in cores (Linux) or the
/// worker cap (macOS). Other systems run no plug-ins.
fn print_plugins(plugins: &PluginSettings) {
    if !cfg!(unix) {
        return;
    }
    print!(
        "{}",
        TableText {
            table: &plugins.table(),
            default: plugins.table.is_none(),
        }
    );
    if !cfg!(target_os = "linux") {
        println!(
            "The system places the plug-in workers (no plug-in cores), at most {} worker processes.",
            plugins.max_workers
        );
    } else if plugins.cores.is_empty() {
        println!("No plug-in cores: racks are refused. Set them with --plugin-cores.");
    } else {
        println!(
            "Plug-in cores {:?}, at most {} worker processes.",
            plugins.cores, plugins.max_workers
        );
    }
    println!(
        "Plug-in costs: {} imported (admission counts them), {} learned (advisory; \
         plug-ins without an imported cost are admitted).",
        plugins.imported.len(),
        plugins.learned.len()
    );
}

/// Saves the explicit settings options, so the hello and the listener agree
/// next run. Returns the plug-in settings in use.
fn save_settings(options: &cli::Serve) -> Result<PluginSettings> {
    if options.workers.is_some()
        || options.budget.is_some()
        || options.port.is_some()
        || options.name.is_some()
        || !options.midi_inputs.is_empty()
        || !options.midi_outputs.is_empty()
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
        if !options.midi_outputs.is_empty() {
            settings.midi_outputs.clone_from(&options.midi_outputs);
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
    save_plugin_settings(options)
}

/// Prints a pairing code of the engine that serves `data`, for `client`.
fn pair(data: &DataDir, client: &lambda_host::server::local::PairFor) -> Result<()> {
    use lambda_host::server::local::PairFor;
    let opened = lambda_host::server::local::open_pairing(&data.resolve()?, client)?;
    let access = match client {
        PairFor::Full => "full control".to_owned(),
        PairFor::View => "view only".to_owned(),
        PairFor::Mix(buses) => format!("the mix of {}", buses.join(", ")),
    };
    println!(
        "Pairing code {} (valid for {} seconds) for a client with {access}. Enter it on the remote UI when it asks for a code.",
        opened.code,
        opened.valid_for.as_secs()
    );
    Ok(())
}

/// Prints a pairing request, its access, and how to give another access.
fn print_prompt(prompt: &lambda_host::server::PairingPrompt) {
    let access = match prompt.access {
        lambda_protocol::Access::Full => "full control",
        lambda_protocol::Access::Mix(_) => "a mix",
        lambda_protocol::Access::View => "view only",
    };
    println!(
        "Pairing request from {}: code {} (valid for {} seconds), for {access}. \
         For more, run lambda-engine pair (full control) or pair --mix BUS \
         in another shell and give the client the new code it prints.",
        prompt.client_name,
        prompt.code,
        prompt.valid_for.as_secs()
    );
}

/// Prints how to pair, the plug-in table and the inputs that did not start.
fn print_start(host: &Host, plugins: &PluginSettings) {
    if !std::io::stdout().is_terminal() {
        println!("To pair a new client, run lambda-engine pair as this user or root.");
    }
    print_plugins(plugins);
    let status = host.status();
    if let Some(recovery) = &status.recovery {
        let runs = match recovery.generation {
            Some(generation) => format!("autosave generation {generation} runs in its place"),
            None => "no autosave loaded, so a new show runs".to_owned(),
        };
        let kept = match recovery.moved.as_slice() {
            [] => " The file could not be moved aside.".to_owned(),
            moved => format!(" Kept: {}.", moved.join(", ")),
        };
        eprintln!(
            "The last running show did not load ({}); {runs}.{kept}",
            recovery.reason
        );
    }
    if let ClockStatus::Waiting { error, .. } = status.clock {
        eprintln!("Audio is waiting: {error}. Control remains available.");
    }
    if let InputStatus::Failed(error) = status.midi {
        eprintln!("MIDI: {error}. Missing ports are tried again every 2 s.");
    }
    if let InputStatus::Failed(error) = status.osc {
        eprintln!("OSC input did not start: {error}.");
    }
}

fn serve(options: cli::Serve) -> Result<()> {
    let plugins = save_settings(&options)?;
    let stopped = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&stopped);
    ctrlc::set_handler(move || signal.store(true, Ordering::Relaxed))?;
    let host = Host::start(HostConfig {
        data: options.data,
        calibration: Calibration::IfMissing,
        #[cfg(unix)]
        plugins: Some(lambda_host::plugins::helper_dir()),
        fake_preamps: options
            .fake_preamps
            .map(lambda_host::preamp::FakePreamps::new),
        phonon_draft: options.phonon_draft.unwrap_or(false),
        ..HostConfig::default()
    })?;
    let web = options.web.is_some();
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
            web: options.web,
        },
    )?;
    server.listen_local()?;
    let port = server.local_addr().port();
    println!(
        "{} listening on port {port}. Press Ctrl-C to stop.",
        host.settings().name,
    );
    if web {
        println!("The web client is at https://<this host>:{port}/.");
    }
    print_start(&host, &plugins);
    let mut notes = 0;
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
                print_prompt(&prompt);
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
        print_notes(&host, &mut notes);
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
        ..HostConfig::default()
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
