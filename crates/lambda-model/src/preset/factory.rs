//! The factory presets: one table, in the program, not on disk.
//!
//! To add a preset, add a row to [`FACTORY`] with a new code. Never change
//! or reuse the code of a released preset: clients refer to it by its ID.
//! Values come from the kind's spec in `spec/dsp/` and must be in its
//! catalogue range; a test checks each row. A parameter that a row does
//! not set has its catalogue default.

use lambda_dsp::{FxKind, ParamId};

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
        let count = factory_presets().count();
        assert!((25..=35).contains(&count), "{count} factory presets");
        // A client may hold this ID from an earlier version.
        assert_eq!(
            factory_preset(PresetId::factory(0x0501)).map(|preset| preset.name),
            Some("Vocal".to_owned())
        );
        assert_eq!(factory_preset(PresetId::factory(0x05ff)), None);
    }
}
