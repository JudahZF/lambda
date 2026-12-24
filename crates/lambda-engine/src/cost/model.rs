//! The cost model: p99 times per op and per barrier.

use std::collections::HashMap;

use lambda_dsp::{FxKind, SampleRate, Width};
use lambda_protocol::BudgetBasis;
use minicbor::{Decode, Encode};

use super::{Op, TaskCost};
use crate::plan::BlockFrames;

/// The table format. Version 2 (9 November 2026): a strip op includes the
/// mute gain that its pre-fader sends read, a source op applies it, and the
/// bus input and stereo image ops are new. Version 3 (10 November 2026):
/// the limiter kind (27) is new; an older table has no cost for it.
/// Version 4 (10 November 2026): the generator and talkback ops are new.
/// Version 5 (14 November 2026): the limiter has a true-peak mode, which
/// costs more than the sample mode that a version 4 table measured.
/// Version 6 (25 November 2026): the automix op is new. Version 7 (26
/// November 2026): the automix op has the NOM mode, which costs more than
/// the gain sharing that a version 6 table measured. Version 8 (26 November
/// 2026): on macOS the measuring thread is no longer real-time; a version 7
/// table that was measured there can be many times too high. Version 9
/// (28 November 2026): the 12-band EQ kind (28) is new, the reverb has wet
/// cuts, and a keyed multiband compressor splits its key too; a version 8
/// table has no cost for the first and too low a cost for the others.
/// Version 10 (28 November 2026): the vocal tuner (29), harmoniser (30),
/// amp with cabinet (31) and preamp model ops are new; a version 9 table has
/// no cost for them. Version 11 (9 December 2026): the source op of a mono
/// bus is new, and the strip, source and bus input stages and many kernels
/// cost much less; a version 10 table prices them too high. Version 12
/// also measures independent graphic EQ ramps. Version 13 (21 December
/// 2026): an op has the price of the costliest block of a whole ramp, a
/// barrier no longer holds the wake of the pool, and the wake and the
/// parameter record are new, and the machine identity names the build. An
/// older table does not decode, so the host measures again.
const FORMAT_VERSION: u16 = 13;

/// A stored calibration could not be read.
#[derive(Debug, thiserror::Error)]
pub enum CalibrationError {
    /// The bytes are not a calibration of this format.
    #[error("the calibration is not readable: {0}")]
    Format(String),
}

/// The p99 time of each op, of one layer barrier, of one wake of the pool and
/// of one parameter record, in nanoseconds.
///
/// Calibrate again when the rate, block size or machine changes. The host
/// stores this table with [`CostModel::encode`].
#[derive(Clone, Debug, PartialEq)]
pub struct CostModel {
    basis: BudgetBasis,
    rate: SampleRate,
    block: BlockFrames,
    machine: String,
    ops: HashMap<Op, u64>,
    missing_ns: u64,
    barriers: Vec<u64>,
    wakes: Vec<u64>,
    records: Vec<u64>,
}

impl CostModel {
    /// The fallback for an unmeasured op. It must not be free by mistake.
    pub const UNKNOWN_NS: u64 = 1_000_000;

    /// A fallback table, not a calibration of this machine. The host must
    /// load a stored table that matches the machine, rate and block size,
    /// or [`calibrate`](super::calibrate) at first start and when the rate,
    /// block size or hardware changes. Admission with this table is only
    /// as good as its guess.
    ///
    /// The numbers are about twice the p99 that a release-build calibration
    /// measured on a desktop x86-64 CPU (Ryzen 5 9600X) at 48 and 96 kHz and
    /// 16 to 1024 frames: a fixed part plus a part per frame. They do not
    /// depend on the rate; a higher rate has a shorter block period. The
    /// kinds from code 13 on, and the November 2026 additions to the older
    /// kinds, were measured at 48 kHz and 256 frames on a loaded machine,
    /// so their numbers are rougher.
    pub fn estimate(rate: SampleRate, block: BlockFrames) -> Self {
        /// The fixed part of each DSP op, in nanoseconds.
        const FIXED_NS: u64 = 500;
        let frames = u64::from(block.get());
        let mut ops = HashMap::new();
        for width in Width::ALL {
            let by_width = |[mono, stereo]: [u64; 2]| match width {
                Width::Mono => mono,
                Width::Stereo => stereo,
            };
            ops.insert(Op::Strip(width), FIXED_NS + frames * 70);
            // Not measured on the reference machine: a guess from the
            // trim, polarity and delay part of a strip.
            ops.insert(Op::BusInput(width), FIXED_NS + frames * by_width([30, 45]));
            ops.insert(Op::Source(width), FIXED_NS + frames * 50);
            for kind in FxKind::KERNELS {
                let ns = by_width(match kind {
                    FxKind::EqBand => [90, 95],
                    FxKind::HpLp => [55, 80],
                    FxKind::Eq4 => [350, 370],
                    FxKind::Eq8 => [670, 810],
                    // Not measured on the reference machine: 1.5 times the
                    // eight-band EQ, as each band costs the same.
                    FxKind::Eq12 => [1_000, 1_220],
                    FxKind::Compressor => [70, 80],
                    FxKind::Gate => [50, 55],
                    FxKind::Expander => [45, 45],
                    FxKind::DeEsser => [95, 95],
                    FxKind::ToneSaturation => [220, 500],
                    FxKind::Reverb => [460, 680],
                    FxKind::Delay => [120, 160],
                    FxKind::GraphicEq => [1_800, 2_200],
                    FxKind::ConsoleEq => [600, 900],
                    FxKind::DynamicEq => [480, 560],
                    // Unkeyed. A keyed instance also splits its key, about
                    // 1.5 times this; the factor of two above covers it.
                    FxKind::Multiband => [340, 420],
                    FxKind::CharacterCompressor => [290, 420],
                    FxKind::DualExpander => [60, 65],
                    FxKind::TransientShaper => [50, 50],
                    FxKind::GatedReverb => [310, 410],
                    FxKind::Chorus => [300, 700],
                    FxKind::Flanger => [150, 260],
                    FxKind::Phaser => [260, 460],
                    FxKind::PitchShift => [240, 270],
                    FxKind::Rotary => [400, 450],
                    FxKind::BassEnhancer => [120, 130],
                    // True-peak mode, the costlier choice: the sample mode
                    // (1.17 times the compressor, timed side by side at
                    // 48 kHz and 256 frames) plus 48 multiply-adds per
                    // channel and frame for the 4× detector. A guess, not
                    // measured on the reference machine.
                    FxKind::Limiter => [150, 220],
                    // Not measured on the reference machine: timed beside
                    // the pitch shifter (tuner, harmoniser with all four
                    // voices on) and the valve preamp (amp), at 48 kHz and
                    // 16 to 256 frames, and scaled by their table ratios.
                    FxKind::VocalTuner => [380, 390],
                    FxKind::Harmoniser => [700, 720],
                    FxKind::AmpCab => [480, 1_100],
                    // Plug-ins run in worker processes; v1 does not cost them.
                    FxKind::Plugin => [0, 0],
                });
                ops.insert(Op::Fx(kind, width), FIXED_NS + frames * ns);
            }
        }
        // Not measured on the reference machine: a guess from the cost of a
        // stereo strip's per-frame arithmetic.
        ops.insert(Op::StereoImage, FIXED_NS + frames * 40);
        ops.insert(Op::IoChannel, 50 + frames / 8);
        // Not measured on the reference machine: a guess from one f64 sine
        // per frame, and from two gain stages.
        ops.insert(Op::Generator, FIXED_NS + frames * 40);
        ops.insert(Op::Talkback, FIXED_NS + frames * 20);
        // Not measured on the reference machine: a guess from a square
        // root, a division, a noise floor, a gate and three ramps per frame.
        for (width, ns) in [(Width::Mono, 60), (Width::Stereo, 65)] {
            ops.insert(Op::Automix(width), FIXED_NS + frames * ns);
        }
        // Not measured on the reference machine: a guess from tone +
        // saturation, whose half-band filters are twice as long, and two
        // valve stages.
        for (width, ns) in [(Width::Mono, 200), (Width::Stereo, 420)] {
            ops.insert(Op::PreampModel(width), FIXED_NS + frames * ns);
        }
        Self {
            basis: BudgetBasis::Estimate,
            rate,
            block,
            machine: machine_identity(),
            ops,
            missing_ns: Self::UNKNOWN_NS,
            // Each holds a wake too.
            barriers: vec![0, 4_000, 8_000, 10_000, 10_000, 20_000],
            wakes: Vec::new(),
            records: vec![60, 120],
        }
    }

    /// Zero costs for offline renders. Hard caps still apply at admission.
    pub fn free(rate: SampleRate, block: BlockFrames) -> Self {
        Self {
            basis: BudgetBasis::Estimate,
            rate,
            block,
            machine: machine_identity(),
            ops: HashMap::new(),
            missing_ns: 0,
            barriers: Vec::new(),
            wakes: Vec::new(),
            records: Vec::new(),
        }
    }

    /// A measured table. Entry `i` of `barriers` is for `i + 1` workers. The
    /// wake and the parameter record are free until [`CostModel::with_lead`].
    pub fn measured(
        rate: SampleRate,
        block: BlockFrames,
        ops: HashMap<Op, u64>,
        barriers: Vec<u64>,
    ) -> Self {
        Self {
            basis: BudgetBasis::Measured,
            rate,
            block,
            machine: machine_identity(),
            ops,
            missing_ns: Self::UNKNOWN_NS,
            barriers,
            wakes: Vec::new(),
            records: Vec::new(),
        }
    }

    /// Adds what a block costs outside its layers: the wake of the pool and
    /// one parameter record. Entry `i` of each is for `i + 1` workers.
    #[must_use]
    pub fn with_lead(self, wakes: Vec<u64>, records: Vec<u64>) -> Self {
        Self {
            wakes,
            records,
            ..self
        }
    }

    /// Where the times come from.
    pub fn basis(&self) -> BudgetBasis {
        self.basis
    }

    /// The rate that the times are for.
    pub fn rate(&self) -> SampleRate {
        self.rate
    }

    /// The block size that the times are for.
    pub fn block(&self) -> BlockFrames {
        self.block
    }

    /// The machine identity stored with this table: OS, architecture, CPU and
    /// the vector level that this engine was built for.
    /// The host compares it with a new table before it reuses a calibration.
    pub fn machine(&self) -> &str {
        &self.machine
    }

    /// The p99 time of one op, or the model's conservative fallback.
    pub fn op_ns(&self, op: Op) -> u64 {
        if let Op::Wide(base, channels) = op {
            let mono = self.op_ns(base.at(Width::Mono));
            let stereo = self.op_ns(base.at(Width::Stereo));
            return mono
                .max(stereo.div_ceil(2))
                .saturating_mul(u64::from(channels));
        }
        let bound = match op {
            Op::MonoSource(width) => Some(Op::Source(width)),
            _ => None,
        };
        (self.ops.get(&op))
            .or_else(|| self.ops.get(&bound?))
            .copied()
            .unwrap_or(self.missing_ns)
    }

    /// The p99 barrier cost. One worker needs no barrier.
    /// Counts beyond the table use its last cost; an absent table uses the
    /// model's fallback. Calibrate for the full pool before live use.
    pub fn barrier_ns(&self, workers: usize) -> u64 {
        if workers <= 1 {
            return 0;
        }
        self.barriers
            .get(workers - 1)
            .or_else(|| self.barriers.last())
            .copied()
            .unwrap_or(self.missing_ns)
    }

    /// The p99 time to wake the helpers, once for each block. One worker has
    /// no helper. Counts beyond the table use its last cost.
    pub fn wake_ns(&self, workers: usize) -> u64 {
        if workers <= 1 {
            return 0;
        }
        (self.wakes.get(workers - 1).or(self.wakes.last()))
            .copied()
            .unwrap_or(0)
    }

    /// What `count` parameter records add to a block: the lead applies them
    /// before the workers start, then the workers fetch the state that it
    /// wrote. Counts of workers beyond the table use its last cost.
    pub fn records_ns(&self, count: usize, workers: usize) -> u64 {
        let ns = (self.records.get(workers.saturating_sub(1)))
            .or(self.records.last())
            .copied()
            .unwrap_or(0);
        ns.saturating_mul(u64::try_from(count).unwrap_or(u64::MAX))
    }

    /// The task time: the saturating sum of its op times.
    pub fn task_ns(&self, task: &TaskCost) -> u64 {
        task.ops
            .iter()
            .map(|item| self.op_ns(item.op).saturating_mul(u64::from(item.count)))
            .fold(0, u64::saturating_add)
    }

    /// Encodes a versioned CBOR table. Op entries have a fixed order.
    pub fn encode(&self) -> Vec<u8> {
        let mut ops: Vec<_> = self
            .ops
            .iter()
            .filter_map(|(&op, &ns)| StoredOp::new(op, ns))
            .collect();
        ops.sort_unstable_by_key(|op| (op.tag, op.width, op.kind));
        let stored = StoredModel {
            version: FORMAT_VERSION,
            machine: self.machine.clone(),
            basis: self.basis,
            rate: self.rate.hz(),
            block: self.block.get(),
            ops,
            missing_ns: self.missing_ns,
            barriers: self.barriers.clone(),
            wakes: self.wakes.clone(),
            records: self.records.clone(),
        };
        let mut bytes = Vec::new();
        // This derived record contains only infallibly encoded primitive fields.
        if let Err(error) = minicbor::encode(stored, &mut bytes) {
            unreachable!("encoding a calibration into a Vec cannot fail: {error}");
        }
        bytes
    }

    /// Decodes a stored table. This does not approve it for the current machine.
    ///
    /// # Errors
    ///
    /// [`CalibrationError::Format`] for an unknown version, invalid field,
    /// duplicate op, truncated document or trailing bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, CalibrationError> {
        let mut decoder = minicbor::Decoder::new(bytes);
        let stored: StoredModel = decoder
            .decode()
            .map_err(|error| CalibrationError::Format(error.to_string()))?;
        if decoder.position() != bytes.len() {
            return Err(CalibrationError::Format("trailing bytes".into()));
        }
        if stored.version != FORMAT_VERSION {
            return Err(CalibrationError::Format(
                "unsupported format version".into(),
            ));
        }
        let rate = SampleRate::try_from(stored.rate)
            .map_err(|error| CalibrationError::Format(error.to_string()))?;
        let block = BlockFrames::new(stored.block)
            .ok_or_else(|| CalibrationError::Format("invalid block size".into()))?;
        if stored.machine.is_empty() {
            return Err(CalibrationError::Format("missing machine identity".into()));
        }
        if stored.missing_ns != 0 && stored.missing_ns != Self::UNKNOWN_NS {
            return Err(CalibrationError::Format("invalid missing-op cost".into()));
        }
        if stored.basis == BudgetBasis::Measured && stored.missing_ns != Self::UNKNOWN_NS {
            return Err(CalibrationError::Format(
                "measured tables require a conservative fallback".into(),
            ));
        }
        let mut ops = HashMap::new();
        for entry in stored.ops {
            let op = entry.op()?;
            if ops.insert(op, entry.ns).is_some() {
                return Err(CalibrationError::Format("duplicate op".into()));
            }
        }
        Ok(Self {
            basis: stored.basis,
            rate,
            block,
            machine: stored.machine,
            ops,
            missing_ns: stored.missing_ns,
            barriers: stored.barriers,
            wakes: stored.wakes,
            records: stored.records,
        })
    }
}

#[derive(Encode, Decode)]
#[cbor(map)]
struct StoredModel {
    #[n(0)]
    version: u16,
    #[n(1)]
    machine: String,
    #[n(2)]
    basis: BudgetBasis,
    #[n(3)]
    rate: u32,
    #[n(4)]
    block: u16,
    #[n(5)]
    ops: Vec<StoredOp>,
    #[n(6)]
    missing_ns: u64,
    #[n(7)]
    barriers: Vec<u64>,
    #[n(8)]
    wakes: Vec<u64>,
    #[n(9)]
    records: Vec<u64>,
}

#[derive(Clone, Encode, Decode)]
struct StoredOp {
    #[n(0)]
    tag: u8,
    #[n(1)]
    width: u8,
    #[n(2)]
    kind: u16,
    #[n(3)]
    ns: u64,
}

impl StoredOp {
    /// The table entry of `op`; `None` for [`Op::Wide`], which the table
    /// does not hold (its price comes from the mono and stereo entries).
    fn new(op: Op, ns: u64) -> Option<Self> {
        let (tag, width, kind) = match op {
            Op::Strip(width) => (0, width, 0),
            Op::Fx(kind, width) => (1, width, u16::from(kind)),
            Op::Source(width) => (2, width, 0),
            Op::BusInput(width) => (4, width, 0),
            Op::IoChannel => {
                return Some(Self {
                    tag: 3,
                    width: 0,
                    kind: 0,
                    ns,
                });
            }
            Op::Wide(..) => return None,
            Op::StereoImage => (5, Width::Stereo, 0),
            Op::Generator => (6, Width::Mono, 0),
            Op::Talkback => (7, Width::Mono, 0),
            Op::Automix(width) => (8, width, 0),
            Op::PreampModel(width) => (9, width, 0),
            Op::MonoSource(width) => (10, width, 0),
        };
        Some(Self {
            tag,
            width: match width {
                Width::Mono => 1,
                Width::Stereo => 2,
            },
            kind,
            ns,
        })
    }

    fn op(&self) -> Result<Op, CalibrationError> {
        if self.tag == 3 && self.width == 0 && self.kind == 0 {
            return Ok(Op::IoChannel);
        }
        let width = match self.width {
            1 => Width::Mono,
            2 => Width::Stereo,
            _ => return Err(CalibrationError::Format("invalid op width".into())),
        };
        match (self.tag, self.kind) {
            (0, 0) => Ok(Op::Strip(width)),
            (1, kind) => FxKind::try_from(kind)
                .map(|kind| Op::Fx(kind, width))
                .map_err(|error| CalibrationError::Format(error.to_string())),
            (2, 0) => Ok(Op::Source(width)),
            (4, 0) => Ok(Op::BusInput(width)),
            (5, 0) if width == Width::Stereo => Ok(Op::StereoImage),
            (6, 0) if width == Width::Mono => Ok(Op::Generator),
            (7, 0) if width == Width::Mono => Ok(Op::Talkback),
            (8, 0) => Ok(Op::Automix(width)),
            (9, 0) => Ok(Op::PreampModel(width)),
            (10, 0) => Ok(Op::MonoSource(width)),
            _ => Err(CalibrationError::Format("invalid op code".into())),
        }
    }
}

fn machine_identity() -> String {
    let cpu = cpu_identity().unwrap_or_else(|| "unknown CPU".into());
    let cores = std::thread::available_parallelism().map_or(0, std::num::NonZeroUsize::get);
    format!(
        "{} / {} / {cpu} / {cores} logical CPUs / {}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        build_level(
            cfg!(target_feature = "avx2"),
            cfg!(target_feature = "avx512f")
        )
    )
}

/// The vector level of an engine that is compiled with these features. One
/// machine can run builds of two levels, and the prices of the faster build
/// are too low for the other one.
const fn build_level(avx2: bool, avx512: bool) -> &'static str {
    match (avx2, avx512) {
        (_, true) => "AVX-512 build",
        (true, false) => "AVX2 build",
        (false, false) => "baseline build",
    }
}

#[cfg(target_os = "linux")]
fn cpu_identity() -> Option<String> {
    let info = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    info.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        matches!(key.trim(), "model name" | "Hardware" | "Processor")
            .then(|| value.trim().to_owned())
    })
}

#[cfg(target_os = "macos")]
fn cpu_identity() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "machdep.cpu.brand_string", "hw.model"])
        .output()
        .ok()?;
    output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .replace('\n', " / ")
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn cpu_identity() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cost::OpCount;

    /// A stored table has no cost for a kind that is new, so a new FX kind
    /// or generator kind raises [`FORMAT_VERSION`]. After that change, add
    /// the version to the history above and set this lock.
    #[test]
    fn a_new_measured_kind_raises_the_format_version() {
        let kinds = (
            FxKind::ALL.len(),
            lambda_dsp::generator::GeneratorKind::ALL.len(),
        );
        assert_eq!((FORMAT_VERSION, kinds), (13, (31, 3)));
    }

    #[test]
    fn tables_round_trip_and_encoding_does_not_depend_on_map_order() {
        let block = BlockFrames::new(64).unwrap();
        let mut ops = HashMap::new();
        for width in Width::ALL {
            ops.insert(Op::Strip(width), 123);
            ops.insert(Op::BusInput(width), 321);
            ops.insert(Op::Source(width), 456);
            ops.insert(Op::MonoSource(width), 234);
            for kind in FxKind::KERNELS {
                ops.insert(Op::Fx(kind, width), u64::from(u16::from(kind)) * 789);
            }
        }
        ops.insert(Op::StereoImage, 654);
        ops.insert(Op::IoChannel, 12);
        ops.insert(Op::Generator, 987);
        ops.insert(Op::Talkback, 76);
        let measured = CostModel::measured(SampleRate::Hz96000, block, ops, vec![0, 890, 1_234])
            .with_lead(vec![0, 5_000, 6_000], vec![30, 50, 60]);
        for model in [
            &measured,
            &CostModel::estimate(measured.rate, block),
            &CostModel::free(measured.rate, block),
        ] {
            assert_eq!(&CostModel::decode(&model.encode()).unwrap(), model);
        }
        let mut reordered = measured.clone();
        reordered.ops = measured
            .ops
            .iter()
            .map(|(&key, &value)| (key, value))
            .collect();
        assert_eq!(measured.encode(), reordered.encode());
        assert!(!measured.machine().is_empty());
    }

    #[test]
    fn missing_measurements_and_overflow_cannot_be_free() {
        let block = BlockFrames::new(64).unwrap();
        let model = CostModel::measured(
            SampleRate::Hz48000,
            block,
            HashMap::from([(Op::IoChannel, u64::MAX)]),
            vec![77, 10, 20],
        );
        assert_eq!(model.barrier_ns(1), 0);
        assert_eq!(model.barrier_ns(2), 10);
        assert_eq!(model.barrier_ns(4), 20);
        assert_eq!(model.op_ns(Op::Strip(Width::Stereo)), CostModel::UNKNOWN_NS);
        assert_eq!(
            model.task_ns(&TaskCost {
                ops: vec![OpCount {
                    op: Op::IoChannel,
                    count: 2
                }]
            }),
            u64::MAX
        );
        let free = CostModel::free(model.rate, block);
        assert_eq!(free.op_ns(Op::Fx(FxKind::Reverb, Width::Stereo)), 0);
        assert_eq!(free.barrier_ns(99), 0);
    }

    /// The host reuses a stored table only if its machine identity is that of
    /// a new model. So a table of the AVX2 build must not have the identity of
    /// the baseline build: it would admit shows that the baseline build cannot
    /// run.
    #[test]
    fn a_table_names_the_vector_level_of_its_build() {
        let levels = [(false, false), (true, false), (true, true)]
            .map(|(avx2, avx512)| build_level(avx2, avx512));
        assert!(levels[0] != levels[1] && levels[1] != levels[2] && levels[0] != levels[2]);
        let level = build_level(
            cfg!(target_feature = "avx2"),
            cfg!(target_feature = "avx512f"),
        );
        let block = BlockFrames::new(64).unwrap();
        let model = CostModel::free(SampleRate::Hz48000, block);
        assert!(model.machine().ends_with(level), "{}", model.machine());
    }

    #[test]
    fn corrupt_calibrations_are_rejected() {
        let block = BlockFrames::new(64).unwrap();
        let model = CostModel::measured(
            SampleRate::Hz48000,
            block,
            HashMap::from([(Op::IoChannel, 123)]),
            vec![0, 456],
        );
        let bytes = model.encode();
        for length in 0..bytes.len() {
            assert!(CostModel::decode(&bytes[..length]).is_err());
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(CostModel::decode(&trailing).is_err());
        let mutate = |change: fn(&mut StoredModel)| {
            let mut stored: StoredModel = minicbor::decode(&bytes).unwrap();
            change(&mut stored);
            let changed = minicbor::to_vec(stored).unwrap();
            assert!(CostModel::decode(&changed).is_err());
        };
        mutate(|stored| stored.version += 1);
        mutate(|stored| stored.rate = 44_100);
        mutate(|stored| stored.block = 0);
        mutate(|stored| stored.ops.push(stored.ops[0].clone()));
        mutate(|stored| stored.ops[0].tag = 99);
        mutate(|stored| {
            stored.ops[0] = StoredOp {
                tag: 1,
                width: 1,
                kind: 99,
                ns: 123,
            }
        });
        mutate(|stored| stored.missing_ns = 0);
    }
}
