//! The host's plug-in side on every system: on Linux the plug-in
//! supervisor ([`crate::plugins`]) and its settings; elsewhere nothing, so
//! plug-ins are placeholders.

use std::path::PathBuf;
use std::sync::Arc;

use lambda_engine::rack::RackConfig;
use lambda_protocol::{Failure, Response};

use crate::paths::{Paths, PathsError};

/// The plug-in supervisor and the rules it runs racks with, if any.
pub(crate) struct PluginSide {
    #[cfg(target_os = "linux")]
    supervisor: Option<(
        crate::plugins::PluginHost,
        crate::plugin_settings::PluginSettings,
    )>,
    cores: Arc<[usize]>,
}

impl PluginSide {
    /// Starts the supervisor with the helpers in `helpers` and the plug-in
    /// settings of the data directory. Without `helpers`, racks do not run.
    ///
    /// First it takes the plug-in cores out of the calling thread's CPU
    /// mask. Every thread that the host starts later inherits that mask:
    /// the supervisor, the lead, the DSP helpers and the JACK process
    /// thread, which libjack starts. So only the workers, which the
    /// supervisor pins, run there.
    ///
    /// # Errors
    ///
    /// The plug-in settings cannot be read, or the thread did not start.
    pub(crate) fn start(helpers: Option<PathBuf>, paths: &Paths) -> Result<Self, PathsError> {
        #[cfg(target_os = "linux")]
        if let Some(helpers) = helpers {
            let settings = crate::plugin_settings::PluginSettings::load(paths)?;
            crate::plugins::avoid_cores(&settings.cores);
            let config = crate::plugins::config(helpers, paths, &settings);
            let supervisor =
                crate::plugins::PluginHost::start(config).map_err(|source| PathsError::Io {
                    path: paths.plugins().to_owned(),
                    source,
                })?;
            return Ok(Self {
                cores: settings.cores.clone().into(),
                supervisor: Some((supervisor, settings)),
            });
        }
        let _ = (helpers, paths);
        Ok(Self {
            #[cfg(target_os = "linux")]
            supervisor: None,
            cores: Arc::from([]),
        })
    }

    /// The engine's rack configuration for a new session, or `None`.
    pub(crate) fn racks(&self) -> Option<RackConfig> {
        #[cfg(target_os = "linux")]
        if let Some((supervisor, settings)) = &self.supervisor {
            return Some(RackConfig {
                host: Box::new(supervisor.handle()),
                rules: settings.rules(),
            });
        }
        None
    }

    /// Runs a host-started recompile when the plug-in supervisor asks for one: the VM
    /// catalogue, the VM generation or a port changed (plan section 08). A refused
    /// recompile runs again with the required changes only, so it cannot be refused: racks
    /// that a promotion would add stay without a runtime.
    pub(crate) fn follow(
        &self,
        control: &mut lambda_engine::EngineControl,
        now: std::time::Instant,
        out: &mut Vec<lambda_engine::control::Outgoing>,
    ) {
        #[cfg(target_os = "linux")]
        if let Some((supervisor, _)) = &self.supervisor {
            let plugins = supervisor.handle();
            if plugins.take_recompile() && control.recompile_racks(now, out).is_err() {
                plugins.set_promotions(false);
                let _ = control.recompile_racks(now, out);
                plugins.set_promotions(true);
            }
        }
        let _ = (control, now, out);
    }

    /// The Windows plug-in VM for the host report, if the host has one.
    pub(crate) fn vm_report(&self) -> Option<lambda_protocol::VmReport> {
        #[cfg(target_os = "linux")]
        if let Some((supervisor, _)) = &self.supervisor {
            return supervisor.handle().vm_report();
        }
        None
    }

    /// The answer to an operator's VM restart or reset: `Done` once it went to the VM.
    pub(crate) fn vm_request(&self, request: lambda_protocol::VmRequest) -> Response {
        #[cfg(target_os = "linux")]
        if let Some((supervisor, _)) = &self.supervisor {
            return match supervisor.handle().vm_request(request) {
                Ok(()) => Response::Done,
                Err(failure) => Response::Failed(failure),
            };
        }
        let _ = request;
        Response::Failed(Failure::NoVm)
    }

    /// The plug-in cores, which the DSP threads avoid.
    pub(crate) fn cores(&self) -> Arc<[usize]> {
        Arc::clone(&self.cores)
    }

    /// The supervisor's handle, for its notes (Linux).
    #[cfg(target_os = "linux")]
    pub(crate) fn handle(&self) -> Option<crate::plugins::Plugins> {
        self.supervisor
            .as_ref()
            .map(|(supervisor, _)| supervisor.handle())
    }
}
