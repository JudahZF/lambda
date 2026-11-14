//! The plug-in settings: the plug-in cores (Linux), the worker cap, the
//! qualification table (product plan sections 04 and 09, P1) and the
//! measured plug-in costs (architecture section 5.1, "Admission").
//!
//! They live in their own file, `plugins/settings`, in the data directory,
//! apart from the host settings. `lambda-engine serve` writes them from its
//! options, and imports costs from a `plugins check` report
//! (`--plugin-costs`, [`PluginSettings::import_costs`]). The host adds the
//! cost of a plug-in that runs alone in a rack when it has none
//! ([`PluginSettings::store_cost`]).

use std::fmt;
use std::time::Duration;

use lambda_engine::plan::BlockFrames;
use lambda_engine::rack::{
    MAX_RACK_FRAMES, MixedQualification, PluginCost, Qualification, RackRules,
};
use lambda_model::cbor::{self, CborError};
use lambda_model::{PluginPlatform, SampleRate};
use lambda_protocol::{PluginLimits, RackFloor, RackPlatform};

use crate::paths::{Paths, PathsError, write_atomic};

/// The version of the plug-in settings document. Version 1 had no costs;
/// [`PluginSettings::load`] still reads it.
const VERSION: u16 = 2;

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
}

impl QualifiedPlatform {
    fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Windows => "windows",
            Self::Mixed => "mixed",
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
        }
    }
}

impl From<QualifiedPlatform> for RackPlatform {
    fn from(platform: QualifiedPlatform) -> Self {
        match platform {
            QualifiedPlatform::Native => Self::Native,
            QualifiedPlatform::Windows => Self::Windows,
            QualifiedPlatform::Mixed => Self::Mixed,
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
    /// The measured plug-in costs, at most one for each class, version,
    /// platform, block size and rate.
    pub costs: Vec<PluginCost>,
}

impl Default for PluginSettings {
    fn default() -> Self {
        Self {
            cores: Vec::new(),
            max_workers: DEFAULT_MAX_WORKERS,
            table: None,
            costs: Vec::new(),
        }
    }
}

/// The table rows of the document as (platform, block, floor in µs).
type Rows = Option<Vec<(u8, u16, u32)>>;

/// The costs of the document as (class ID, version, platform, block, rate
/// in Hz, time in ns).
type Costs = Vec<(String, String, u8, u16, u32, u64)>;

/// The settings document: version, cores, worker cap, table rows, costs.
type Document = (u16, Vec<u16>, u16, Rows, Costs);

/// The document of version 1, without costs.
type DocumentV1 = (u16, Vec<u16>, u16, Rows);

/// The code of a plug-in platform in the document.
fn platform_code(platform: PluginPlatform) -> u8 {
    match platform {
        PluginPlatform::Native => 0,
        PluginPlatform::Windows => 1,
    }
}

/// The parts of a `plugins check` report that the cost import reads.
#[derive(serde::Deserialize)]
struct CheckReport {
    format: u32,
    platform: String,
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
        let (version, cores, max_workers, table, costs): Document =
            match cbor::decode::<DocumentV1>(&bytes) {
                Ok((1, cores, max_workers, table)) => (1, cores, max_workers, table, Vec::new()),
                _ => cbor::decode(&bytes).map_err(PathsError::Settings)?,
            };
        if version != VERSION && version != 1 {
            return Err(PathsError::Settings(CborError::UnknownValue));
        }
        let costs = costs
            .into_iter()
            .map(|(class_id, version, platform, block, rate, nanos)| {
                Ok(PluginCost {
                    class_id,
                    version,
                    platform: match platform {
                        0 => PluginPlatform::Native,
                        1 => PluginPlatform::Windows,
                        _ => return Err(malformed()),
                    },
                    block: BlockFrames::new(block).ok_or_else(malformed)?,
                    rate: SampleRate::try_from(rate).map_err(|_| malformed())?,
                    time: Duration::from_nanos(nanos),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let table = table
            .map(|rows| {
                rows.into_iter()
                    .map(|(platform, block, micros)| {
                        Ok(QualifiedBlock {
                            platform: match platform {
                                0 => QualifiedPlatform::Native,
                                1 => QualifiedPlatform::Windows,
                                2 => QualifiedPlatform::Mixed,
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
            costs,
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
            (self.costs.iter())
                .map(|cost| {
                    (
                        cost.class_id.clone(),
                        cost.version.clone(),
                        platform_code(cost.platform),
                        cost.block.get(),
                        cost.rate.hz(),
                        u64::try_from(cost.time.as_nanos()).unwrap_or(u64::MAX),
                    )
                })
                .collect(),
        );
        write_atomic(&paths.plugins().join("settings"), &cbor::encode(&document))
    }

    /// Adds `cost` if no cost is stored for its class, version, platform,
    /// block size and rate: a measurement of the running rack fills a gap
    /// but does not replace an imported or earlier cost. True if added.
    pub fn store_cost(&mut self, cost: PluginCost) -> bool {
        let stored = (self.costs.iter()).any(|old| {
            (
                &old.class_id,
                &old.version,
                old.platform,
                old.block,
                old.rate,
            ) == (
                &cost.class_id,
                &cost.version,
                cost.platform,
                cost.block,
                cost.rate,
            )
        });
        if !stored {
            self.costs.push(cost);
        }
        !stored
    }

    /// Imports the costs of a `plugins check` report (its JSON): the 99th
    /// percentile of each timing step that passed, for each plug-in class,
    /// at the report's rate. An imported cost replaces the stored one of
    /// the same key. Returns how many costs it stored.
    ///
    /// # Errors
    ///
    /// The text is not a report of format 1, or the report is from another
    /// system (its `platform`, for example `linux-x86_64`).
    pub fn import_costs(&mut self, json: &str) -> Result<usize, String> {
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
        let rate = SampleRate::try_from(report.rate)
            .map_err(|_| format!("the report's rate {} Hz is not valid", report.rate))?;
        let mut stored = 0;
        for plugin in report.plugins {
            let Some(class) = plugin.plugin else { continue };
            let platform = match class.platform.as_str() {
                "native" => PluginPlatform::Native,
                "windows" => PluginPlatform::Windows,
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
                let cost = PluginCost {
                    class_id: class.class_id.clone(),
                    version: class.version.clone(),
                    platform,
                    block,
                    rate,
                    time,
                };
                self.costs.retain(|old| {
                    (
                        &old.class_id,
                        &old.version,
                        old.platform,
                        old.block,
                        old.rate,
                    ) != (&cost.class_id, &cost.version, platform, block, rate)
                });
                self.costs.push(cost);
                stored += 1;
            }
        }
        Ok(stored)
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
        }
    }

    /// The admission rules for the engine.
    pub fn rules(&self) -> RackRules {
        let table = self.table();
        let platform = |platform| match platform {
            QualifiedPlatform::Native => Some(PluginPlatform::Native),
            QualifiedPlatform::Windows => Some(PluginPlatform::Windows),
            QualifiedPlatform::Mixed => None,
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
            max_workers: self.max_workers,
            // macOS has no core pinning: the system places the workers.
            worker_cores: !self.cores.is_empty() || !cfg!(target_os = "linux"),
            costs: self.costs.clone(),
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
            writeln!(f, "  {:<8} {rows}", format!("{}:", platform.name()))?;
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
/// `native:32:100`. The platform is `native`, `windows` or `mixed`.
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

    /// A `plugins check` report of this system at 48 kHz: the native fake
    /// plug-in passed at 32 frames with a 99th percentile of `p99_us` and
    /// failed at 64; a bundle without a class has no timing.
    fn check_report(p99_us: f64) -> String {
        serde_json::json!({
            "format": 1,
            "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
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
        .to_string()
    }

    /// Spec (A4 step 2): the import of a `plugins check` report stores the
    /// 99th percentile of each passed timing step, survives a restart, and
    /// the next admission counts it: 500 µs × 1.25 + the 100 µs floor is
    /// over the 667 µs window at 32 frames, so the rack is refused with
    /// `PluginCost`. A new import replaces the cost; a report from another
    /// system is refused.
    #[test]
    fn an_imported_check_report_gives_costs_that_the_next_admission_counts() {
        use lambda_engine::StartError;
        use lambda_engine::offline::{Offline, OfflineConfig};
        use lambda_engine::plan::IoChannels;
        use lambda_engine::rack::RackConfig;
        use lambda_engine::rack::fake::{FakeRacks, fake_catalog};
        use lambda_model::{Channel, ChannelId, ClockSource, FxId, FxInstance, Show, ShowId};
        use lambda_protocol::Limit;

        let root = std::env::temp_dir().join(format!("lambda-costs-{}", uuid::Uuid::now_v7()));
        let paths = Paths::open(&DataDir::At(root.clone())).unwrap();
        let mut settings = PluginSettings {
            cores: vec![0],
            table: Some(vec![parse_row("native:32:100").unwrap()]),
            ..PluginSettings::default()
        };
        assert_eq!(settings.import_costs(&check_report(500.0)), Ok(1));
        settings.save(&paths).unwrap();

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
        let id = fx.id;
        show.fx.push(fx);
        show.channels.push(channel);
        let admit = |settings: &PluginSettings| {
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
            Offline::with_racks(show.clone(), config, Some(racks))
        };
        let loaded = PluginSettings::load(&paths).unwrap();
        let Err(StartError::Rejected(reasons)) = admit(&loaded) else {
            panic!("the imported cost must refuse the rack");
        };
        assert_eq!(reasons.len(), 1, "{reasons:?}");
        assert_eq!(reasons[0].limit, Limit::PluginCost);
        assert_eq!(reasons[0].needed, 725_000);
        assert_eq!(reasons[0].objects, [lambda_model::ObjectRef::Fx(id)]);

        let mut lighter = loaded;
        assert_eq!(lighter.import_costs(&check_report(300.0)), Ok(1));
        assert_eq!(lighter.costs.len(), 1, "the import replaces the cost");
        assert!(admit(&lighter).is_ok(), "300 µs × 1.25 + 100 µs fits");

        let foreign = check_report(1.0).replace(std::env::consts::OS, "plan9");
        assert!(lighter.import_costs(&foreign).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The running rack's measurement fills a gap only: it does not replace
    /// a stored cost.
    #[test]
    fn a_measured_cost_does_not_replace_a_stored_one() {
        let mut settings = PluginSettings::default();
        let cost = |micros| PluginCost {
            class_id: "C".into(),
            version: "1".into(),
            platform: PluginPlatform::Native,
            block: BlockFrames::new(64).unwrap(),
            rate: SampleRate::Hz48000,
            time: Duration::from_micros(micros),
        };
        assert!(settings.store_cost(cost(200)));
        assert!(!settings.store_cost(cost(100)));
        assert_eq!(settings.costs, [cost(200)]);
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
            table: Some(vec![parse_row("windows:32:333").unwrap()]),
            costs: vec![PluginCost {
                class_id: "FA4E0000000000000000000000000002".into(),
                version: "1.0.0".into(),
                platform: PluginPlatform::Windows,
                block: BlockFrames::new(64).unwrap(),
                rate: SampleRate::Hz96000,
                time: Duration::from_nanos(123_456),
            }],
        };
        assert_eq!(settings.cores, [6, 7, 8, 11]);
        settings.save(&paths).unwrap();
        assert_eq!(PluginSettings::load(&paths).unwrap(), settings);

        // A version 1 file, from before costs, still loads.
        let old: DocumentV1 = (1, vec![2], 3, Some(vec![(0, 32, 100)]));
        write_atomic(&paths.plugins().join("settings"), &cbor::encode(&old)).unwrap();
        let loaded = PluginSettings::load(&paths).unwrap();
        assert_eq!((loaded.cores, loaded.max_workers), (vec![2], 3));
        assert!(loaded.costs.is_empty());
        assert!(parse_row("arm:32:1").is_err());
        assert!(parse_cores("3-1").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
