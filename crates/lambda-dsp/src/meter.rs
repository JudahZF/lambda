//! Meter value descriptors: what a kernel publishes for views, beyond the
//! gain reduction. `spec/dsp/README.md` ("Meter values") is the contract.

use crate::{ParamGroup, Unit};

/// The most meter values of one FX kind.
pub const MAX_METERS: usize = 4;

/// The ID of a meter value. Unique and stable within one FX kind; it is the
/// key on the wire. Never reuse a removed ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MeterId(pub u16);

/// How the engine combines the values of the blocks between two reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MeterRead {
    /// The largest value.
    Max,
    /// The value of the last block.
    Last,
}

/// The description of one meter value of a kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MeterDesc {
    /// The stable ID.
    pub id: MeterId,
    /// A stable `snake_case` key, unique within the kind. Ends in the unit
    /// where there is one, for example `detector_db`.
    pub key: &'static str,
    /// The name shown to operators.
    pub name: &'static str,
    /// The unit of the value.
    pub unit: Unit,
    /// How the engine combines blocks.
    pub read: MeterRead,
    /// The part of the kind that the value belongs to, as in the parameter
    /// list, or `None` for the whole kind.
    pub group: Option<ParamGroup>,
}

impl MeterDesc {
    /// The detector level of a dynamics kind, in dBFS: the largest level in
    /// the block that its static curve reads.
    pub const DETECTOR: Self = Self {
        id: MeterId(1),
        key: "detector_db",
        name: "Detector level",
        unit: Unit::Db,
        read: MeterRead::Max,
        group: None,
    };
}

/// The gain change of each band of a four-band kind, in dB, at the last
/// frame of the block. Band `n` has ID `n` and group `Band n`.
pub(crate) const BAND_CHANGES: &[MeterDesc] = &[
    band_change(1, "band1_change_db", "Band 1 gain change", "Band 1"),
    band_change(2, "band2_change_db", "Band 2 gain change", "Band 2"),
    band_change(3, "band3_change_db", "Band 3 gain change", "Band 3"),
    band_change(4, "band4_change_db", "Band 4 gain change", "Band 4"),
];

const fn band_change(
    band: u8,
    key: &'static str,
    name: &'static str,
    group: &'static str,
) -> MeterDesc {
    MeterDesc {
        id: MeterId(band as u16),
        key,
        name,
        unit: Unit::Db,
        read: MeterRead::Last,
        group: Some(ParamGroup {
            name: group,
            index: band,
        }),
    }
}
