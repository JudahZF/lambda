//! Compressor, gate, expander and dual expander.

use crate::{MeterDesc, MeterId, MeterRead, ParamDesc, Unit};

/// The meter of the gate's state: 1 while open (also during hold), 0
/// while closed, at the last frame of the block.
pub const GATE_OPEN: MeterDesc = MeterDesc {
    id: MeterId(2),
    key: "open",
    name: "Open",
    unit: Unit::None,
    read: MeterRead::Last,
    group: None,
};

/// The parameters of [`FxKind::Compressor`](crate::FxKind::Compressor).
pub const COMPRESSOR_PARAMS: &[ParamDesc] = &[
    ParamDesc::linear(1, "threshold_db", "Threshold", Unit::Db, -60.0, 0.0, -18.0),
    ParamDesc::log(2, "ratio", "Ratio", Unit::Ratio, 1.0, 20.0, 4.0),
    ParamDesc::log(3, "attack_ms", "Attack", Unit::Ms, 0.1, 100.0, 10.0),
    ParamDesc::log(4, "release_ms", "Release", Unit::Ms, 10.0, 2_000.0, 140.0),
    ParamDesc::linear(5, "knee_db", "Knee", Unit::Db, 0.0, 24.0, 3.0),
    ParamDesc::linear(6, "makeup_db", "Make-up gain", Unit::Db, 0.0, 24.0, 0.0),
    ParamDesc::linear(7, "mix_percent", "Mix", Unit::Percent, 0.0, 100.0, 100.0),
    ParamDesc::toggle(8, "key_hp_enabled", "Key high-pass", false).in_group("Key filter", 1),
    ParamDesc::log(
        9,
        "key_hp_freq_hz",
        "Key high-pass frequency",
        Unit::Hz,
        20.0,
        2_000.0,
        80.0,
    )
    .in_group("Key filter", 1),
    ParamDesc::choice(
        10,
        "type",
        "Type",
        &["Peak", "RMS", "Slow opto", "Punch"],
        0,
    ),
];

/// The meter values of [`FxKind::Compressor`](crate::FxKind::Compressor).
pub const COMPRESSOR_METERS: &[MeterDesc] = &[MeterDesc::DETECTOR];

/// The parameters of [`FxKind::Gate`](crate::FxKind::Gate).
pub const GATE_PARAMS: &[ParamDesc] = &[
    ParamDesc::linear(1, "threshold_db", "Threshold", Unit::Db, -80.0, 0.0, -36.0),
    ParamDesc::linear(2, "range_db", "Range", Unit::Db, 0.0, 80.0, 18.0),
    ParamDesc::log(3, "attack_ms", "Attack", Unit::Ms, 0.05, 50.0, 4.0),
    ParamDesc::linear(4, "hold_ms", "Hold", Unit::Ms, 0.0, 2_000.0, 60.0),
    ParamDesc::log(5, "release_ms", "Release", Unit::Ms, 5.0, 4_000.0, 120.0),
    ParamDesc::linear(6, "hysteresis_db", "Hysteresis", Unit::Db, 0.0, 24.0, 3.0),
    ParamDesc::choice(
        7,
        "key_filter",
        "Key filter",
        &["Off", "High-pass", "Low-pass", "Band-pass"],
        0,
    )
    .in_group("Key filter", 1),
    ParamDesc::log(
        8,
        "key_freq_hz",
        "Key filter frequency",
        Unit::Hz,
        20.0,
        20_000.0,
        1_000.0,
    )
    .in_group("Key filter", 1),
];

/// The meter values of [`FxKind::Gate`](crate::FxKind::Gate).
pub const GATE_METERS: &[MeterDesc] = &[MeterDesc::DETECTOR, GATE_OPEN];

/// The parameters of [`FxKind::Expander`](crate::FxKind::Expander).
pub const EXPANDER_PARAMS: &[ParamDesc] = &[
    ParamDesc::linear(1, "threshold_db", "Threshold", Unit::Db, -80.0, 0.0, -40.0),
    ParamDesc::log(2, "ratio", "Ratio", Unit::Ratio, 1.0, 8.0, 2.0),
    ParamDesc::linear(3, "range_db", "Range", Unit::Db, 0.0, 60.0, 20.0),
    ParamDesc::log(4, "attack_ms", "Attack", Unit::Ms, 0.05, 50.0, 2.0),
    ParamDesc::log(5, "release_ms", "Release", Unit::Ms, 5.0, 4_000.0, 150.0),
];

/// The meter values of [`FxKind::Expander`](crate::FxKind::Expander).
pub const EXPANDER_METERS: &[MeterDesc] = &[MeterDesc::DETECTOR];

/// The parameters of [`FxKind::DualExpander`](crate::FxKind::DualExpander).
pub const DUAL_EXPANDER_PARAMS: &[ParamDesc] = &[
    ParamDesc::linear(
        1,
        "upper_threshold_db",
        "Upper threshold",
        Unit::Db,
        -80.0,
        0.0,
        -30.0,
    ),
    ParamDesc::log(2, "upper_ratio", "Upper ratio", Unit::Ratio, 1.0, 4.0, 1.5),
    ParamDesc::linear(
        3,
        "lower_threshold_db",
        "Lower threshold",
        Unit::Db,
        -80.0,
        0.0,
        -50.0,
    ),
    ParamDesc::log(4, "lower_ratio", "Lower ratio", Unit::Ratio, 1.0, 10.0, 4.0),
    ParamDesc::linear(5, "range_db", "Range", Unit::Db, 0.0, 80.0, 40.0),
    ParamDesc::log(6, "attack_ms", "Attack", Unit::Ms, 0.05, 50.0, 1.0),
    ParamDesc::linear(7, "hold_ms", "Hold", Unit::Ms, 0.0, 2_000.0, 50.0),
    ParamDesc::log(8, "release_ms", "Release", Unit::Ms, 5.0, 4_000.0, 200.0),
    ParamDesc::toggle(9, "key_hp_enabled", "Key high-pass", false).in_group("Key filter", 1),
    ParamDesc::log(
        10,
        "key_hp_freq_hz",
        "Key high-pass frequency",
        Unit::Hz,
        20.0,
        4_000.0,
        100.0,
    )
    .in_group("Key filter", 1),
    ParamDesc::toggle(11, "key_lp_enabled", "Key low-pass", false).in_group("Key filter", 1),
    ParamDesc::log(
        12,
        "key_lp_freq_hz",
        "Key low-pass frequency",
        Unit::Hz,
        200.0,
        20_000.0,
        8_000.0,
    )
    .in_group("Key filter", 1),
];

/// The meter values of [`FxKind::DualExpander`](crate::FxKind::DualExpander).
pub const DUAL_EXPANDER_METERS: &[MeterDesc] = &[MeterDesc::DETECTOR];
