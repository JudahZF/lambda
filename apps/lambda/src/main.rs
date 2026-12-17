//! Lambda desktop: Tauri 3 + Chromium (CEF) shell hosting the local engine,
//! remote WebSocket/CBOR server, and operator web UI.

#![allow(
    clippy::needless_pass_by_value,
    reason = "Tauri #[tauri::command] extractors require State<'_, T> by value"
)]

mod cli;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use lambda::bridge::Bridge;
use lambda::connector::{DesktopConnector, FoundEngine, SavedEngine};
use lambda::network::{NetworkState, TunnelNetwork};
use lambda_host::server::{PairingCode, PairingPrompt, Server, ServerConfig};
use lambda_host::{ClockStatus, Host, HostConfig, InputStatus, Paths, Settings};
use lambda_protocol::Access;
use serde::Serialize;
use tauri::Manager;
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::webview::PageLoadEvent;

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
    access: Access,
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
    links: Mutex<Links>,
}

/// The UI's open engine links, by IPC id. A page load of the console
/// closes them all, so a reload leaves no link behind.
#[derive(Default)]
struct Links {
    last: u32,
    open: HashMap<u32, Arc<Bridge>>,
}

/// The webview of the operator console: the one webview that may command
/// the engines. Tauri refuses app commands from a remote origin by itself
/// (no capability names a remote URL), so only the app's own pages reach
/// these commands.
const CONSOLE: &str = "main";
/// Engine links that the UI may hold at once.
const MAX_LINKS: usize = 4;
/// The longest wait of one link poll.
const POLL_WAIT: Duration = Duration::from_millis(500);

fn trusted(webview: &tauri::Webview) -> Result<(), String> {
    if webview.label() == CONSOLE {
        Ok(())
    } else {
        Err("This window cannot control the engine.".into())
    }
}

fn locked<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, String> {
    mutex
        .lock()
        .map_err(|_| "desktop state poisoned".to_owned())
}

fn bridge(state: &DesktopState, link: u32) -> Result<Arc<Bridge>, String> {
    locked(&state.links)?
        .open
        .get(&link)
        .cloned()
        .ok_or_else(|| "The engine link is closed.".to_owned())
}

/// The UI's name for a paired client's access.
fn access_text(access: &Access) -> String {
    match access {
        Access::Full => "full control".into(),
        Access::View => "view only".into(),
        Access::Mix(buses) if buses.len() == 1 => "the mix of 1 bus".into(),
        Access::Mix(buses) => format!("the mix of {} buses", buses.len()),
    }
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
fn desktop_status(
    webview: tauri::Webview,
    state: tauri::State<'_, DesktopState>,
) -> Result<DesktopStatusDto, String> {
    trusted(&webview)?;
    let mut inner = locked(&state.inner)?;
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
        access: access_text(&p.access),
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
fn restart_local_engine(
    webview: tauri::Webview,
    state: tauri::State<'_, DesktopState>,
) -> Result<(), String> {
    trusted(&webview)?;
    state.host.restart();
    Ok(())
}

#[tauri::command]
fn reset_pairing(
    webview: tauri::Webview,
    state: tauri::State<'_, DesktopState>,
) -> Result<(), String> {
    trusted(&webview)?;
    let mut inner = locked(&state.inner)?;
    inner.pairing = None;
    inner
        .server
        .reset_pairing()
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn saved_engines(
    webview: tauri::Webview,
    state: tauri::State<'_, DesktopState>,
) -> Result<Vec<SavedEngine>, String> {
    trusted(&webview)?;
    Ok(locked(&state.inner)?.connector.saved())
}

#[tauri::command]
fn found_engines(
    webview: tauri::Webview,
    state: tauri::State<'_, DesktopState>,
) -> Result<Vec<FoundEngine>, String> {
    trusted(&webview)?;
    Ok(locked(&state.inner)?.connector.found())
}

#[tauri::command]
fn forget_engine(
    webview: tauri::Webview,
    state: tauri::State<'_, DesktopState>,
    address: String,
) -> Result<(), String> {
    trusted(&webview)?;
    locked(&state.inner)?.connector.forget(&address);
    Ok(())
}

#[tauri::command]
fn tunnel_state(
    webview: tauri::Webview,
    state: tauri::State<'_, DesktopState>,
) -> Result<Option<NetworkState>, String> {
    trusted(&webview)?;
    let mut inner = locked(&state.inner)?;
    DesktopState::poll_inner(&mut inner);
    Ok(inner.network.as_mut().map(|net| net.state().clone()))
}

/// Opens an engine link for the UI and returns its id: the in-process
/// local engine when `address` is empty, else a pinned remote engine
/// through `lambda-client`, paired with `code` when it is not empty. The
/// link reports its opens and closes through [`link_poll`].
#[tauri::command(async)]
fn link_open(
    webview: tauri::Webview,
    state: tauri::State<'_, DesktopState>,
    address: String,
    code: String,
) -> Result<u32, String> {
    trusted(&webview)?;
    let mut links = locked(&state.links)?;
    if links.open.len() >= MAX_LINKS {
        return Err("Too many engine links are open.".into());
    }
    let link = {
        let inner = locked(&state.inner)?;
        let (address, code) = (address.trim(), code.trim());
        if address.is_empty() {
            inner.connector.local()
        } else {
            inner
                .connector
                .connect(address, (!code.is_empty()).then(|| code.to_owned()))
        }
    };
    let bridge = Bridge::start(link)?;
    links.last = links.last.wrapping_add(1);
    let id = links.last;
    links.open.insert(id, bridge);
    Ok(id)
}

/// Sends a batch of client messages (see `lambda::bridge`) on a link. The
/// `Lambda-Link` and `Lambda-Generation` headers name the link and the
/// open that the UI saw. Returns how many messages the link took.
#[tauri::command(async)]
fn link_send(
    webview: tauri::Webview,
    state: tauri::State<'_, DesktopState>,
    request: Request<'_>,
) -> Result<usize, String> {
    trusted(&webview)?;
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u32>().ok())
            .ok_or_else(|| format!("The {name} header is missing."))
    };
    let (link, generation) = (header("lambda-link")?, header("lambda-generation")?);
    let bridge = bridge(&state, link)?;
    match request.body() {
        InvokeBody::Raw(batch) => bridge.send(generation, batch),
        // The postMessage IPC, if the webview blocks the IPC protocol.
        InvokeBody::Json(batch) => {
            let batch: Vec<u8> = serde_json::from_value(batch.clone())
                .map_err(|_| "Invalid send batch.".to_owned())?;
            bridge.send(generation, &batch)
        }
    }
}

/// Waits up to [`POLL_WAIT`] for a link's events and returns them as one
/// binary batch (see `lambda::bridge`); empty when nothing happened.
#[tauri::command]
async fn link_poll(
    webview: tauri::Webview,
    state: tauri::State<'_, DesktopState>,
    link: u32,
) -> Result<Response, String> {
    trusted(&webview)?;
    let bridge = bridge(&state, link)?;
    tauri::async_runtime::spawn_blocking(move || bridge.poll(POLL_WAIT))
        .await
        .map_err(|error| error.to_string())?
        .map(Response::new)
}

/// Closes a link. Closing a closed link does nothing.
#[tauri::command(async)]
fn link_close(
    webview: tauri::Webview,
    state: tauri::State<'_, DesktopState>,
    link: u32,
) -> Result<(), String> {
    trusted(&webview)?;
    if let Some(bridge) = locked(&state.links)?.open.remove(&link) {
        bridge.close();
    }
    Ok(())
}

fn close_links(webview: &tauri::Webview) {
    if webview.label() != CONSOLE {
        return;
    }
    let state = webview.state::<DesktopState>();
    if let Ok(mut links) = state.links.lock() {
        for (_, bridge) in links.open.drain() {
            bridge.close();
        }
    }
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
        links: Mutex::default(),
    };

    tauri::Builder::default()
        .runtime(tauri_runtime_cef::Cef::default())
        .manage(desktop_state)
        .on_page_load(|webview, payload| {
            if payload.event() == PageLoadEvent::Started {
                close_links(webview);
            }
        })
        .invoke_handler(tauri::generate_handler![
            desktop_status,
            restart_local_engine,
            reset_pairing,
            saved_engines,
            found_engines,
            forget_engine,
            tunnel_state,
            link_open,
            link_send,
            link_poll,
            link_close,
        ])
        .run(tauri::generate_context!())
        .map_err(|error| error.to_string().into())
}
