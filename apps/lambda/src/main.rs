//! Lambda desktop: Tauri 3 + Chromium (CEF) shell hosting the local engine,
//! remote WebSocket/CBOR server, and operator web UI.

#![allow(
    clippy::needless_pass_by_value,
    reason = "Tauri #[tauri::command] extractors require State<'_, T> by value"
)]

mod cli;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use lambda::connector::{DesktopConnector, FoundEngine, SavedEngine};
use lambda::network::{NetworkState, TunnelNetwork};
use lambda_host::server::{PairingCode, PairingPrompt, Server, ServerConfig};
use lambda_host::{ClockStatus, Host, HostConfig, InputStatus, Paths, Settings};
use serde::Serialize;

#[tauri_runtime_cef::cef_entry_point]
fn main() -> ExitCode {
    let options = match cli::parse(std::env::args_os().skip(1)) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}\nUse lambda --help for usage.");
            return ExitCode::from(2);
        }
    };
    if options.help {
        println!("{}", cli::HELP);
        return ExitCode::SUCCESS;
    }
    match run(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Lambda: {error}");
            ExitCode::FAILURE
        }
    }
}

fn save_host_options(options: &cli::Options) -> Result<(), Box<dyn std::error::Error>> {
    if options.port.is_some()
        || options.workers.is_some()
        || options.budget.is_some()
        || !options.midi_inputs.is_empty()
        || !options.midi_outputs.is_empty()
        || !options.tunnel_interfaces.is_empty()
        || !options.aes67.is_empty()
    {
        let paths = Paths::open(&options.data)?;
        let mut settings = Settings::load(&paths)?;
        if let Some(port) = options.port {
            settings.port = port;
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
        settings.workers = options.workers.or(settings.workers);
        settings.budget_percent = options
            .budget
            .and_then(lambda_host::BudgetPercent::new)
            .or(settings.budget_percent);
        settings.save(&paths)?;
    }
    if options.plugin_cores.is_some() && !cfg!(target_os = "linux") {
        return Err("--plugin-cores is for Linux: this system has no core pinning".into());
    }
    if options.plugin_cores.is_some()
        || options.plugin_workers.is_some()
        || !options.qualify.is_empty()
        || options.plugin_costs.is_some()
    {
        let paths = Paths::open(&options.data)?;
        let mut plugins = lambda_host::plugin_settings::PluginSettings::load(&paths)?;
        if let Some(cores) = &options.plugin_cores {
            plugins.cores.clone_from(cores);
        }
        if let Some(workers) = options.plugin_workers {
            plugins.max_workers = workers;
        }
        if !options.qualify.is_empty() {
            plugins.table = Some(options.qualify.clone());
        }
        if let Some((path, force)) = &options.plugin_costs {
            plugins
                .import_report(path, *force)
                .map_err(|error| format!("{}: {error}", path.display()))?;
        }
        plugins.save(&paths)?;
    }
    Ok(())
}

struct Pairing {
    name: String,
    code: PairingCode,
    expires: Instant,
    access: lambda_protocol::Access,
}

impl From<PairingPrompt> for Pairing {
    fn from(prompt: PairingPrompt) -> Self {
        Self {
            name: prompt.client_name,
            code: prompt.code,
            expires: Instant::now() + prompt.valid_for,
            access: prompt.access,
        }
    }
}

#[derive(Serialize)]
struct PairingDto {
    name: String,
    code: String,
    expires_in_secs: u64,
    access: String,
}

#[derive(Serialize)]
struct HostNoticeDto {
    level: &'static str,
    title: &'static str,
    message: String,
}

#[derive(Serialize)]
struct DesktopStatusDto {
    engine_name: String,
    local_port: u16,
    remote_target: Option<String>,
    server_running: bool,
    pairing: Option<PairingDto>,
    notices: Vec<HostNoticeDto>,
}

struct DesktopInner {
    server: Server,
    connector: DesktopConnector,
    pairing: Option<Pairing>,
    error: Option<String>,
    network_rx: mpsc::Receiver<lambda_host::tunnel::TunnelControl>,
    network: Option<TunnelNetwork>,
}

struct DesktopState {
    host: Arc<Host>,
    remote_target: Option<String>,
    local_port: u16,
    inner: Mutex<DesktopInner>,
}

impl DesktopState {
    fn poll_inner(inner: &mut DesktopInner) {
        if inner.network.is_none()
            && let Ok(control) = inner.network_rx.try_recv()
        {
            let mut net = TunnelNetwork::new(control);
            net.refresh();
            inner.network = Some(net);
        }
        while let Some(prompt) = inner.server.try_pairing() {
            inner.pairing = Some(prompt.into());
        }
        if inner
            .pairing
            .as_ref()
            .is_some_and(|pairing| pairing.expires <= Instant::now())
        {
            inner.pairing = None;
        }
    }
}

#[tauri::command]
fn desktop_status(state: tauri::State<'_, DesktopState>) -> Result<DesktopStatusDto, String> {
    let mut inner = state
        .inner
        .lock()
        .map_err(|_| "desktop state poisoned".to_owned())?;
    DesktopState::poll_inner(&mut inner);
    let mut notices = Vec::new();
    if let Some(error) = &inner.error {
        notices.push(HostNoticeDto {
            level: "fault",
            title: "Pairing",
            message: error.clone(),
        });
    }
    if !inner.server.is_running() {
        notices.push(HostNoticeDto {
            level: "fault",
            title: "Remote control",
            message: "The server stopped.".into(),
        });
    }
    let status = state.host.status();
    if let Some(error) = status.fault {
        notices.push(HostNoticeDto {
            level: "fault",
            title: "Local engine",
            message: error.to_string(),
        });
    } else if let ClockStatus::Waiting { error, .. } = status.clock {
        notices.push(HostNoticeDto {
            level: "warn",
            title: "Local audio",
            message: format!("Waiting for the clock: {error}. Controls work; audio is silent."),
        });
    }
    if let InputStatus::Failed(error) = status.midi {
        notices.push(HostNoticeDto {
            level: "warn",
            title: "Local MIDI",
            message: error.to_string(),
        });
    }
    if let InputStatus::Failed(error) = status.osc {
        notices.push(HostNoticeDto {
            level: "warn",
            title: "Local OSC input",
            message: error.to_string(),
        });
    }
    let pairing = inner.pairing.as_ref().map(|p| PairingDto {
        name: p.name.clone(),
        code: p.code.to_string(),
        expires_in_secs: p
            .expires
            .saturating_duration_since(Instant::now())
            .as_secs(),
        access: format!("{:?}", p.access),
    });
    Ok(DesktopStatusDto {
        engine_name: state.host.settings().name.clone(),
        local_port: state.local_port,
        remote_target: state.remote_target.clone(),
        server_running: inner.server.is_running(),
        pairing,
        notices,
    })
}

#[tauri::command]
fn restart_local_engine(state: tauri::State<'_, DesktopState>) {
    state.host.restart();
}

#[tauri::command]
fn reset_pairing(state: tauri::State<'_, DesktopState>) -> Result<(), String> {
    let mut inner = state
        .inner
        .lock()
        .map_err(|_| "desktop state poisoned".to_owned())?;
    inner.pairing = None;
    inner
        .server
        .reset_pairing()
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn saved_engines(state: tauri::State<'_, DesktopState>) -> Result<Vec<SavedEngine>, String> {
    let inner = state
        .inner
        .lock()
        .map_err(|_| "desktop state poisoned".to_owned())?;
    Ok(inner.connector.saved())
}

#[tauri::command]
fn found_engines(state: tauri::State<'_, DesktopState>) -> Result<Vec<FoundEngine>, String> {
    let inner = state
        .inner
        .lock()
        .map_err(|_| "desktop state poisoned".to_owned())?;
    Ok(inner.connector.found())
}

#[tauri::command]
fn forget_engine(state: tauri::State<'_, DesktopState>, address: String) -> Result<(), String> {
    let inner = state
        .inner
        .lock()
        .map_err(|_| "desktop state poisoned".to_owned())?;
    inner.connector.forget(&address);
    Ok(())
}

#[tauri::command]
fn tunnel_state(state: tauri::State<'_, DesktopState>) -> Result<Option<NetworkState>, String> {
    let mut inner = state
        .inner
        .lock()
        .map_err(|_| "desktop state poisoned".to_owned())?;
    DesktopState::poll_inner(&mut inner);
    Ok(inner.network.as_mut().map(|net| net.state().clone()))
}

fn web_dist_dir() -> Option<PathBuf> {
    let candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web/dist");
    candidate.join("index.html").is_file().then_some(candidate)
}

fn run(options: cli::Options) -> Result<(), Box<dyn std::error::Error>> {
    save_host_options(&options)?;
    let host = Arc::new(Host::start(HostConfig {
        data: options.data,
        #[cfg(unix)]
        plugins: Some(lambda_host::plugins::helper_dir()),
        fake_preamps: options
            .fake_preamps
            .map(lambda_host::preamp::FakePreamps::new),
        ..HostConfig::default()
    })?);
    let server = Server::start(
        host.hub(),
        ServerConfig {
            bind: std::net::Ipv4Addr::UNSPECIFIED,
            advertise: true,
            pairing: true,
            data_dir: host.paths().root().to_owned(),
            port: host.settings().port,
            engine_name: host.settings().name.clone(),
            engine_id: host.settings().engine,
            web: web_dist_dir(),
        },
    )?;
    let local_port = server.local_addr().port();
    let connector = DesktopConnector::new(host.hub(), host.paths().remote_clients().to_owned())?;
    let (network_tx, network_rx) = mpsc::sync_channel(1);
    let network_host = Arc::downgrade(&host);
    if host.settings().tunnel_interfaces.is_some() {
        std::thread::Builder::new()
            .name("lambda-network-open".into())
            .spawn(move || {
                loop {
                    let Some(host) = network_host.upgrade() else {
                        return;
                    };
                    if let Ok(control) = host.tunnel_control() {
                        let _ = network_tx.send(control);
                        return;
                    }
                    drop(host);
                    std::thread::park_timeout(Duration::from_secs(1));
                }
            })?;
    }

    let desktop_state = DesktopState {
        host,
        remote_target: options.remote,
        local_port,
        inner: Mutex::new(DesktopInner {
            server,
            connector,
            pairing: None,
            error: None,
            network_rx,
            network: None,
        }),
    };

    tauri::Builder::default()
        .runtime(tauri_runtime_cef::Cef::default())
        .manage(desktop_state)
        .invoke_handler(tauri::generate_handler![
            desktop_status,
            restart_local_engine,
            reset_pairing,
            saved_engines,
            found_engines,
            forget_engine,
            tunnel_state,
        ])
        .run(tauri::generate_context!())
        .map_err(|error| error.to_string().into())
}
