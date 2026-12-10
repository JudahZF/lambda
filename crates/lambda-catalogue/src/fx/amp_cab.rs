//! The guitar and bass amplifier with a cabinet (`spec/dsp/amp_cab.md`).

use crate::{MeterDesc, MeterId, MeterRead, ParamDesc, Unit};

/// The amplifier choices.
pub const AMPS: &[&str] = &["Clean", "Crunch", "Lead", "Bass"];
/// The cabinet choices.
pub const CABS: &[&str] = &["Off", "1x12 Open", "2x12 Brit", "4x12 Stack", "4x10 Bass"];

/// The parameters of [`FxKind::AmpCab`](crate::FxKind::AmpCab).
pub const AMP_CAB_PARAMS: &[ParamDesc] = &[
    ParamDesc::choice(1, "amp", "Amp", AMPS, 1),
    ParamDesc::linear(2, "drive_db", "Drive", Unit::Db, 0.0, 36.0, 12.0),
    ParamDesc::linear(3, "bass_db", "Bass", Unit::Db, -12.0, 12.0, 0.0),
    ParamDesc::linear(4, "mid_db", "Mid", Unit::Db, -12.0, 12.0, 0.0),
    ParamDesc::linear(5, "treble_db", "Treble", Unit::Db, -12.0, 12.0, 0.0),
    ParamDesc::linear(6, "presence_db", "Presence", Unit::Db, -12.0, 12.0, 0.0),
    ParamDesc::choice(7, "cab", "Cab", CABS, 1),
    ParamDesc::linear(8, "output_db", "Output", Unit::Db, -24.0, 12.0, 0.0),
    ParamDesc::linear(9, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
];

/// The meter values of [`FxKind::AmpCab`](crate::FxKind::AmpCab).
pub const AMP_CAB_METERS: &[MeterDesc] = &[MeterDesc {
    id: MeterId(1),
    key: "drive_level_db",
    name: "Drive level",
    unit: Unit::Db,
    read: MeterRead::Max,
    group: None,
}];
