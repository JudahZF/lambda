//! Tone and saturation.

use crate::{ParamDesc, Unit};

/// The stage choices.
pub const STAGES: &[&str] = &["Single Triode", "Dual Stage"];

/// The parameters of [`FxKind::ToneSaturation`](crate::FxKind::ToneSaturation).
pub const TONE_SATURATION_PARAMS: &[ParamDesc] = &[
    ParamDesc::linear(1, "drive_db", "Drive", Unit::Db, 0.0, 24.0, 0.0).in_group("Stage 1", 1),
    ParamDesc::linear(2, "bass_db", "Bass", Unit::Db, -12.0, 12.0, 0.0).in_group("Tone", 2),
    ParamDesc::linear(3, "treble_db", "Treble", Unit::Db, -12.0, 12.0, 0.0).in_group("Tone", 2),
    ParamDesc::linear(4, "output_db", "Output", Unit::Db, -24.0, 12.0, 0.0),
    ParamDesc::linear(5, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
    ParamDesc::choice(6, "stages", "Stages", STAGES, 0).in_group("Stage 2", 3),
    ParamDesc::linear(
        7,
        "stage_two_drive_db",
        "Stage two drive",
        Unit::Db,
        0.0,
        24.0,
        6.0,
    )
    .in_group("Stage 2", 3),
];
