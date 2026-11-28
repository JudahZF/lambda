//! Lambda desktop: the local host, the operator UI and remote connections.

mod cli;

use std::process::ExitCode;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use eframe::egui;
use lambda::connector::DesktopConnector;
use lambda::files::DesktopFiles;
use lambda::network::TunnelNetwork;
use lambda_host::server::{PairingCode, PairingPrompt, Server, ServerConfig};
use lambda_host::{ClockStatus, InputStatus};
use lambda_host::{Host, HostConfig, Paths, Settings};
use lambda_ui::{
    Connector, DisplayScale, HostAction, HostNotice, HostState, LambdaApp, NoticeAction,
    NoticeLevel, PairingAction, PairingRequest, Screen, TouchMode,
    screens::personal::{groups_from_text, groups_text},
};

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
            web: None,
        },
    )?;
    let mut connector =
        DesktopConnector::new(host.hub(), host.paths().remote_clients().to_owned())?;
    let link = match &options.remote {
        Some(address) => connector.connect(address, None),
        None => connector.local(),
    };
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
    // The UI's touch mode of this client, kept beside the host's settings.
    let touch_file = host.paths().root().join("ui-touch-mode");
    let touch = std::fs::read_to_string(&touch_file)
        .ok()
        .and_then(|word| TouchMode::from_word(word.trim()))
        .unwrap_or_default();
    // The UI's display scale of this client, kept the same way.
    let scale_file = host.paths().root().join("ui-display-scale");
    let scale = std::fs::read_to_string(&scale_file)
        .ok()
        .and_then(|word| DisplayScale::from_word(word.trim()))
        .unwrap_or_default();
    // The personal mix's groups of this client, kept the same way.
    let groups_file = host.paths().root().join("ui-send-groups");
    let groups = std::fs::read_to_string(&groups_file).unwrap_or_default();
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Lambda")
            .with_inner_size([1600.0, 920.0])
            .with_min_inner_size([1200.0, 720.0]),
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        "Lambda",
        native,
        Box::new(move |creation| {
            let mut ui = LambdaApp::new(&creation.egui_ctx, link, None)
                .with_connector(Box::new(connector))
                .with_files(Box::new(DesktopFiles::new(creation.egui_ctx.clone())));
            ui.view_mut().touch = touch;
            ui.view_mut().scale = scale;
            ui.view_mut().personal.groups = groups_from_text(&groups);
            if let Some(address) = options.remote {
                let view = ui.view_mut();
                view.screen = Screen::Connect;
                view.connect.address.clone_from(&address);
                view.connect.current = Some(address);
            }
            Ok(Box::new(DesktopApp {
                ui: Some(ui),
                server,
                host,
                pairing: None,
                error: None,
                network_attached: false,
                network: network_rx,
                touch: (touch_file, touch),
                scale: (scale_file, scale),
                groups: (groups_file, groups),
            }))
        }),
    )
    .map_err(|error| error.to_string().into())
}

struct Pairing {
    name: String,
    code: PairingCode,
    expires: Instant,
    /// What the client that enters the code may change, as the server has it.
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

struct DesktopApp {
    ui: Option<LambdaApp>,
    server: Server,
    host: Arc<Host>,
    pairing: Option<Pairing>,
    error: Option<String>,
    network_attached: bool,
    network: mpsc::Receiver<lambda_host::tunnel::TunnelControl>,
    /// The file of the UI's touch mode, and the mode that it holds.
    touch: (std::path::PathBuf, TouchMode),
    /// The file of the UI's display scale, and the scale that it holds.
    scale: (std::path::PathBuf, DisplayScale),
    /// The file of the personal mix's groups, and the text that it holds.
    groups: (std::path::PathBuf, String),
}

impl eframe::App for DesktopApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if !self.network_attached
            && let Ok(control) = self.network.try_recv()
            && let Some(app) = self.ui.take()
        {
            self.ui = Some(app.with_network(Box::new(TunnelNetwork::new(control))));
            self.network_attached = true;
        }
        while let Some(prompt) = self.server.try_pairing() {
            self.pairing = Some(prompt.into());
        }
        if self
            .pairing
            .as_ref()
            .is_some_and(|pairing| pairing.expires <= Instant::now())
        {
            self.pairing = None;
        }
        let state = self.host_state();
        let action = self
            .ui
            .as_mut()
            .and_then(|app| app.frame_with_host(ui, &state));
        if let Some(mode) = (self.ui.as_ref())
            .map(LambdaApp::touch_mode)
            .filter(|mode| *mode != self.touch.1)
        {
            self.touch.1 = mode;
            if let Err(error) = std::fs::write(&self.touch.0, mode.word()) {
                self.error = Some(format!("The touch mode was not saved: {error}"));
            }
        }
        if let Some(scale) = (self.ui.as_ref())
            .map(LambdaApp::display_scale)
            .filter(|scale| *scale != self.scale.1)
        {
            self.scale.1 = scale;
            if let Err(error) = std::fs::write(&self.scale.0, scale.word()) {
                self.error = Some(format!("The display scale was not saved: {error}"));
            }
        }
        if let Some(groups) = (self.ui.as_ref())
            .map(|app| groups_text(app.send_groups()))
            .filter(|groups| *groups != self.groups.1)
        {
            if let Err(error) = std::fs::write(&self.groups.0, &groups) {
                self.error = Some(format!("The groups were not saved: {error}"));
            }
            self.groups.1 = groups;
        }
        match action {
            Some(HostAction::Pairing(PairingAction::Reset)) => {
                if let Err(error) = self.server.reset_pairing() {
                    self.error = Some(error.to_string());
                }
                self.pairing = None;
            }
            Some(HostAction::Pairing(PairingAction::Dismiss)) => self.pairing = None,
            Some(HostAction::Pairing(PairingAction::Access(access))) => {
                // The prompt shows what the server took, not the click.
                match self.server.set_pairing_access(access) {
                    Ok(Some(access)) => {
                        if let Some(pairing) = &mut self.pairing {
                            pairing.access = access;
                        }
                    }
                    Ok(None) => self.pairing = None,
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
            Some(HostAction::Notice(NoticeAction::RestartEngine)) => self.host.restart(),
            // The app sends the return to its engine itself.
            Some(HostAction::Notice(
                NoticeAction::ReturnToMain
                | NoticeAction::DismissRecovery
                | NoticeAction::OpenSetup
                | NoticeAction::MeasureCosts
                | NoticeAction::ConfirmMeasure,
            ))
            | None => {}
        }
        // Both links and pairing prompts are polled, also while the pointer is idle.
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }
}

impl DesktopApp {
    /// The desktop's own notices and pairing request. The app shows the
    /// host report of the engine it talks to. While that engine is remote,
    /// or the local link has no report yet (a hello waits while the local
    /// engine is down), the local engine's state shows from the host here,
    /// so a fault keeps its Restart action.
    fn host_state(&self) -> HostState {
        let mut state = HostState {
            pairing: self.pairing.as_ref().map(|pairing| PairingRequest {
                name: pairing.name.clone(),
                code: pairing.code.to_string(),
                expires_in: pairing.expires.saturating_duration_since(Instant::now()),
                access: pairing.access.clone(),
            }),
            ..HostState::default()
        };
        if let Some(error) = &self.error {
            state.notices.push(HostNotice {
                actions: Vec::new(),
                level: NoticeLevel::Fault,
                title: "Pairing",
                message: error.clone(),
            });
        }
        if !self.server.is_running() {
            state.notices.push(HostNotice {
                actions: Vec::new(),
                level: NoticeLevel::Fault,
                title: "Remote control",
                message: "The server stopped.".into(),
            });
        }
        if self
            .ui
            .as_ref()
            .is_some_and(|app| !app.shows_local_report())
        {
            state.notices.extend(self.local_notices());
        }
        state
    }

    /// The state of the engine that this process hosts.
    fn local_notices(&self) -> Vec<HostNotice> {
        let mut notices = Vec::new();
        let status = self.host.status();
        if let Some(error) = status.fault {
            notices.push(HostNotice {
                level: NoticeLevel::Fault,
                title: "Local engine",
                message: error.to_string(),
                actions: vec![NoticeAction::RestartEngine],
            });
        } else if let ClockStatus::Waiting { error, .. } = status.clock {
            notices.push(HostNotice {
                actions: Vec::new(),
                level: NoticeLevel::Warn,
                title: "Local audio",
                message: format!("Waiting for the clock: {error}. Controls work; audio is silent."),
            });
        }
        if let Some(reasons) = status.unadmitted {
            notices.push(HostNotice {
                actions: Vec::new(),
                level: NoticeLevel::Fault,
                title: "Local show",
                // Names come from the UI's show where it holds the same
                // objects; others show as short IDs.
                message: format!(
                    "Cannot run on this engine; audio is silent. {}",
                    lambda_ui::screens::notice::reasons_line(
                        &reasons,
                        self.ui
                            .as_ref()
                            .and_then(|app| app.session().mirror().show()),
                    )
                ),
            });
        }
        if let InputStatus::Failed(error) = status.midi {
            notices.push(HostNotice {
                actions: Vec::new(),
                level: NoticeLevel::Warn,
                title: "Local MIDI",
                message: error.to_string(),
            });
        }
        if let InputStatus::Failed(error) = status.osc {
            notices.push(HostNotice {
                actions: Vec::new(),
                level: NoticeLevel::Warn,
                title: "Local OSC input",
                message: error.to_string(),
            });
        }
        notices
    }
}
