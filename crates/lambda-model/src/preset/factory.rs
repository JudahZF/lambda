//! The factory presets: one table, in the program, not on disk.
//!
//! To add a preset, add a row to [`FACTORY`] with a new code. Never change
//! or reuse the code of a released preset: clients refer to it by its ID.
//! Values come from the kind's spec in `spec/dsp/` and must be in its
//! catalogue range; a test checks each row. A parameter that a row does
//! not set has its catalogue default.

use lambda_catalogue::{FxKind, ParamId};

use super::{Preset, PresetBody, PresetFx, PresetId};
use crate::fx::ParamValues;

/// One factory preset: its ID code ([`PresetId::factory`]), its name, its
/// FX kind and the parameter values that it sets, by parameter ID.
struct Factory {
    code: u16,
    name: &'static str,
    kind: FxKind,
    values: &'static [(u16, f32)],
}

// Parameter IDs, from spec/dsp: compressor (dynamics.md) 1 threshold, 2
// ratio, 3 attack, 4 release, 5 knee, 6 make-up, 7 mix, 8 key high-pass on,
// 9 key high-pass Hz, 10 type (0 Peak, 1 RMS, 2 Slow opto, 3 Punch). Gate
// (dynamics.md) 1 threshold, 2 range, 3 attack, 4 hold, 5 release, 6
// hysteresis, 7 key filter (0 Off, 1 HP, 2 LP, 3 BP), 8 key Hz. 4-band EQ
// (eq.md) band n at 16n: +1 shape (0 Bell, 1 Low shelf, 2 High shelf), +2
// Hz, +3 gain, +4 Q, +5 on. HP/LP (eq.md) 1 mode (0 HP, 1 LP), 2 slope (0
// 12, 1 24 dB/oct), 3 Hz. De-esser (deesser.md) 1 Hz, 2 threshold, 3
// amount, 4 Q, 5 attack, 6 release. Reverb (reverb.md) 1 mode (0 Room, 1
// Hall, 2 Plate), 2 pre-delay, 3 decay, 5 mix, 6 size, 7 width, 8 damping.
// Delay (delay.md) 1 time, 2 feedback, 3 high cut, 4 mix, 5 sync, 6 tempo,
// 7 division (2 is 1/4, 4 dotted 1/8, 5 1/8), 8 low cut, 9 ping-pong.
// Limiter (limiter.md) 1 drive, 2 ceiling, 3 release.
//
// Rows of the other kinds give their IDs above each kind's first row.
//
// Codes: the FX kind's wire code in the high byte, a number in the low.
// Reverbs and delays are for an FX return bus, so their mix is 100 %.
const FACTORY: &[Factory] = &[
    Factory {
        code: 0x0501,
        name: "Vocal",
        kind: FxKind::Compressor,
        values: &[
            (1, -20.0),
            (2, 3.0),
            (3, 5.0),
            (4, 120.0),
            (5, 6.0),
            (6, 3.0),
            (8, 1.0),
            (9, 100.0),
            (10, 1.0),
        ],
    },
    Factory {
        code: 0x0502,
        name: "Bass",
        kind: FxKind::Compressor,
        values: &[
            (1, -18.0),
            (2, 4.0),
            (3, 20.0),
            (4, 200.0),
            (5, 3.0),
            (6, 3.0),
            (10, 1.0),
        ],
    },
    Factory {
        code: 0x0503,
        name: "Drum bus",
        kind: FxKind::Compressor,
        values: &[
            (1, -16.0),
            (2, 4.0),
            (3, 30.0),
            (4, 100.0),
            (5, 3.0),
            (6, 2.0),
            (7, 70.0),
            (8, 1.0),
            (9, 100.0),
            (10, 3.0),
        ],
    },
    Factory {
        code: 0x0504,
        name: "Glue",
        kind: FxKind::Compressor,
        values: &[
            (1, -12.0),
            (2, 2.0),
            (3, 30.0),
            (4, 300.0),
            (5, 6.0),
            (6, 1.0),
            (8, 1.0),
            (9, 80.0),
            (10, 1.0),
        ],
    },
    Factory {
        code: 0x0505,
        name: "Peak control",
        kind: FxKind::Compressor,
        values: &[(1, -6.0), (2, 10.0), (3, 1.0), (4, 80.0), (5, 0.0)],
    },
    // A compressor with a side-chain key is a ducker: key it from the
    // announcer. Ratio 20 over a low threshold, with mix 80 %, holds the
    // depth at about 14 dB; the key high-pass ignores rumble and plosives.
    Factory {
        code: 0x0506,
        name: "Ducker",
        kind: FxKind::Compressor,
        values: &[
            (1, -40.0),
            (2, 20.0),
            (3, 5.0),
            (4, 500.0),
            (5, 6.0),
            (7, 80.0),
            (8, 1.0),
            (9, 150.0),
        ],
    },
    Factory {
        code: 0x0601,
        name: "Kick",
        kind: FxKind::Gate,
        values: &[
            (1, -30.0),
            (2, 40.0),
            (3, 0.5),
            (4, 50.0),
            (5, 120.0),
            (6, 4.0),
            (7, 2.0),
            (8, 150.0),
        ],
    },
    Factory {
        code: 0x0602,
        name: "Snare",
        kind: FxKind::Gate,
        values: &[
            (1, -28.0),
            (2, 24.0),
            (3, 0.5),
            (4, 60.0),
            (5, 150.0),
            (6, 4.0),
            (7, 1.0),
            (8, 150.0),
        ],
    },
    Factory {
        code: 0x0603,
        name: "Tom",
        kind: FxKind::Gate,
        values: &[
            (1, -35.0),
            (2, 30.0),
            (3, 1.0),
            (4, 150.0),
            (5, 300.0),
            (6, 4.0),
            (7, 3.0),
            (8, 120.0),
        ],
    },
    // The 4-band EQ has bell and shelf bands only: the vocal's high-pass
    // shape is a low shelf cut. For a real high-pass, use an HP/LP preset.
    Factory {
        code: 0x0301,
        name: "Vocal",
        kind: FxKind::Eq4,
        values: &[
            (17, 1.0),
            (18, 150.0),
            (19, -9.0),
            (33, 0.0),
            (34, 300.0),
            (35, -2.0),
            (36, 1.0),
            (49, 0.0),
            (50, 3_000.0),
            (51, 2.0),
            (52, 1.0),
            (65, 2.0),
            (66, 10_000.0),
            (67, 2.0),
        ],
    },
    Factory {
        code: 0x0302,
        name: "Kick",
        kind: FxKind::Eq4,
        values: &[
            (17, 0.0),
            (18, 60.0),
            (19, 3.0),
            (20, 1.2),
            (33, 0.0),
            (34, 350.0),
            (35, -5.0),
            (36, 1.4),
            (49, 0.0),
            (50, 4_000.0),
            (51, 3.0),
            (52, 1.4),
            (65, 2.0),
            (66, 10_000.0),
            (67, -3.0),
        ],
    },
    Factory {
        code: 0x0303,
        name: "Bass",
        kind: FxKind::Eq4,
        values: &[
            (17, 1.0),
            (18, 80.0),
            (19, 2.0),
            (33, 0.0),
            (34, 250.0),
            (35, -3.0),
            (36, 1.0),
            (49, 0.0),
            (50, 800.0),
            (51, 2.0),
            (52, 1.2),
            (65, 2.0),
            (66, 5_000.0),
            (67, -3.0),
        ],
    },
    Factory {
        code: 0x0304,
        name: "Snare",
        kind: FxKind::Eq4,
        values: &[
            (17, 1.0),
            (18, 100.0),
            (19, -6.0),
            (33, 0.0),
            (34, 200.0),
            (35, 2.0),
            (36, 1.2),
            (49, 0.0),
            (50, 900.0),
            (51, -3.0),
            (52, 1.4),
            (65, 2.0),
            (66, 6_000.0),
            (67, 2.0),
        ],
    },
    Factory {
        code: 0x0305,
        name: "Acoustic guitar",
        kind: FxKind::Eq4,
        values: &[
            (17, 1.0),
            (18, 120.0),
            (19, -4.0),
            (33, 0.0),
            (34, 250.0),
            (35, -2.0),
            (36, 1.0),
            (49, 0.0),
            (50, 5_000.0),
            (51, 2.0),
            (52, 0.9),
            (65, 2.0),
            (66, 12_000.0),
            (67, 2.0),
        ],
    },
    Factory {
        code: 0x0201,
        name: "High-pass 80 Hz",
        kind: FxKind::HpLp,
        values: &[(1, 0.0), (2, 0.0), (3, 80.0)],
    },
    Factory {
        code: 0x0202,
        name: "High-pass 100 Hz",
        kind: FxKind::HpLp,
        values: &[(1, 0.0), (2, 0.0), (3, 100.0)],
    },
    Factory {
        code: 0x0203,
        name: "High-pass 100 Hz steep",
        kind: FxKind::HpLp,
        values: &[(1, 0.0), (2, 1.0), (3, 100.0)],
    },
    Factory {
        code: 0x0204,
        name: "Low-pass 12 kHz",
        kind: FxKind::HpLp,
        values: &[(1, 1.0), (2, 0.0), (3, 12_000.0)],
    },
    Factory {
        code: 0x0801,
        name: "Female vocal",
        kind: FxKind::DeEsser,
        values: &[
            (1, 7_500.0),
            (2, -24.0),
            (3, 6.0),
            (4, 2.0),
            (5, 1.0),
            (6, 80.0),
        ],
    },
    Factory {
        code: 0x0802,
        name: "Male vocal",
        kind: FxKind::DeEsser,
        values: &[
            (1, 5_500.0),
            (2, -24.0),
            (3, 6.0),
            (4, 2.0),
            (5, 1.0),
            (6, 80.0),
        ],
    },
    Factory {
        code: 0x0a01,
        name: "Room short",
        kind: FxKind::Reverb,
        values: &[
            (1, 0.0),
            (2, 5.0),
            (3, 600.0),
            (5, 100.0),
            (6, 80.0),
            (7, 100.0),
            (8, 50.0),
        ],
    },
    Factory {
        code: 0x0a02,
        name: "Room long",
        kind: FxKind::Reverb,
        values: &[
            (1, 0.0),
            (2, 10.0),
            (3, 1_200.0),
            (5, 100.0),
            (6, 100.0),
            (7, 100.0),
            (8, 50.0),
        ],
    },
    Factory {
        code: 0x0a03,
        name: "Hall short",
        kind: FxKind::Reverb,
        values: &[
            (1, 1.0),
            (2, 20.0),
            (3, 1_600.0),
            (5, 100.0),
            (6, 100.0),
            (7, 100.0),
            (8, 40.0),
        ],
    },
    Factory {
        code: 0x0a04,
        name: "Hall long",
        kind: FxKind::Reverb,
        values: &[
            (1, 1.0),
            (2, 30.0),
            (3, 3_000.0),
            (5, 100.0),
            (6, 140.0),
            (7, 100.0),
            (8, 45.0),
        ],
    },
    Factory {
        code: 0x0a05,
        name: "Plate short",
        kind: FxKind::Reverb,
        values: &[
            (1, 2.0),
            (2, 10.0),
            (3, 1_200.0),
            (5, 100.0),
            (6, 100.0),
            (7, 100.0),
            (8, 30.0),
        ],
    },
    Factory {
        code: 0x0a06,
        name: "Plate long",
        kind: FxKind::Reverb,
        values: &[
            (1, 2.0),
            (2, 25.0),
            (3, 2_400.0),
            (5, 100.0),
            (6, 100.0),
            (7, 100.0),
            (8, 35.0),
        ],
    },
    Factory {
        code: 0x0b01,
        name: "Slap",
        kind: FxKind::Delay,
        values: &[
            (1, 110.0),
            (2, 0.0),
            (3, 6_000.0),
            (4, 100.0),
            (5, 0.0),
            (8, 150.0),
            (9, 0.0),
        ],
    },
    Factory {
        code: 0x0b02,
        name: "Quarter note",
        kind: FxKind::Delay,
        values: &[
            (1, 500.0),
            (2, 30.0),
            (3, 6_000.0),
            (4, 100.0),
            (5, 1.0),
            (6, 120.0),
            (7, 2.0),
            (8, 150.0),
            (9, 0.0),
        ],
    },
    Factory {
        code: 0x0b03,
        name: "Eighth note",
        kind: FxKind::Delay,
        values: &[
            (1, 250.0),
            (2, 25.0),
            (3, 6_000.0),
            (4, 100.0),
            (5, 1.0),
            (6, 120.0),
            (7, 5.0),
            (8, 150.0),
            (9, 0.0),
        ],
    },
    Factory {
        code: 0x0b04,
        name: "Ping-pong",
        kind: FxKind::Delay,
        values: &[
            (1, 375.0),
            (2, 40.0),
            (3, 5_000.0),
            (4, 100.0),
            (5, 1.0),
            (6, 120.0),
            (7, 4.0),
            (8, 200.0),
            (9, 1.0),
        ],
    },
    Factory {
        code: 0x1b01,
        name: "Main protect",
        kind: FxKind::Limiter,
        values: &[(1, 0.0), (2, -1.0), (3, 300.0)],
    },
    Factory {
        code: 0x1b02,
        name: "In-ear protect",
        kind: FxKind::Limiter,
        values: &[(1, 0.0), (2, -6.0), (3, 50.0)],
    },
    // The single EQ band, the 8-band and the 12-band EQ (eq.md): band n of
    // the 8 and 12-band EQ at 16n: +1 shape, +2 Hz, +3 gain, +4 Q, +5 on. The
    // 12-band shapes add 3 High-pass and 4 Low-pass.
    Factory {
        code: 0x0101,
        name: "Presence lift",
        kind: FxKind::EqBand,
        values: &[(1, 0.0), (2, 3_000.0), (3, 3.0), (4, 1.0)],
    },
    Factory {
        code: 0x0102,
        name: "Mud cut",
        kind: FxKind::EqBand,
        values: &[(1, 0.0), (2, 300.0), (3, -4.0), (4, 1.4)],
    },
    Factory {
        code: 0x0401,
        name: "Lead vocal",
        kind: FxKind::Eq8,
        values: &[
            (17, 1.0),
            (18, 120.0),
            (19, -6.0),
            (34, 250.0),
            (35, -2.0),
            (36, 1.2),
            (50, 500.0),
            (51, -1.5),
            (52, 1.4),
            (69, 0.0),
            (82, 2_500.0),
            (83, 1.5),
            (84, 1.0),
            (98, 5_000.0),
            (99, -2.0),
            (100, 4.0),
            (114, 8_000.0),
            (115, 1.0),
            (116, 1.0),
            (129, 2.0),
            (130, 12_000.0),
            (131, 2.5),
        ],
    },
    Factory {
        code: 0x1c01,
        name: "Main system start",
        kind: FxKind::Eq12,
        values: &[
            (17, 3.0),
            (18, 35.0),
            (34, 63.0),
            (35, 1.0),
            (36, 1.0),
            (82, 250.0),
            (83, -1.5),
            (84, 1.2),
            (162, 2_500.0),
            (163, -1.0),
            (164, 2.0),
            (193, 4.0),
            (194, 18_000.0),
        ],
    },
    Factory {
        code: 0x1c02,
        name: "Monitor wedge start",
        kind: FxKind::Eq12,
        values: &[
            (17, 3.0),
            (18, 80.0),
            (66, 160.0),
            (67, -2.0),
            (68, 1.4),
            (98, 400.0),
            (99, -3.0),
            (100, 2.5),
            (146, 1_600.0),
            (147, -2.0),
            (148, 3.0),
            (162, 2_500.0),
            (163, -3.0),
            (164, 4.0),
            (178, 4_000.0),
            (179, -2.0),
            (180, 4.0),
            (193, 4.0),
            (194, 14_000.0),
        ],
    },
    // Console EQ (console_eq.md) 1 high-pass (0 Off, 1 50, 2 80, 3 160, 4 300
    // Hz), 2 low Hz (0 Off, 1 35, 2 60, 3 110, 4 220), 3 low gain, 4 mid Hz (0
    // 360, 1 700, 2 1.6k, 3 3.2k, 4 4.8k, 5 7.2k), 5 mid gain, 6 mid high Q, 7
    // high gain, 8 drive, 9 output.
    Factory {
        code: 0x0e01,
        name: "Vocal air",
        kind: FxKind::ConsoleEq,
        values: &[
            (1, 2.0),
            (2, 3.0),
            (3, -2.0),
            (4, 3.0),
            (5, 2.0),
            (7, 4.0),
            (8, 3.0),
            (9, -1.0),
        ],
    },
    Factory {
        code: 0x0e02,
        name: "Drum punch",
        kind: FxKind::ConsoleEq,
        values: &[
            (1, 1.0),
            (2, 2.0),
            (3, 4.0),
            (4, 0.0),
            (5, -4.0),
            (6, 1.0),
            (7, 2.0),
            (8, 4.0),
            (9, -1.0),
        ],
    },
    Factory {
        code: 0x0e03,
        name: "Guitar bite",
        kind: FxKind::ConsoleEq,
        values: &[
            (1, 2.0),
            (2, 3.0),
            (3, -2.0),
            (4, 3.0),
            (5, 4.0),
            (7, 1.0),
            (8, 6.0),
            (9, -2.0),
        ],
    },
    // Graphic EQ (graphic_eq.md) 1 to 31 the ISO third-octave gains from 20
    // Hz (10 is 160 Hz, 18 is 1 kHz, 22 is 2.5 kHz), 32 output, 33 curve (1
    // Proportional Q).
    Factory {
        code: 0x0d01,
        name: "Wedge start",
        kind: FxKind::GraphicEq,
        values: &[
            (1, -6.0),
            (2, -4.0),
            (10, -2.0),
            (12, -2.0),
            (13, -3.0),
            (22, -3.0),
            (23, -2.0),
            (33, 1.0),
        ],
    },
    Factory {
        code: 0x0d02,
        name: "Speech clarity",
        kind: FxKind::GraphicEq,
        values: &[
            (1, -12.0),
            (2, -12.0),
            (3, -9.0),
            (4, -6.0),
            (5, -3.0),
            (11, -2.0),
            (12, -2.0),
            (13, -2.0),
            (21, 2.0),
            (22, 2.0),
            (23, 2.0),
            (24, 1.0),
            (33, 1.0),
        ],
    },
    // Dynamic EQ (multiband.md) band n at 16n: +1 shape, +2 Hz, +3 gain, +4
    // Q, +5 on, +6 threshold, +7 ratio, +8 range (a negative range cuts), +9
    // attack, +10 release. A band that a row does not use is off.
    Factory {
        code: 0x0f01,
        name: "Vocal de-harsh",
        kind: FxKind::DynamicEq,
        values: &[
            (21, 0.0),
            (37, 0.0),
            (49, 0.0),
            (50, 3_200.0),
            (52, 2.0),
            (54, -30.0),
            (55, 3.0),
            (56, -6.0),
            (57, 2.0),
            (58, 80.0),
            (65, 2.0),
            (66, 8_000.0),
            (70, -32.0),
            (71, 2.0),
            (72, -3.0),
            (73, 1.0),
            (74, 60.0),
        ],
    },
    Factory {
        code: 0x0f02,
        name: "Bass control",
        kind: FxKind::DynamicEq,
        values: &[
            (17, 1.0),
            (18, 80.0),
            (22, -24.0),
            (23, 3.0),
            (24, -6.0),
            (25, 10.0),
            (26, 150.0),
            (34, 250.0),
            (36, 1.5),
            (38, -28.0),
            (39, 3.0),
            (40, -4.0),
            (41, 10.0),
            (42, 120.0),
            (53, 0.0),
            (69, 0.0),
        ],
    },
    Factory {
        code: 0x0f03,
        name: "Acoustic mud tame",
        kind: FxKind::DynamicEq,
        values: &[
            (18, 180.0),
            (20, 1.0),
            (22, -30.0),
            (23, 3.0),
            (24, -4.0),
            (25, 5.0),
            (26, 120.0),
            (34, 350.0),
            (36, 1.4),
            (38, -30.0),
            (39, 3.0),
            (40, -5.0),
            (41, 5.0),
            (42, 120.0),
            (53, 0.0),
            (69, 0.0),
        ],
    },
    // Multiband (multiband.md) 1 to 3 crossover Hz, 4 knee, 5 output; band n
    // at 16n: +1 threshold, +2 ratio, +3 attack, +4 release, +5 gain, +6
    // bypass.
    Factory {
        code: 0x1001,
        name: "Main glue",
        kind: FxKind::Multiband,
        values: &[
            (1, 100.0),
            (2, 800.0),
            (3, 5_000.0),
            (4, 6.0),
            (5, 1.0),
            (17, -18.0),
            (18, 1.8),
            (19, 30.0),
            (20, 250.0),
            (33, -18.0),
            (34, 1.8),
            (35, 20.0),
            (36, 180.0),
            (49, -18.0),
            (50, 1.8),
            (51, 10.0),
            (52, 120.0),
            (65, -18.0),
            (66, 1.8),
            (67, 5.0),
            (68, 80.0),
        ],
    },
    Factory {
        code: 0x1002,
        name: "Vocal presence",
        kind: FxKind::Multiband,
        values: &[
            (1, 250.0),
            (2, 2_000.0),
            (3, 6_000.0),
            (17, -24.0),
            (18, 2.0),
            (19, 10.0),
            (20, 150.0),
            (33, -20.0),
            (34, 1.5),
            (35, 5.0),
            (36, 100.0),
            (49, -22.0),
            (50, 2.0),
            (51, 2.0),
            (52, 80.0),
            (53, 2.0),
            (65, -26.0),
            (66, 3.0),
            (67, 1.0),
            (68, 60.0),
        ],
    },
    Factory {
        code: 0x1003,
        name: "Drum bus polish",
        kind: FxKind::Multiband,
        values: &[
            (1, 100.0),
            (2, 800.0),
            (3, 5_000.0),
            (17, -16.0),
            (18, 3.0),
            (19, 20.0),
            (20, 150.0),
            (21, 1.0),
            (33, -18.0),
            (34, 2.0),
            (35, 10.0),
            (36, 120.0),
            (49, -20.0),
            (50, 2.5),
            (51, 3.0),
            (52, 80.0),
            (65, -22.0),
            (66, 2.0),
            (67, 1.0),
            (68, 60.0),
            (69, 1.5),
        ],
    },
    // Character compressor (character.md) 1 model (0 VCA 160, 1 VU 60, 2
    // Console Bus, 3 FET 76, 4 Opto 2A, 5 Blue Opto, 6 Vari-Mu 67, 7 Stress
    // VCA), 2 threshold, 3 ratio, 4 attack, 5 release, 6 auto release, 7
    // make-up, 8 colour, 9 mix, 10 key high-pass on, 11 key high-pass Hz.
    Factory {
        code: 0x1101,
        name: "Kick and snare punch",
        kind: FxKind::CharacterCompressor,
        values: &[
            (1, 0.0),
            (2, -18.0),
            (3, 4.0),
            (4, 5.0),
            (5, 80.0),
            (7, 3.0),
            (8, 30.0),
            (10, 1.0),
            (11, 60.0),
        ],
    },
    Factory {
        code: 0x1102,
        name: "Smooth bass",
        kind: FxKind::CharacterCompressor,
        values: &[
            (1, 1.0),
            (2, -20.0),
            (3, 4.0),
            (4, 20.0),
            (5, 250.0),
            (6, 1.0),
            (7, 4.0),
            (8, 35.0),
        ],
    },
    Factory {
        code: 0x1103,
        name: "Mix glue",
        kind: FxKind::CharacterCompressor,
        values: &[
            (1, 2.0),
            (2, -14.0),
            (3, 2.0),
            (4, 30.0),
            (5, 300.0),
            (6, 1.0),
            (7, 2.0),
            (8, 20.0),
            (10, 1.0),
            (11, 90.0),
        ],
    },
    Factory {
        code: 0x1104,
        name: "Vocal punch",
        kind: FxKind::CharacterCompressor,
        values: &[
            (1, 3.0),
            (2, -22.0),
            (3, 4.0),
            (4, 0.8),
            (5, 60.0),
            (7, 5.0),
            (8, 40.0),
            (10, 1.0),
            (11, 100.0),
        ],
    },
    Factory {
        code: 0x1105,
        name: "Vocal leveller",
        kind: FxKind::CharacterCompressor,
        values: &[
            (1, 4.0),
            (2, -24.0),
            (3, 3.0),
            (4, 10.0),
            (5, 500.0),
            (7, 4.0),
            (8, 25.0),
        ],
    },
    Factory {
        code: 0x1106,
        name: "Warm acoustic",
        kind: FxKind::CharacterCompressor,
        values: &[
            (1, 5.0),
            (2, -20.0),
            (3, 2.5),
            (4, 15.0),
            (5, 400.0),
            (7, 3.0),
            (8, 35.0),
            (10, 1.0),
            (11, 120.0),
        ],
    },
    Factory {
        code: 0x1107,
        name: "Bus warmth",
        kind: FxKind::CharacterCompressor,
        values: &[
            (1, 6.0),
            (2, -16.0),
            (3, 2.0),
            (4, 25.0),
            (5, 600.0),
            (7, 2.0),
            (8, 45.0),
        ],
    },
    Factory {
        code: 0x1108,
        name: "Drum smash",
        kind: FxKind::CharacterCompressor,
        values: &[
            (1, 7.0),
            (2, -30.0),
            (3, 20.0),
            (4, 0.1),
            (5, 50.0),
            (7, 8.0),
            (8, 70.0),
            (9, 40.0),
        ],
    },
    // Expander (dynamics.md) 1 threshold, 2 ratio, 3 range, 4 attack, 5
    // release. Dual expander (dynamics.md) 1 upper threshold, 2 upper ratio,
    // 3 lower threshold, 4 lower ratio, 5 range, 6 attack, 7 hold, 8
    // release, 9 key high-pass on, 10 key high-pass Hz, 11 key low-pass on,
    // 12 key low-pass Hz.
    Factory {
        code: 0x0701,
        name: "Vocal bleed",
        kind: FxKind::Expander,
        values: &[(1, -45.0), (2, 2.0), (3, 10.0), (4, 2.0), (5, 200.0)],
    },
    Factory {
        code: 0x0702,
        name: "Drum bleed",
        kind: FxKind::Expander,
        values: &[(1, -35.0), (2, 3.0), (3, 20.0), (4, 0.5), (5, 120.0)],
    },
    Factory {
        code: 0x1201,
        name: "Stage vocal",
        kind: FxKind::DualExpander,
        values: &[
            (1, -38.0),
            (2, 1.5),
            (3, -55.0),
            (4, 3.0),
            (5, 15.0),
            (6, 1.0),
            (7, 80.0),
            (8, 250.0),
            (9, 1.0),
            (10, 150.0),
            (11, 1.0),
            (12, 8_000.0),
        ],
    },
    Factory {
        code: 0x1202,
        name: "Lectern speech",
        kind: FxKind::DualExpander,
        values: &[
            (1, -45.0),
            (2, 1.3),
            (3, -60.0),
            (4, 2.5),
            (5, 12.0),
            (6, 2.0),
            (7, 150.0),
            (8, 400.0),
            (9, 1.0),
            (10, 120.0),
            (11, 1.0),
            (12, 6_000.0),
        ],
    },
    // Transient shaper (dynamics.md) 1 attack gain, 2 sustain gain, 3 attack
    // time, 4 output, 5 mix.
    Factory {
        code: 0x1301,
        name: "Snare crack",
        kind: FxKind::TransientShaper,
        values: &[(1, 6.0), (2, -2.0), (3, 10.0), (4, -2.0)],
    },
    Factory {
        code: 0x1302,
        name: "Tight toms",
        kind: FxKind::TransientShaper,
        values: &[(1, 3.0), (2, -8.0), (3, 20.0)],
    },
    Factory {
        code: 0x1303,
        name: "Soften percussion",
        kind: FxKind::TransientShaper,
        values: &[(1, -6.0), (2, 2.0), (3, 15.0), (4, 1.0)],
    },
    // Tone and saturation (saturation.md) 1 drive, 2 bass, 3 treble, 4
    // output, 5 mix, 6 stages (0 Single Triode, 1 Dual Stage), 7 stage two
    // drive.
    Factory {
        code: 0x0901,
        name: "Warm triode",
        kind: FxKind::ToneSaturation,
        values: &[(1, 6.0), (2, 1.0), (3, -1.0), (4, -3.0), (6, 0.0)],
    },
    Factory {
        code: 0x0902,
        name: "Dual tube grit",
        kind: FxKind::ToneSaturation,
        values: &[
            (1, 12.0),
            (3, 2.0),
            (4, -8.0),
            (5, 70.0),
            (6, 1.0),
            (7, 9.0),
        ],
    },
    // Bass enhancer (enhancer.md) 1 Hz, 2 sub, 3 harmonics, 4 dry, 5 output;
    // a level of -inf is off.
    Factory {
        code: 0x1a01,
        name: "Kick sub",
        kind: FxKind::BassEnhancer,
        values: &[(1, 60.0), (2, -4.0), (3, -15.0), (5, -2.0)],
    },
    Factory {
        code: 0x1a02,
        name: "Small speaker bass",
        kind: FxKind::BassEnhancer,
        values: &[(1, 100.0), (3, -6.0), (5, -1.0)],
    },
    // Amp and cab (amp_cab.md) 1 amp (0 Clean, 1 Crunch, 2 Lead, 3 Bass), 2
    // drive, 3 bass, 4 mid, 5 treble, 6 presence, 7 cab (1 1x12 Open, 2 2x12
    // Brit, 3 4x12 Stack, 4 4x10 Bass), 8 output, 9 mix.
    Factory {
        code: 0x1f01,
        name: "Clean 1x12",
        kind: FxKind::AmpCab,
        values: &[
            (1, 0.0),
            (2, 4.0),
            (3, 1.0),
            (5, 2.0),
            (6, 1.0),
            (7, 1.0),
            (8, -2.0),
        ],
    },
    Factory {
        code: 0x1f02,
        name: "Brit crunch 2x12",
        kind: FxKind::AmpCab,
        values: &[
            (1, 1.0),
            (2, 14.0),
            (4, 3.0),
            (5, 1.0),
            (6, 2.0),
            (7, 2.0),
            (8, -6.0),
        ],
    },
    Factory {
        code: 0x1f03,
        name: "Lead 4x12 stack",
        kind: FxKind::AmpCab,
        values: &[
            (1, 2.0),
            (2, 24.0),
            (3, 2.0),
            (4, 4.0),
            (6, 3.0),
            (7, 3.0),
            (8, -10.0),
        ],
    },
    Factory {
        code: 0x1f04,
        name: "Bass 4x10",
        kind: FxKind::AmpCab,
        values: &[
            (1, 3.0),
            (2, 8.0),
            (3, 3.0),
            (4, -2.0),
            (5, 1.0),
            (7, 4.0),
            (8, -4.0),
        ],
    },
    // Reverb modes 3 Hall 224 and 4 Ambience; 9 low cut, 10 high cut (the wet
    // HPF and LPF), 11 early level, 12 bass decay. Delay 10 character (0
    // Digital, 1 BBD Echo, 2 Tape Echo), 11 age, 12 noise.
    Factory {
        code: 0x0a07,
        name: "Hall 224",
        kind: FxKind::Reverb,
        values: &[
            (1, 3.0),
            (2, 25.0),
            (3, 2_600.0),
            (5, 100.0),
            (6, 120.0),
            (7, 100.0),
            (8, 45.0),
            (9, 120.0),
            (10, 9_000.0),
            (11, 20.0),
            (12, 1.2),
        ],
    },
    Factory {
        code: 0x0a08,
        name: "Ambience",
        kind: FxKind::Reverb,
        values: &[
            (1, 4.0),
            (2, 0.0),
            (3, 500.0),
            (5, 100.0),
            (6, 70.0),
            (7, 100.0),
            (8, 50.0),
            (9, 200.0),
            (10, 8_000.0),
            (11, 60.0),
            (12, 0.8),
        ],
    },
    Factory {
        code: 0x0b05,
        name: "BBD echo",
        kind: FxKind::Delay,
        values: &[
            (1, 375.0),
            (2, 35.0),
            (3, 4_000.0),
            (4, 100.0),
            (5, 1.0),
            (6, 120.0),
            (7, 4.0),
            (8, 150.0),
            (10, 1.0),
            (11, 40.0),
        ],
    },
    Factory {
        code: 0x0b06,
        name: "Tape echo",
        kind: FxKind::Delay,
        values: &[
            (1, 250.0),
            (2, 45.0),
            (3, 5_000.0),
            (4, 100.0),
            (5, 1.0),
            (6, 120.0),
            (7, 5.0),
            (8, 120.0),
            (10, 2.0),
            (11, 50.0),
        ],
    },
    // Gated reverb (gated_reverb.md) 1 model (0 Classic, 1 Panned, 2 Heavy),
    // 2 pre-delay, 3 gate time, 4 release, 5 threshold, 6 density, 7 high
    // cut, 8 low cut, 9 mix.
    Factory {
        code: 0x1401,
        name: "80s snare",
        kind: FxKind::GatedReverb,
        values: &[
            (1, 0.0),
            (2, 5.0),
            (3, 300.0),
            (4, 20.0),
            (5, -30.0),
            (6, 85.0),
            (7, 9_000.0),
            (8, 150.0),
            (9, 100.0),
        ],
    },
    Factory {
        code: 0x1402,
        name: "Heavy tom",
        kind: FxKind::GatedReverb,
        values: &[
            (1, 2.0),
            (2, 10.0),
            (3, 450.0),
            (4, 40.0),
            (5, -32.0),
            (6, 90.0),
            (7, 7_000.0),
            (8, 80.0),
            (9, 100.0),
        ],
    },
    // Modulation (modulation.md). Chorus 1 model (0 Chorus, 2 Dim Chorus, 3
    // ADT Doubler), 2 rate, 3 depth, 4 delay, 5 width, 6 high cut, 7 mix.
    // Flanger 1 model (1 Vintage, 2 Through-zero), 2 rate, 3 depth, 4 delay,
    // 5 feedback, 6 stereo phase, 7 mix, 8 shape (0 Sine, 1 Triangle).
    // Phaser 1 stages (0 4, 2 12), 2 rate, 3 depth, 4 centre Hz, 5 feedback,
    // 6 stereo phase, 7 mix, 8 shape. These are inserts: their mix is part.
    Factory {
        code: 0x1501,
        name: "Classic chorus",
        kind: FxKind::Chorus,
        values: &[
            (1, 0.0),
            (2, 0.8),
            (3, 50.0),
            (4, 8.0),
            (5, 100.0),
            (6, 12_000.0),
            (7, 50.0),
        ],
    },
    Factory {
        code: 0x1502,
        name: "Dim chorus wide",
        kind: FxKind::Chorus,
        values: &[
            (1, 2.0),
            (2, 0.3),
            (3, 40.0),
            (4, 10.0),
            (5, 100.0),
            (6, 14_000.0),
            (7, 50.0),
        ],
    },
    Factory {
        code: 0x1503,
        name: "ADT vocal double",
        kind: FxKind::Chorus,
        values: &[
            (1, 3.0),
            (2, 0.2),
            (3, 20.0),
            (4, 25.0),
            (5, 80.0),
            (6, 12_000.0),
            (7, 35.0),
        ],
    },
    Factory {
        code: 0x1601,
        name: "Vintage sweep",
        kind: FxKind::Flanger,
        values: &[
            (1, 1.0),
            (2, 0.2),
            (3, 70.0),
            (4, 1.5),
            (5, 60.0),
            (6, 90.0),
            (7, 50.0),
            (8, 1.0),
        ],
    },
    Factory {
        code: 0x1602,
        name: "Through-zero",
        kind: FxKind::Flanger,
        values: &[
            (1, 2.0),
            (2, 0.1),
            (3, 80.0),
            (4, 2.0),
            (5, 30.0),
            (6, 0.0),
            (7, 50.0),
            (8, 1.0),
        ],
    },
    Factory {
        code: 0x1701,
        name: "4-stage funk",
        kind: FxKind::Phaser,
        values: &[
            (1, 0.0),
            (2, 1.2),
            (3, 60.0),
            (4, 600.0),
            (5, 20.0),
            (6, 90.0),
            (7, 50.0),
            (8, 0.0),
        ],
    },
    Factory {
        code: 0x1702,
        name: "12-stage deep",
        kind: FxKind::Phaser,
        values: &[
            (1, 2.0),
            (2, 0.25),
            (3, 85.0),
            (4, 900.0),
            (5, 60.0),
            (6, 120.0),
            (7, 50.0),
            (8, 0.0),
        ],
    },
    // Pitch shift (pitch.md) 1 mix, 2 feedback; voice A at 17 and voice B at
    // 33: +0 semitones, +1 fine cents, +2 delay, +3 level (-inf is off), +4
    // pan.
    Factory {
        code: 0x1801,
        name: "Vocal thickener",
        kind: FxKind::PitchShift,
        values: &[
            (1, 30.0),
            (17, 0.0),
            (18, 8.0),
            (19, 12.0),
            (20, 0.0),
            (21, -50.0),
            (33, 0.0),
            (34, -8.0),
            (35, 20.0),
            (36, 0.0),
            (37, 50.0),
        ],
    },
    Factory {
        code: 0x1802,
        name: "Octave down",
        kind: FxKind::PitchShift,
        values: &[
            (1, 50.0),
            (17, -12.0),
            (18, 0.0),
            (19, 0.0),
            (20, 0.0),
            (21, 0.0),
            (33, -12.0),
            (34, 0.0),
            (35, 0.0),
            (36, f32::NEG_INFINITY),
            (37, 0.0),
        ],
    },
    // Rotary (rotary.md) 1 mix, 2 speed (0 Slow, 1 Fast), 3 to 6 horn and
    // drum acceleration and brake, 7 balance, 8 spread.
    Factory {
        code: 0x1901,
        name: "Organ slow",
        kind: FxKind::Rotary,
        values: &[(1, 100.0), (2, 0.0), (7, 0.0), (8, 60.0)],
    },
    Factory {
        code: 0x1902,
        name: "Organ fast",
        kind: FxKind::Rotary,
        values: &[(1, 100.0), (2, 1.0), (7, 10.0), (8, 70.0)],
    },
    // Vocal tuner (vocal_tuner.md) 1 mode (0 Natural, 1 Gridder), 2 root, 3
    // scale (0 Chromatic: set the song's key), 4 speed, 5 amount, 6
    // humanise, 7 formant, 8 mix.
    Factory {
        code: 0x1d01,
        name: "Natural vocal",
        kind: FxKind::VocalTuner,
        values: &[
            (1, 0.0),
            (2, 0.0),
            (3, 0.0),
            (4, 50.0),
            (5, 80.0),
            (6, 40.0),
            (8, 100.0),
        ],
    },
    Factory {
        code: 0x1d02,
        name: "Hard gridder",
        kind: FxKind::VocalTuner,
        values: &[
            (1, 1.0),
            (2, 0.0),
            (3, 0.0),
            (4, 1.0),
            (5, 100.0),
            (6, 0.0),
            (8, 100.0),
        ],
    },
    // Harmoniser (harmoniser.md) 1 mode (0 AutoKey: intervals in scale
    // steps, 1 Fixed: in semitones), 2 root, 3 scale, 4 mix; voice n at 16n:
    // +1 interval, +2 level (-inf is off), +3 pan, +4 delay, +5 detune.
    Factory {
        code: 0x1e01,
        name: "Dual third + fifth",
        kind: FxKind::Harmoniser,
        values: &[
            (1, 0.0),
            (4, 50.0),
            (17, 2.0),
            (18, -3.0),
            (19, -50.0),
            (33, 4.0),
            (34, -3.0),
            (35, 50.0),
            (50, f32::NEG_INFINITY),
            (66, f32::NEG_INFINITY),
        ],
    },
    Factory {
        code: 0x1e02,
        name: "Choir 4-voice",
        kind: FxKind::Harmoniser,
        values: &[
            (1, 0.0),
            (4, 60.0),
            (17, 2.0),
            (18, -6.0),
            (19, -40.0),
            (20, 8.0),
            (21, 5.0),
            (33, 4.0),
            (34, -6.0),
            (35, 40.0),
            (36, 14.0),
            (37, -5.0),
            (49, -2.0),
            (50, -6.0),
            (51, -80.0),
            (52, 20.0),
            (53, 7.0),
            (65, 7.0),
            (66, -9.0),
            (67, 80.0),
            (68, 26.0),
            (69, -7.0),
        ],
    },
    Factory {
        code: 0x1e03,
        name: "Octave + fifth fixed",
        kind: FxKind::Harmoniser,
        values: &[
            (1, 1.0),
            (4, 50.0),
            (17, 12.0),
            (18, -6.0),
            (19, -30.0),
            (33, 7.0),
            (34, -4.0),
            (35, 30.0),
            (50, f32::NEG_INFINITY),
            (66, f32::NEG_INFINITY),
        ],
    },
];

impl Factory {
    /// The preset of this row: every catalogue default, then the row's
    /// values.
    fn preset(&self) -> Preset {
        let mut params = ParamValues::defaults(self.kind);
        params
            .0
            .extend(self.values.iter().map(|(id, value)| (ParamId(*id), *value)));
        Preset {
            id: PresetId::factory(self.code),
            name: self.name.to_owned(),
            factory: true,
            body: PresetBody::Fx(PresetFx {
                kind: self.kind,
                params,
                bypass: false,
                plugin: None,
                disabled: false,
                uncompensated: false,
            }),
        }
    }
}

/// Every factory preset, in table order.
pub fn factory_presets() -> impl Iterator<Item = Preset> {
    FACTORY.iter().map(Factory::preset)
}

/// The factory preset with `id`, if there is one.
pub fn factory_preset(id: PresetId) -> Option<Preset> {
    FACTORY
        .iter()
        .find(|row| PresetId::factory(row.code) == id)
        .map(Factory::preset)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::preset::PresetKind;

    /// Each row is a valid preset: every value it sets has a catalogue
    /// descriptor and is in range (a choice or toggle is a whole number),
    /// and no row sets one parameter twice. IDs are unique, fixed and in
    /// the factory range; names are not empty and unique within a kind.
    /// Every kind with a kernel has at least one preset.
    #[test]
    fn every_factory_preset_is_valid_against_the_catalogue() {
        let mut codes = HashSet::new();
        let mut names = HashSet::new();
        for row in FACTORY {
            assert!(codes.insert(row.code), "code {:#06x} twice", row.code);
            assert!(names.insert((row.kind, row.name)), "{} twice", row.name);
            assert_eq!(
                row.code >> 8,
                u16::from(row.kind),
                "{}: the high byte is the kind",
                row.name
            );
            let ids: HashSet<u16> = row.values.iter().map(|(id, _)| *id).collect();
            assert_eq!(ids.len(), row.values.len(), "{}: a value twice", row.name);
            for (id, _) in row.values {
                assert!(
                    row.kind.params().iter().any(|desc| desc.id.0 == *id),
                    "{}: parameter {id} has no descriptor",
                    row.name
                );
            }
            let preset = row.preset();
            assert_eq!(preset.validate(), Ok(()), "{}", row.name);
            assert!(preset.factory && preset.id.is_factory());
            assert_eq!(preset.kind(), PresetKind::Fx(row.kind));
            assert_eq!(factory_preset(preset.id), Some(preset));
        }
        assert_eq!(factory_presets().count(), 93);
        // An operator has a starting point for every kind with a kernel.
        for kind in FxKind::ALL.into_iter().filter(|kind| kind.has_kernel()) {
            assert!(
                FACTORY.iter().any(|row| row.kind == kind),
                "{kind:?} has no factory preset"
            );
        }
        // A client may hold this ID from an earlier version.
        assert_eq!(
            factory_preset(PresetId::factory(0x0501)).map(|preset| preset.name),
            Some("Vocal".to_owned())
        );
        assert_eq!(factory_preset(PresetId::factory(0x05ff)), None);
    }
}
