//! The compatibility check of real plug-ins (`lambda-engine plugins check
//! DIR`; architecture section 8.9, "Compatibility check").
//!
//! The check needs no audio device. It runs the offline engine with the
//! real supervisor and workers, paced in real time ([`Paced`]): it renders
//! one block per block period, so a worker has a whole period for each
//! block, as with a device. The supervisor scans only `DIR`
//! ([`SupervisorConfig::folders`]) into a temporary data directory, so the
//! catalogue and the quarantine are new for each run.
//!
//! Each plug-in class gets its own rack ([`rack_show`]: a mono channel with
//! the plug-in in insert 1). Its input is a sine of [`TONE_PERIOD`] frames
//! at −12 dBFS. The steps, in order, each recorded with its reason:
//!
//! 1. the scan result, and the quarantine record of the bundle;
//! 2. the load: the rack plays the plug-in (state `Running`);
//! 3. one block of audio: the rack still runs and every sample is finite;
//!    the latency that the plug-in reports;
//! 4. the state save, its size, and whether it is over
//!    [`MAX_PLUGIN_STATE_BYTES`];
//! 5. the round trip: see [`RoundTrip`];
//! 6. the editor (Linux): open and close on the private display;
//! 7. the worker's time for a block at each block size, from the lane
//!    ([`super::Plugins::take_block_times`]).
//!
//! A step that fails skips the steps that need it. A plug-in that crashes,
//! hangs or does not load is recorded and the check goes on. Each plug-in
//! has a time limit ([`CheckConfig::timeout`]).

use std::fmt::Write as _;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use lambda_engine::FxKinds;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels};
use lambda_engine::rack::{Qualification, RackConfig, RackHost, RackRules};
use lambda_model::{
    Channel, ChannelId, ClockSource, DirectTap, Edit, FxId, FxInstance, InputPatch, IoChannel,
    MAX_PLUGIN_STATE_BYTES, OutputPatch, OutputSource, ParamRef, ParamSet, ParamValue,
    PluginParamId, PluginPlatform, PluginRef, PluginState, SampleRate, Show, ShowId, SourceSide,
    StripRef, Width,
};
use lambda_protocol::{PluginRequest, RackReport, RackState, Request, Response, Transaction};
use serde::Serialize;
use sp_supervisor::{CachedScan, PersistentQuarantine, PluginCatalog};

use super::supervisor::{QUARANTINE_THRESHOLD, lock};
use super::{BlockTimes, PluginHost, Plugins, RESTART_LIMIT, SupervisorConfig};

/// The version of the report's JSON shape. A change to the shape raises it.
/// The cost import reads this format too
/// ([`crate::plugin_settings::PluginSettings::import_costs`]).
pub const REPORT_FORMAT: u32 = 1;

/// The period of the input sine, in frames: 1.5 kHz at 48 kHz. It divides
/// every block size from 32 frames up.
pub const TONE_PERIOD: usize = 32;
const TONE_LEVEL: f32 = 0.25;

/// The longest wait for one event: a worker start or an editor window.
const EVENT: Duration = Duration::from_secs(30);
/// Audio that a plug-in gets to settle before a compare.
const SETTLE: Duration = Duration::from_secs(1);
/// The least difference that a round trip allows.
const LEAST_DIFFERENCE: f32 = 1e-4;

/// What the check runs.
#[derive(Clone, Debug)]
pub struct CheckConfig {
    /// The folder of `.vst3` bundles. Only its direct children are scanned.
    pub folder: PathBuf,
    /// The helper directory ([`super::helper_dir`]).
    pub helpers: PathBuf,
    /// The show rate.
    pub rate: SampleRate,
    /// The block sizes of the timing step. The first is also the block size
    /// of the other steps.
    pub blocks: Vec<BlockFrames>,
    /// The blocks that each timing step renders.
    pub block_count: u32,
    /// The time limit of one plug-in.
    pub timeout: Duration,
}

/// Why the check could not run. A plug-in that fails is not an error.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    /// The folder does not exist or is not a folder.
    #[error("no plug-in folder at {0}")]
    NoFolder(PathBuf),
    /// The helper directory lacks the worker or the scanner.
    #[error("no plug-in helpers (sp-plugin-worker and sp-plugin-scanner) in {0}")]
    NoHelpers(PathBuf),
    /// No block size to check.
    #[error("no block size")]
    NoBlock,
    /// The supervisor did not start or did not end its scan.
    #[error("the plug-in supervisor: {0}")]
    Supervisor(String),
    /// A file operation of the check failed.
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// The report: the JSON shape that `--report` writes (format
/// [`REPORT_FORMAT`]).
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    /// [`REPORT_FORMAT`].
    pub format: u32,
    /// The Lambda version.
    pub lambda: String,
    /// The system and processor, for example `linux-x86_64`.
    pub platform: String,
    /// The machine: the CPU model name and the logical CPU count
    /// ([`crate::plugin_settings::machine_identity`]). The cost import
    /// refuses a report of another machine unless forced.
    pub machine: String,
    /// The Superposition revision that this build uses.
    pub superposition: Option<String>,
    /// The folder that the check scanned.
    pub folder: PathBuf,
    /// The show rate, in hertz.
    pub rate: u32,
    /// The block sizes of the timing step, in frames.
    pub blocks: Vec<u16>,
    /// The blocks that each timing step renders.
    pub block_count: u32,
    /// The time limit of one plug-in, in seconds.
    pub timeout_seconds: u64,
    /// [`MAX_PLUGIN_STATE_BYTES`].
    pub state_limit_bytes: usize,
    /// The supervisor's notes of the scan.
    pub notes: Vec<String>,
    /// One entry for each plug-in class, and one for each bundle that has
    /// no class that the check can run.
    pub plugins: Vec<PluginReport>,
}

/// One plug-in class, or one bundle without a class to run.
#[derive(Clone, Debug, Serialize)]
pub struct PluginReport {
    /// The bundle, as the scan saw it (canonical).
    pub bundle: PathBuf,
    /// The class, or `None` for a bundle without a class to run.
    pub plugin: Option<ClassReport>,
    /// The scan result.
    pub scan: ScanReport,
    /// The rack plays the plug-in.
    pub load: Step,
    /// One valid block of the rack's output.
    pub audio: Step,
    /// The latency that the plug-in reports, in frames.
    pub latency_frames: Option<u32>,
    /// The state save.
    pub state: StateReport,
    /// The state save and restore round trip.
    pub round_trip: RoundTrip,
    /// The editor open and close.
    pub editor: Step,
    /// The worker's time for a block, at each block size.
    pub timing: Vec<Timing>,
    /// The time that the check of this plug-in took.
    pub seconds: f64,
    /// The supervisor's notes while the check ran this plug-in.
    pub notes: Vec<String>,
}

/// A plug-in class.
#[derive(Clone, Debug, Serialize)]
pub struct ClassReport {
    /// The display name.
    pub name: String,
    /// The vendor.
    pub vendor: String,
    /// The version.
    pub version: String,
    /// The VST3 class ID.
    pub class_id: String,
    /// `native` or `windows`.
    pub platform: &'static str,
}

/// The scan of a bundle.
#[derive(Clone, Debug, Serialize)]
pub struct ScanReport {
    /// The scanner's outcome: `supported`, `unsupported_architecture`,
    /// `invalid_bundle`, `timed_out`, `crashed`, `sdk_error` or
    /// `invalid_report`; `not_scanned` when the scan has no result.
    pub outcome: String,
    /// The scanner's detail text.
    pub detail: Option<String>,
    /// True when the bundle is quarantined at the end of its check.
    pub quarantined: bool,
    /// The failures that the quarantine counted for the bundle.
    pub failures: u32,
    /// The last of those failures, for example `worker_crash`.
    pub last_failure: Option<String>,
}

/// The result of one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The step ran and passed.
    Pass,
    /// The step ran and failed.
    Fail,
    /// The step did not run; the detail says why.
    Skip,
}

/// One step: its status and the reason or the measurement.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Step {
    /// The result.
    pub status: Status,
    /// Why, or what was measured.
    pub detail: Option<String>,
}

impl Step {
    fn pass(detail: impl Into<String>) -> Self {
        Self {
            status: Status::Pass,
            detail: Some(detail.into()),
        }
    }

    fn fail(detail: impl Into<String>) -> Self {
        Self {
            status: Status::Fail,
            detail: Some(detail.into()),
        }
    }

    fn skip(detail: impl Into<String>) -> Self {
        Self {
            status: Status::Skip,
            detail: Some(detail.into()),
        }
    }

    fn not_reached() -> Self {
        Self::skip("an earlier step failed")
    }
}

/// The state save.
#[derive(Clone, Debug, Serialize)]
pub struct StateReport {
    /// The step.
    #[serde(flatten)]
    pub step: Step,
    /// The size of the state.
    pub bytes: Option<usize>,
    /// True when the state is over [`MAX_PLUGIN_STATE_BYTES`]: a show cannot
    /// hold it.
    pub over_limit: Option<bool>,
}

/// The state round trip. The compare: the rack's output block after
/// [`SETTLE`], at the same phase of the input sine, before the save and
/// after the restore. Before the save, the difference between two such
/// blocks one period apart is the plug-in's own variation. The round trip
/// passes when the largest sample difference after the restore is at most
/// twice that variation, and at least [`LEAST_DIFFERENCE`]. Between the save
/// and the restore the check moves one parameter (the first continuous one
/// that the plug-in lets a host write) and saves again, so the restore has
/// work to do.
#[derive(Clone, Debug, Serialize)]
pub struct RoundTrip {
    /// The step.
    #[serde(flatten)]
    pub step: Step,
    /// The parameter that moved, if the plug-in has one.
    pub param: Option<String>,
    /// The largest sample difference after the restore.
    pub difference: Option<f32>,
    /// The difference that the plug-in allows.
    pub allowed: Option<f32>,
    /// True when a second save gives the same bytes as the first.
    pub same_bytes: Option<bool>,
}

/// The worker's time for a block at one block size, over
/// [`CheckConfig::block_count`] blocks.
#[derive(Clone, Debug, Serialize)]
pub struct Timing {
    /// The block size, in frames.
    pub block: u16,
    /// The step: it fails when a block misses, faults or gets no time.
    #[serde(flatten)]
    pub step: Step,
    /// The blocks with a time.
    pub blocks: u64,
    /// The largest time, claim to completion, in microseconds.
    pub max_us: f64,
    /// The 99th percentile, in microseconds (2 µs resolution).
    pub p99_us: f64,
    /// The rack's window, in microseconds.
    pub window_us: f64,
    /// The block period, in microseconds.
    pub period_us: f64,
    /// The rack's misses, faults and replacements during these blocks.
    pub misses: u64,
    /// See `misses`.
    pub faults: u64,
    /// See `misses`.
    pub replacements: u64,
}

/// The offline engine with racks on `host`, paced in real time: one block
/// per block period. The pacing thread gets the real-time policy that a
/// device callback has.
pub struct Paced {
    offline: Offline,
    frames: usize,
    period: Duration,
    /// When the next block is due.
    next: Instant,
    outputs: [Vec<f32>; 2],
    /// Why the thread has no real-time policy, if it has none.
    pub policy_note: Option<String>,
    _policy: Option<sp_shared_memory_os::AudioThreadPolicy>,
}

impl Paced {
    /// Starts the engine on `show` (2 inputs, 2 outputs, one DSP worker)
    /// with the racks of `host`: native and Windows racks qualified at
    /// `block` with no window floor.
    ///
    /// # Errors
    ///
    /// The engine did not admit the show.
    pub fn start(host: &Plugins, show: Show, block: BlockFrames) -> Result<Self, String> {
        let rate = show.rate.hz();
        let rules = RackRules {
            qualified: [PluginPlatform::Native, PluginPlatform::Windows]
                .map(|platform| Qualification {
                    platform,
                    block,
                    floor: Duration::ZERO,
                })
                .to_vec(),
            mixed: Vec::new(),
            vm: Vec::new(),
            max_workers: 16,
            worker_cores: true,
            costs: Vec::new(),
            versions: None,
        };
        let offline = Offline::with_racks(
            show,
            OfflineConfig {
                block,
                io: IoChannels {
                    inputs: 2,
                    outputs: 2,
                },
                workers: NonZeroU16::MIN,
                fx: FxKinds::default(),
            },
            Some(RackConfig {
                host: Box::new(host.clone()),
                rules,
                editors: None,
            }),
        )
        .map_err(|error| error.to_string())?;
        // A waker at normal priority wakes a new worker late (on macOS 5 to
        // 10 ms), so the pacing thread takes a device callback's policy.
        let (policy, policy_note) = match sp_shared_memory_os::AudioThreadPolicy::new()
            .and_then(|mut policy| policy.enter(u32::from(block.get()), rate).map(|()| policy))
        {
            Ok(policy) => (Some(policy), None),
            Err(error) => (None, Some(format!("no real-time policy: {error}"))),
        };
        let frames = block.frames();
        Ok(Self {
            offline,
            frames,
            period: Duration::from_secs_f64(f64::from(block.get()) / f64::from(rate)),
            next: Instant::now(),
            outputs: [vec![0.0; frames], vec![0.0; frames]],
            policy_note,
            _policy: policy,
        })
    }

    /// Renders one block when it is due and returns both outputs. A late
    /// thread does not catch up with a burst: an early read would be a miss
    /// that a device never makes.
    pub fn block(&mut self, inputs: [&[f32]; 2]) -> [&[f32]; 2] {
        let now = Instant::now();
        if now < self.next {
            thread::sleep(self.next - now);
        } else if now > self.next + self.period {
            self.next = now;
        }
        self.next += self.period;
        let [a, b] = &mut self.outputs;
        self.offline
            .render_block(&inputs, &mut [a.as_mut_slice(), b.as_mut_slice()]);
        [&self.outputs[0], &self.outputs[1]]
    }

    /// The block size, in frames.
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// The engine, for requests.
    pub fn offline(&mut self) -> &mut Offline {
        &mut self.offline
    }

    /// The report of the show's first rack.
    pub fn rack(&self) -> Option<RackReport> {
        self.offline.control().racks().into_iter().next()
    }
}

/// A show with one rack: channel A (input 1) through `plugin` in its first
/// insert to output 1, and channel B (input 2) without a rack to output 2,
/// both on pre-fader direct outputs. Returns the show and the plug-in's
/// instance.
///
/// # Panics
///
/// The show is not valid (a bug).
pub fn rack_show(plugin: PluginRef, rate: SampleRate) -> (Show, FxId) {
    let mut show = Show::new(
        ShowId::generate(),
        "Racks",
        rate,
        ClockSource::Local("lambda-no-device".into()),
    );
    let fx = FxInstance::plugin(FxId::generate(), Width::Mono, plugin);
    let mut a = Channel::new(ChannelId::generate(), "A", Width::Mono);
    let b = Channel::new(ChannelId::generate(), "B", Width::Mono);
    a.inserts[0] = Some(fx.id);
    let id = fx.id;
    show.fx.push(fx);
    for (index, channel) in (0_u16..).zip([&a, &b]) {
        show.patch.inputs.push(InputPatch {
            channel: channel.id,
            side: SourceSide::A,
            input: IoChannel(index),
        });
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Direct {
                channel: channel.id,
                tap: DirectTap::PreFader,
            },
            output: IoChannel(index),
            group: None,
        });
    }
    show.channels = vec![a, b];
    #[allow(
        clippy::expect_used,
        reason = "the show is built above from fixed parts, so it is valid"
    )]
    show.validate().expect("the rack show is valid");
    (show, id)
}

/// The Superposition revision of this build: the `rev` of `sp-supervisor`
/// in the workspace manifest.
pub fn superposition_revision() -> Option<String> {
    let manifest = include_str!("../../../../Cargo.toml");
    let line = manifest
        .lines()
        .find(|line| line.starts_with("sp-supervisor "))?;
    let rev = line.split("rev = \"").nth(1)?.split('"').next()?;
    Some(rev.to_owned())
}

/// Runs the check. `progress` gets each plug-in's entry when it is done.
///
/// # Errors
///
/// The check could not run: see [`CheckError`].
pub fn run(
    config: &CheckConfig,
    mut progress: impl FnMut(&PluginReport),
) -> Result<Report, CheckError> {
    if !config.folder.is_dir() {
        return Err(CheckError::NoFolder(config.folder.clone()));
    }
    if super::missing_helpers(&config.helpers).is_some() {
        return Err(CheckError::NoHelpers(config.helpers.clone()));
    }
    let first = *config.blocks.first().ok_or(CheckError::NoBlock)?;
    let bundles = bundles(&config.folder)?;
    let windows = WindowsSide::new(config, &bundles);
    let data = TempDir::new()?;
    let dir = data.0.join("plugins");
    std::fs::create_dir_all(&dir)?;
    let host = PluginHost::start(SupervisorConfig {
        helpers: helper_links(&config.helpers, &data.0, windows == WindowsSide::Run)?,
        folders: Some(vec![config.folder.clone()]),
        dir: dir.clone(),
        #[cfg(target_os = "linux")]
        cores: Vec::new(),
        #[cfg(target_os = "linux")]
        vm: None,
        window_cap: None,
    })?;
    let mut handle = host.handle();
    // Each bundle has its own scanner time limit; this bounds them all.
    let scan_limit = Duration::from_mins(2) * u32::try_from(bundles.len() + 1).unwrap_or(u32::MAX);
    let started = Instant::now();
    while !handle.scanned() {
        if started.elapsed() > scan_limit {
            return Err(CheckError::Supervisor(format!(
                "the scan did not end in {} s: {:?}",
                scan_limit.as_secs(),
                handle.notes(0)
            )));
        }
        thread::sleep(Duration::from_millis(50));
    }
    let mut notes = handle.notes(0);
    if windows != WindowsSide::Run {
        // The check left out the Windows helpers itself.
        notes.retain(|note| !note.starts_with("Windows plug-ins unavailable: no Windows worker"));
        notes.insert(
            0,
            "the check starts no Wine: the folder has no Windows plug-in to run".into(),
        );
    }
    let catalog = PluginCatalog::open(dir.join("catalog.json"))?;

    let mut plugins = Vec::new();
    for bundle in &bundles {
        let scan = catalog.entries().find(|scan| scan.bundle == *bundle);
        for mut entry in bundle_entries(bundle, scan, &handle, windows) {
            if let Some(class) = entry.class.take() {
                let start = Instant::now();
                let from = handle.notes(0).len();
                check_class(&mut handle, config, first, &class, &mut entry.report);
                entry.report.seconds = start.elapsed().as_secs_f64();
                entry.report.notes.extend(handle.notes(from));
            }
            entry.report.scan = scan_report(scan, &dir.join("quarantine.json"));
            progress(&entry.report);
            plugins.push(entry.report);
        }
    }
    drop(host);
    Ok(Report {
        format: REPORT_FORMAT,
        lambda: env!("CARGO_PKG_VERSION").to_owned(),
        platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        machine: crate::plugin_settings::machine_identity(),
        superposition: superposition_revision(),
        folder: config.folder.clone(),
        rate: config.rate.hz(),
        blocks: config.blocks.iter().map(|block| block.get()).collect(),
        block_count: config.block_count,
        timeout_seconds: config.timeout.as_secs(),
        state_limit_bytes: MAX_PLUGIN_STATE_BYTES,
        notes,
        plugins,
    })
}

/// The canonical `.vst3` bundles that are direct children of `folder`,
/// sorted, as the supervisor scans them.
fn bundles(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut bundles: Vec<PathBuf> = std::fs::read_dir(folder)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("vst3"))
        })
        .filter_map(|path| std::fs::canonicalize(path).ok())
        .collect();
    bundles.sort();
    bundles.dedup();
    Ok(bundles)
}

/// True when `bundle` has Windows code and no code for this system.
fn windows_only(bundle: &Path) -> bool {
    let contents = bundle.join("Contents");
    let native = if cfg!(target_os = "macos") {
        contents.join("MacOS").is_dir()
    } else {
        ["x86_64-linux", "aarch64-linux"]
            .iter()
            .any(|arch| contents.join(arch).is_dir())
    };
    contents.join("x86_64-win").is_dir() && !native
}

/// What the check does with the folder's Windows bundles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowsSide {
    /// The folder has none.
    None,
    /// They run under Wine (Linux, with the Windows helpers, and the
    /// folder in `SUPERPOSITION_WINDOWS_VST3_PATH`).
    Run,
    /// They do not run, for this reason.
    NotRun(&'static str),
}

impl WindowsSide {
    const NOT_IN_PATH: &str = "SUPERPOSITION_WINDOWS_VST3_PATH does not name the folder";

    fn new(config: &CheckConfig, bundles: &[PathBuf]) -> Self {
        if !bundles.iter().any(|bundle| windows_only(bundle)) {
            return Self::None;
        }
        if cfg!(not(target_os = "linux")) {
            return Self::NotRun("Windows plug-ins do not run on this system");
        }
        if !config
            .helpers
            .join("windows/sp-plugin-worker.exe")
            .is_file()
        {
            return Self::NotRun("the helpers have no Windows worker (Wine)");
        }
        if !windows_path_has(&config.folder) {
            return Self::NotRun(Self::NOT_IN_PATH);
        }
        Self::Run
    }
}

/// True when the folder has Windows bundles that run here (Linux, with
/// the Windows helpers) only when [`WINDOWS_VST3_PATH`] names the folder,
/// and it does not.
pub fn needs_windows_path(config: &CheckConfig) -> bool {
    bundles(&config.folder).is_ok_and(|bundles| {
        WindowsSide::new(config, &bundles) == WindowsSide::NotRun(WindowsSide::NOT_IN_PATH)
    })
}

/// True when `SUPERPOSITION_WINDOWS_VST3_PATH` names `folder`: the Wine
/// scanner scans only the prefix and those folders.
pub fn windows_path_has(folder: &Path) -> bool {
    let canonical = std::fs::canonicalize(folder).ok();
    std::env::var_os(WINDOWS_VST3_PATH).is_some_and(|paths| {
        std::env::split_paths(&paths)
            .any(|path| std::fs::canonicalize(path).ok() == canonical && canonical.is_some())
    })
}

/// The variable of Superposition's extra Windows VST3 folders.
pub const WINDOWS_VST3_PATH: &str = "SUPERPOSITION_WINDOWS_VST3_PATH";

/// A helper directory in `data` with links to the native helpers of
/// `helpers` (and the window streamer), and to the Windows helpers only
/// when `windows`: without them the supervisor prepares no Wine prefix.
fn helper_links(helpers: &Path, data: &Path, windows: bool) -> std::io::Result<PathBuf> {
    let dir = data.join("helpers");
    std::fs::create_dir_all(&dir)?;
    let mut names = vec![
        "sp-plugin-worker",
        "sp-plugin-scanner",
        "sp-window-streamer",
    ];
    if windows {
        names.extend(["windows", "wine-bridge"]);
    }
    for name in names {
        let target = helpers.join(name);
        if target.exists() {
            std::os::unix::fs::symlink(&target, dir.join(name))?;
        }
    }
    Ok(dir)
}

/// An entry of the report, with the class to check if there is one.
struct Pending {
    report: PluginReport,
    class: Option<PluginRef>,
}

fn blank(bundle: &Path, plugin: Option<&PluginRef>, load: Step) -> PluginReport {
    PluginReport {
        bundle: bundle.to_owned(),
        plugin: plugin.map(|plugin| ClassReport {
            name: plugin.name.clone(),
            vendor: plugin.vendor.clone(),
            version: plugin.version.clone(),
            class_id: plugin.class_id.clone(),
            platform: platform_name(plugin.platform),
        }),
        scan: ScanReport {
            outcome: "not_scanned".into(),
            detail: None,
            quarantined: false,
            failures: 0,
            last_failure: None,
        },
        load,
        audio: Step::not_reached(),
        latency_frames: None,
        state: StateReport {
            step: Step::not_reached(),
            bytes: None,
            over_limit: None,
        },
        round_trip: RoundTrip {
            step: Step::not_reached(),
            param: None,
            difference: None,
            allowed: None,
            same_bytes: None,
        },
        editor: Step::not_reached(),
        timing: Vec::new(),
        seconds: 0.0,
        notes: Vec::new(),
    }
}

fn platform_name(platform: PluginPlatform) -> &'static str {
    match platform {
        PluginPlatform::Native => "native",
        PluginPlatform::Windows => "windows",
    }
}

/// The entries of one bundle: one for each class of a supported scan, or
/// one for the bundle.
fn bundle_entries(
    bundle: &Path,
    scan: Option<&CachedScan>,
    handle: &Plugins,
    windows: WindowsSide,
) -> Vec<Pending> {
    let bundle_only = |load: Step| {
        vec![Pending {
            report: blank(bundle, None, load),
            class: None,
        }]
    };
    if let WindowsSide::NotRun(reason) = windows
        && windows_only(bundle)
    {
        return bundle_only(Step::skip(reason));
    }
    let Some(scan) = scan.filter(|scan| scan.is_supported()) else {
        return bundle_only(Step::fail(
            "the scan found no plug-in that this host can load",
        ));
    };
    let entries = lock(&handle.shared).entries.clone();
    let mut pending = Vec::new();
    for class in &scan.metadata.classes {
        let found = entries.iter().find(|entry| {
            entry.bundle == scan.bundle && entry.plugin.class_id == class.identity.unique_id
        });
        pending.push(if let Some(entry) = found {
            Pending {
                report: blank(bundle, Some(&entry.plugin), Step::not_reached()),
                class: Some(entry.plugin.clone()),
            }
        } else {
            let mut report = blank(
                bundle,
                None,
                Step::skip(format!(
                    "{} is not an insert effect: it needs a main audio input and output \
                         of 1 or 2 channels",
                    class.identity.name
                )),
            );
            report.plugin = Some(ClassReport {
                name: class.identity.name.clone(),
                vendor: class.identity.vendor.clone(),
                version: class.version.clone(),
                class_id: class.identity.unique_id.clone(),
                platform: match scan.platform {
                    sp_supervisor::PluginPlatform::Native => "native",
                    sp_supervisor::PluginPlatform::Windows => "windows",
                },
            });
            Pending {
                report,
                class: None,
            }
        });
    }
    if pending.is_empty() {
        return bundle_only(Step::fail("the bundle has no plug-in class"));
    }
    pending
}

fn scan_report(scan: Option<&CachedScan>, quarantine: &Path) -> ScanReport {
    let record = scan.and_then(|scan| {
        let quarantine = PersistentQuarantine::open(quarantine, QUARANTINE_THRESHOLD).ok()?;
        quarantine.table().get(&scan.fingerprint).cloned()
    });
    ScanReport {
        outcome: scan.map_or_else(
            || "not_scanned".to_owned(),
            |scan| snake_case(&format!("{:?}", scan.outcome())),
        ),
        detail: scan.and_then(|scan| scan.metadata.detail.clone()),
        quarantined: record.as_ref().is_some_and(|record| record.quarantined),
        failures: record.as_ref().map_or(0, |record| record.failure_count),
        last_failure: record.map(|record| snake_case(&format!("{:?}", record.last_failure))),
    }
}

/// `UnsupportedArchitecture` as `unsupported_architecture`.
fn snake_case(name: &str) -> String {
    let mut out = String::new();
    for (index, letter) in name.chars().enumerate() {
        if letter.is_ascii_uppercase() {
            if index > 0 {
                out.push('_');
            }
            out.push(letter.to_ascii_lowercase());
        } else {
            out.push(letter);
        }
    }
    out
}

/// One rack of the check: the paced engine, its input sine and the
/// plug-in's time limit.
struct Rack {
    paced: Paced,
    fx: FxId,
    strip: StripRef,
    /// The frames rendered.
    frame: usize,
    deadline: Instant,
    input: Vec<f32>,
    silence: Vec<f32>,
}

impl Rack {
    fn start(
        handle: &Plugins,
        plugin: &PluginRef,
        rate: SampleRate,
        block: BlockFrames,
        deadline: Instant,
    ) -> Result<Self, String> {
        let (show, fx) = rack_show(plugin.clone(), rate);
        let strip = StripRef::Channel(show.channels[0].id);
        let paced = Paced::start(handle, show, block)?;
        Ok(Self {
            fx,
            strip,
            frame: 0,
            deadline,
            input: vec![0.0; block.frames()],
            silence: vec![0.0; block.frames()],
            paced,
        })
    }

    fn frames(&self) -> usize {
        self.paced.frames()
    }

    /// Renders one block of the sine and returns the rack's output.
    fn play(&mut self) -> &[f32] {
        for (index, sample) in self.input.iter_mut().enumerate() {
            #[allow(clippy::cast_precision_loss, reason = "the phase is below 32")]
            let phase = ((self.frame + index) % TONE_PERIOD) as f32 / TONE_PERIOD as f32;
            *sample = TONE_LEVEL * (std::f32::consts::TAU * phase).sin();
        }
        self.frame += self.frames();
        let [out, _] = self.paced.block([&self.input, &self.silence]);
        out
    }

    fn report(&self) -> Option<RackReport> {
        self.paced.rack()
    }

    fn out_of_time(&self) -> bool {
        Instant::now() >= self.deadline
    }

    /// Renders until the rack plays the plug-in, for at most [`EVENT`] and
    /// the time limit. Returns the last report.
    fn until_running(&mut self) -> Result<RackReport, String> {
        let end = (Instant::now() + EVENT).min(self.deadline);
        loop {
            self.play();
            let report = self.report().ok_or("the show has no rack")?;
            if report.state == RackState::Running {
                return Ok(report);
            }
            if report.replacements >= u64::try_from(RESTART_LIMIT).unwrap_or(u64::MAX)
                && matches!(report.state, RackState::Fallback(_))
            {
                return Err(format!(
                    "the rack gave up after {RESTART_LIMIT} new workers: {report:?}"
                ));
            }
            if Instant::now() >= end {
                return Err(format!("timed out: {report:?}"));
            }
        }
    }

    /// Renders for `time`, then until a block starts at the start of a sine
    /// period, and returns that block of the output.
    fn settled_block(&mut self, time: Duration) -> Vec<f32> {
        let blocks = time.as_secs_f64() / self.paced.period.as_secs_f64();
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a few thousand blocks"
        )]
        for _ in 0..blocks.ceil() as usize {
            self.play();
        }
        while !self.frame.is_multiple_of(TONE_PERIOD) {
            self.play();
        }
        self.play().to_vec()
    }

    fn set(&mut self, param: PluginParamId, value: f32) -> Response {
        let fx = self.fx;
        self.paced.offline().request(Request::Set(vec![ParamSet {
            target: ParamRef::Plugin(fx, param),
            value: ParamValue::Number(value),
            ramp: None,
        }]))
    }

    fn save(&mut self) -> Result<PluginState, String> {
        let fx = self.fx;
        match (self.paced.offline()).request(Request::Plugin(PluginRequest::State(fx))) {
            Response::PluginState(state) => Ok(state),
            other => Err(format!("no state: {other:?}")),
        }
    }

    fn restore(&mut self, state: PluginState) -> Response {
        let fx = self.fx;
        let offline = self.paced.offline();
        let base = offline.control().revision();
        offline.request(Request::Transaction(Transaction {
            base,
            edits: vec![Edit::SetPluginState { fx, state }],
        }))
    }
}

/// The largest sample difference of two blocks.
fn difference(a: &[f32], b: &[f32]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max)
}

fn micros(time: Duration) -> f64 {
    time.as_secs_f64() * 1e6
}

/// Runs the steps of one class into `report`.
fn check_class(
    handle: &mut Plugins,
    config: &CheckConfig,
    first: BlockFrames,
    plugin: &PluginRef,
    report: &mut PluginReport,
) {
    let deadline = Instant::now() + config.timeout;
    let mut rack = match Rack::start(handle, plugin, config.rate, first, deadline) {
        Ok(rack) => rack,
        Err(error) => {
            report.load = Step::fail(format!("the engine did not admit the rack: {error}"));
            return;
        }
    };
    if let Some(note) = rack.paced.policy_note.clone() {
        report.notes.push(note);
    }
    let started = Instant::now();
    if let Err(error) = rack.until_running() {
        report.load = Step::fail(error);
        return;
    }
    report.load = Step::pass(format!(
        "the rack plays after {} ms",
        started.elapsed().as_millis()
    ));

    let out = rack.play();
    let peak = out
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    let finite = out.iter().all(|sample| sample.is_finite());
    let state = rack.report().map(|report| report.state);
    report.audio = match (finite, &state) {
        (true, Some(RackState::Running)) => Step::pass(format!("peak {peak:.4}")),
        (false, _) => Step::fail("the block has a sample that is not finite"),
        (true, state) => Step::fail(format!("the rack does not run: {state:?}")),
    };
    report.latency_frames = rack.report().map(|report| report.latency);
    if report.audio.status != Status::Pass {
        return;
    }

    state_steps(&mut rack, handle, plugin, report);
    report.editor = editor_step(&mut rack, handle);
    report.timing = timing_steps(rack, handle, config, plugin);
}

/// The state save and the round trip.
fn state_steps(
    rack: &mut Rack,
    handle: &mut Plugins,
    plugin: &PluginRef,
    report: &mut PluginReport,
) {
    let before = rack.settled_block(SETTLE);
    let again = rack.settled_block(Duration::ZERO);
    let allowed = (2.0 * difference(&before, &again)).max(LEAST_DIFFERENCE);
    let saved = match rack.save() {
        Ok(saved) => saved,
        Err(error) => {
            report.state.step = Step::fail(error);
            return;
        }
    };
    let over = saved.len() > MAX_PLUGIN_STATE_BYTES;
    report.state = StateReport {
        step: if over {
            Step::fail(format!(
                "{} bytes, over the limit of {MAX_PLUGIN_STATE_BYTES}",
                saved.len()
            ))
        } else {
            Step::pass(format!("{} bytes", saved.len()))
        },
        bytes: Some(saved.len()),
        over_limit: Some(over),
    };
    if over {
        report.round_trip.step = Step::skip("the state is over the limit: a show cannot hold it");
        return;
    }
    let param = (handle
        .params(rack.fx, plugin)
        .unwrap_or_default()
        .into_iter())
    .find(|param| !param.read_only && !param.hidden && !param.bypass && param.steps == 0);
    if let Some(param) = &param {
        let value = if param.default < 0.5 {
            param.default + 0.3
        } else {
            param.default - 0.3
        };
        let response = rack.set(param.id, value);
        if !matches!(response, Response::Committed(_)) {
            report.round_trip.step = Step::fail(format!("the value was refused: {response:?}"));
            return;
        }
        rack.settled_block(SETTLE / 4);
    }
    report.round_trip.param = param.map(|param| param.name);
    // A save also stores the state in the show, and a restore of the state
    // that the show holds changes nothing. A second save makes the first
    // state a change.
    if let Err(error) = rack.save() {
        report.round_trip.step = Step::fail(format!("the second save: {error}"));
        return;
    }
    let response = rack.restore(saved.clone());
    if !matches!(response, Response::Accepted(_)) {
        report.round_trip.step = Step::fail(format!("the restore was refused: {response:?}"));
        return;
    }
    let after = rack.settled_block(SETTLE);
    let running = rack
        .report()
        .is_some_and(|report| report.state == RackState::Running);
    let difference = difference(&before, &after);
    let same_bytes = rack.save().ok().map(|second| second == saved);
    report.round_trip.difference = Some(difference);
    report.round_trip.allowed = Some(allowed);
    report.round_trip.same_bytes = same_bytes;
    report.round_trip.step = if !running {
        Step::fail(format!(
            "the rack does not run after the restore: {:?}",
            rack.report()
        ))
    } else if difference <= allowed {
        Step::pass(format!(
            "difference {difference:.2e}, allowed {allowed:.2e}"
        ))
    } else {
        Step::fail(format!(
            "difference {difference:.2e}, allowed {allowed:.2e}"
        ))
    };
}

/// Opens and closes the editor on the private display (Linux). The rack
/// plays all the while.
fn editor_step(rack: &mut Rack, handle: &mut Plugins) -> Step {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (rack, handle);
        Step::skip("not checked on this system: the editor opens a window on the desktop")
    }
    #[cfg(target_os = "linux")]
    {
        use lambda_protocol::EditorState;
        if handle.stream().is_none() {
            let why = (handle.notes(0).into_iter())
                .rfind(|note| note.contains("editors do not show"))
                .unwrap_or_else(|| "the host streams no editors".to_owned());
            return Step::skip(why);
        }
        let fx = rack.fx;
        let wait = |rack: &mut Rack, handle: &mut Plugins, want: &EditorState| {
            let end = (Instant::now() + EVENT).min(rack.deadline);
            loop {
                rack.play();
                let state = handle.live(fx, u64::MAX).map(|(live, _)| live.editor);
                match state {
                    Some(state) if state == *want => return Ok(()),
                    Some(EditorState::Failed(reason)) => return Err(reason),
                    state if Instant::now() >= end => {
                        return Err(format!("not {want:?} in time: {state:?}"));
                    }
                    _ => {}
                }
            }
        };
        if !handle.editor(fx, true) {
            return Step::skip("the plug-in has no editor");
        }
        if let Err(error) = wait(rack, handle, &EditorState::Open) {
            return Step::fail(format!("open: {error}"));
        }
        if !handle.editor(fx, false) {
            return Step::fail("close: the supervisor refused");
        }
        match wait(rack, handle, &EditorState::Closed) {
            Ok(()) => Step::pass("opened and closed on the private display"),
            Err(error) => Step::fail(format!("close: {error}")),
        }
    }
}

/// The timing at each block size. The first block size uses `rack`; each
/// other one a new rack.
fn timing_steps(
    rack: Rack,
    handle: &Plugins,
    config: &CheckConfig,
    plugin: &PluginRef,
) -> Vec<Timing> {
    let mut rack = Some(rack);
    let mut timings = Vec::new();
    for (index, block) in config.blocks.iter().copied().enumerate() {
        let mut timing = Timing {
            block: block.get(),
            step: Step::not_reached(),
            blocks: 0,
            max_us: 0.0,
            p99_us: 0.0,
            window_us: 0.0,
            period_us: micros(Duration::from_secs_f64(
                f64::from(block.get()) / f64::from(config.rate.hz()),
            )),
            misses: 0,
            faults: 0,
            replacements: 0,
        };
        let current = if index == 0 {
            rack.take()
        } else {
            let deadline = rack
                .take()
                .map_or_else(|| Instant::now() + config.timeout, |rack| rack.deadline);
            match Rack::start(handle, plugin, config.rate, block, deadline) {
                Ok(mut new) => match new.until_running() {
                    Ok(_) => Some(new),
                    Err(error) => {
                        timing.step = Step::fail(error);
                        None
                    }
                },
                Err(error) => {
                    timing.step = Step::fail(format!("the engine did not admit the rack: {error}"));
                    None
                }
            }
        };
        if let Some(mut current) = current {
            timing_step(&mut current, handle, config.block_count, &mut timing);
            rack = Some(current);
        }
        timings.push(timing);
    }
    timings
}

fn timing_step(rack: &mut Rack, handle: &Plugins, count: u32, timing: &mut Timing) {
    if rack.out_of_time() {
        timing.step = Step::skip("the time limit ran out");
        return;
    }
    let strip = rack.strip;
    let before = rack.report();
    let _ = handle.take_block_times(strip);
    let mut rendered = 0;
    while rendered < count && !rack.out_of_time() {
        rack.play();
        rendered += 1;
    }
    let times: BlockTimes = handle.take_block_times(strip).unwrap_or_default();
    let after = rack.report();
    if let (Some(before), Some(after)) = (before, after) {
        timing.misses = after.misses - before.misses;
        timing.faults = after.faults - before.faults;
        timing.replacements = after.replacements - before.replacements;
    }
    timing.blocks = times.blocks;
    timing.max_us = micros(times.max);
    timing.p99_us = micros(times.p99);
    timing.window_us = micros(times.window);
    timing.step = if rendered < count {
        Step::fail(format!(
            "the time limit ran out after {rendered} of {count} blocks"
        ))
    } else if times.blocks == 0 {
        Step::fail("no block completed")
    } else if timing.misses + timing.faults > 0 {
        Step::fail(format!(
            "{} misses and {} faults in {count} blocks",
            timing.misses, timing.faults
        ))
    } else {
        Step::pass(format!(
            "max {:.0} µs, p99 {:.0} µs of a {:.0} µs window",
            timing.max_us, timing.p99_us, timing.window_us
        ))
    };
}

/// A temporary directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> std::io::Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "lambda-plugin-check-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Report {
    /// The report as a plain table: one row for each entry.
    pub fn table(&self) -> String {
        let status = |step: &Step| match step.status {
            Status::Pass => "pass",
            Status::Fail => "FAIL",
            Status::Skip => "skip",
        };
        let mut rows = vec![
            [
                "Plug-in",
                "Platform",
                "Scan",
                "Load",
                "Audio",
                "Latency",
                "State",
                "Round trip",
                "Editor",
                "Block time max/p99 µs",
            ]
            .map(str::to_owned),
        ];
        for entry in &self.plugins {
            let name = entry.plugin.as_ref().map_or_else(
                || {
                    entry
                        .bundle
                        .file_name()
                        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
                },
                |plugin| plugin.name.clone(),
            );
            let state = match entry.state.bytes {
                Some(bytes) => format!("{} {bytes} B", status(&entry.state.step)),
                None => status(&entry.state.step).to_owned(),
            };
            let mut times = String::new();
            for timing in &entry.timing {
                if !times.is_empty() {
                    times.push_str(", ");
                }
                let _ = write!(times, "{}: ", timing.block);
                if timing.step.status == Status::Pass {
                    let _ = write!(times, "{:.0}/{:.0}", timing.max_us, timing.p99_us);
                } else {
                    times.push_str(status(&timing.step));
                }
            }
            rows.push([
                name,
                entry
                    .plugin
                    .as_ref()
                    .map_or("-", |plugin| plugin.platform)
                    .to_owned(),
                if entry.scan.quarantined {
                    format!("{} (quarantined)", entry.scan.outcome)
                } else {
                    entry.scan.outcome.clone()
                },
                status(&entry.load).to_owned(),
                status(&entry.audio).to_owned(),
                entry
                    .latency_frames
                    .map_or_else(|| "-".to_owned(), |latency| latency.to_string()),
                state,
                status(&entry.round_trip.step).to_owned(),
                status(&entry.editor).to_owned(),
                times,
            ]);
        }
        let mut widths = [0; 10];
        for row in &rows {
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = (*width).max(cell.chars().count());
            }
        }
        let mut table = String::new();
        for row in &rows {
            let mut line = String::new();
            for (cell, width) in row.iter().zip(widths) {
                let _ = write!(line, "{cell:width$}  ");
            }
            table.push_str(line.trim_end());
            table.push('\n');
        }
        table
    }
}
