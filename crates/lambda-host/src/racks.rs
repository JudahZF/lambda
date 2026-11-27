//! The host's plug-in side on every system: on Linux and macOS the plug-in
//! supervisor ([`crate::plugins`]) and its settings; elsewhere nothing, so
//! plug-ins are placeholders. Also the control loop's side of the
//! streamed editor ([`Editors`], Linux).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use lambda_engine::control::ClientId;
use lambda_engine::plan::PlanConfig;
use lambda_engine::rack::{COST_MARGIN_PERCENT, PluginVersions, RackConfig, hop_margin};
use lambda_model::{FxId, PluginRef, Show};
use lambda_protocol::{
    EditorMode, Failure, PluginCostLine, PluginRequest, RackReport, RequestId, Response,
};

use crate::paths::{Paths, PathsError};
use crate::plugin_settings::{CostKey, LearnedCost, PluginSettings};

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
    /// The version that the supervisor runs for a reference; `None`: the
    /// show's version.
    versions: Option<PluginVersions>,
    /// The learned costs that this session measured already: a later
    /// measurement replaces the session's own.
    learned: HashSet<CostKey>,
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
                versions: Some(supervisor.handle().versions()),
                supervisor: Some(supervisor),
                settings: Some(settings),
                #[cfg(test)]
                fake: None,
                learned: HashSet::new(),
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
            versions: None,
            learned: HashSet::new(),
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
            versions: None,
            learned: HashSet::new(),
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

    /// The key of the cost of `plugin` at the plan's block size and rate
    /// (in the VM when `vm` is true, else on a Linux worker), under the
    /// version that the supervisor runs for it.
    fn key(&self, plugin: &PluginRef, vm: bool, plan: PlanConfig) -> CostKey {
        let running = self
            .versions
            .as_ref()
            .and_then(|versions| versions.find(plugin, vm));
        CostKey {
            class_id: plugin.class_id.clone(),
            version: running.unwrap_or_else(|| plugin.version.clone()),
            platform: plugin.platform,
            vm,
            block: plan.block.get(),
            rate: plan.rate.hz(),
        }
    }

    /// Follows the racks of the running session at each check. It stores
    /// the measured block time of each plug-in that runs alone in a rack
    /// ([`lambda_engine::control::EngineControl::rack_measurements`]) as its
    /// learned cost, under the version that runs, and saves the settings
    /// when a cost changed (a failed save keeps it in memory; the next
    /// change saves again). A learned cost never refuses a show. Then it
    /// fills the cost lines of each rack report: the stored costs of the
    /// enabled plug-ins, and the rack time that the rack needs with all of
    /// them ([`RackReport::need_ns`]).
    pub(crate) fn follow_racks(
        &mut self,
        paths: &Paths,
        show: &Show,
        racks: &mut [RackReport],
        measured: &[(FxId, Duration)],
        plan: PlanConfig,
    ) {
        if self.settings.is_none() {
            return;
        }
        let mut changed = false;
        for &(fx, time) in measured {
            let Some(runtime) = racks
                .iter()
                .find(|rack| rack.fx.contains(&fx))
                .map(|rack| rack.runtime)
            else {
                continue;
            };
            let vm = match runtime {
                lambda_protocol::RuntimeKind::Linux => false,
                lambda_protocol::RuntimeKind::Vm => true,
                lambda_protocol::RuntimeKind::None(_) => continue,
            };
            let Some(data) = show.fx(fx).ok().and_then(|fx| fx.plugin.as_deref()) else {
                continue;
            };
            let key = self.key(&data.plugin, vm, plan);
            let new_session = self.learned.insert(key.clone());
            if let Some(settings) = &mut self.settings {
                changed |= settings.learn(key, &data.plugin.name, time, new_session);
            }
        }
        if changed && let Some(settings) = &self.settings {
            let _ = settings.save(paths);
        }
        for rack in racks {
            self.cost_lines(show, rack, plan);
        }
    }

    /// Fills the cost lines and the need of one rack report.
    fn cost_lines(&self, show: &Show, rack: &mut RackReport, plan: PlanConfig) {
        let Some(settings) = &self.settings else {
            return;
        };
        let vm = match rack.runtime {
            lambda_protocol::RuntimeKind::Linux => false,
            lambda_protocol::RuntimeKind::Vm => true,
            lambda_protocol::RuntimeKind::None(_) => {
                rack.costs.clear();
                rack.need_ns = 0;
                return;
            }
        };
        let rules = settings.rules();
        let nanos = |time: Duration| u32::try_from(time.as_nanos()).unwrap_or(u32::MAX);
        let plugins: Vec<_> = (rack.fx.iter())
            .filter_map(|id| show.fx(*id).ok())
            .filter_map(|fx| Some((fx.id, fx.disabled, fx.plugin.as_deref()?)))
            .collect();
        let mut sum = Duration::ZERO;
        rack.costs.clear();
        for &(fx, _, data) in plugins.iter().filter(|(_, disabled, _)| !disabled) {
            let key = self.key(&data.plugin, vm, plan);
            let imported = settings.imported.get(&key);
            let learned = settings.learned.get(&key).map(LearnedCost::time);
            if imported.is_none() && learned.is_none() {
                continue;
            }
            let time = imported
                .map(|cost| cost.time)
                .max(learned)
                .unwrap_or_default();
            sum = sum.saturating_add(time);
            rack.costs.push(PluginCostLine {
                fx,
                imported_ns: imported.map(|cost| nanos(cost.time)),
                foreign: imported.is_some_and(|cost| cost.foreign),
                learned_ns: learned.map(nanos),
            });
        }
        let (hops, floor) = match rack.runtime {
            lambda_protocol::RuntimeKind::Linux => {
                let platforms: Vec<_> = plugins
                    .iter()
                    .map(|(_, _, data)| data.plugin.platform)
                    .collect();
                let hops = platforms
                    .windows(2)
                    .filter(|pair| pair[0] != pair[1])
                    .count();
                let floor = if hops > 0 {
                    rules.mixed_floor(plan.block)
                } else {
                    platforms
                        .first()
                        .and_then(|platform| rules.floor(*platform, plan.block))
                };
                (hops, floor)
            }
            lambda_protocol::RuntimeKind::Vm => (0, rules.vm_floor(plan.block)),
            lambda_protocol::RuntimeKind::None(_) => (0, None),
        };
        rack.need_ns = match floor {
            Some(floor) if !rack.costs.is_empty() => {
                let margin = sum.saturating_mul(COST_MARGIN_PERCENT) / 100;
                let hops = hop_margin(plan.period()) * u32::try_from(hops).unwrap_or(u32::MAX);
                nanos(hops.saturating_add(floor).saturating_add(margin))
            }
            _ => 0,
        };
    }

    /// Clears the stored costs of plug-in class `class_id`, or of every
    /// plug-in, and saves the settings. Returns true if an imported cost
    /// went, so admission changes; `None` when the host runs no plug-ins.
    ///
    /// # Errors
    ///
    /// The settings cannot be saved; they are cleared in memory.
    pub(crate) fn clear_costs(
        &mut self,
        paths: &Paths,
        class_id: Option<&str>,
    ) -> Option<Result<bool, PathsError>> {
        let settings = self.settings.as_mut()?;
        let imported = settings.clear_costs(class_id);
        Some(settings.save(paths).map(|()| imported))
    }

    /// True when the host runs racks: the plug-in supervisor runs.
    pub(crate) fn running(&self) -> bool {
        self.settings.is_some()
    }

    /// The engine's rack configuration for a new session, or `None`. The
    /// rules hold the imported costs only, with the supervisor's versions.
    pub(crate) fn racks(&mut self) -> Option<RackConfig> {
        self.learned.clear();
        let mut rules = self.settings.as_ref()?.rules();
        rules.versions.clone_from(&self.versions);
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
            // The window stream shows a plug-in's editor in the clients: on
            // Linux from a private display, on macOS from its worker, with
            // the window off the desktop. Without the stream, Linux shows no
            // editor, and macOS opens it as a window on the engine's screen.
            let editors = handle.stream().map(|_| EditorMode::Stream);
            #[cfg(target_os = "macos")]
            let editors = editors.or(Some(EditorMode::Screen));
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

    /// Why plug-ins do not run, for the host report, or `None`: they run,
    /// or the host runs no plug-in supervisor.
    #[cfg_attr(not(unix), expect(clippy::unused_self, reason = "no plug-ins"))]
    pub(crate) fn unavailable(&self) -> Option<String> {
        #[cfg(unix)]
        if let Some(supervisor) = &self.supervisor {
            return supervisor.handle().unavailable();
        }
        None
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
        not(unix),
        expect(clippy::unused_self, reason = "no plug-ins, so no streamed editor")
    )]
    pub(crate) fn editors(&self) -> Editors {
        #[cfg(unix)]
        let plugins = self.handle();
        Editors {
            #[cfg(unix)]
            stream: (plugins.as_ref()).and_then(|plugins| plugins.stream().cloned()),
            #[cfg(target_os = "linux")]
            screen: (plugins.as_ref()).and_then(|plugins| plugins.vm_screen().cloned()),
        }
    }
}

/// The control loop's side of the streamed editor (architecture section
/// 8.9, "Streamed editors"): it gives the window stream's relay the
/// picture and input requests and the editor holders, and takes its
/// answers. The stream is the streamer's on Linux and the workers' on
/// macOS; without one it refuses them. The screen of the Windows plug-in VM
/// has a relay of its own, on a host with a VM.
#[derive(Clone, Debug, Default)]
pub(crate) struct Editors {
    #[cfg(unix)]
    stream: Option<crate::plugins::StreamHandle>,
    #[cfg(target_os = "linux")]
    screen: Option<crate::plugins::ScreenHandle>,
}

impl Editors {
    /// Takes a `Picture`, `StopPicture` or `Input` request of `client`.
    /// Returns the answer to send now, or `None` when it comes from
    /// [`Editors::take`].
    #[cfg_attr(
        not(unix),
        expect(
            clippy::unused_self,
            clippy::unnecessary_wraps,
            reason = "no plug-ins, so no streamed editor"
        )
    )]
    pub(crate) fn request(
        &self,
        client: ClientId,
        id: RequestId,
        request: PluginRequest,
    ) -> Option<Response> {
        #[cfg(unix)]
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
        not(unix),
        expect(clippy::unused_self, reason = "no plug-ins, so no streamed editor")
    )]
    pub(crate) fn hold(&self, client: ClientId, fx: FxId) {
        #[cfg(unix)]
        if let Some(stream) = &self.stream {
            stream.hold(client, fx);
        }
        let _ = (client, fx);
    }

    /// The editor of `fx` closed: nobody holds it.
    #[cfg_attr(
        not(unix),
        expect(clippy::unused_self, reason = "no plug-ins, so no streamed editor")
    )]
    pub(crate) fn release(&self, fx: FxId) {
        #[cfg(unix)]
        if let Some(stream) = &self.stream {
            stream.release(fx);
        }
        let _ = fx;
    }

    /// `client` went.
    #[cfg_attr(
        not(unix),
        expect(clippy::unused_self, reason = "no plug-ins, so no streamed editor")
    )]
    pub(crate) fn detached(&self, client: ClientId) {
        #[cfg(unix)]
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
        not(unix),
        expect(clippy::unused_self, reason = "no plug-ins, so no streamed editor")
    )]
    pub(crate) fn take(&self) -> Vec<(ClientId, RequestId, Response)> {
        #[cfg_attr(not(unix), expect(unused_mut, reason = "no relay"))]
        let mut answers = Vec::new();
        #[cfg(unix)]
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

#[cfg(test)]
mod tests {
    use lambda_engine::plan::{BlockFrames, IoChannels};
    use lambda_engine::rack::fake::fake_catalog;
    use lambda_model::{ClockSource, FxInstance, SampleRate, ShowId, Width};

    use super::*;
    use crate::paths::DataDir;

    /// macOS streams editors from the workers: a client's picture request
    /// goes to the relay of that stream, which answers it. A host that
    /// refuses the request here shows no editor in any client.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_picture_request_reaches_the_workers_window_stream() {
        let root = std::env::temp_dir().join(format!("lambda-editors-{}", uuid::Uuid::now_v7()));
        let paths = Paths::open(&DataDir::At(root.clone())).unwrap();
        // No helpers and no folder: the supervisor starts no process.
        let side =
            PluginSide::start(Some(root.join("helpers")), Some(Vec::new()), None, &paths).unwrap();
        let editors = side.editors();
        let (client, fx) = (ClientId(1), FxId::generate());
        let picture = PluginRequest::Picture { fx, full: true };
        assert_eq!(editors.request(client, RequestId(1), picture), None);
        assert_eq!(
            editors.request(client, RequestId(2), PluginRequest::StopPicture),
            None
        );
        // The relay ends the waiting picture request and the stop.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut answers = Vec::new();
        while answers.len() < 2 {
            assert!(std::time::Instant::now() < deadline, "got {answers:?}");
            answers.extend(editors.take());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            answers,
            [
                (client, RequestId(1), Response::Done),
                (client, RequestId(2), Response::Done)
            ]
        );
        drop(side);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Spec (review of 14 November, finding 4): the show refers to version
    /// 1.0.0 and the supervisor runs 2.0.0 for it. A measurement is learned
    /// under 2.0.0, and the cost lines of the rack read the 2.0.0 costs: a
    /// cost stored for 1.0.0 does not show for the newer build.
    #[test]
    fn a_measurement_is_learned_under_the_version_that_runs() {
        let root = std::env::temp_dir().join(format!("lambda-versions-{}", uuid::Uuid::now_v7()));
        let paths = Paths::open(&DataDir::At(root.clone())).unwrap();
        let mut side = PluginSide::fake(PluginSettings::default());
        side.versions = Some(PluginVersions::new(|_, _| Some("2.0.0".to_owned())));
        let mut show = Show::new(
            ShowId::generate(),
            "V",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let fx = FxInstance::plugin(FxId::generate(), Width::Mono, fake_catalog().remove(0));
        let id = fx.id;
        show.fx.push(fx);
        let plan = PlanConfig {
            rate: SampleRate::Hz48000,
            block: BlockFrames::new(64).unwrap(),
            io: IoChannels {
                inputs: 1,
                outputs: 1,
            },
        };
        let old = CostKey {
            version: "1.0.0".into(),
            ..side.key(&fake_catalog()[0], false, plan)
        };
        if let Some(settings) = &mut side.settings {
            settings.learn(old, "Fake gain", Duration::from_micros(10), true);
        }
        let mut racks = vec![RackReport {
            fx: vec![id],
            state: lambda_protocol::RackState::Running,
            misses: 0,
            faults: 0,
            fallbacks: 0,
            replacements: 0,
            latency: 0,
            runtime: lambda_protocol::RuntimeKind::Linux,
            window_ns: 1_333_333,
            time: None,
            unmeasured: Vec::new(),
            costs: Vec::new(),
            need_ns: 0,
        }];
        side.follow_racks(&paths, &show, &mut racks, &[], plan);
        assert!(racks[0].costs.is_empty(), "no 2.0.0 cost yet");
        side.follow_racks(
            &paths,
            &show,
            &mut racks,
            &[(id, Duration::from_micros(300))],
            plan,
        );
        let stored = PluginSettings::load(&paths).unwrap();
        let versions: Vec<_> = stored
            .learned
            .keys()
            .map(|key| key.version.as_str())
            .collect();
        assert_eq!(versions, ["1.0.0", "2.0.0"]);
        assert_eq!(racks[0].costs[0].learned_ns, Some(300_000));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Wine and VM racks keep their learned costs and versions separate.
    #[test]
    fn vm_and_wine_costs_stay_separate() {
        let root = std::env::temp_dir().join(format!("lambda-vm-cost-{}", uuid::Uuid::now_v7()));
        let paths = Paths::open(&DataDir::At(root.clone())).unwrap();
        let mut side = PluginSide::fake(PluginSettings::default());
        side.versions = Some(PluginVersions::new(|_, vm| {
            Some(if vm { "3.0.0" } else { "2.0.0" }.to_owned())
        }));
        let mut show = Show::new(
            ShowId::generate(),
            "V",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let mut windows = fake_catalog().remove(0);
        windows.platform = lambda_model::PluginPlatform::Windows;
        let fx = FxInstance::plugin(FxId::generate(), Width::Mono, windows.clone());
        let id = fx.id;
        show.fx.push(fx);
        let plan = PlanConfig {
            rate: SampleRate::Hz48000,
            block: BlockFrames::new(64).unwrap(),
            io: IoChannels {
                inputs: 1,
                outputs: 1,
            },
        };
        let mut vm_rack = vec![RackReport {
            fx: vec![id],
            state: lambda_protocol::RackState::Running,
            misses: 0,
            faults: 0,
            fallbacks: 0,
            replacements: 0,
            latency: 0,
            runtime: lambda_protocol::RuntimeKind::Vm,
            window_ns: 1_333_333,
            time: None,
            unmeasured: Vec::new(),
            costs: Vec::new(),
            need_ns: 0,
        }];
        side.follow_racks(
            &paths,
            &show,
            &mut vm_rack,
            &[(id, Duration::from_micros(400))],
            plan,
        );
        assert_eq!(vm_rack[0].costs[0].learned_ns, Some(400_000));
        let mut wine_rack = vm_rack;
        wine_rack[0].runtime = lambda_protocol::RuntimeKind::Linux;
        side.follow_racks(&paths, &show, &mut wine_rack, &[], plan);
        assert!(
            wine_rack[0].costs.is_empty(),
            "a learned VM cost must not show on a Wine rack"
        );
        let stored = PluginSettings::load(&paths).unwrap();
        let key = stored.learned.keys().next().unwrap();
        assert!(key.vm);
        assert_eq!(key.version, "3.0.0");
        std::fs::remove_dir_all(root).unwrap();
    }
}
