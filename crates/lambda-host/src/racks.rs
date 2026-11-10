//! The host's plug-in side on every system: on Linux and macOS the plug-in
//! supervisor ([`crate::plugins`]) and its settings; elsewhere nothing, so
//! plug-ins are placeholders.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use lambda_engine::rack::RackConfig;

use crate::paths::{Paths, PathsError};

/// The plug-in supervisor and the rules it runs racks with, if any.
pub(crate) struct PluginSide {
    #[cfg(unix)]
    supervisor: Option<(
        crate::plugins::PluginHost,
        crate::plugin_settings::PluginSettings,
    )>,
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
            let settings = crate::plugin_settings::PluginSettings::load(paths)?;
            #[cfg(target_os = "linux")]
            crate::plugins::avoid_cores(&settings.cores);
            let config = crate::plugins::SupervisorConfig {
                helpers,
                folders,
                dir: paths.plugins().to_owned(),
                #[cfg(target_os = "linux")]
                cores: settings.cores.clone(),
                window_cap,
            };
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
        let _ = (helpers, folders, window_cap, paths);
        Ok(Self {
            #[cfg(unix)]
            supervisor: None,
            cores: Arc::from([]),
        })
    }

    /// True when the plug-in supervisor runs.
    #[cfg_attr(
        not(unix),
        expect(clippy::unused_self, reason = "only Linux and macOS have a supervisor")
    )]
    pub(crate) fn running(&self) -> bool {
        #[cfg(unix)]
        let running = self.supervisor.is_some();
        #[cfg(not(unix))]
        let running = false;
        running
    }

    /// The engine's rack configuration for a new session, or `None`.
    #[cfg_attr(
        not(unix),
        expect(clippy::unused_self, reason = "only Linux and macOS have a supervisor")
    )]
    pub(crate) fn racks(&self) -> Option<RackConfig> {
        #[cfg(unix)]
        if let Some((supervisor, settings)) = &self.supervisor {
            return Some(RackConfig {
                host: Box::new(supervisor.handle()),
                rules: settings.rules(),
                // On macOS a plug-in window is a window on the engine's
                // screen. On Linux it opens on a private display that
                // nobody sees until the window stream exists.
                editors: cfg!(target_os = "macos"),
            });
        }
        None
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
        if let Some((supervisor, _)) = &self.supervisor {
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
        if let Some((supervisor, _)) = &self.supervisor {
            return supervisor.handle().scans();
        }
        0
    }

    /// The supervisor's handle, for its notes.
    #[cfg(unix)]
    pub(crate) fn handle(&self) -> Option<crate::plugins::Plugins> {
        self.supervisor
            .as_ref()
            .map(|(supervisor, _)| supervisor.handle())
    }
}
