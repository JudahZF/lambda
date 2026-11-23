//! The plug-in settings: the plug-in cores (Linux), the worker cap, the
//! qualification table (product plan sections 04 and 09, P1) and the
//! measured plug-in costs (architecture section 5.1, "Admission").
//!
//! They live in their own file, `plugins/settings`, in the data directory,
//! apart from the host settings. `lambda-engine serve` writes them from its
//! options, and imports costs from a `plugins check` report of this
//! machine (`--plugin-costs`, [`PluginSettings::import_report`]).
//!
//! # Two kinds of cost
//!
//! An **imported** cost comes from the operator: admission counts it
//! ([`PluginSettings::rules`]) and can refuse a show with it. A **learned**
//! cost comes from a running rack that holds only that plug-in
//! ([`PluginSettings::learn`]): it is advisory, it never refuses a show,
//! and the host warns when it does not fit. A learned cost follows later
//! measurements: each session keeps its newest measurement, and the cost
//! is the lowest of the last [`LEARNED_SESSIONS`] sessions, so one loaded
//! run does not stick. A host request clears the costs of one plug-in or
//! of all ([`PluginSettings::clear_costs`]).

use std::collections::BTreeMap;
use std::fmt;
use std::io::Read as _;
use std::path::Path;
use std::time::Duration;

use lambda_engine::plan::BlockFrames;
use lambda_engine::rack::{
    MAX_RACK_FRAMES, MixedQualification, PluginCost, Qualification, RackRules, VmQualification,
};
use lambda_model::cbor::{self, CborError};
use lambda_model::{PluginPlatform, SampleRate};
use lambda_protocol::{CostKind, PluginLimits, RackFloor, RackPlatform, StoredCost};

use crate::paths::{Paths, PathsError, write_atomic};

/// The version of the plug-in settings document. Version 1 had no costs,
/// version 2 one kind of cost; [`PluginSettings::load`] still reads them,
/// and takes a version 2 cost as learned (it cannot tell an import from a
/// measurement, and a learned cost never refuses a show).
const VERSION: u16 = 3;

/// The sessions whose measurements a learned cost keeps: the cost is the
/// lowest of them.
pub const LEARNED_SESSIONS: usize = 5;

/// The largest `plugins check` report that the import reads, in bytes.
pub const MAX_REPORT_BYTES: u64 = 8 << 20;

/// The most plug-in entries in a `plugins check` report that the import
/// reads.
pub const MAX_REPORT_PLUGINS: usize = 4096;

/// The most timing steps of one plug-in in a report (one per block size).
pub const MAX_REPORT_TIMINGS: usize = 64;

/// The `plugins check` report format that [`PluginSettings::import_costs`]
/// reads (`plugins::check::REPORT_FORMAT`).
const CHECK_REPORT_FORMAT: u32 = 1;

/// The default cap on plug-in worker processes (segments) for one show.
pub const DEFAULT_MAX_WORKERS: u16 = 16;

/// The largest worker cap that a client can set. The worker ABI has no
/// limit of its own; a show has at most 64 racks.
pub const MAX_WORKER_CAP: u16 = 64;

/// The largest rack time floor that a client can set, in µs.
pub const MAX_FLOOR_US: u32 = 100_000;

/// The platforms of a qualification row: one worker build, or mixed racks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum QualifiedPlatform {
    /// Native VST3 workers.
    Native,
    /// Windows VST3 workers under Wine.
    Windows,
    /// Racks with native and Windows segments.
    Mixed,
    /// Windows VST3 workers in the Windows plug-in VM (one segment, one VM port).
    WindowsVm,
}

impl QualifiedPlatform {
    fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Windows => "windows",
            Self::Mixed => "mixed",
            Self::WindowsVm => "windows-vm",
        }
    }

    /// True if this system runs racks of the platform: Windows plug-ins
    /// run under Wine on Linux only.
    fn runs(self) -> bool {
        self == Self::Native || cfg!(target_os = "linux")
    }
}

impl From<RackPlatform> for QualifiedPlatform {
    fn from(platform: RackPlatform) -> Self {
        match platform {
            RackPlatform::Native => Self::Native,
            RackPlatform::Windows => Self::Windows,
            RackPlatform::Mixed => Self::Mixed,
            RackPlatform::WindowsVm => Self::WindowsVm,
        }
    }
}

impl From<QualifiedPlatform> for RackPlatform {
    fn from(platform: QualifiedPlatform) -> Self {
        match platform {
            QualifiedPlatform::Native => Self::Native,
            QualifiedPlatform::Windows => Self::Windows,
            QualifiedPlatform::Mixed => Self::Mixed,
            QualifiedPlatform::WindowsVm => Self::WindowsVm,
        }
    }
}

/// One row of the qualification table: a platform at a block size passed
/// with this window floor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QualifiedBlock {
    /// The platform.
    pub platform: QualifiedPlatform,
    /// The block size.
    pub block: BlockFrames,
    /// The least clean window for one segment. For mixed racks: the least
    /// clean window of a two-segment rack less one hop margin.
    pub floor: Duration,
}

/// The default qualification table of this system, as (platform, block,
/// floor in µs).
///
/// Linux: the P1 smoke runs on a Ryzen 5 9600X at 96 kHz (2-minute runs
/// under load). These are smoke values; the 8-hour soaks replace them.
///
/// - Native: clean from 100 µs at 32 frames, 200 µs at 64, 267 µs at 128.
///   Not clean at 12; at 24 only with a whole block.
/// - Windows: clean from 200 µs at 64 and 133 µs at 128. At 32 only with a
///   whole block (333 µs), so not qualified there.
/// - Mixed: clean only at 128 frames, at 533 µs. The floor is that window
///   less one hop margin (167 µs at 128 frames and 96 kHz).
#[cfg(target_os = "linux")]
const TABLE: &[(QualifiedPlatform, u16, u64)] = &[
    (QualifiedPlatform::Native, 32, 100),
    (QualifiedPlatform::Native, 64, 200),
    (QualifiedPlatform::Native, 128, 267),
    (QualifiedPlatform::Windows, 64, 200),
    (QualifiedPlatform::Windows, 128, 133),
    (QualifiedPlatform::Mixed, 128, 367),
];

/// macOS: 60 s step-down runs on 10 November 2026 on one `MacBook` Pro
/// (M4 Pro, macOS 27.2, mostly on battery), with one plug-in, Lambda Test FX, in a
/// native rack: `best_path --rack-window`, 48 kHz on the loopback device
/// `BlackHole 64ch`, while the user's own Lambda app ran. The cap counts a
/// completion later than the capped window after the publication as a
/// miss. At 32, 64, 128 and 256 frames, every window from 150 µs to a whole
/// block ran with no rack miss, fault or replacement. 100 µs missed at 32,
/// 128 and 256 frames, and at 64 frames once at a worker's start; 75 and
/// 50 µs missed at every block size. Each floor is twice the shortest clean
/// window: 300 µs. One more 60 s run at 300 µs was clean at 32, 64 (the
/// front-of-house show, the rack on Main) and 128 frames, but had one miss
/// at 256 frames, so 256 is not qualified. These are smoke values, not
/// soaks. macOS runs no Windows plug-ins, so it has no Windows or mixed
/// rows.
#[cfg(target_os = "macos")]
const TABLE: &[(QualifiedPlatform, u16, u64)] = &[
    (QualifiedPlatform::Native, 32, 300),
    (QualifiedPlatform::Native, 64, 300),
    (QualifiedPlatform::Native, 128, 300),
];

/// Other systems run no plug-ins.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const TABLE: &[(QualifiedPlatform, u16, u64)] = &[];

/// What the default table is, for `lambda-engine serve`.
#[cfg(target_os = "linux")]
const TABLE_SOURCE: &str = "P1 smoke values, 96 kHz, until the 8-hour soaks";
#[cfg(not(target_os = "linux"))]
const TABLE_SOURCE: &str = "macOS smoke values: 60 s step-down runs of Lambda Test FX on one M4 Pro \
     mostly on battery, BlackHole 64ch at 48 kHz, another Lambda app running, 10 November 2026";

/// The default qualification table ([`TABLE`]).
pub fn default_table() -> Vec<QualifiedBlock> {
    TABLE
        .iter()
        .filter_map(|&(platform, block, micros)| {
            Some(QualifiedBlock {
                platform,
                block: BlockFrames::new(block)?,
                floor: Duration::from_micros(micros),
            })
        })
        .collect()
}

/// The plug-in settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginSettings {
    /// The CPU cores for plug-in workers (Linux). The DSP pool does not use
    /// them. Empty on Linux: racks are refused (`PluginCores`). macOS has
    /// no core pinning and ignores them.
    pub cores: Vec<usize>,
    /// The most worker processes for one show.
    pub max_workers: u16,
    /// The qualification table. `None` uses [`default_table`].
    pub table: Option<Vec<QualifiedBlock>>,
    /// The imported plug-in costs. Admission counts them.
    pub imported: BTreeMap<CostKey, ImportedCost>,
    /// The learned plug-in costs. Advisory only.
    pub learned: BTreeMap<CostKey, LearnedCost>,
}

impl Default for PluginSettings {
    fn default() -> Self {
        Self {
            cores: Vec::new(),
            max_workers: DEFAULT_MAX_WORKERS,
            table: None,
            imported: BTreeMap::new(),
            learned: BTreeMap::new(),
        }
    }
}

/// What a stored cost is for: one plug-in build at one block size and
/// rate.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CostKey {
    /// The VST3 class ID.
    pub class_id: String,
    /// The plug-in version that ran.
    pub version: String,
    /// The worker build.
    pub platform: PluginPlatform,
    /// True when measured in the Windows plug-in VM, not a Linux worker.
    pub vm: bool,
    /// The block size, in frames.
    pub block: u16,
    /// The rate, in hertz.
    pub rate: u32,
}

/// A cost from a `plugins check` report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedCost {
    /// The plug-in name in the report.
    pub name: String,
    /// The 99th percentile of the worker's time for one block.
    pub time: Duration,
    /// True if the report came from another machine and the operator
    /// forced the import.
    pub foreign: bool,
}

/// A cost that the engine measured on a running rack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LearnedCost {
    /// The plug-in name in the show.
    pub name: String,
    /// The newest measurement of each of the last sessions, oldest first,
    /// at most [`LEARNED_SESSIONS`]. Never empty.
    pub sessions: Vec<Duration>,
}

impl LearnedCost {
    /// The cost: the lowest measurement of the last sessions.
    pub fn time(&self) -> Duration {
        self.sessions.iter().copied().min().unwrap_or_default()
    }
}

/// What an import stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Import {
    /// The costs stored.
    pub stored: usize,
    /// True if the report came from another machine (a forced import).
    pub foreign: bool,
}

/// The machine identity of a `plugins check` report: the CPU model name
/// and the logical CPU count, for example `AMD Ryzen 5 9600X 6-Core
/// Processor / 12 logical CPUs`. Two machines with the same CPU and count
/// measure alike enough for costs; a faster CPU of the same platform does
/// not.
pub fn machine_identity() -> String {
    let cores = std::thread::available_parallelism().map_or(0, std::num::NonZeroUsize::get);
    let cpu = cpu_model().unwrap_or_else(|| "unknown CPU".to_owned());
    format!("{cpu} / {cores} logical CPUs")
}

#[cfg(target_os = "linux")]
fn cpu_model() -> Option<String> {
    let info = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    info.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        matches!(key.trim(), "model name" | "Hardware" | "Processor")
            .then(|| value.trim().to_owned())
    })
}

#[cfg(target_os = "macos")]
fn cpu_model() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn cpu_model() -> Option<String> {
    None
}

/// The table rows of the document as (platform, block, floor in µs).
type Rows = Option<Vec<(u8, u16, u32)>>;

/// The costs of a version 2 document as (class ID, version, platform,
/// block, rate in Hz, time in ns).
type CostsV2 = Vec<(String, String, u8, u16, u32, u64)>;

/// The imported costs as (class ID, version, platform, block, rate in Hz,
/// name, time in ns, foreign).
type Imported = Vec<(String, String, u8, u16, u32, String, u64, bool)>;

/// The learned costs as (class ID, version, platform, block, rate in Hz,
/// name, each session's time in ns).
type Learned = Vec<(String, String, u8, u16, u32, String, Vec<u64>)>;

/// The settings document: version, cores, worker cap, table rows, imported
/// and learned costs.
type Document = (u16, Vec<u16>, u16, Rows, Imported, Learned);

/// The document of version 2, with one kind of cost.
type DocumentV2 = (u16, Vec<u16>, u16, Rows, CostsV2);

/// The document of version 1, without costs.
type DocumentV1 = (u16, Vec<u16>, u16, Rows);

/// The code of a plug-in platform and runtime in the document.
fn platform_code(platform: PluginPlatform, vm: bool) -> u8 {
    match (platform, vm) {
        (PluginPlatform::Native, _) => 0,
        (PluginPlatform::Windows, false) => 1,
        (PluginPlatform::Windows, true) => 2,
    }
}

/// The plug-in platform and VM flag of a document code.
fn platform_of(code: u8) -> Option<(PluginPlatform, bool)> {
    match code {
        0 => Some((PluginPlatform::Native, false)),
        1 => Some((PluginPlatform::Windows, false)),
        2 => Some((PluginPlatform::Windows, true)),
        _ => None,
    }
}

/// The nanoseconds of `time`, saturated.
fn nanos(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)
}

/// The parts of a `plugins check` report that the cost import reads.
#[derive(serde::Deserialize)]
struct CheckReport {
    format: u32,
    platform: String,
    /// Absent in reports of older builds.
    #[serde(default)]
    machine: Option<String>,
    rate: u32,
    plugins: Vec<CheckPlugin>,
}

#[derive(serde::Deserialize)]
struct CheckPlugin {
    plugin: Option<CheckClass>,
    timing: Vec<CheckTiming>,
}

#[derive(serde::Deserialize)]
struct CheckClass {
    #[serde(default)]
    name: String,
    version: String,
    class_id: String,
    platform: String,
}

#[derive(serde::Deserialize)]
struct CheckTiming {
    block: u16,
    status: String,
    blocks: u64,
    p99_us: f64,
}

impl PluginSettings {
    /// Reads the plug-in settings, or the defaults if there is no file.
    ///
    /// # Errors
    ///
    /// The file cannot be read or is not a settings document.
    pub fn load(paths: &Paths) -> Result<Self, PathsError> {
        let path = paths.plugins().join("settings");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(source) => return Err(PathsError::Io { path, source }),
        };
        let malformed = || PathsError::Settings(CborError::Malformed);
        let (version, cores, max_workers, table, imported, learned): Document =
            if let Ok((1, cores, max_workers, table)) = cbor::decode::<DocumentV1>(&bytes) {
                (1, cores, max_workers, table, Vec::new(), Vec::new())
            } else if let Ok((2, cores, max_workers, table, costs)) =
                cbor::decode::<DocumentV2>(&bytes)
            {
                let learned = (costs.into_iter())
                    .map(|(class, version, platform, block, rate, nanos)| {
                        (
                            class,
                            version,
                            platform,
                            block,
                            rate,
                            String::new(),
                            vec![nanos],
                        )
                    })
                    .collect();
                (2, cores, max_workers, table, Vec::new(), learned)
            } else {
                cbor::decode(&bytes).map_err(PathsError::Settings)?
            };
        if !(1..=VERSION).contains(&version) {
            return Err(PathsError::Settings(CborError::UnknownValue));
        }
        let key = |class_id, version, platform, block, rate| {
            let valid = BlockFrames::new(block).is_some() && SampleRate::try_from(rate).is_ok();
            let (platform, vm) = platform_of(platform)
                .filter(|_| valid)
                .ok_or_else(malformed)?;
            Ok::<_, PathsError>(CostKey {
                class_id,
                version,
                platform,
                vm,
                block,
                rate,
            })
        };
        let imported = (imported.into_iter())
            .map(
                |(class, version, platform, block, rate, name, time, foreign)| {
                    let cost = ImportedCost {
                        name,
                        time: Duration::from_nanos(time),
                        foreign,
                    };
                    Ok((key(class, version, platform, block, rate)?, cost))
                },
            )
            .collect::<Result<_, PathsError>>()?;
        let learned = (learned.into_iter())
            .map(|(class, version, platform, block, rate, name, times)| {
                if times.is_empty() || times.len() > LEARNED_SESSIONS {
                    return Err(malformed());
                }
                let cost = LearnedCost {
                    name,
                    sessions: times.into_iter().map(Duration::from_nanos).collect(),
                };
                Ok((key(class, version, platform, block, rate)?, cost))
            })
            .collect::<Result<_, PathsError>>()?;
        let table = table
            .map(|rows| {
                rows.into_iter()
                    .map(|(platform, block, micros)| {
                        Ok(QualifiedBlock {
                            platform: match platform {
                                0 => QualifiedPlatform::Native,
                                1 => QualifiedPlatform::Windows,
                                2 => QualifiedPlatform::Mixed,
                                3 => QualifiedPlatform::WindowsVm,
                                _ => return Err(malformed()),
                            },
                            block: BlockFrames::new(block).ok_or_else(malformed)?,
                            floor: Duration::from_micros(u64::from(micros)),
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        Ok(Self {
            cores: cores.into_iter().map(usize::from).collect(),
            max_workers,
            table,
            imported,
            learned,
        })
    }

    /// Writes the plug-in settings atomically.
    ///
    /// # Errors
    ///
    /// The file cannot be written.
    pub fn save(&self, paths: &Paths) -> Result<(), PathsError> {
        let document: Document = (
            VERSION,
            self.cores
                .iter()
                .map(|&core| u16::try_from(core).unwrap_or(u16::MAX))
                .collect(),
            self.max_workers,
            self.table.as_ref().map(|rows| {
                rows.iter()
                    .map(|row| {
                        (
                            row.platform as u8,
                            row.block.get(),
                            u32::try_from(row.floor.as_micros()).unwrap_or(u32::MAX),
                        )
                    })
                    .collect()
            }),
            (self.imported.iter())
                .map(|(key, cost)| {
                    (
                        key.class_id.clone(),
                        key.version.clone(),
                        platform_code(key.platform, key.vm),
                        key.block,
                        key.rate,
                        cost.name.clone(),
                        nanos(cost.time),
                        cost.foreign,
                    )
                })
                .collect(),
            (self.learned.iter())
                .map(|(key, cost)| {
                    (
                        key.class_id.clone(),
                        key.version.clone(),
                        platform_code(key.platform, key.vm),
                        key.block,
                        key.rate,
                        cost.name.clone(),
                        cost.sessions.iter().copied().map(nanos).collect(),
                    )
                })
                .collect(),
        );
        write_atomic(&paths.plugins().join("settings"), &cbor::encode(&document))
    }

    /// Records `time`, a measurement of a running rack that holds only the
    /// plug-in of `key` (`name` in the show), as its learned cost. The
    /// first measurement of a session (`new_session`) adds a session and
    /// drops the oldest beyond [`LEARNED_SESSIONS`]; a later one replaces
    /// the newest session's. True if the stored cost changed.
    pub fn learn(&mut self, key: CostKey, name: &str, time: Duration, new_session: bool) -> bool {
        let cost = self.learned.entry(key).or_insert_with(|| LearnedCost {
            name: name.to_owned(),
            sessions: Vec::new(),
        });
        let before = cost.clone();
        match cost.sessions.last_mut() {
            Some(newest) if !new_session => *newest = time,
            _ => {
                cost.sessions.push(time);
                let extra = cost.sessions.len().saturating_sub(LEARNED_SESSIONS);
                cost.sessions.drain(..extra);
            }
        }
        if !name.is_empty() {
            name.clone_into(&mut cost.name);
        }
        *cost != before
    }

    /// Removes the costs of plug-in class `class_id`, or of every plug-in,
    /// imported and learned. True if an imported cost went: admission
    /// changes.
    pub fn clear_costs(&mut self, class_id: Option<&str>) -> bool {
        let keep = |key: &CostKey| class_id.is_some_and(|class| key.class_id != class);
        let before = self.imported.len();
        self.imported.retain(|key, _| keep(key));
        self.learned.retain(|key, _| keep(key));
        self.imported.len() != before
    }

    /// Imports the costs of the `plugins check` report at `path` (see
    /// [`PluginSettings::import_costs`]), reading at most
    /// [`MAX_REPORT_BYTES`].
    ///
    /// # Errors
    ///
    /// The file cannot be read or is too large, or the import refuses it.
    pub fn import_report(&mut self, path: &Path, force: bool) -> Result<Import, String> {
        let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
        let mut json = String::new();
        file.take(MAX_REPORT_BYTES + 1)
            .read_to_string(&mut json)
            .map_err(|error| error.to_string())?;
        self.import_costs(&json, force)
    }

    /// Imports the costs of a `plugins check` report (its JSON): the 99th
    /// percentile of each timing step that passed, for each plug-in class,
    /// at the report's rate. An imported cost replaces the stored imported
    /// cost of the same key; the learned costs stay. A report of another
    /// machine (its `machine`: CPU model and count) is refused, unless
    /// `force`: then its costs are marked foreign.
    ///
    /// # Errors
    ///
    /// The text is larger than [`MAX_REPORT_BYTES`], is not a report of
    /// format 1, has more than [`MAX_REPORT_PLUGINS`] plug-ins or
    /// [`MAX_REPORT_TIMINGS`] timing steps of one plug-in, is from another
    /// system (its `platform`, for example `linux-x86_64`), or from another
    /// machine without `force`.
    pub fn import_costs(&mut self, json: &str, force: bool) -> Result<Import, String> {
        if u64::try_from(json.len()).unwrap_or(u64::MAX) > MAX_REPORT_BYTES {
            return Err(format!(
                "the report is larger than {} MiB",
                MAX_REPORT_BYTES >> 20
            ));
        }
        let report: CheckReport =
            serde_json::from_str(json).map_err(|error| format!("not a check report: {error}"))?;
        if report.format != CHECK_REPORT_FORMAT {
            return Err(format!(
                "the report has format {}; this engine reads {CHECK_REPORT_FORMAT}",
                report.format
            ));
        }
        let system = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        if report.platform != system {
            return Err(format!(
                "the report is from {}, this system is {system}",
                report.platform
            ));
        }
        let machine = machine_identity();
        let foreign = report.machine.as_deref() != Some(machine.as_str());
        if foreign && !force {
            let from = report
                .machine
                .as_deref()
                .unwrap_or("a machine that it does not name (an older Lambda)");
            return Err(format!(
                "the report is from {from}, this machine is {machine}. Run plugins check \
                 here, or import it anyway with --plugin-costs-force"
            ));
        }
        if report.plugins.len() > MAX_REPORT_PLUGINS {
            return Err(format!(
                "the report has {} plug-ins; the import reads at most {MAX_REPORT_PLUGINS}",
                report.plugins.len()
            ));
        }
        if let Some(plugin) =
            (report.plugins.iter()).find(|plugin| plugin.timing.len() > MAX_REPORT_TIMINGS)
        {
            return Err(format!(
                "a plug-in of the report has {} timing steps; the import reads at most {MAX_REPORT_TIMINGS}",
                plugin.timing.len()
            ));
        }
        let rate = SampleRate::try_from(report.rate)
            .map_err(|_| format!("the report's rate {} Hz is not valid", report.rate))?;
        let mut stored = 0;
        for plugin in report.plugins {
            let Some(class) = plugin.plugin else { continue };
            let (platform, vm) = match class.platform.as_str() {
                "native" => (PluginPlatform::Native, false),
                "windows" => (PluginPlatform::Windows, false),
                "windows-vm" => (PluginPlatform::Windows, true),
                _ => continue,
            };
            for timing in plugin.timing {
                let (Some(block), Ok(time)) = (
                    BlockFrames::new(timing.block),
                    Duration::try_from_secs_f64(timing.p99_us / 1e6),
                ) else {
                    continue;
                };
                if timing.status != "pass" || timing.blocks == 0 {
                    continue;
                }
                let key = CostKey {
                    class_id: class.class_id.clone(),
                    version: class.version.clone(),
                    platform,
                    vm,
                    block: block.get(),
                    rate: rate.hz(),
                };
                let cost = ImportedCost {
                    name: class.name.clone(),
                    time,
                    foreign,
                };
                self.imported.insert(key, cost);
                stored += 1;
            }
        }
        Ok(Import { stored, foreign })
    }

    /// The qualification table in use.
    pub fn table(&self) -> Vec<QualifiedBlock> {
        self.table.clone().unwrap_or_else(default_table)
    }

    /// Sets the floor of the row of `platform` at `block` in the table in
    /// use, or adds the row: that qualifies a new block size, at the
    /// operator's risk. The whole table is stored then; a table equal to
    /// the default is stored as `None`, so later defaults reach it.
    ///
    /// # Errors
    /// The block is not 1 to [`MAX_RACK_FRAMES`], the floor is not 1 to
    /// [`MAX_FLOOR_US`] µs, or this system does not run the platform.
    pub fn set_floor(
        &mut self,
        platform: QualifiedPlatform,
        block: u16,
        floor_us: u32,
    ) -> Result<(), String> {
        let block = BlockFrames::new(block)
            .filter(|block| block.get() <= MAX_RACK_FRAMES)
            .ok_or(format!(
                "the rack block size must be 1 to {MAX_RACK_FRAMES} frames"
            ))?;
        if !(1..=MAX_FLOOR_US).contains(&floor_us) {
            return Err(format!("the rack time must be 1 to {MAX_FLOOR_US} µs"));
        }
        if !platform.runs() {
            return Err(format!("this engine runs no {} racks", platform.name()));
        }
        let floor = Duration::from_micros(u64::from(floor_us));
        let mut table = self.table();
        match (table.iter_mut()).find(|row| row.platform == platform && row.block == block) {
            Some(row) => row.floor = floor,
            None => table.push(QualifiedBlock {
                platform,
                block,
                floor,
            }),
        }
        table.sort_by_key(|row| (row.platform, row.block.get()));
        let mut default = default_table();
        default.sort_by_key(|row| (row.platform, row.block.get()));
        self.table = (table != default).then_some(table);
        Ok(())
    }

    /// The limits as clients read them: the rows of the platforms that
    /// this system runs, each marked when it is not a default row.
    pub fn limits(&self) -> PluginLimits {
        let default = default_table();
        PluginLimits {
            rows: (self.table().iter())
                .filter(|row| row.platform.runs())
                .map(|row| RackFloor {
                    platform: row.platform.into(),
                    block: row.block.get(),
                    floor_us: u32::try_from(row.floor.as_micros()).unwrap_or(u32::MAX),
                    changed: !default.contains(row),
                })
                .collect(),
            max_workers: self.max_workers,
            costs: self.stored_costs(),
        }
    }

    /// Every stored cost as clients read it: by class ID, version,
    /// platform, block size and rate, the imported one before the learned
    /// one of the same key.
    pub fn stored_costs(&self) -> Vec<StoredCost> {
        let row = |key: &CostKey, name: &str, time: Duration, kind| StoredCost {
            class_id: key.class_id.clone(),
            name: name.to_owned(),
            version: key.version.clone(),
            platform: key.platform,
            block: key.block,
            rate: key.rate,
            time_ns: u32::try_from(time.as_nanos()).unwrap_or(u32::MAX),
            kind,
            vm: key.vm,
        };
        let imported = (self.imported.iter()).map(|(key, cost)| {
            let kind = if cost.foreign {
                CostKind::Foreign
            } else {
                CostKind::Imported
            };
            (key, row(key, &cost.name, cost.time, kind))
        });
        let learned = (self.learned.iter())
            .map(|(key, cost)| (key, row(key, &cost.name, cost.time(), CostKind::Learned)));
        let mut rows: Vec<_> = imported.chain(learned).collect();
        rows.sort_by_key(|(key, _)| *key);
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// The admission rules for the engine.
    pub fn rules(&self) -> RackRules {
        let table = self.table();
        let platform = |platform| match platform {
            QualifiedPlatform::Native => Some(PluginPlatform::Native),
            QualifiedPlatform::Windows => Some(PluginPlatform::Windows),
            QualifiedPlatform::Mixed | QualifiedPlatform::WindowsVm => None,
        };
        RackRules {
            qualified: (table.iter())
                .filter_map(|row| {
                    Some(Qualification {
                        platform: platform(row.platform)?,
                        block: row.block,
                        floor: row.floor,
                    })
                })
                .collect(),
            mixed: (table.iter())
                .filter(|row| row.platform == QualifiedPlatform::Mixed)
                .map(|row| MixedQualification {
                    block: row.block,
                    floor: row.floor,
                })
                .collect(),
            vm: (table.iter())
                .filter(|row| row.platform == QualifiedPlatform::WindowsVm)
                .map(|row| VmQualification {
                    block: row.block,
                    floor: row.floor,
                })
                .collect(),
            max_workers: self.max_workers,
            // macOS has no core pinning: the system places the workers.
            worker_cores: !self.cores.is_empty() || !cfg!(target_os = "linux"),
            // Only an imported cost refuses a show: a learned one is advisory.
            costs: (self.imported.iter())
                .filter_map(|(key, cost)| {
                    Some(PluginCost {
                        class_id: key.class_id.clone(),
                        version: key.version.clone(),
                        platform: key.platform,
                        vm: key.vm,
                        block: BlockFrames::new(key.block)?,
                        rate: SampleRate::try_from(key.rate).ok()?,
                        time: cost.time,
                    })
                })
                .collect(),
            versions: None,
        }
    }
}

/// The qualification table, for `lambda-engine serve`: one line per
/// platform, with each block size and its floor.
pub struct TableText<'a> {
    /// The table.
    pub table: &'a [QualifiedBlock],
    /// True if it is the default (smoke) table.
    pub default: bool,
}

impl fmt::Display for TableText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.default {
            writeln!(f, "Plug-in qualification ({TABLE_SOURCE}):")?;
        } else {
            writeln!(f, "Plug-in qualification (from the plug-in settings):")?;
        }
        for platform in [
            QualifiedPlatform::Native,
            QualifiedPlatform::Windows,
            QualifiedPlatform::Mixed,
            QualifiedPlatform::WindowsVm,
        ] {
            let rows: Vec<String> = (self.table.iter())
                .filter(|row| row.platform == platform)
                .map(|row| format!("{} ({} µs)", row.block.get(), row.floor.as_micros()))
                .collect();
            let rows = if rows.is_empty() {
                "not qualified".to_owned()
            } else {
                rows.join(", ")
            };
            writeln!(f, "  {:<11} {rows}", format!("{}:", platform.name()))?;
        }
        Ok(())
    }
}

/// Parses a core list such as `6-11` or `2,3,8`.
///
/// # Errors
///
/// The list is empty or not numbers and ranges.
pub fn parse_cores(text: &str) -> Result<Vec<usize>, String> {
    let invalid = || format!("--plugin-cores needs a list such as 6-11 or 2,3; got {text}");
    let mut cores = Vec::new();
    for part in text.split(',').filter(|part| !part.is_empty()) {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let first: usize = first.trim().parse().map_err(|_| invalid())?;
        let last: usize = last.trim().parse().map_err(|_| invalid())?;
        if first > last {
            return Err(invalid());
        }
        cores.extend(first..=last);
    }
    cores.sort_unstable();
    cores.dedup();
    if cores.is_empty() {
        return Err(invalid());
    }
    Ok(cores)
}

/// Parses one qualification row, `PLATFORM:BLOCK:FLOOR_US`, for example
/// `native:32:100`. The platform is `native`, `windows`, `mixed` or `windows-vm`.
///
/// # Errors
///
/// The row does not have that form.
pub fn parse_row(text: &str) -> Result<QualifiedBlock, String> {
    let invalid =
        || format!("--qualify needs PLATFORM:BLOCK:FLOOR_US, such as native:32:100; got {text}");
    let mut parts = text.split(':');
    let (Some(platform), Some(block), Some(floor), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid());
    };
    let platform = match platform {
        "native" => QualifiedPlatform::Native,
        "windows" => QualifiedPlatform::Windows,
        "mixed" => QualifiedPlatform::Mixed,
        "windows-vm" => QualifiedPlatform::WindowsVm,
        _ => return Err(invalid()),
    };
    let block = block
        .parse()
        .ok()
        .and_then(BlockFrames::new)
        .ok_or_else(invalid)?;
    let floor = Duration::from_micros(floor.parse().map_err(|_| invalid())?);
    Ok(QualifiedBlock {
        platform,
        block,
        floor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::DataDir;

    /// A `plugins check` report of this machine at 48 kHz: the native fake
    /// plug-in passed at 32 frames with a 99th percentile of `p99_us` and
    /// failed at 64; a bundle without a class has no timing.
    fn check_report(p99_us: f64) -> serde_json::Value {
        serde_json::json!({
            "format": 1,
            "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            "machine": machine_identity(),
            "rate": 48_000,
            "plugins": [
                {
                    "bundle": "/plugins/Fake.vst3",
                    "plugin": {
                        "name": "Fake gain",
                        "vendor": "Lambda tests",
                        "version": "1.0.0",
                        "class_id": "FA4E0000000000000000000000000001",
                        "platform": "native",
                    },
                    "timing": [
                        {"block": 32, "status": "pass", "blocks": 2000, "max_us": 610.0,
                         "p99_us": p99_us, "window_us": 666.7},
                        {"block": 64, "status": "fail", "blocks": 10, "max_us": 9000.0,
                         "p99_us": 9000.0, "window_us": 1333.3},
                    ],
                },
                {"bundle": "/plugins/Broken.vst3", "plugin": null, "timing": []},
            ],
        })
    }

    /// The key of the native fake plug-in at 32 frames and 48 kHz.
    fn fake_key() -> CostKey {
        CostKey {
            class_id: "FA4E0000000000000000000000000001".into(),
            version: "1.0.0".into(),
            platform: PluginPlatform::Native,
            vm: false,
            block: 32,
            rate: 48_000,
        }
    }

    /// One mono channel with the native fake plug-in in insert 1, admitted
    /// at 32 frames (a 667 µs window) with the rules of `settings`.
    fn admit(
        settings: &PluginSettings,
    ) -> Result<lambda_engine::offline::Offline, lambda_engine::StartError> {
        use lambda_engine::offline::{Offline, OfflineConfig};
        use lambda_engine::plan::IoChannels;
        use lambda_engine::rack::RackConfig;
        use lambda_engine::rack::fake::{FakeRacks, fake_catalog};
        use lambda_model::{Channel, ChannelId, ClockSource, FxId, FxInstance, Show, ShowId};

        let mut show = Show::new(
            ShowId::generate(),
            "Costs",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let mut channel = Channel::new(ChannelId::generate(), "A", lambda_model::Width::Mono);
        let fx = FxInstance::plugin(
            FxId::generate(),
            lambda_model::Width::Mono,
            fake_catalog()[0].clone(),
        );
        channel.inserts[0] = Some(fx.id);
        show.fx.push(fx);
        show.channels.push(channel);
        let racks = RackConfig {
            host: Box::new(FakeRacks::new()),
            rules: settings.rules(),
            editors: None,
        };
        let config = OfflineConfig {
            block: BlockFrames::new(32).unwrap(),
            io: IoChannels {
                inputs: 1,
                outputs: 1,
            },
            workers: std::num::NonZeroU16::MIN,
            fx: lambda_engine::FxKinds::default(),
        };
        Offline::with_racks(show, config, Some(racks))
    }

    fn settings_at_32() -> PluginSettings {
        PluginSettings {
            cores: vec![0],
            table: Some(vec![parse_row("native:32:100").unwrap()]),
            ..PluginSettings::default()
        }
    }

    /// Spec (A4 step 2): the import of a `plugins check` report of this
    /// machine stores the 99th percentile of each passed timing step,
    /// survives a restart, and the next admission counts it: 500 µs × 1.25
    /// plus the 100 µs floor is over the 667 µs window at 32 frames, so the
    /// rack is refused with `PluginCost`. A new import replaces the cost
    /// (a keyed merge: one cost per key); a report from another system is
    /// refused.
    #[test]
    fn an_imported_check_report_gives_costs_that_the_next_admission_counts() {
        use lambda_engine::StartError;
        use lambda_protocol::Limit;

        let root = std::env::temp_dir().join(format!("lambda-costs-{}", uuid::Uuid::now_v7()));
        let paths = Paths::open(&DataDir::At(root.clone())).unwrap();
        let mut settings = settings_at_32();
        let report = check_report(500.0).to_string();
        let imported = settings.import_costs(&report, false);
        assert_eq!(
            imported,
            Ok(Import {
                stored: 1,
                foreign: false
            })
        );
        settings.save(&paths).unwrap();

        let loaded = PluginSettings::load(&paths).unwrap();
        let Err(StartError::Rejected(reasons)) = admit(&loaded) else {
            panic!("the imported cost must refuse the rack");
        };
        assert_eq!(reasons.len(), 1, "{reasons:?}");
        assert_eq!(reasons[0].limit, Limit::PluginCost);
        assert_eq!(reasons[0].needed, 725_000);

        let mut lighter = loaded;
        let report = check_report(300.0).to_string();
        assert!(lighter.import_costs(&report, false).is_ok());
        assert_eq!(lighter.imported.len(), 1, "the import replaces the cost");
        assert!(admit(&lighter).is_ok(), "300 µs × 1.25 + 100 µs fits");

        let foreign = report.replace(std::env::consts::OS, "plan9");
        assert!(lighter.import_costs(&foreign, true).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Spec (architecture 8.9, "Plug-in costs"; review of 14 November,
    /// finding 2): a learned cost never refuses a show. A rack that a
    /// learned 500 µs would not fit (100 µs + 500 µs × 1.25 = 725 µs in a
    /// 667 µs window) is admitted, and the host shows the cost as learned.
    /// It follows later measurements: a session keeps its newest
    /// measurement, the cost is the lowest of the last 5 sessions, so a
    /// loaded run does not stick. Clearing one class or all removes it.
    #[test]
    fn a_learned_cost_is_advisory_and_follows_later_sessions() {
        let us = Duration::from_micros;
        let mut settings = settings_at_32();
        assert!(settings.learn(fake_key(), "Fake gain", us(500), true));
        assert!(admit(&settings).is_ok(), "a learned cost never refuses");
        let rows = settings.stored_costs();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].time_ns, rows[0].kind),
            (500_000, CostKind::Learned)
        );

        let learned = |settings: &PluginSettings| settings.learned[&fake_key()].time();
        assert!(settings.learn(fake_key(), "", us(900), false));
        assert_eq!(learned(&settings), us(900), "the session's newest replaces");
        settings.learn(fake_key(), "", us(300), true);
        assert_eq!(learned(&settings), us(300), "the lowest of the sessions");
        for _ in 0..LEARNED_SESSIONS - 1 {
            settings.learn(fake_key(), "", us(400), true);
        }
        assert_eq!(learned(&settings), us(300), "five sessions keep it");
        settings.learn(fake_key(), "", us(400), true);
        assert_eq!(learned(&settings), us(400), "the sixth drops it");
        assert_eq!(settings.learned[&fake_key()].name, "Fake gain");

        let report = check_report(200.0).to_string();
        settings.import_costs(&report, false).unwrap();
        let other = CostKey {
            class_id: "OTHER".into(),
            ..fake_key()
        };
        settings.learn(other.clone(), "Other", us(10), true);
        assert!(
            !settings.clear_costs(Some("OTHER")),
            "no imported cost went"
        );
        assert_eq!(settings.learned.len(), 1);
        assert!(settings.clear_costs(Some(&fake_key().class_id)));
        assert!(settings.imported.is_empty() && settings.learned.is_empty());
        settings.learn(other, "Other", us(10), true);
        assert!(!settings.clear_costs(None));
        assert!(settings.learned.is_empty());
    }

    /// Spec (review of 14 November, finding 5): a report carries the
    /// machine identity (CPU model and count). A report of another machine,
    /// or with none (an older Lambda), is refused with the way to force it;
    /// a forced import marks the costs foreign, and they count for
    /// admission as imported costs.
    #[test]
    fn a_report_of_another_machine_needs_force_and_is_marked_foreign() {
        let mut settings = settings_at_32();
        let mut report = check_report(500.0);
        report["machine"] = "Faster CPU / 64 logical CPUs".into();
        let text = report.to_string();
        let refused = settings.import_costs(&text, false).unwrap_err();
        assert!(refused.contains("--plugin-costs-force"), "{refused}");
        assert!(settings.imported.is_empty());
        let mut older = check_report(500.0);
        older.as_object_mut().unwrap().remove("machine");
        assert!(settings.import_costs(&older.to_string(), false).is_err());

        let forced = settings.import_costs(&text, true).unwrap();
        assert_eq!(
            forced,
            Import {
                stored: 1,
                foreign: true
            }
        );
        assert_eq!(settings.stored_costs()[0].kind, CostKind::Foreign);
        assert!(admit(&settings).is_err(), "a forced cost counts");
    }

    /// Spec (review of 14 November, finding 6): the import bounds the
    /// report: a file over 8 MiB, more than 4096 plug-ins, or more than 64
    /// timing steps of one plug-in are refused with a clear reason and
    /// store nothing.
    #[test]
    fn the_report_import_has_a_size_and_an_entry_limit() {
        let mut settings = settings_at_32();
        let root = std::env::temp_dir().join(format!("lambda-report-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("large.json");
        let mut large = check_report(500.0).to_string();
        large.push_str(&" ".repeat(usize::try_from(MAX_REPORT_BYTES).unwrap()));
        std::fs::write(&path, &large).unwrap();
        let error = settings.import_report(&path, false).unwrap_err();
        assert!(error.contains("larger than 8 MiB"), "{error}");

        let mut many = check_report(500.0);
        let entry = many["plugins"][1].clone();
        many["plugins"] = vec![entry; MAX_REPORT_PLUGINS + 1].into();
        let error = settings.import_costs(&many.to_string(), false).unwrap_err();
        assert!(error.contains("at most 4096"), "{error}");

        let mut steps = check_report(500.0);
        let step = steps["plugins"][0]["timing"][0].clone();
        steps["plugins"][0]["timing"] = vec![step; MAX_REPORT_TIMINGS + 1].into();
        let error = settings
            .import_costs(&steps.to_string(), false)
            .unwrap_err();
        assert!(error.contains("timing steps"), "{error}");
        assert!(settings.imported.is_empty());

        std::fs::write(&path, check_report(500.0).to_string()).unwrap();
        assert_eq!(
            settings.import_report(&path, false).map(|i| i.stored),
            Ok(1)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Spec (P1 defaults): native at 32, 64 and 128 frames, Windows at 64
    /// and 128 only, mixed racks at 128 only, with the measured floors.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_default_table_gives_the_p1_rules() {
        let rules = PluginSettings::default().rules();
        let block = |frames| BlockFrames::new(frames).unwrap();
        let native = |frames| rules.floor(PluginPlatform::Native, block(frames));
        let windows = |frames| rules.floor(PluginPlatform::Windows, block(frames));
        let us = Duration::from_micros;
        assert_eq!(
            [12, 24, 32, 64, 128].map(native),
            [None, None, Some(us(100)), Some(us(200)), Some(us(267))]
        );
        assert_eq!(
            [12, 24, 32, 64, 128].map(windows),
            [None, None, None, Some(us(200)), Some(us(133))]
        );
        assert_eq!(rules.mixed_floor(block(64)), None);
        assert_eq!(rules.mixed_floor(block(128)), Some(us(367)));
        assert!(!rules.worker_cores, "no plug-in cores until configured");
    }

    /// Spec (macOS defaults, measured on 10 November 2026): native racks at
    /// 32, 64 and 128 frames with a 300 µs floor (twice the shortest clean
    /// window), nothing else. Racks need no plug-in cores.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_default_macos_table_qualifies_only_the_measured_native_blocks() {
        let rules = PluginSettings::default().rules();
        let block = |frames| BlockFrames::new(frames).unwrap();
        let native = |frames| rules.floor(PluginPlatform::Native, block(frames));
        let us = Duration::from_micros;
        assert_eq!(
            [12, 24, 32, 64, 128, 256].map(native),
            [
                None,
                None,
                Some(us(300)),
                Some(us(300)),
                Some(us(300)),
                None
            ]
        );
        assert!([32, 64, 128].into_iter().all(|frames| {
            rules
                .floor(PluginPlatform::Windows, block(frames))
                .is_none()
        }));
        assert!(rules.mixed.is_empty());
        assert!(rules.worker_cores);
    }

    /// One changed row stores the whole table in use with that row; a row
    /// back at its default value, or a reset, stores `None`, so a later
    /// change of the defaults reaches this machine.
    #[test]
    fn a_changed_floor_stores_the_table_and_the_default_stays_none() {
        let mut settings = PluginSettings::default();
        let first = default_table()[0];
        let micros = u32::try_from(first.floor.as_micros()).unwrap();
        settings
            .set_floor(first.platform, first.block.get(), micros + 7)
            .unwrap();
        let table = settings
            .table
            .clone()
            .expect("a changed row stores the table");
        assert_eq!(table.len(), default_table().len());
        let changed: Vec<_> = settings
            .limits()
            .rows
            .iter()
            .filter(|row| row.changed)
            .copied()
            .collect();
        assert_eq!(
            changed,
            [RackFloor {
                platform: first.platform.into(),
                block: first.block.get(),
                floor_us: micros + 7,
                changed: true,
            }]
        );
        settings
            .set_floor(first.platform, first.block.get(), micros)
            .unwrap();
        assert_eq!(settings.table, None, "the default again");

        settings
            .set_floor(QualifiedPlatform::Native, 256, 900)
            .unwrap();
        let rules = settings.rules();
        assert_eq!(
            rules.floor(PluginPlatform::Native, BlockFrames::new(256).unwrap()),
            Some(Duration::from_micros(900)),
            "a new block size is qualified"
        );
        for (block, floor) in [(0, 100), (257, 100), (64, 0), (64, MAX_FLOOR_US + 1)] {
            assert!(
                settings
                    .set_floor(QualifiedPlatform::Native, block, floor)
                    .is_err()
            );
        }
    }

    /// The settings survive a restart, and the options parse.
    #[test]
    fn plugin_settings_round_trip() {
        let root = std::env::temp_dir().join(format!("lambda-plugins-{}", uuid::Uuid::now_v7()));
        let paths = Paths::open(&DataDir::At(root.clone())).unwrap();
        assert_eq!(
            PluginSettings::load(&paths).unwrap(),
            PluginSettings::default()
        );
        let settings = PluginSettings {
            cores: parse_cores("6-8,11").unwrap(),
            max_workers: 4,
            table: Some(vec![
                parse_row("windows:32:333").unwrap(),
                parse_row("windows-vm:32:300").unwrap(),
            ]),
            imported: [(
                CostKey {
                    class_id: "FA4E0000000000000000000000000002".into(),
                    version: "1.0.0".into(),
                    platform: PluginPlatform::Windows,
                    vm: false,
                    block: 64,
                    rate: 96_000,
                },
                ImportedCost {
                    name: "Fake gain".into(),
                    time: Duration::from_nanos(123_456),
                    foreign: true,
                },
            )]
            .into(),
            learned: [(
                fake_key(),
                LearnedCost {
                    name: "Fake gain".into(),
                    sessions: vec![Duration::from_nanos(7), Duration::from_nanos(9)],
                },
            )]
            .into(),
        };
        assert_eq!(settings.cores, [6, 7, 8, 11]);
        settings.save(&paths).unwrap();
        assert_eq!(PluginSettings::load(&paths).unwrap(), settings);
        // A windows-vm row is a VM rule, not a Wine one.
        let rules = settings.rules();
        assert_eq!(rules.qualified.len(), 1);
        assert_eq!(rules.vm.len(), 1);
        assert_eq!(rules.vm[0].floor, Duration::from_micros(300));

        // A version 1 file, from before costs, still loads.
        let old: DocumentV1 = (1, vec![2], 3, Some(vec![(0, 32, 100)]));
        write_atomic(&paths.plugins().join("settings"), &cbor::encode(&old)).unwrap();
        let loaded = PluginSettings::load(&paths).unwrap();
        assert_eq!((loaded.cores, loaded.max_workers), (vec![2], 3));
        assert!(loaded.imported.is_empty() && loaded.learned.is_empty());
        // A version 2 cost loads as learned: it never refuses a show.
        let v2: DocumentV2 = (
            2,
            vec![],
            3,
            None,
            vec![("C".into(), "1".into(), 0, 64, 48_000, 5_000)],
        );
        write_atomic(&paths.plugins().join("settings"), &cbor::encode(&v2)).unwrap();
        let loaded = PluginSettings::load(&paths).unwrap();
        assert!(loaded.imported.is_empty());
        assert_eq!(loaded.stored_costs()[0].kind, CostKind::Learned);
        assert!(parse_row("arm:32:1").is_err());
        assert!(parse_cores("3-1").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
