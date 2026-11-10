//! The host's plug-in side on every system: on Linux the plug-in
//! supervisor ([`crate::plugins`]) and its settings; elsewhere nothing, so
//! plug-ins are placeholders.

use std::path::PathBuf;
use std::sync::Arc;

use lambda_engine::rack::RackConfig;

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
    #[cfg_attr(
        not(target_os = "linux"),
        expect(clippy::unnecessary_wraps, reason = "only Linux can fail to start")
    )]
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
    #[cfg_attr(
        not(target_os = "linux"),
        expect(clippy::unused_self, reason = "only Linux has a supervisor")
    )]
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

    /// The plug-in cores, which the DSP threads avoid.
    pub(crate) fn cores(&self) -> Arc<[usize]> {
        Arc::clone(&self.cores)
    }

    /// Asks for a new plug-in scan. Returns the scan count at which it
    /// ended, or `None` when the host runs no plug-ins.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(clippy::unused_self, reason = "only Linux has a supervisor")
    )]
    pub(crate) fn rescan(&self) -> Option<u64> {
        #[cfg(target_os = "linux")]
        if let Some((supervisor, _)) = &self.supervisor {
            return Some(supervisor.handle().rescan());
        }
        None
    }

    /// The plug-in scans that ended. 0 when the host runs no plug-ins.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(clippy::unused_self, reason = "only Linux has a supervisor")
    )]
    pub(crate) fn scans(&self) -> u64 {
        #[cfg(target_os = "linux")]
        if let Some((supervisor, _)) = &self.supervisor {
            return supervisor.handle().scans();
        }
        0
    }

    /// The supervisor's handle, for its notes (Linux).
    #[cfg(target_os = "linux")]
    pub(crate) fn handle(&self) -> Option<crate::plugins::Plugins> {
        self.supervisor
            .as_ref()
            .map(|(supervisor, _)| supervisor.handle())
    }
}
