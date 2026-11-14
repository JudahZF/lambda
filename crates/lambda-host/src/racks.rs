//! The host's plug-in side on every system: on Linux and macOS the plug-in
//! supervisor ([`crate::plugins`]) and its settings; elsewhere nothing, so
//! plug-ins are placeholders. Also the control loop's side of the
//! streamed editor ([`Editors`], Linux).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use lambda_engine::control::ClientId;
use lambda_engine::rack::RackConfig;
use lambda_model::FxId;
use lambda_protocol::{EditorMode, Failure, PluginRequest, RequestId, Response};

use crate::paths::{Paths, PathsError};
use crate::plugin_settings::PluginSettings;

/// The plug-in supervisor and the settings it runs racks with, if any.
pub(crate) struct PluginSide {
    #[cfg(unix)]
    supervisor: Option<crate::plugins::PluginHost>,
    /// The plug-in settings, while the host runs racks. A host settings
    /// change replaces them; the next session uses them.
    settings: Option<PluginSettings>,
    /// The rack host of unit tests, in place of the supervisor.
    #[cfg(test)]
    fake: Option<lambda_engine::rack::fake::FakeRacks>,
    cores: Arc<[usize]>,
}

impl PluginSide {
    /// Starts the supervisor with the helpers in `helpers` and the plug-in
    /// settings of the data directory. It scans `folders`, or the system's
    /// standard VST3 folders when `None`. `window_cap` is
    /// [`crate::plugins::SupervisorConfig::window_cap`]. Without `helpers`,
    /// racks do not run.
    ///
    /// On Linux it first takes the plug-in cores out of the calling
    /// thread's CPU mask. Every thread that the host starts later inherits
    /// that mask: the supervisor, the lead, the DSP helpers and the JACK
    /// process thread, which libjack starts. So only the workers, which the
    /// supervisor pins, run there. macOS has no plug-in cores.
    ///
    /// # Errors
    ///
    /// The plug-in settings cannot be read, or the thread did not start.
    #[cfg_attr(
        not(unix),
        expect(
            clippy::unnecessary_wraps,
            reason = "only Linux and macOS can fail to start"
        )
    )]
    pub(crate) fn start(
        helpers: Option<PathBuf>,
        folders: Option<Vec<PathBuf>>,
        window_cap: Option<Duration>,
        paths: &Paths,
    ) -> Result<Self, PathsError> {
        #[cfg(unix)]
        if let Some(helpers) = helpers {
            let settings = PluginSettings::load(paths)?;
            #[cfg(target_os = "linux")]
            crate::plugins::avoid_cores(&settings.cores);
            let config = crate::plugins::SupervisorConfig {
                helpers,
                folders,
                dir: paths.plugins().to_owned(),
                #[cfg(target_os = "linux")]
                cores: settings.cores.clone(),
                window_cap,
                #[cfg(target_os = "linux")]
                vm: crate::plugins::VmConfig::from_env(),
            };
            let supervisor =
                crate::plugins::PluginHost::start(config).map_err(|source| PathsError::Io {
                    path: paths.plugins().to_owned(),
                    source,
                })?;
            return Ok(Self {
                cores: settings.cores.clone().into(),
                supervisor: Some(supervisor),
                settings: Some(settings),
                #[cfg(test)]
                fake: None,
            });
        }
        let _ = (helpers, folders, window_cap, paths);
        Ok(Self {
            #[cfg(unix)]
            supervisor: None,
            settings: None,
            #[cfg(test)]
            fake: None,
            cores: Arc::from([]),
        })
    }

    /// Racks on the in-process fake workers with `settings`, for unit
    /// tests. The DSP threads avoid no core.
    #[cfg(test)]
    pub(crate) fn fake(settings: PluginSettings) -> Self {
        Self {
            #[cfg(unix)]
            supervisor: None,
            settings: Some(settings),
            fake: Some(lambda_engine::rack::fake::FakeRacks::new()),
            cores: Arc::from([]),
        }
    }

    /// The plug-in settings, while the host runs racks.
    pub(crate) fn settings(&self) -> Option<&PluginSettings> {
        self.settings.as_ref()
    }

    /// Replaces the plug-in settings, after the host saved them. The next
    /// session admits racks with them. The plug-in cores stay until the
    /// program starts again.
    pub(crate) fn set_settings(&mut self, settings: PluginSettings) {
        if self.settings.is_some() {
            self.settings = Some(settings);
        }
    }

    /// True when the host runs racks: the plug-in supervisor runs.
    pub(crate) fn running(&self) -> bool {
        self.settings.is_some()
    }

    /// The engine's rack configuration for a new session, or `None`.
    pub(crate) fn racks(&self) -> Option<RackConfig> {
        let rules = self.settings.as_ref()?.rules();
        #[cfg(test)]
        if let Some(fake) = &self.fake {
            return Some(RackConfig {
                host: Box::new(fake.clone()),
                rules,
                editors: None,
            });
        }
        #[cfg(unix)]
        if let Some(supervisor) = &self.supervisor {
            let handle = supervisor.handle();
            // On macOS a plug-in window is a window on the engine's screen.
            // On Linux it opens on a private display, and the window stream
            // shows it in the clients.
            #[cfg(target_os = "linux")]
            let editors = handle.stream().map(|_| EditorMode::Stream);
            #[cfg(not(target_os = "linux"))]
            let editors = cfg!(target_os = "macos").then_some(EditorMode::Screen);
            return Some(RackConfig {
                host: Box::new(handle),
                rules,
                editors,
            });
        }
        None
    }

    /// Runs a host-started recompile when the plug-in supervisor asks for one
    /// ([`crate::plugins::Plugins::follow`]; plan section 08).
    pub(crate) fn follow(
        &self,
        control: &mut lambda_engine::EngineControl,
        now: std::time::Instant,
        out: &mut Vec<lambda_engine::control::Outgoing>,
    ) {
        #[cfg(unix)]
        if let Some(supervisor) = &self.supervisor {
            (supervisor.handle()).follow(|| control.recompile_racks(now, out).is_ok());
        }
        #[cfg(not(unix))]
        let _ = (control, now, out);
    }

    /// The Windows plug-in VM for the host report, if the host has one.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(clippy::unused_self, reason = "only a Linux host has the VM")
    )]
    pub(crate) fn vm_report(&self) -> Option<lambda_protocol::VmReport> {
        #[cfg(target_os = "linux")]
        if let Some(supervisor) = &self.supervisor {
            return supervisor.handle().vm_report();
        }
        None
    }

    /// The answer to an operator's VM restart or reset: `Done` once it went to the VM.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(clippy::unused_self, reason = "only a Linux host has the VM")
    )]
    pub(crate) fn vm_request(&self, request: lambda_protocol::VmRequest) -> Response {
        #[cfg(target_os = "linux")]
        if let Some(supervisor) = &self.supervisor {
            return match supervisor.handle().vm_request(request) {
                Ok(()) => Response::Done,
                Err(failure) => Response::Failed(failure),
            };
        }
        let _ = request;
        Response::Failed(Failure::NoVm)
    }

    /// The answer to the next chunk of an installer for the VM: `Done` when the host
    /// took it.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(clippy::unused_self, reason = "only a Linux host has the VM")
    )]
    pub(crate) fn vm_install(&self, name: &str, chunk: &lambda_protocol::Chunk) -> Response {
        #[cfg(target_os = "linux")]
        if let Some(supervisor) = &self.supervisor {
            return match supervisor.handle().vm_install(name, chunk) {
                Ok(()) => Response::Done,
                Err(failure) => Response::Failed(failure),
            };
        }
        let _ = (name, chunk);
        Response::Failed(Failure::NoVm)
    }

    /// The plug-in cores, which the DSP threads avoid (Linux; macOS has no
    /// core pinning).
    pub(crate) fn cores(&self) -> Arc<[usize]> {
        Arc::clone(&self.cores)
    }

    /// Asks for a new plug-in scan. Returns the scan count at which it
    /// ended, or `None` when the host runs no plug-ins.
    #[cfg_attr(
        not(unix),
        expect(clippy::unused_self, reason = "only Linux and macOS have a supervisor")
    )]
    pub(crate) fn rescan(&self) -> Option<u64> {
        #[cfg(unix)]
        if let Some(supervisor) = &self.supervisor {
            return Some(supervisor.handle().rescan());
        }
        None
    }

    /// The plug-in scans that ended. 0 when the host runs no plug-ins.
    #[cfg_attr(
        not(unix),
        expect(clippy::unused_self, reason = "only Linux and macOS have a supervisor")
    )]
    pub(crate) fn scans(&self) -> u64 {
        #[cfg(unix)]
        if let Some(supervisor) = &self.supervisor {
            return supervisor.handle().scans();
        }
        0
    }

    /// The supervisor's handle, for its notes.
    #[cfg(unix)]
    pub(crate) fn handle(&self) -> Option<crate::plugins::Plugins> {
        self.supervisor
            .as_ref()
            .map(crate::plugins::PluginHost::handle)
    }

    /// The control loop's side of the streamed editor.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(clippy::unused_self, reason = "only Linux streams editors")
    )]
    pub(crate) fn editors(&self) -> Editors {
        #[cfg(target_os = "linux")]
        let plugins = self.handle();
        Editors {
            #[cfg(target_os = "linux")]
            stream: (plugins.as_ref()).and_then(|plugins| plugins.stream().cloned()),
            #[cfg(target_os = "linux")]
            screen: (plugins.as_ref()).and_then(|plugins| plugins.vm_screen().cloned()),
        }
    }
}

/// The control loop's side of the streamed editor (architecture section
/// 8.9, "Streamed editors"): it gives the window stream's relay the
/// picture and input requests and the editor holders, and takes its
/// answers. Without a stream (macOS, or no streamer) it refuses them. The
/// screen of the Windows plug-in VM has a relay of its own, on a host with
/// a VM.
#[derive(Clone, Debug, Default)]
pub(crate) struct Editors {
    #[cfg(target_os = "linux")]
    stream: Option<crate::plugins::StreamHandle>,
    #[cfg(target_os = "linux")]
    screen: Option<crate::plugins::ScreenHandle>,
}

impl Editors {
    /// Takes a `Picture`, `StopPicture` or `Input` request of `client`.
    /// Returns the answer to send now, or `None` when it comes from
    /// [`Editors::take`].
    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            clippy::unused_self,
            clippy::unnecessary_wraps,
            reason = "only Linux streams editors"
        )
    )]
    pub(crate) fn request(
        &self,
        client: ClientId,
        id: RequestId,
        request: PluginRequest,
    ) -> Option<Response> {
        #[cfg(target_os = "linux")]
        if let Some(stream) = &self.stream {
            stream.request(client, id, request);
            return None;
        }
        let _ = (client, id, request);
        Some(Response::Failed(Failure::Unsupported))
    }

    /// Takes a request of `client` about the VM screen. Returns the answer
    /// to send now, or `None` when it comes from [`Editors::take`].
    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            clippy::unused_self,
            clippy::unnecessary_wraps,
            reason = "only a Linux host has the VM"
        )
    )]
    pub(crate) fn screen(
        &self,
        client: ClientId,
        id: RequestId,
        request: lambda_protocol::ScreenRequest,
    ) -> Option<Response> {
        #[cfg(target_os = "linux")]
        if let Some(screen) = &self.screen {
            screen.request(client, id, request);
            return None;
        }
        let _ = (client, id, request);
        Some(Response::Failed(Failure::NoVm))
    }

    /// `client` opened the editor of `fx`: it holds it now.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(clippy::unused_self, reason = "only Linux streams editors")
    )]
    pub(crate) fn hold(&self, client: ClientId, fx: FxId) {
        #[cfg(target_os = "linux")]
        if let Some(stream) = &self.stream {
            stream.hold(client, fx);
        }
        let _ = (client, fx);
    }

    /// `client` went.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(clippy::unused_self, reason = "only Linux streams editors")
    )]
    pub(crate) fn detached(&self, client: ClientId) {
        #[cfg(target_os = "linux")]
        if let Some(stream) = &self.stream {
            stream.detached(client);
        }
        #[cfg(target_os = "linux")]
        if let Some(screen) = &self.screen {
            screen.detached(client);
        }
        let _ = client;
    }

    /// The answers that are ready: the client, its request and the answer.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(clippy::unused_self, reason = "only Linux streams editors")
    )]
    pub(crate) fn take(&self) -> Vec<(ClientId, RequestId, Response)> {
        #[cfg_attr(
            not(target_os = "linux"),
            expect(unused_mut, reason = "only Linux has the relays")
        )]
        let mut answers = Vec::new();
        #[cfg(target_os = "linux")]
        answers.extend(
            self.stream
                .iter()
                .flat_map(crate::plugins::StreamHandle::take),
        );
        #[cfg(target_os = "linux")]
        answers.extend(
            self.screen
                .iter()
                .flat_map(crate::plugins::ScreenHandle::take),
        );
        answers
    }
}
