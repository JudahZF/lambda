//! The hardware-style faces of the character kinds: the character
//! compressor, with one face for each model, and the console EQ.
//!
//! Each face follows the classic unit of its circuit family: its control
//! arrangement, proportions, panel finish, knob, switch and meter types and
//! places. The original's own controls are the large primary ones, in the
//! original's places; Lambda's other real parameters (such as colour, mix
//! and the key high-pass) are small knobs and buttons in a plain strip
//! along the foot of the panel. There are no dummy controls: every control
//! is a real parameter with its real range and taper, and a legend may
//! carry the original's kind of name (`Peak reduction` for the threshold of
//! the opto face) while the hover and the accessible name give the
//! parameter's own. Everything is Lambda's own vector drawing
//! ([`hardware`]); no maker's name, logo or product name appears.
//!
//! | Model | Archetype |
//! | --- | --- |
//! | VCA 160 | the 1U VCA compressor/limiter: three knobs, threshold lamps, an LED gain-reduction row |
//! | VU 60 | its half-rack forerunner: a VU meter over three large knobs |
//! | Console Bus | the console bus compressor: a VU at the left, threshold and make-up, stepped attack, release and ratio, an In button |
//! | FET 76 | the FET peak limiter: two large knobs, small attack and release, a column of ratio buttons, a VU at the right |
//! | Opto 2A | the tube opto levelling amplifier: gain and peak reduction either side of a large VU |
//! | Blue Opto | the blue tube opto compressor: a row of pointer knobs and a VU |
//! | Vari-Mu 67 | the large vari-mu limiter: a black plate in a grey frame, a VU, big knobs and pointer knobs for the times |
//! | Stress VCA | the modern character VCA compressor: an LED ladder, ratio lamps and four large cream knobs |
//! | Inductor 73 | the 1970s inductor console channel EQ: dual-concentric knobs, a stepped high-pass, the 12 kHz shelf |
//!
//! The character compressor's models are circuit families
//! (`spec/dsp/character.md`). Every model uses every control, so every face
//! has them all; a face shows how its model reads them: a stepped knob or
//! ratio buttons where the model snaps to steps, knob travel over only the
//! part of the range where the model clamps (FET's attack), and a warn
//! outline with the value that the model uses where the stored value is
//! outside that part. The meter is the gain reduction that the engine
//! meters, with a VU needle's ballistics.

use std::borrow::Cow;

use egui::{Align2, Color32, Id, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use lambda_model::{FxInstance, FxKind, ParamDesc, ParamKind, ParamRef, ParamValue};

use super::dynamics::LEAST_LIVE;
use super::history;
use super::{Controls, control_name, handle_id, reduction, select_part, value_of};
use crate::app::Cx;
use crate::scale::Scale;
use crate::theme::hardware::{
    KnobLook, KnobShape, Panel, Vu, ear_width, legend, needle, paint_button, paint_ladder,
    paint_lamp, paint_panel, paint_plate, paint_scale, paint_vu, text_width,
};
use crate::theme::knob::{self, Knob};
use crate::theme::value_box;
use crate::theme::widgets::{choice, list_row, picker_at};
use crate::theme::{Density, LINE, Role, Token, space};

/// How a model reads a ratio or a time (`spec/dsp/character.md`, "Model
/// traits").
#[derive(Clone, Copy, Debug)]
enum Rule {
    /// Clamp to `min..=max`.
    Range(f32, f32),
    /// Snap to the nearest step on a log scale.
    Steps(&'static [f32]),
}

/// The meter of a face.
#[derive(Clone, Copy, Debug)]
enum Meter {
    /// A VU meter of the gain reduction.
    Vu(Vu),
    /// An LED ladder of the gain reduction: the first LEDs' colour and the
    /// deep ones'.
    Ladder(Color32, Color32),
}

/// How a face sets the ratio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RatioStyle {
    /// A knob among the primary controls (stepped where the model steps).
    Knob,
    /// A column of push buttons, one per step.
    Buttons,
    /// A row of lamps with their ratios: a click on one sets it.
    Lamps,
}

/// One model's face.
struct Model {
    /// The panel's width over the height of its main part, as the
    /// original's (the strip under it is added).
    aspect: f32,
    /// Rack ears at the sides.
    ears: bool,
    panel: Panel,
    /// The primary knobs, and the small ones (strip, small primaries).
    knob: KnobLook,
    small: KnobLook,
    meter: Meter,
    /// An inset plate in the panel (the vari-mu's black plate), and the
    /// legend colour on it.
    plate: Option<(Color32, Color32)>,
    /// The lit colour of lamps and buttons.
    lit: Color32,
    ratio: RatioStyle,
    /// The rules of the ratio, the attack and the release.
    rules: [Rule; 3],
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

const ANY_RATIO: Rule = Rule::Range(1.0, 20.0);
const CREAM_VU: Vu = Vu {
    face: rgb(0xF0, 0xE6, 0xC8),
    ink: rgb(0x2A, 0x22, 0x1A),
    red: rgb(0xB0, 0x2A, 0x1E),
    bezel: rgb(0x16, 0x16, 0x17),
    lit: false,
};
const BLACK_KNOB: KnobLook = KnobLook {
    body: rgb(0x17, 0x17, 0x18),
    cap: rgb(0x26, 0x26, 0x28),
    pointer: rgb(0xF4, 0xF4, 0xF4),
    shape: KnobShape::Round,
};
const SILVER_KNOB: KnobLook = KnobLook {
    body: rgb(0xA9, 0xAD, 0xB2),
    cap: rgb(0xD2, 0xD5, 0xD9),
    pointer: rgb(0x1A, 0x1A, 0x1A),
    shape: KnobShape::Fluted,
};

/// The faces of the models, in the order of the `model` choice.
static MODELS: [Model; 8] = [
    // VCA 160: the 1U VCA compressor/limiter.
    Model {
        aspect: 6.2,
        ears: true,
        panel: Panel {
            top: rgb(0x1C, 0x1D, 0x1F),
            foot: rgb(0x12, 0x13, 0x14),
            brushed: None,
            legend: rgb(0xE6, 0xE8, 0xEA),
            scale: rgb(0x7D, 0xD3, 0xFC),
        },
        knob: SILVER_KNOB,
        small: SILVER_KNOB,
        meter: Meter::Ladder(rgb(0x3D, 0xD6, 0x5A), rgb(0xF0, 0x3A, 0x2E)),
        plate: None,
        lit: rgb(0xF5, 0x9E, 0x0B),
        ratio: RatioStyle::Knob,
        rules: [
            ANY_RATIO,
            Rule::Range(0.1, 100.0),
            Rule::Range(10.0, 4_000.0),
        ],
    },
    // VU 60: the half-rack forerunner with a VU over three knobs.
    Model {
        aspect: 1.25,
        ears: false,
        panel: Panel {
            top: rgb(0x20, 0x20, 0x22),
            foot: rgb(0x14, 0x14, 0x15),
            brushed: Some(Color32::from_rgba_premultiplied(5, 5, 5, 5)),
            legend: rgb(0xEC, 0xEC, 0xEC),
            scale: rgb(0x7D, 0xD3, 0xFC),
        },
        knob: SILVER_KNOB,
        small: SILVER_KNOB,
        meter: Meter::Vu(Vu {
            face: rgb(0xF4, 0xEE, 0xDC),
            ink: rgb(0x1F, 0x3B, 0x73),
            red: rgb(0xB0, 0x2A, 0x1E),
            bezel: rgb(0x10, 0x10, 0x10),
            lit: true,
        }),
        plate: None,
        lit: rgb(0xF0, 0x3A, 0x2E),
        ratio: RatioStyle::Knob,
        rules: [
            ANY_RATIO,
            Rule::Range(0.1, 100.0),
            Rule::Range(10.0, 4_000.0),
        ],
    },
    // Console Bus: the console bus compressor.
    Model {
        aspect: 3.4,
        ears: true,
        panel: Panel {
            top: rgb(0x34, 0x38, 0x3D),
            foot: rgb(0x26, 0x29, 0x2D),
            brushed: None,
            legend: rgb(0xE4, 0xE8, 0xEC),
            scale: rgb(0xFB, 0xBF, 0x24),
        },
        knob: KnobLook {
            body: rgb(0x1E, 0x20, 0x23),
            cap: rgb(0x8C, 0x96, 0xA0),
            pointer: rgb(0xF8, 0xFA, 0xFC),
            shape: KnobShape::Round,
        },
        small: KnobLook {
            body: rgb(0x1E, 0x20, 0x23),
            cap: rgb(0x56, 0x6A, 0x80),
            pointer: rgb(0xF8, 0xFA, 0xFC),
            shape: KnobShape::Round,
        },
        meter: Meter::Vu(CREAM_VU),
        plate: None,
        lit: rgb(0xF0, 0x3A, 0x2E),
        ratio: RatioStyle::Knob,
        rules: [
            Rule::Steps(&[2.0, 4.0, 10.0]),
            Rule::Steps(&[0.1, 0.3, 1.0, 3.0, 10.0, 30.0]),
            Rule::Steps(&[100.0, 300.0, 600.0, 1_200.0]),
        ],
    },
    // FET 76: the FET peak limiter.
    Model {
        aspect: 5.0,
        ears: true,
        panel: Panel {
            top: rgb(0x16, 0x16, 0x17),
            foot: rgb(0x0D, 0x0D, 0x0E),
            brushed: Some(Color32::from_rgba_premultiplied(4, 4, 4, 4)),
            legend: rgb(0xEA, 0xEA, 0xEA),
            scale: rgb(0xEF, 0x44, 0x44),
        },
        knob: KnobLook {
            body: rgb(0x2B, 0x2C, 0x2E),
            cap: rgb(0xC9, 0xCC, 0xD0),
            pointer: rgb(0x16, 0x16, 0x16),
            shape: KnobShape::Skirted,
        },
        small: SILVER_KNOB,
        meter: Meter::Vu(Vu {
            face: rgb(0xEE, 0xE2, 0xBE),
            ink: rgb(0x2A, 0x22, 0x1A),
            red: rgb(0xB0, 0x2A, 0x1E),
            bezel: rgb(0x0E, 0x0E, 0x0E),
            lit: true,
        }),
        plate: None,
        lit: rgb(0xF0, 0x3A, 0x2E),
        ratio: RatioStyle::Buttons,
        rules: [
            Rule::Steps(&[4.0, 8.0, 12.0, 20.0]),
            Rule::Range(0.02, 0.8),
            Rule::Range(50.0, 1_100.0),
        ],
    },
    // Opto 2A: the tube opto levelling amplifier.
    Model {
        aspect: 3.5,
        ears: true,
        panel: Panel {
            top: rgb(0xCE, 0xD0, 0xCC),
            foot: rgb(0xBA, 0xBC, 0xB7),
            brushed: None,
            legend: rgb(0x26, 0x26, 0x26),
            scale: rgb(0x9A, 0x34, 0x12),
        },
        knob: KnobLook {
            body: rgb(0x14, 0x14, 0x14),
            cap: rgb(0x22, 0x22, 0x22),
            pointer: rgb(0xF4, 0xF4, 0xF4),
            shape: KnobShape::Fluted,
        },
        small: BLACK_KNOB,
        meter: Meter::Vu(Vu {
            face: rgb(0xEE, 0xE2, 0xC2),
            ink: rgb(0x2A, 0x22, 0x1A),
            red: rgb(0xB0, 0x2A, 0x1E),
            bezel: rgb(0x4A, 0x4D, 0x50),
            lit: true,
        }),
        plate: None,
        lit: rgb(0x2E, 0xB8, 0x5C),
        ratio: RatioStyle::Knob,
        rules: [ANY_RATIO, Rule::Range(1.0, 100.0), Rule::Range(20.0, 500.0)],
    },
    // Blue Opto: the blue tube opto compressor.
    Model {
        aspect: 4.4,
        ears: true,
        panel: Panel {
            top: rgb(0x24, 0x5C, 0xA4),
            foot: rgb(0x1B, 0x49, 0x86),
            brushed: None,
            legend: rgb(0xF1, 0xF4, 0xF8),
            scale: rgb(0xFB, 0xBF, 0x24),
        },
        knob: KnobLook {
            body: rgb(0x12, 0x12, 0x12),
            cap: rgb(0x1E, 0x1E, 0x1E),
            pointer: rgb(0xF4, 0xF4, 0xF4),
            shape: KnobShape::Pointer,
        },
        small: KnobLook {
            body: rgb(0x12, 0x12, 0x12),
            cap: rgb(0x1E, 0x1E, 0x1E),
            pointer: rgb(0xF4, 0xF4, 0xF4),
            shape: KnobShape::Pointer,
        },
        meter: Meter::Vu(CREAM_VU),
        plate: None,
        lit: rgb(0xF0, 0x3A, 0x2E),
        ratio: RatioStyle::Knob,
        rules: [ANY_RATIO, Rule::Range(5.0, 100.0), Rule::Range(30.0, 500.0)],
    },
    // Vari-Mu 67: the large vari-mu limiter.
    Model {
        aspect: 1.9,
        ears: false,
        panel: Panel {
            top: rgb(0x93, 0x9D, 0xA6),
            foot: rgb(0x7A, 0x84, 0x8D),
            brushed: Some(Color32::from_rgba_premultiplied(0, 0, 0, 8)),
            legend: rgb(0x1E, 0x22, 0x26),
            scale: rgb(0xFC, 0xA5, 0xA5),
        },
        knob: KnobLook {
            body: rgb(0x10, 0x10, 0x10),
            cap: rgb(0x1C, 0x1C, 0x1C),
            pointer: rgb(0xF1, 0xEC, 0xE0),
            shape: KnobShape::Round,
        },
        small: KnobLook {
            body: rgb(0x10, 0x10, 0x10),
            cap: rgb(0x1C, 0x1C, 0x1C),
            pointer: rgb(0xF1, 0xEC, 0xE0),
            shape: KnobShape::Pointer,
        },
        meter: Meter::Vu(Vu {
            face: rgb(0xEF, 0xE9, 0xD8),
            ink: rgb(0x22, 0x1C, 0x16),
            red: rgb(0xB0, 0x2A, 0x1E),
            bezel: rgb(0x0C, 0x0C, 0x0C),
            lit: false,
        }),
        plate: Some((rgb(0x17, 0x17, 0x17), rgb(0xE9, 0xE3, 0xD3))),
        lit: rgb(0xF5, 0x9E, 0x0B),
        ratio: RatioStyle::Knob,
        rules: [
            ANY_RATIO,
            Rule::Range(0.2, 100.0),
            Rule::Range(100.0, 4_000.0),
        ],
    },
    // Stress VCA: the modern character VCA compressor.
    Model {
        aspect: 6.2,
        ears: true,
        panel: Panel {
            top: rgb(0x13, 0x13, 0x14),
            foot: rgb(0x0A, 0x0A, 0x0B),
            brushed: None,
            legend: rgb(0xF2, 0xF2, 0xF2),
            scale: rgb(0xF9, 0x73, 0x16),
        },
        knob: KnobLook {
            body: rgb(0xE6, 0xDF, 0xCB),
            cap: rgb(0xF3, 0xEF, 0xE3),
            pointer: rgb(0x22, 0x22, 0x22),
            shape: KnobShape::Skirted,
        },
        small: BLACK_KNOB,
        meter: Meter::Ladder(rgb(0x3D, 0xD6, 0x5A), rgb(0xF0, 0x3A, 0x2E)),
        plate: None,
        lit: rgb(0xF0, 0x3A, 0x2E),
        ratio: RatioStyle::Lamps,
        rules: [
            ANY_RATIO,
            Rule::Range(0.02, 100.0),
            Rule::Range(10.0, 4_000.0),
        ],
    },
];

/// The ratios of the distortion face's ratio lamps.
const LAMP_RATIOS: [(f32, &str); 7] = [
    (1.0, "1:1"),
    (2.0, "2:1"),
    (3.0, "3:1"),
    (4.0, "4:1"),
    (6.0, "6:1"),
    (10.0, "10:1"),
    (20.0, "20:1"),
];

/// The steps of an LED ladder of the gain reduction, in dB.
const LADDER: [(f32, &str); 12] = [
    (1.0, "1"),
    (2.0, "2"),
    (3.0, "3"),
    (4.0, "4"),
    (6.0, "6"),
    (8.0, "8"),
    (10.0, "10"),
    (12.0, "12"),
    (15.0, "15"),
    (20.0, "20"),
    (25.0, "25"),
    (30.0, "30"),
];

/// The console EQ's panel and knobs.
const CONSOLE: Panel = Panel {
    top: rgb(0x6C, 0x80, 0x94),
    foot: rgb(0x58, 0x6B, 0x7F),
    brushed: None,
    legend: rgb(0xF2, 0xF5, 0xF7),
    scale: rgb(0xFB, 0xBF, 0x24),
};
const CONSOLE_KNOB: KnobLook = KnobLook {
    body: rgb(0x8E, 0x98, 0xA2),
    cap: rgb(0x8E, 0x98, 0xA2),
    pointer: rgb(0xF5, 0xF5, 0xF5),
    shape: KnobShape::Fluted,
};

/// The window under a knob, high, and the line between the knob and the
/// window: the scale's end words, or the value that the model uses.
const WINDOW: f32 = 17.0;
const NOTE: f32 = 13.0;

/// How a face fits its room: roomy, or compact (a touch screen or a
/// narrow card), where a scale has words at its ends and steps only, a
/// knob is smaller and the name plate is one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fit {
    compact: bool,
    touch: bool,
    /// A knob of the strip along the foot: no words over it.
    strip: bool,
}

impl Fit {
    /// The fit of a face `width` wide.
    fn of(ui: &Ui, width: f32) -> Self {
        let touch = Density::of(ui.ctx()) == Density::Touch;
        Self {
            compact: touch || width < 460.0,
            touch,
            strip: false,
        }
    }

    /// The room over a knob: its legend, and under it a band for the
    /// scale's words at the top of the knob, which the legend never enters.
    const fn over(self) -> f32 {
        LINE + if self.strip { 9.0 } else { 22.0 }
    }

    /// The room under a knob: the scale's end words (or the value that a
    /// model uses, in their place) and its window; the same in every fit.
    const UNDER: f32 = NOTE + WINDOW + 2.0;

    /// The room at each side of a knob for its scale's words.
    const fn side(self) -> f32 {
        if self.compact { 22.0 } else { 30.0 }
    }

    /// The least knob of the strip: on a touch screen it takes a finger in
    /// at least 40 px round its centre, drawn smaller.
    const fn least(self) -> f32 {
        if self.touch { 30.0 } else { 26.0 }
    }

    /// The least primary knob: larger than the strip's on a touch screen.
    const fn least_primary(self) -> f32 {
        if self.touch { 40.0 } else { 26.0 }
    }

    /// The height of the strip of the other controls: compact knobs with
    /// their end words, windows and notes.
    const fn strip(self) -> f32 {
        let strip = Self {
            compact: true,
            touch: self.touch,
            strip: true,
        };
        strip.over() + self.least() + Fit::UNDER + 1.0
    }

    /// The space round the parts of a panel.
    const fn pad(self) -> f32 {
        if self.touch {
            4.0
        } else if self.compact {
            8.0
        } else {
            14.0
        }
    }
}

/// The largest knob in a cell `size`, from `least` up to `most`.
fn diameter(fit: Fit, size: Vec2, (least, most): (f32, f32)) -> f32 {
    (size.x - 2.0 * fit.side())
        .min(size.y - fit.over() - Fit::UNDER)
        .clamp(least, most.max(least))
}

/// The parameters of the character compressor, found once.
#[derive(Clone, Copy)]
struct Params {
    model: &'static ParamDesc,
    threshold: &'static ParamDesc,
    ratio: &'static ParamDesc,
    attack: &'static ParamDesc,
    release: &'static ParamDesc,
    auto: &'static ParamDesc,
    makeup: &'static ParamDesc,
    colour: &'static ParamDesc,
    mix: &'static ParamDesc,
    key_hp: &'static ParamDesc,
    key_freq: &'static ParamDesc,
}

impl Params {
    fn of(fx: &FxInstance) -> Option<Self> {
        let find = |key: &str| fx.kind.params().iter().find(|desc| desc.key == key);
        Some(Self {
            model: find("model")?,
            threshold: find("threshold_db")?,
            ratio: find("ratio")?,
            attack: find("attack_ms")?,
            release: find("release_ms")?,
            auto: find("auto_release")?,
            makeup: find("makeup_db")?,
            colour: find("colour_percent")?,
            mix: find("mix_percent")?,
            key_hp: find("key_hp_enabled")?,
            key_freq: find("key_hp_freq_hz")?,
        })
    }
}

/// One knob on a face.
#[derive(Clone)]
struct Dial {
    desc: &'static ParamDesc,
    legend: Cow<'static, str>,
    /// A small knob (a utility control, or a strip control).
    small: bool,
    steps: Option<&'static [f32]>,
    words: Option<&'static [&'static str]>,
    /// The part of the range that the model uses: the knob travels over it.
    range: Option<(f32, f32)>,
    /// The value that the model uses, when the stored one is outside its
    /// part of the range.
    uses: Option<f32>,
    /// Words in the window in place of the reading.
    over: Option<&'static str>,
    /// False while its switch is off (Key HP's frequency with Key HP off,
    /// the release while Auto sets it): dim.
    active: bool,
    /// True: clockwise lowers the value ([`Knob::reversed`]).
    reversed: bool,
    /// The look of a switch of this many positions (the vari-mu's time
    /// constant): evenly spaced ticks, words at the ends. It stays
    /// continuous.
    positions: Option<u8>,
    /// The band that the knob edits, for the console EQ's selection.
    part: Option<usize>,
}

impl Dial {
    /// A plain knob of `desc` under `legend`.
    fn new(desc: &'static ParamDesc, legend: impl Into<Cow<'static, str>>) -> Self {
        Self {
            desc,
            legend: legend.into(),
            small: false,
            steps: None,
            words: None,
            range: None,
            uses: None,
            over: None,
            active: true,
            reversed: false,
            positions: None,
            part: None,
        }
    }

    /// The knob of `desc` as the model's `rule` reads it, at `value`.
    fn ruled(desc: &'static ParamDesc, legend: &'static str, rule: Rule, value: f32) -> Self {
        let mut dial = Self::new(desc, legend);
        match rule {
            Rule::Steps(steps) => dial.steps = Some(steps),
            Rule::Range(low, high) if low > desc.min || high < desc.max => {
                dial.range = Some((low, high));
                let used = value.clamp(low, high);
                dial.uses = ((used - value).abs() > 1e-4 * value.abs().max(1.0)).then_some(used);
            }
            Rule::Range(..) => {}
        }
        dial
    }

    fn small(mut self) -> Self {
        self.small = true;
        self
    }
}

/// An item of the strip of the other controls.
#[derive(Clone)]
enum Item {
    Dial(Dial),
    /// A switch as a push button with its words.
    Switch(&'static ParamDesc, &'static str),
}

/// The scale of a dial: its parameter's, over the model's part of it.
fn dial_scale(dial: &Dial) -> Scale {
    let mut scale = Scale::fx(dial.desc);
    if let Some((low, high)) = dial.range {
        scale.min = low;
        scale.max = high;
    }
    scale
}

/// The marks of a knob's scale: each step with its short number, or `count`
/// words round a continuous scale (the ends and the middle, or more on a
/// large knob) with ticks between.
fn marks(knob: &Knob<'_>, large: bool) -> Vec<(f32, String)> {
    if let Some(steps) = knob.steps {
        let count = steps.len();
        return (steps.iter().enumerate())
            .map(|(index, step)| {
                #[allow(clippy::cast_precision_loss, reason = "a few steps")]
                let place = index as f32 / (count - 1).max(1) as f32;
                let words = match knob.words {
                    Some(words) => short_words(words.get(index).copied().unwrap_or_default()),
                    None => short_number(*step),
                };
                // Many steps: words at the ends only.
                let shown = count <= 6 || index == 0 || index + 1 == count;
                (place, if shown { words } else { String::new() })
            })
            .collect();
    }
    // Round values of the scale (1, 2, 5 and their tens on a log scale; an
    // even step on a linear one), with words at the ends and, on a large
    // knob, at a few between.
    let scale = knob.scale;
    let mut values = round_values(
        scale.min,
        scale.max,
        scale.curve == crate::scale::Curve::Log,
    );
    if values
        .first()
        .is_none_or(|first| (first - scale.min).abs() > 1e-6)
    {
        values.insert(0, scale.min);
    }
    if values
        .last()
        .is_none_or(|last| (last - scale.max).abs() > 1e-6)
    {
        values.push(scale.max);
    }
    let most = if large { 5 } else { 3 };
    let every = (values.len().saturating_sub(1)).div_ceil(most - 1).max(1);
    let last = values.len() - 1;
    (values.iter().enumerate())
        .map(|(index, value)| {
            let worded =
                index == 0 || index == last || (index % every == 0 && last - index > every / 2);
            let words = if worded {
                short_number(*value)
            } else {
                String::new()
            };
            (knob.place(*value), words)
        })
        .collect()
}

/// The round values between `min` and `max`: on a log scale 1, 2 and 5
/// and their tens; on a linear one an even step of 1, 2, 2.5 or 5 and its
/// tens, about four steps across.
fn round_values(min: f32, max: f32, log: bool) -> Vec<f32> {
    let inside = |value: f32| value >= min - 1e-6 && value <= max + 1e-6;
    if log && min > 0.0 {
        #[allow(clippy::cast_possible_truncation, reason = "a few decades")]
        let (low, high) = (min.log10().floor() as i32, max.log10().ceil() as i32);
        let values: Vec<f32> = (low..=high)
            .flat_map(|decade| [1.0, 2.0, 5.0].map(|mantissa| mantissa * 10f32.powi(decade)))
            .filter(|value| inside(*value))
            .collect();
        return values;
    }
    let rough = (max - min) / 4.0;
    if rough <= 0.0 {
        return Vec::new();
    }
    let power = 10f32.powf(rough.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0]
        .into_iter()
        .map(|mantissa| mantissa * power)
        .find(|step| *step >= rough)
        .unwrap_or(10.0 * power);
    let mut value = (min / step).ceil() * step;
    let mut values = Vec::new();
    while value <= max + 1e-6 {
        values.push(value);
        value += step;
    }
    values
}

/// A number as a scale mark: no unit, few digits (`0.1`, `30`, `1.2k`).
fn short_number(value: f32) -> String {
    let magnitude = value.abs();
    if magnitude >= 1_000.0 {
        let kilo = value / 1_000.0;
        if (kilo - kilo.round()).abs() < 0.05 {
            format!("{kilo:.0}k")
        } else {
            format!("{kilo:.1}k")
        }
    } else if magnitude >= 10.0 || (value - value.round()).abs() < 0.01 {
        format!("{value:.0}")
    } else if magnitude >= 0.1 {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    }
}

/// A choice's label as a scale mark: `1.6 kHz` reads `1.6k`, `80 Hz` reads
/// `80`.
fn short_words(label: &str) -> String {
    label.replace(" kHz", "k").replace(" Hz", "")
}

/// A knob with its legend, scale and window in `cell`, its knob `d`
/// across: the legend at the top of the cell, the knob under it, the
/// window under the knob with the stored value and, where the model uses
/// another value, `→` and that value in the warn colour over the window
/// (in place of the end words).
/// A scale always has its step words, or at least its end words.
#[allow(
    clippy::too_many_arguments,
    reason = "one dial's place, look and facts"
)]
#[allow(
    clippy::too_many_lines,
    reason = "one dial: its legend, scale, knob, window and note"
)]
fn dial_ui(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    (cell, d, fit): (Rect, f32, Fit),
    dial: &Dial,
    (look, panel, ink): (&KnobLook, &Panel, Color32),
) {
    let fx = controls.fx;
    let desc = dial.desc;
    let control = Knob {
        id: super::face_id(fx.id, desc.id),
        pending: super::drag_id(fx.id, desc.id),
        name: &dial.legend,
        full: desc.name,
        value: value_of(controls.values, desc),
        scale: dial_scale(dial),
        reset: desc.default,
        enabled: controls.editable,
        steps: dial.steps,
        words: dial.words,
        over: dial.over,
        active: dial.active,
        reversed: dial.reversed,
    };
    let large = !fit.compact && d >= 56.0;
    let all = match dial.positions {
        // A switch's positions: ticks evenly round, numbered from 1 as on
        // the original (the window has the value).
        Some(count) => {
            let count = count.max(2);
            (0..count)
                .map(|index| {
                    let place = f32::from(index) / f32::from(count - 1);
                    (place, (index + 1).to_string())
                })
                .collect()
        }
        None => marks(&control, large),
    };
    let last = all.len().saturating_sub(1);
    let width = |text: &str| text_width(ui, text, Role::MonoSmall);
    // The end words stand beside the knob: both show, or neither. The knob
    // gives up to a quarter of its size to make room for them.
    let ends = width(&all[0].1).max(width(&all[last].1)) + 4.0;
    let d = if (cell.width() - d) / 2.0 < ends {
        (cell.width() - 2.0 * ends).max(d * 0.75).min(d)
    } else {
        d
    };
    let ends_fit = (cell.width() - d) / 2.0 >= ends;
    // The legend, knob and window stand in the middle of a tall cell.
    let spare = ((cell.height() - fit.over() - d - Fit::UNDER) / 2.0).max(0.0);
    let center = Pos2::new(cell.center().x, cell.top() + spare + fit.over() + d / 2.0);
    let ink = if dial.active {
        ink
    } else {
        ink.gamma_multiply(0.55)
    };
    legend(
        ui,
        Pos2::new(center.x, center.y - d / 2.0 - fit.over() + LINE / 2.0),
        Align2::CENTER_CENTER,
        &dial.legend,
        if dial.small {
            Role::Label
        } else {
            Role::Strong
        },
        ink,
        cell.width(),
    );
    let dial_rect = Rect::from_center_size(center, Vec2::splat(d));
    // A stepped knob has its step words (its end and middle steps in a
    // tight cell); a continuous one its end words, and on a large knob
    // some between, so its direction reads. Where the model uses another
    // value, that value is between the end words, under the knob (the
    // hover gives the range). The words stay in
    // the band over the knob that its legend does not enter ([`Fit::over`]).
    let widest = all.iter().map(|(_, text)| width(text)).fold(0.0, f32::max);
    let tight = (cell.width() - d) / 2.0 < widest + 8.0;
    let marks: Vec<(f32, &str)> = (all.iter().enumerate())
        .map(|(index, (place, text))| {
            let end = index == 0 || index == last;
            let shown = if end {
                ends_fit
            } else if control.steps.is_some() {
                // Thinned evenly in a tight cell: every second step.
                !tight || index % last.div_ceil(2).max(1) == 0
            } else {
                large
            };
            (*place, if shown { text.as_str() } else { "" })
        })
        .collect();
    let scale_panel = Panel {
        legend: ink,
        ..*panel
    };
    paint_scale(ui, center, d / 2.0, &marks, None, &scale_panel);
    let window_width = (d + 30.0).max(64.0).min(cell.width() - 4.0);
    let reading = Rect::from_center_size(
        Pos2::new(center.x, dial_rect.bottom() + NOTE + WINDOW / 2.0),
        Vec2::new(window_width, WINDOW),
    );
    let turned = knob::knob(ui, dial_rect, reading, &control, look);
    if let Some(used) = dial.uses {
        ui.painter().rect_stroke(
            reading,
            crate::theme::radius::SMALL,
            egui::Stroke::new(1.0, Token::Warn.color()),
            egui::StrokeKind::Outside,
        );
        // Between the end words over the window, so a finger with no hover
        // sees it too: with its unit where that fits between them.
        let whole = format!("\u{2192} {}", Scale::fx(desc).label(used));
        let words = if text_width(ui, &whole, Role::MonoSmall) + 4.0 <= d {
            whole
        } else {
            format!("\u{2192} {}", short_number(used))
        };
        crate::theme::widgets::paint_text(
            ui,
            Pos2::new(center.x, reading.top() - NOTE / 2.0),
            Align2::CENTER_CENTER,
            &words,
            Role::MonoSmall,
            Token::Warn,
            cell.width(),
        );
        ui.interact(
            reading.union(reading.translate(Vec2::new(0.0, -NOTE))),
            Id::new(("fx-face-note", fx.id, desc.id)),
            Sense::hover(),
        )
        .on_hover_text(format!(
            "{}: {} stored; this model uses {} (its range is {} to {})",
            desc.name,
            Scale::fx(desc).label(control.value),
            Scale::fx(desc).label(used),
            Scale::fx(desc).label(dial.range.map_or(desc.min, |range| range.0)),
            Scale::fx(desc).label(dial.range.map_or(desc.max, |range| range.1)),
        ));
    }
    if let Some(new) = turned.value {
        cx.set(ParamRef::Fx(fx.id, desc.id), ParamValue::Number(new));
        // The view's graph follows the knob before the engine answers.
        ui.data_mut(|data| {
            data.insert_temp(handle_id(fx.id, desc.id), Scale::fx(desc).position(new))
        });
    }
    if turned.touched {
        if let Some(part) = dial.part {
            select_part(ui, fx.id, part);
        }
        if dial.steps.is_none() && Density::of(ui.ctx()) == Density::Touch {
            let face = super::FaceTouch {
                scale: control.scale,
                reversed: dial.reversed,
                legend: dial.legend.to_string(),
                model: model_value(controls),
            };
            let param = desc.id;
            super::touch(
                ui,
                fx.id,
                super::Touched {
                    param,
                    face: Some(face),
                },
            );
        }
    }
}

/// A push button on a face for the switch `desc`, in `rect`.
fn button_ui(
    ui: &Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    desc: &ParamDesc,
    rect: Rect,
    (words, lit): (&str, Color32),
) {
    let fx = controls.fx;
    let on = value_of(controls.values, desc) >= 0.5;
    let sense = if controls.editable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(
        Density::of(ui.ctx()).hit(rect),
        Id::new(("fx-face-button", fx.id, desc.id)),
        sense,
    );
    paint_button(
        ui,
        rect,
        words,
        (on, controls.editable, response.hovered()),
        lit,
    );
    crate::theme::widgets::focus_outline(ui, &response, rect);
    let state = if on { "on" } else { "off" };
    let response = response.on_hover_text(format!("{}: {state}", desc.name));
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, controls.editable, on, desc.name)
    });
    if response.clicked() {
        cx.set(
            ParamRef::Fx(fx.id, desc.id),
            ParamValue::Number(if on { 0.0 } else { 1.0 }),
        );
    }
}

/// The face's In button for the effect's bypass (the bus face's): lit
/// while the effect is in. It sends the same bypass as the title row's.
fn bypass_ui(ui: &Ui, cx: &mut Cx<'_>, controls: &Controls<'_>, rect: Rect, lit: Color32) {
    let fx = controls.fx;
    let on = !fx.bypass;
    let sense = if controls.editable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(
        Density::of(ui.ctx()).hit(rect),
        Id::new(("fx-face-in", fx.id)),
        sense,
    );
    paint_button(
        ui,
        rect,
        "In",
        (on, controls.editable, response.hovered()),
        lit,
    );
    crate::theme::widgets::focus_outline(ui, &response, rect);
    let response = response.on_hover_text("In: the effect acts; out, it is bypassed");
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, controls.editable, on, "In")
    });
    if response.clicked() {
        cx.set(ParamRef::FxBypass(fx.id), ParamValue::Switch(on));
    }
}

/// The state of `fx` on a panel at `at` (the lamp's centre): a lamp and a
/// word: `In`, `Bypassed` or `Disabled`.
fn state_lamp(ui: &Ui, at: Pos2, fx: &FxInstance, ink: Color32) {
    let (word, lit) = if fx.disabled {
        ("Disabled", false)
    } else if fx.bypass {
        ("Bypassed", false)
    } else {
        ("In", true)
    };
    paint_lamp(ui.painter(), at, 8.0, (lit, rgb(0x34, 0xD3, 0x99)));
    legend(
        ui,
        at + Vec2::new(9.0, 0.0),
        Align2::LEFT_CENTER,
        word,
        Role::Label,
        ink,
        80.0,
    );
}

/// The name plate of a face at `at`: the model's name, large, with its
/// shadow, and `kind` in small words under it (or beside it, where the
/// face has no room under). Returns its rectangle.
fn name_plate(
    ui: &Ui,
    at: Pos2,
    (name, kind, beside): (&str, &str, bool),
    size: f32,
    ink: Color32,
) -> Rect {
    let mut font = Role::Wordmark.font();
    font.size = size;
    let painter = ui.painter();
    // Shaped once, painted as the shadow and as the ink.
    let plate = painter.layout_no_wrap(name.to_owned(), font, Color32::PLACEHOLDER);
    let size = plate.size();
    painter.galley_with_override_text_color(
        at + Vec2::new(0.0, 1.0),
        plate.clone(),
        Color32::from_black_alpha(150),
    );
    painter.galley_with_override_text_color(at, plate, ink);
    let mut rect = Rect::from_min_size(at, size);
    if !kind.is_empty() {
        let (words_at, align) = if beside {
            (
                at + Vec2::new(size.x + 8.0, size.y - 4.0),
                Align2::LEFT_BOTTOM,
            )
        } else {
            (at + Vec2::new(0.0, size.y + 1.0), Align2::LEFT_TOP)
        };
        let under = legend(ui, words_at, align, kind, Role::Label, ink, 400.0);
        rect = rect.union(under);
    }
    rect
}

/// The threshold lamps of a VCA face in `rect`: `Below`, `Over` and `Above`
/// the threshold, from the detector level that the engine meters.
fn threshold_lamps(ui: &Ui, rect: Rect, (detector, threshold): (Option<f32>, f32), ink: Color32) {
    let lamps = [
        (
            "Below",
            rgb(0x3D, 0xD6, 0x5A),
            detector.is_some_and(|db| db < threshold - 1.0),
        ),
        (
            "Over",
            rgb(0xF5, 0x9E, 0x0B),
            detector.is_some_and(|db| (db - threshold).abs() <= 1.0),
        ),
        (
            "Above",
            rgb(0xF0, 0x3A, 0x2E),
            detector.is_some_and(|db| db > threshold + 1.0),
        ),
    ];
    let pitch = rect.width() / 3.0;
    for (index, (word, colour, lit)) in lamps.into_iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "three lamps")]
        let x = rect.left() + pitch * (index as f32 + 0.5);
        let lamp = Pos2::new(x, rect.top() + 8.0);
        paint_lamp(ui.painter(), lamp, 7.0, (lit, colour));
        legend(
            ui,
            Pos2::new(x, lamp.y + 8.0),
            Align2::CENTER_TOP,
            word,
            Role::MonoSmall,
            ink,
            pitch,
        );
    }
}

/// The ratio of a FET face as a column of push buttons in `rect`, one per
/// step, the highest at the top: a click sets that step.
fn ratio_buttons(
    ui: &Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    (rect, desc, steps): (Rect, &ParamDesc, &[f32]),
    (ink, lit): (Color32, Color32),
) {
    let fx = controls.fx;
    let value = value_of(controls.values, desc);
    let current = knob::nearest_step(steps, value);
    legend(
        ui,
        Pos2::new(rect.center().x, rect.top()),
        Align2::CENTER_TOP,
        "Ratio",
        Role::Label,
        ink,
        rect.width() + 20.0,
    );
    let top = rect.top() + LINE + 2.0;
    #[allow(clippy::cast_precision_loss, reason = "a few steps")]
    let pitch = (rect.bottom() - top) / steps.len().max(1) as f32;
    let height = (pitch - 4.0).clamp(14.0, 26.0);
    for (row, (index, step)) in steps.iter().enumerate().rev().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "a few steps")]
        let place = Rect::from_center_size(
            Pos2::new(rect.center().x, top + pitch * (row as f32 + 0.5)),
            Vec2::new(rect.width().min(58.0), height),
        );
        let sense = if controls.editable {
            Sense::click()
        } else {
            Sense::hover()
        };
        // A finger's width, but no higher than its pitch: a button never
        // takes its neighbour's tap.
        let area = Rect::from_center_size(
            place.center(),
            Vec2::new(
                Density::of(ui.ctx()).hit(place).width(),
                pitch.max(place.height()),
            ),
        );
        let response = ui.interact(area, Id::new(("fx-face-ratio", fx.id, index)), sense);
        let on = index == current;
        let words = short_number(*step);
        paint_button(
            ui,
            place,
            &words,
            (on, controls.editable, response.hovered()),
            lit,
        );
        crate::theme::widgets::focus_outline(ui, &response, place);
        let spoken = format!("{}: {}", desc.name, Scale::fx(desc).label(*step));
        let response = response.on_hover_text(&spoken);
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::RadioButton,
                controls.editable,
                on,
                &spoken,
            )
        });
        if response.clicked() && !on {
            cx.set(ParamRef::Fx(fx.id, desc.id), ParamValue::Number(*step));
            super::sent(ui, fx.id, desc, *step);
        }
    }
}

/// The ratio of the distortion face as a row of lamps with their ratios in
/// `rect`: the lamp of the nearest ratio is lit, a click on a ratio sets
/// it, and the exact ratio is in a box at the right that moves it between
/// the lamps.
fn ratio_lamps(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    (rect, desc): (Rect, &'static ParamDesc),
    (ink, lit): (Color32, Color32),
) {
    let fx = controls.fx;
    let value = value_of(controls.values, desc);
    let ratios: Vec<f32> = LAMP_RATIOS.iter().map(|(ratio, _)| *ratio).collect();
    let current = knob::nearest_step(&ratios, value);
    let window = 64.0;
    let lamps = Rect::from_min_max(
        rect.min,
        Pos2::new(rect.right() - window - 6.0, rect.bottom()),
    );
    #[allow(clippy::cast_precision_loss, reason = "seven lamps")]
    let pitch = lamps.width() / LAMP_RATIOS.len() as f32;
    let narrow = pitch < text_width(ui, "10:1", Role::MonoSmall) + 4.0;
    for (index, (ratio, words)) in LAMP_RATIOS.iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "seven lamps")]
        let x = lamps.left() + pitch * (index as f32 + 0.5);
        let lamp = Pos2::new(x, lamps.center().y + 6.0);
        let place = Rect::from_center_size(
            Pos2::new(x, lamps.center().y),
            Vec2::new(pitch, lamps.height()),
        );
        let sense = if controls.editable {
            Sense::click()
        } else {
            Sense::hover()
        };
        // A finger's height, but no wider than its pitch: a lamp never
        // takes its neighbour's tap.
        let area = Rect::from_center_size(
            place.center(),
            Vec2::new(pitch, Density::of(ui.ctx()).hit(place).height()),
        );
        let response = ui.interact(area, Id::new(("fx-face-ratio-lamp", fx.id, index)), sense);
        let on = index == current;
        paint_lamp(ui.painter(), lamp, 7.0, (on, lit));
        crate::theme::widgets::focus_outline(ui, &response, place.shrink2(Vec2::new(2.0, 0.0)));
        let shown = if narrow {
            words.trim_end_matches(":1")
        } else {
            words
        };
        legend(
            ui,
            Pos2::new(x, lamp.y - 7.0),
            Align2::CENTER_BOTTOM,
            shown,
            Role::MonoSmall,
            ink,
            pitch + 4.0,
        );
        let spoken = format!("{}: {}", desc.name, Scale::fx(desc).label(*ratio));
        let response = response.on_hover_text(&spoken);
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::RadioButton,
                controls.editable,
                on,
                &spoken,
            )
        });
        if response.clicked() && (value - ratio).abs() > 1e-3 {
            cx.set(ParamRef::Fx(fx.id, desc.id), ParamValue::Number(*ratio));
            super::sent(ui, fx.id, desc, *ratio);
        }
    }
    legend(
        ui,
        Pos2::new(lamps.left(), rect.bottom()),
        Align2::LEFT_BOTTOM,
        "Ratio",
        Role::Label,
        ink,
        80.0,
    );
    // The exact ratio in a box that drags, takes the wheel and types, as a
    // value box does: the values between the lamps.
    let reading = Rect::from_center_size(
        Pos2::new(rect.right() - window / 2.0, lamps.center().y),
        Vec2::new(window, value_box::height(ui.ctx())),
    );
    let turned = value_box::value_box(
        ui,
        reading,
        &value_box::ValueBox {
            id: super::drag_id(fx.id, desc.id),
            name: "",
            full: desc.name,
            value,
            scale: Scale::fx(desc),
            reset: desc.default,
            enabled: controls.editable,
            active: true,
            colour: lit,
        },
    );
    if let Some(new) = turned.value {
        cx.set(ParamRef::Fx(fx.id, desc.id), ParamValue::Number(new));
        ui.data_mut(|data| {
            data.insert_temp(handle_id(fx.id, desc.id), Scale::fx(desc).position(new))
        });
    }
    if turned.touched && Density::of(ui.ctx()) == Density::Touch {
        let param = desc.id;
        super::touch(ui, fx.id, super::Touched { param, face: None });
    }
}

/// The strip of the other controls along the foot of a panel, in `rect`: a
/// plain band, its items side by side, small knobs and push buttons.
fn strip_ui(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    (rect, fit): (Rect, Fit),
    items: &[Item],
    model: (&Panel, &KnobLook, Color32),
) {
    let (panel, look, lit) = model;
    paint_strip(ui, rect);
    let ink = panel.legend;
    #[allow(clippy::cast_precision_loss, reason = "a few items")]
    let pitch = rect.width() / items.len().max(1) as f32;
    let strip_fit = Fit {
        compact: true,
        strip: true,
        ..fit
    };
    for (index, item) in items.iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "a few items")]
        let cell = Rect::from_min_size(
            Pos2::new(rect.left() + pitch * index as f32, rect.top() + 3.0),
            Vec2::new(pitch, rect.height() - 3.0),
        );
        match item {
            Item::Dial(dial) => {
                let d = diameter(
                    strip_fit,
                    cell.size(),
                    (fit.least(), if fit.touch { 36.0 } else { 30.0 }),
                );
                dial_ui(
                    ui,
                    cx,
                    controls,
                    (cell, d, strip_fit),
                    dial,
                    (look, panel, ink),
                );
            }
            Item::Switch(desc, words) => {
                // Its words never wrap: a button keeps their width and its
                // lamp's where its cell is narrower.
                let words_width = text_width(ui, words, Role::Label);
                let width = (words_width + 34.0)
                    .min(cell.width() - 6.0)
                    .max(words_width + 22.0);
                let button = Rect::from_center_size(cell.center(), Vec2::new(width, 22.0));
                let button = button.translate(Vec2::new(
                    (rect.right() - 2.0 - button.right()).min(0.0),
                    0.0,
                ));
                button_ui(ui, cx, controls, desc, button, (words, lit));
            }
        }
    }
}

/// The plain band of a strip along the foot of a panel, in `rect`.
fn paint_strip(ui: &Ui, rect: Rect) {
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        crate::theme::radius::SMALL,
        Color32::from_black_alpha(46),
    );
    painter.hline(
        rect.x_range(),
        rect.top(),
        egui::Stroke::new(1.0, Color32::from_black_alpha(120)),
    );
    painter.hline(
        rect.x_range(),
        rect.top() + 1.0,
        egui::Stroke::new(1.0, Color32::from_white_alpha(20)),
    );
}

/// The places of a face's parts in its main part.
#[derive(Default)]
struct Places {
    /// The name plate's top left, its size, and whether its kind goes
    /// beside the name (not under it).
    plate: Option<(Pos2, f32, bool)>,
    /// The state lamp's centre.
    state: Option<Pos2>,
    meter: Option<Rect>,
    lamps: Option<Rect>,
    ratio: Option<Rect>,
    /// A cell for each primary dial, in order.
    cells: Vec<Rect>,
    /// The Auto button by the release, where the original has it there.
    auto: Option<Rect>,
    /// The face's In button (the effect's bypass).
    bypass: Option<Rect>,
}

/// `rect` cut across into parts of the given shares.
fn columns(rect: Rect, shares: &[f32]) -> Vec<Rect> {
    let total: f32 = shares.iter().sum();
    let mut left = rect.left();
    shares
        .iter()
        .map(|share| {
            let width = rect.width() * share / total;
            let part =
                Rect::from_min_size(Pos2::new(left, rect.top()), Vec2::new(width, rect.height()));
            left += width;
            part
        })
        .collect()
}

/// `rect` cut down into parts of the given shares.
fn rows(rect: Rect, shares: &[f32]) -> Vec<Rect> {
    let total: f32 = shares.iter().sum();
    let mut top = rect.top();
    shares
        .iter()
        .map(|share| {
            let height = rect.height() * share / total;
            let part =
                Rect::from_min_size(Pos2::new(rect.left(), top), Vec2::new(rect.width(), height));
            top += height;
            part
        })
        .collect()
}

/// The primary dials of `index` (each model's own controls, in the
/// original's order), its ratio style's place, and the items of its strip.
#[allow(clippy::too_many_lines, reason = "the controls of eight models")]
fn controls_of(
    index: usize,
    p: &Params,
    values: &[(lambda_model::ParamId, f32)],
) -> (Vec<Dial>, Vec<Item>) {
    let model = &MODELS[index];
    let value = |desc: &ParamDesc| value_of(values, desc);
    let ratio = Dial::ruled(p.ratio, "Ratio", model.rules[0], value(p.ratio));
    let attack = Dial::ruled(p.attack, "Attack", model.rules[1], value(p.attack));
    let mut release = Dial::ruled(p.release, "Release", model.rules[2], value(p.release));
    if value(p.auto) >= 0.5 {
        release.over = Some("Auto");
        release.uses = None;
        release.active = false;
    }
    let colour = Dial::new(p.colour, if index == 7 { "Drive" } else { "Colour" }).small();
    let mix = Dial::new(p.mix, "Mix").small();
    let mut key = Dial::new(p.key_freq, "Key HP").small();
    key.active = value(p.key_hp) >= 0.5;
    let auto = Item::Switch(p.auto, "Auto");
    let key_in = Item::Switch(p.key_hp, "Key HP");
    let threshold = Dial::new(p.threshold, "Threshold");
    let makeup = |legend: &'static str| Dial::new(p.makeup, legend);
    let small = |dial: Dial| Item::Dial(dial.small());
    match index {
        // VCA 160 and VU 60: threshold, compression, output gain.
        0 | 1 => (
            vec![
                threshold,
                Dial {
                    legend: "Compression".into(),
                    ..ratio
                },
                makeup("Output gain"),
            ],
            vec![
                small(attack),
                small(release),
                auto,
                Item::Dial(colour),
                Item::Dial(mix),
                Item::Dial(key),
                key_in,
            ],
        ),
        // Console Bus: threshold and make-up over stepped attack, release, ratio.
        2 => (
            vec![threshold, makeup("Make-up"), attack, release, ratio],
            vec![Item::Dial(colour), Item::Dial(mix), Item::Dial(key), key_in],
        ),
        // FET 76: the two large knobs, then small attack and release, fastest
        // fully clockwise as on the original; the ratio is its buttons.
        3 => (
            vec![
                threshold,
                makeup("Output"),
                Dial {
                    reversed: true,
                    ..attack.small()
                },
                Dial {
                    reversed: true,
                    ..release.small()
                },
            ],
            vec![
                auto,
                Item::Dial(colour),
                Item::Dial(mix),
                Item::Dial(key),
                key_in,
            ],
        ),
        // Opto 2A: gain and peak reduction.
        4 => (
            vec![
                makeup("Gain"),
                // The original's peak reduction turns up for more
                // reduction: a threshold from the other side.
                Dial {
                    legend: "Peak reduction".into(),
                    reversed: true,
                    ..threshold
                },
            ],
            vec![
                small(ratio),
                small(attack),
                small(release),
                auto,
                Item::Dial(colour),
                Item::Dial(mix),
                Item::Dial(key),
                key_in,
            ],
        ),
        // Blue Opto: a row of pointer knobs; its threshold runs 0 to -40
        // clockwise, as on the original.
        5 => (
            vec![
                Dial {
                    reversed: true,
                    ..threshold
                },
                ratio,
                attack,
                release,
                makeup("Gain"),
            ],
            vec![
                auto,
                Item::Dial(colour),
                Item::Dial(mix),
                Item::Dial(key),
                key_in,
            ],
        ),
        // Vari-Mu 67: big threshold and output, pointer knobs for the times;
        // the original has no ratio control, so Ratio is in the strip.
        6 => (
            vec![
                // More compression clockwise, as on the original.
                Dial {
                    reversed: true,
                    ..threshold
                },
                makeup("Output"),
                // The original's time-constant switch: six positions.
                Dial {
                    positions: Some(6),
                    ..attack.small()
                },
                Dial {
                    positions: Some(6),
                    ..release.small()
                },
            ],
            vec![
                auto,
                small(ratio),
                Item::Dial(colour),
                Item::Dial(mix),
                Item::Dial(key),
                key_in,
            ],
        ),
        // Stress VCA: four large knobs; the ratio is its lamps.
        _ => (
            vec![threshold, attack, release, makeup("Output")],
            vec![
                Item::Dial(colour),
                Item::Dial(mix),
                auto,
                Item::Dial(key),
                key_in,
            ],
        ),
    }
}

/// The places of the parts of model `index` in its main part `main`.
fn places_of(index: usize, main: Rect, fit: Fit) -> Places {
    let pad = fit.pad();
    let main = main.shrink(pad);
    let plate_size = if fit.compact { 17.0 } else { 22.0 };
    let mut places = Places::default();
    match index {
        0 => {
            let parts = columns(main, &[0.2, 0.15, 0.15, 0.15, 0.35]);
            let left = rows(parts[0], &[0.5, 0.5]);
            places.plate = Some((left[0].min, plate_size, false));
            places.lamps = Some(left[1].shrink2(Vec2::new(2.0, 4.0)));
            places.cells = parts[1..4].to_vec();
            let right = rows(parts[4].shrink2(Vec2::new(pad, 0.0)), &[0.6, 0.4]);
            places.meter = Some(right[0]);
            places.state = Some(right[1].left_center() + Vec2::new(5.0, 0.0));
        }
        1 => {
            let parts = rows(main, &[0.5, 0.5]);
            let top = columns(parts[0], &[0.3, 0.7]);
            places.plate = Some((top[0].min, plate_size, false));
            let side = rows(top[0], &[0.45, 0.35, 0.2]);
            places.lamps = Some(side[1].shrink2(Vec2::new(0.0, 2.0)));
            places.state = Some(side[2].left_center() + Vec2::new(5.0, 0.0));
            places.meter = Some(top[1].shrink2(Vec2::new(pad, 2.0)));
            places.cells = columns(parts[1], &[1.0, 1.0, 1.0]);
        }
        2 => {
            let parts = columns(main, &[0.32, 0.68]);
            let left = rows(parts[0], &[0.22, 0.78]);
            places.plate = Some((left[0].min, plate_size, false));
            places.meter = Some(left[1].shrink2(Vec2::new(pad * 0.5, 2.0)));
            let right = rows(parts[1], &[0.5, 0.5]);
            let top = columns(right[0], &[0.4, 0.4, 0.2]);
            let bottom = columns(right[1], &[0.3, 0.3, 0.12, 0.28]);
            places.cells = vec![top[0], top[1], bottom[0], bottom[1], bottom[3]];
            places.bypass = Some(Rect::from_center_size(
                top[2].center(),
                Vec2::new(54.0, 24.0),
            ));
            // The In button shows the state; a lamp only says Disabled.
            places.state = Some(top[2].center() + Vec2::new(-24.0, 28.0));
            places.auto = Some(Rect::from_center_size(
                bottom[2].center(),
                Vec2::new(54.0, 22.0),
            ));
        }
        3 => {
            let parts = columns(main, &[0.2, 0.2, 0.22, 0.09, 0.29]);
            places.cells = vec![parts[0], parts[1]];
            // The small attack and release side by side, low in the middle.
            let times = rows(parts[2], &[0.15, 0.85]);
            places.cells.extend(columns(times[1], &[1.0, 1.0]));
            places.ratio = Some(parts[3].shrink2(Vec2::new(2.0, 0.0)));
            let right = rows(parts[4].shrink2(Vec2::new(pad, 0.0)), &[0.78, 0.22]);
            places.meter = Some(right[0]);
            places.plate = Some((right[1].min + Vec2::new(0.0, 2.0), plate_size * 0.8, false));
            places.state = Some(right[1].right_center() - Vec2::new(70.0, 0.0));
        }
        4 => {
            let parts = columns(main, &[0.26, 0.48, 0.26]);
            let middle = rows(parts[1], &[0.2, 0.8]);
            places.plate = Some((middle[0].min, plate_size, true));
            places.state = Some(middle[0].right_center() - Vec2::new(64.0, 0.0));
            places.meter = Some(middle[1].shrink2(Vec2::new(pad, 2.0)));
            places.cells = vec![parts[0], parts[2]];
        }
        5 => {
            let parts = columns(main, &[0.64, 0.36]);
            let left = rows(parts[0], &[0.2, 0.8]);
            places.plate = Some((left[0].min, plate_size, true));
            places.state = Some(left[0].right_center() - Vec2::new(74.0, 0.0));
            places.cells = columns(left[1], &[1.0, 1.0, 1.0, 1.0, 1.0]);
            places.meter = Some(parts[1].shrink2(Vec2::new(pad, pad * 0.5)));
        }
        6 => {
            let parts = columns(main, &[0.42, 0.58]);
            let left = rows(parts[0], &[0.14, 0.7, 0.16]);
            places.plate = Some((left[0].min, plate_size, false));
            places.meter = Some(left[1].shrink2(Vec2::new(2.0, 2.0)));
            places.state = Some(left[2].left_center() + Vec2::new(5.0, 0.0));
            let right = rows(parts[1], &[0.56, 0.44]);
            let top = columns(right[0], &[1.0, 1.0]);
            let bottom = columns(right[1], &[1.0, 1.0]);
            places.cells = vec![top[0], top[1], bottom[0], bottom[1]];
        }
        _ => {
            let parts = columns(main, &[0.42, 0.58]);
            let left = rows(parts[0], &[0.34, 0.33, 0.33]);
            places.plate = Some((left[0].min, plate_size, false));
            places.state = Some(left[0].right_center() - Vec2::new(80.0, 0.0));
            places.meter = Some(left[1].shrink2(Vec2::new(0.0, 2.0)));
            places.ratio = Some(left[2].shrink2(Vec2::new(0.0, 2.0)));
            places.cells = columns(parts[1], &[1.0, 1.0, 1.0, 1.0]);
        }
    }
    places
}

/// The places of a compact face (a touch screen, a short card): its main
/// part in one row, so a readable history fits under the face. The meter stays at
/// the original's side; the Bus's In and Auto go to the strip.
fn row_places(index: usize, main: Rect, fit: Fit) -> Places {
    let pad = fit.pad();
    let inner = main.shrink(pad);
    let plate = 17.0;
    let mut places = Places::default();
    match index {
        1 => {
            let parts = columns(inner, &[0.22, 0.26, 0.52]);
            let left = rows(parts[0], &[0.3, 0.45, 0.25]);
            places.plate = Some((left[0].min, plate, false));
            places.lamps = Some(left[1].shrink2(Vec2::new(0.0, 2.0)));
            places.state = Some(left[2].left_center() + Vec2::new(5.0, 0.0));
            places.meter = Some(parts[1].shrink2(Vec2::new(4.0, 2.0)));
            places.cells = columns(parts[2], &[1.0, 1.0, 1.0]);
        }
        2 => {
            let parts = columns(inner, &[0.2, 0.8]);
            let left = rows(parts[0], &[0.22, 0.78]);
            places.plate = Some((left[0].min, plate, false));
            // The In button stays a switch, at the plate's right.
            places.bypass = Some(Rect::from_min_size(
                Pos2::new(left[0].right() - 46.0, left[0].top()),
                Vec2::new(44.0, 22.0),
            ));
            // The state lamp (`Disabled`) under the name plate, clear of
            // the In switch.
            places.state = Some(left[1].left_top() + Vec2::new(5.0, 6.0));
            places.meter = Some(left[1].shrink2(Vec2::new(2.0, 2.0)));
            places.cells = columns(parts[1], &[1.0, 1.0, 1.0, 1.0, 1.0]);
        }
        5 => {
            let parts = columns(inner, &[0.72, 0.28]);
            places.cells = columns(parts[0], &[1.0, 1.0, 1.0, 1.0, 1.0]);
            let right = rows(parts[1].shrink2(Vec2::new(4.0, 0.0)), &[0.22, 0.18, 0.6]);
            places.plate = Some((right[0].min, plate, false));
            places.state = Some(right[1].left_center() + Vec2::new(5.0, 0.0));
            places.meter = Some(right[2]);
        }
        6 => {
            let parts = columns(inner, &[0.28, 0.72]);
            let left = rows(parts[0], &[0.2, 0.62, 0.18]);
            places.plate = Some((left[0].min, plate, false));
            places.meter = Some(left[1].shrink2(Vec2::new(2.0, 2.0)));
            places.state = Some(left[2].left_center() + Vec2::new(5.0, 0.0));
            places.cells = columns(parts[1], &[1.2, 1.2, 1.0, 1.0]);
        }
        // VCA 160, FET 76, Opto 2A and Stress VCA are one row already.
        _ => return places_of(index, main, fit),
    }
    places
}

/// The places of a face on a phone: one column, the name plate, the meter,
/// the lamps or the ratio, then the primary dials two in a row.
fn portrait_places(index: usize, main: Rect, fit: Fit, count: usize) -> Places {
    let main = main.shrink(fit.pad());
    let mut places = Places {
        plate: Some((main.min, 17.0, false)),
        state: Some(main.right_top() + Vec2::new(-70.0, 10.0)),
        ..Places::default()
    };
    let mut top = main.top() + 30.0;
    let model = &MODELS[index];
    let meter_height = match model.meter {
        Meter::Vu(_) => (main.width() * 0.42).min(120.0),
        Meter::Ladder(..) => 30.0,
    };
    places.meter = Some(Rect::from_min_size(
        Pos2::new(main.left(), top),
        Vec2::new(main.width(), meter_height),
    ));
    top += meter_height + 8.0;
    if matches!(index, 0 | 1) {
        places.lamps = Some(Rect::from_min_size(
            Pos2::new(main.left(), top),
            Vec2::new(main.width(), 30.0),
        ));
        top += 34.0;
    }
    match model.ratio {
        RatioStyle::Buttons => {
            places.ratio = Some(Rect::from_min_size(
                Pos2::new(main.left(), top),
                Vec2::new(64.0, 4.0 * 34.0 + LINE),
            ));
            top += 4.0 * 34.0 + LINE + 6.0;
        }
        RatioStyle::Lamps => {
            places.ratio = Some(Rect::from_min_size(
                Pos2::new(main.left(), top),
                Vec2::new(main.width(), 40.0),
            ));
            top += 44.0;
        }
        RatioStyle::Knob => {}
    }
    let cell = Vec2::new(main.width() / 2.0, portrait_cell(fit));
    for at in 0..count {
        #[allow(clippy::cast_precision_loss, reason = "a few cells")]
        let place = Pos2::new(
            main.left() + cell.x * (at % 2) as f32,
            top + cell.y * (at / 2) as f32,
        );
        places.cells.push(Rect::from_min_size(place, cell));
    }
    if index == 2 {
        // The bus face's In and Auto stay, as buttons under its dials.
        #[allow(clippy::cast_precision_loss, reason = "a few rows")]
        let y = top + cell.y * count.div_ceil(2) as f32 + 4.0;
        places.bypass = Some(Rect::from_min_size(
            Pos2::new(main.left(), y),
            Vec2::new(64.0, 24.0),
        ));
        places.auto = Some(Rect::from_min_size(
            Pos2::new(main.left() + 80.0, y),
            Vec2::new(64.0, 24.0),
        ));
    }
    places
}

/// The height of a dial cell on a phone.
fn portrait_cell(fit: Fit) -> f32 {
    fit.over() + 52.0 + Fit::UNDER + 14.0
}

/// The height of the main part of model `index` on a phone, `count`
/// primary dials.
fn portrait_height(index: usize, width: f32, fit: Fit, count: usize) -> f32 {
    let model = &MODELS[index];
    let mut height = fit.pad() * 2.0 + 30.0;
    height += match model.meter {
        Meter::Vu(_) => ((width - 2.0 * fit.pad()) * 0.42).min(120.0),
        Meter::Ladder(..) => 30.0,
    } + 8.0;
    if matches!(index, 0 | 1) {
        height += 34.0;
    }
    height += match model.ratio {
        RatioStyle::Buttons => 4.0 * 34.0 + LINE + 6.0,
        RatioStyle::Lamps => 44.0,
        RatioStyle::Knob => 0.0,
    };
    #[allow(clippy::cast_precision_loss, reason = "a few rows")]
    let dials = count.div_ceil(2) as f32 * portrait_cell(fit);
    height + dials + if index == 2 { 32.0 } else { 0.0 }
}

/// The width of a phone: under it a face is one column.
pub(super) const PORTRAIT: f32 = 440.0;
/// The least width of a face's roomy layout: its model choice in one row.
const ROOMY_LEAST: f32 = 520.0;

/// The model choice's value of the character compressor at its values
/// (`None` for another kind): a face knob's touch slide holds while it
/// stays.
fn model_value(controls: &Controls<'_>) -> Option<f32> {
    let p = Params::of(controls.fx)?;
    Some(value_of(controls.values, p.model))
}

/// The model index of the character compressor at its values.
fn model_index(controls: &Controls<'_>) -> usize {
    Params::of(controls.fx).map_or(0, |p| {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a choice index"
        )]
        let index = value_of(controls.values, p.model).round().max(0.0) as usize;
        index.min(MODELS.len() - 1)
    })
}

/// The model picker of the character compressor `fx` in a row (the card's
/// Key row, on a touch screen): `Model: VCA`, which opens the list.
pub(super) fn model_picker(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) {
    let Some(p) = Params::of(fx) else {
        return;
    };
    let ParamKind::Choice(labels) = p.model.kind else {
        return;
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a choice index"
    )]
    let index = (fx.params.value(p.model).round().max(0.0) as usize).min(MODELS.len() - 1);
    let (_, place) = ui.allocate_space(Vec2::new(200.0, Density::of(ui.ctx()).row()));
    let picked = model_list(ui, (fx, labels, index), place, editable);
    set_model(cx, (fx, p.model), index, picked);
}

/// The model list: a picker field in `place` that opens the models.
/// Returns the model picked.
fn model_list(
    ui: &Ui,
    (fx, labels, index): (&FxInstance, &[&str], usize),
    place: Rect,
    editable: bool,
) -> Option<usize> {
    let current = labels.get(index).copied().unwrap_or_default();
    let field = picker_at(
        ui,
        Rect::from_min_size(
            place.min,
            Vec2::new(200.0_f32.min(place.width()), place.height()),
        ),
        Id::new(("fx-face-model", fx.id)),
        &format!("Model: {current}"),
        Token::Text,
        editable,
    );
    let mut picked = None;
    if editable {
        egui::Popup::menu(&field).show(|ui| {
            for (at, label) in labels.iter().enumerate() {
                if list_row(ui, label, "", at == index, true).clicked() {
                    picked = Some(at);
                }
            }
        });
    }
    picked
}

/// Sends the model `picked`, when it is not the current `index`.
fn set_model(
    cx: &mut Cx<'_>,
    (fx, model): (&FxInstance, &ParamDesc),
    index: usize,
    picked: Option<usize>,
) {
    if let Some(picked) = picked.filter(|picked| *picked != index) {
        cx.set(
            ParamRef::Fx(fx.id, model.id),
            ParamValue::Number(f32::from(u16::try_from(picked).unwrap_or(0))),
        );
    }
}

/// The width of the model choice's parts in one row.
fn models_width(ui: &Ui) -> f32 {
    let Some(ParamKind::Choice(labels)) =
        (lambda_model::FxKind::CharacterCompressor.params().iter())
            .find(|desc| desc.key == "model")
            .map(|desc| desc.kind)
    else {
        return 0.0;
    };
    labels
        .iter()
        .map(|label| text_width(ui, label, Role::Body) + space::S10 * 2.0)
        .sum()
}

/// True when the model choice's parts fit `width` in one row.
fn models_fit(ui: &Ui, width: f32) -> bool {
    models_width(ui) <= width
}

/// The size of the character compressor's face (with its model choice
/// over it) in a room `width` by `height`: the model's proportions at the
/// width, lower where the height ends (and then narrower, centred).
pub(super) fn character_size(
    ui: &Ui,
    controls: &Controls<'_>,
    (width, height): (f32, f32),
) -> Vec2 {
    let index = model_index(controls);
    let model = &MODELS[index];
    let fit = fit_in(ui, index, (width, height));
    let choice = if fit.touch {
        0.0
    } else {
        Density::of(ui.ctx()).row() + space::S8
    };
    if width < PORTRAIT {
        let (primary, _) = Params::of(controls.fx)
            .map(|p| controls_of(index, &p, controls.values))
            .unwrap_or_default();
        let main = portrait_height(index, width, fit, primary.len());
        let items = strip_rows(width, fit);
        return Vec2::new(width, choice + main + items * fit.strip());
    }
    let ears = if model.ears {
        2.0 * ear_width(width / model.aspect)
    } else {
        0.0
    };
    let main = (width - ears) / model.aspect;
    let most = (height - choice - fit.strip()).max(80.0);
    // Never lower than its rows of knobs need, whatever the room.
    let main = main.min(most).max(least_main(index, fit));
    // A compact face is one row ([`row_places`]): it takes the width.
    let face_width = if fit.compact {
        width
    } else {
        (main * model.aspect + ears).min(width)
    };
    // Never narrower than its model choice in one row needs.
    let min_width = ROOMY_LEAST.max(models_width(ui)).min(width);
    Vec2::new(face_width.max(min_width), choice + main + fit.strip())
}

/// True when the character compressor's face of `size` is roomy: wide
/// enough for its roomy layout and its model choice in one row, and not
/// compact ([`fit_in`]).
pub(super) fn roomy_at(ui: &Ui, controls: &Controls<'_>, size: Vec2) -> bool {
    size.x >= ROOMY_LEAST
        && models_fit(ui, size.x)
        && !fit_in(ui, model_index(controls), (size.x, size.y)).compact
}

/// The least height of the character compressor's face, `width` wide, in
/// which it is roomy (not compact); `None` where it is compact at any
/// height (a touch screen, a narrow card).
pub(super) fn roomy_height(ui: &Ui, controls: &Controls<'_>, width: f32) -> Option<f32> {
    let fit = Fit::of(ui, width);
    if fit.compact || width < PORTRAIT {
        return None;
    }
    let row = Density::of(ui.ctx()).row() + space::S8;
    Some(row + least_main(model_index(controls), fit) + fit.strip())
}

/// The fit of the face of model `index` in a room `width` by `height`: the
/// width's ([`Fit::of`]), and compact also where the roomy face would not
/// fit the height.
fn fit_in(ui: &Ui, index: usize, (width, height): (f32, f32)) -> Fit {
    let fit = Fit::of(ui, width);
    if fit.compact {
        return fit;
    }
    let row = Density::of(ui.ctx()).row() + space::S8;
    if row + least_main(index, fit) + fit.strip() <= height {
        fit
    } else {
        Fit {
            compact: true,
            ..fit
        }
    }
}

/// The least height of the main part of model `index`: its rows of knobs
/// at their least size, with their legends and windows.
fn least_main(index: usize, fit: Fit) -> f32 {
    let cell = fit.over() + fit.least_primary() + 8.0 + Fit::UNDER;
    // A compact face is one row ([`row_places`]).
    if fit.compact {
        return fit.over() + fit.least_primary() + Fit::UNDER + 2.0 * fit.pad();
    }
    let rows = [1.0, 2.0, 2.2, 1.2, 1.05, 1.3, 2.2, 1.25];
    cell * rows[index.min(rows.len() - 1)] + 2.0 * fit.pad()
}

/// The rows of the strip on a phone `width` wide: its items wrap.
fn strip_rows(width: f32, fit: Fit) -> f32 {
    if width < PORTRAIT {
        if fit.touch { 2.0 } else { 1.0 }
    } else {
        1.0
    }
}

/// The character compressor's face in `rect` ([`character_size`]), the
/// model choice over it: its model's panel, meter, controls and strip.
#[allow(
    clippy::too_many_lines,
    reason = "one face: its model choice, plate, meter, lamps, ratio, knobs and strip"
)]
pub(super) fn character(ui: &mut Ui, cx: &mut Cx<'_>, controls: &Controls<'_>, rect: Rect) {
    let fx = controls.fx;
    let Some(p) = Params::of(fx) else {
        return;
    };
    let index = model_index(controls);
    let model = &MODELS[index];
    let fit = fit_in(ui, index, (rect.width(), rect.height()));
    // On a touch screen the model picker is in the card's Key row
    // ([`model_picker`]): the face keeps the height for its live part.
    let choice_height = if fit.touch {
        -space::S8
    } else {
        Density::of(ui.ctx()).row()
    };
    if !fit.touch
        && let ParamKind::Choice(labels) = p.model.kind
    {
        let place = Rect::from_min_size(rect.min, Vec2::new(rect.width(), choice_height));
        let picked = if models_fit(ui, rect.width()) {
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(place)
                    .layout(egui::Layout::left_to_right(egui::Align::Min)),
            );
            choice(&mut child, labels, Some(index), controls.editable)
        } else {
            model_list(ui, (fx, labels, index), place, controls.editable)
        };
        set_model(cx, (fx, p.model), index, picked);
    }
    let panel_rect = Rect::from_min_max(
        Pos2::new(rect.left(), rect.top() + choice_height + space::S8),
        rect.max,
    );
    let ears = model.ears && rect.width() >= PORTRAIT;
    let face = paint_panel(ui, panel_rect, &model.panel, ears);
    let strip_height = strip_rows(rect.width(), fit) * fit.strip();
    // A face with no ears has screws in its corners: its parts keep clear.
    let corners = if ears {
        Vec2::ZERO
    } else {
        Vec2::new(10.0, 6.0)
    };
    let main = Rect::from_min_max(
        face.min + corners,
        Pos2::new(face.right() - corners.x, face.bottom() - strip_height),
    );
    let strip = Rect::from_min_max(
        Pos2::new(face.left() + fit.pad(), main.bottom()),
        Pos2::new(face.right() - fit.pad(), face.bottom() - 4.0),
    );
    let (primary, items) = controls_of(index, &p, controls.values);
    let places = if rect.width() < PORTRAIT {
        portrait_places(index, main, fit, primary.len())
    } else if fit.compact {
        row_places(index, main, fit)
    } else {
        places_of(index, main, fit)
    };
    // The inset plate of the vari-mu face holds its main part.
    let ink = if let Some((plate, ink)) = model.plate {
        paint_plate(ui, main.shrink(fit.pad() * 0.6), plate);
        ink
    } else {
        model.panel.legend
    };
    let names = [
        "VCA 160",
        "VU 60",
        "Console Bus",
        "FET 76",
        "Opto 2A",
        "Blue Opto",
        "Vari-Mu 67",
        "Stress VCA",
    ];
    if let Some((at, size, beside)) = places.plate {
        let kind = if fit.compact { "" } else { "Compressor" };
        name_plate(ui, at, (names[index], kind, beside), size, ink);
    }
    if let Some(at) = places
        .state
        .filter(|_| places.bypass.is_none() || fx.disabled)
    {
        state_lamp(ui, at, fx, ink);
    }
    // A disabled effect's needle and LEDs rest at once: it does not run.
    let needle_id = Id::new(("fx-face-needle", fx.id));
    let db = if fx.disabled {
        ui.data_mut(|data| data.remove::<(f32, f64)>(needle_id));
        0.0
    } else {
        needle(ui, needle_id, reduction(cx, fx))
    };
    if let Some(meter) = places.meter {
        match model.meter {
            Meter::Vu(vu) => {
                // A VU meter keeps a VU's proportions in its place.
                let size = Vec2::new(
                    meter.width().min(meter.height() * 1.7),
                    meter.height().min(meter.width() / 1.7),
                );
                let at = Rect::from_center_size(meter.center(), size);
                paint_vu(ui, at, db, &vu, "GR");
                ui.interact(at, Id::new(("fx-face-meter", fx.id)), Sense::hover())
                    .on_hover_text(format!("Gain reduction: {db:.1} dB"));
            }
            Meter::Ladder(low, high) => {
                legend(
                    ui,
                    meter.left_top(),
                    Align2::LEFT_TOP,
                    "Gain reduction",
                    Role::Label,
                    ink,
                    meter.width(),
                );
                let ladder =
                    Rect::from_min_max(Pos2::new(meter.left(), meter.top() + LINE), meter.max);
                let steps: &[(f32, &str)] = if index == 7 { &LADDER } else { &LADDER[..10] };
                paint_ladder(ui, ladder, db, steps, (low, high), ink);
                ui.interact(meter, Id::new(("fx-face-meter", fx.id)), Sense::hover())
                    .on_hover_text(format!("Gain reduction: {db:.1} dB"));
            }
        }
    }
    if let Some(lamps) = places.lamps {
        let detector = (fx.kind.meters().iter())
            .find(|meter| meter.key == "detector_db")
            .and_then(|meter| super::levels(cx, fx)?.value(meter.id.0, cx.now));
        threshold_lamps(
            ui,
            lamps,
            (detector, value_of(controls.values, p.threshold)),
            ink,
        );
    }
    if let Some(ratio) = places.ratio {
        match (model.ratio, model.rules[0]) {
            (RatioStyle::Buttons, Rule::Steps(steps)) => {
                ratio_buttons(ui, cx, controls, (ratio, p.ratio, steps), (ink, model.lit));
            }
            (RatioStyle::Lamps, _) => {
                ratio_lamps(ui, cx, controls, (ratio, p.ratio), (ink, model.lit));
            }
            _ => {}
        }
    }
    let most_big = if fit.compact { 60.0 } else { 120.0 };
    for (dial, cell) in primary.iter().zip(&places.cells) {
        let look = if dial.small {
            &model.small
        } else {
            &model.knob
        };
        let (least, most) = if dial.small {
            (fit.least(), most_big * 0.6)
        } else {
            (fit.least_primary(), most_big)
        };
        let d = diameter(fit, cell.size(), (least, most));
        dial_ui(
            ui,
            cx,
            controls,
            (*cell, d, fit),
            dial,
            (look, &model.panel, ink),
        );
    }
    if let Some(auto) = places.auto {
        button_ui(ui, cx, controls, p.auto, auto, ("Auto", model.lit));
    }
    if let Some(bypass) = places.bypass {
        bypass_ui(ui, cx, controls, bypass, model.lit);
    }
    let mut strip_items: Vec<Item> = if places.auto.is_some() {
        items
            .into_iter()
            .filter(|item| !matches!(item, Item::Switch(desc, _) if desc.id == p.auto.id))
            .collect()
    } else {
        items
    };
    // The Bus's Auto goes to the strip where its face has no place for it
    // (a touch face).
    let has_auto = (strip_items.iter())
        .any(|item| matches!(item, Item::Switch(desc, _) if desc.id == p.auto.id));
    if places.auto.is_none() && !has_auto {
        strip_items.insert(0, Item::Switch(p.auto, "Auto"));
    }
    if strip_rows(rect.width(), fit) > 1.0 {
        let half = strip_items.len().div_ceil(2);
        let parts = rows(strip, &[1.0, 1.0]);
        strip_ui(
            ui,
            cx,
            controls,
            (parts[0], fit),
            &strip_items[..half],
            (&model.panel, &model.small, model.lit),
        );
        strip_ui(
            ui,
            cx,
            controls,
            (parts[1], fit),
            &strip_items[half..],
            (&model.panel, &model.small, model.lit),
        );
    } else {
        strip_ui(
            ui,
            cx,
            controls,
            (strip, fit),
            &strip_items,
            (&model.panel, &model.small, model.lit),
        );
    }
}

/// The sections of the console EQ's face, left to right: a title and its
/// parameter keys; the band (part) of the graph that it edits.
const CONSOLE_SECTIONS: [(&str, &[&str], Option<usize>); 4] = [
    ("High-pass", &["high_pass"], Some(0)),
    ("Low", &["low_freq", "low_gain_db"], Some(1)),
    ("Mid", &["mid_freq", "mid_gain_db", "mid_high_q"], Some(2)),
    ("High · 12 kHz", &["high_gain_db"], Some(3)),
];

/// The height of the console EQ's face, `width` wide, in a room `room`
/// high: the module's proportions, lower where the room ends.
pub(super) fn console_height(ui: &Ui, width: f32, room: f32) -> f32 {
    let fit = Fit::of(ui, width);
    if width < PORTRAIT {
        let wanted =
            2.0 * (fit.over() + 64.0 + Fit::UNDER + WINDOW + 10.0) + fit.strip() + 2.0 * fit.pad();
        let least =
            fit.over() + 2.0 * fit.least() + Fit::UNDER + WINDOW + fit.strip() + 2.0 * fit.pad();
        return wanted.min(room).max(least);
    }
    // On a touch screen the drive and the output are a section of the
    // row, not a strip under it ([`console`]), so the graph keeps its room.
    let (strip, button) = if fit.touch {
        (0.0, 0.0)
    } else {
        (fit.strip(), CONSOLE_BUTTON)
    };
    let row = CONSOLE_TITLE + fit.over() - LINE + 4.0 + Fit::UNDER + button + 2.0 * fit.pad();
    let wanted = width / 4.4 + strip;
    let least = row + fit.least_primary() + strip;
    wanted.min(room).max(least)
}

/// The room of a console EQ section's title row, and of its High Q
/// button row.
const CONSOLE_TITLE: f32 = LINE + 10.0;
const CONSOLE_BUTTON: f32 = 30.0;

/// The console EQ's face in `rect`: a section for each band (a stepped
/// high-pass; dual-concentric knobs for the low and mid bands, the
/// frequency on the outer skirt and the gain on the inner cap; High Q; the
/// 12 kHz shelf), then the drive and the output in the strip along its
/// foot. A band's caps are in `colours`, the colours of its node; a touch
/// on a band's knob selects the band, and the `selected` band's section
/// title is underlined.
#[allow(
    clippy::too_many_lines,
    reason = "one face: its sections, knobs and strip"
)]
pub(super) fn console(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    rect: Rect,
    (colours, selected): (&[Color32], usize),
) {
    let kind = controls.fx.kind;
    let fit = Fit::of(ui, rect.width());
    let portrait = rect.width() < PORTRAIT;
    // On a touch screen the drive and the output are a fifth section of
    // the row: the face is lower, and the graph over it keeps its room.
    let in_row = fit.touch && !portrait;
    let strip_height = if in_row { 0.0 } else { fit.strip() };
    let face = paint_panel(ui, rect, &CONSOLE, !portrait);
    let main = Rect::from_min_max(
        face.min,
        Pos2::new(face.right(), face.bottom() - strip_height),
    )
    .shrink(fit.pad());
    let strip = Rect::from_min_max(
        Pos2::new(face.left() + fit.pad(), face.bottom() - fit.strip()),
        Pos2::new(face.right() - fit.pad(), face.bottom() - 4.0),
    );
    let find = |key: &str| kind.params().iter().find(|desc| desc.key == key);
    let sections: Vec<Rect> = if portrait {
        let halves = rows(main, &[1.0, 1.0]);
        let mut parts = columns(halves[0], &[1.0, 1.0]);
        parts.extend(columns(halves[1], &[1.0, 1.0]));
        parts
    } else if in_row {
        columns(main, &[0.8, 1.6, 1.8, 0.9, 1.6])
    } else {
        columns(main, &[0.8, 1.2, 1.4, 1.0])
    };
    // One knob size for every section (the narrowest's; a section of two
    // knobs side by side counts half its width), with room for the High Q
    // button under each, so the knobs stand in one row.
    // On a touch screen High Q is in its section's title row: no row of
    // buttons under the knobs.
    let button = if in_row { 0.0 } else { CONSOLE_BUTTON };
    let title_room = CONSOLE_TITLE;
    let d = (sections.iter().enumerate())
        .map(|(index, area)| {
            let split = in_row && matches!(index, 1 | 2 | 4);
            let width = if split {
                area.width() / 2.0
            } else {
                area.width()
            };
            diameter(
                fit,
                Vec2::new(width, area.height() - title_room - button - 4.0),
                (fit.least_primary(), if fit.compact { 70.0 } else { 120.0 }),
            )
        })
        .fold(f32::INFINITY, f32::min);
    for (section, ((title, keys, part), area)) in CONSOLE_SECTIONS.iter().zip(&sections).enumerate()
    {
        let colour = part
            .and_then(|part| colours.get(part))
            .copied()
            .unwrap_or(CONSOLE.legend);
        // The section title, never cut, in the panel's legend colour; a
        // line under it in its band's colour, thick when its band is
        // selected.
        let title_rect = legend(
            ui,
            Pos2::new(area.center().x, area.top()),
            Align2::CENTER_TOP,
            title,
            Role::Strong,
            CONSOLE.legend,
            area.width(),
        );
        let chosen = *part == Some(selected);
        ui.painter().hline(
            title_rect.x_range(),
            title_rect.bottom() + 3.0,
            egui::Stroke::new(if chosen { 3.0 } else { 1.5 }, colour),
        );
        if section > 0 && !(portrait && section == 2) {
            ui.painter().vline(
                area.left(),
                (area.top() + 4.0)..=(area.bottom() - 4.0),
                egui::Stroke::new(1.0, Color32::from_black_alpha(90)),
            );
        }
        let body = Rect::from_min_max(Pos2::new(area.left(), title_rect.bottom() + 6.0), area.max);
        let freq = keys
            .iter()
            .filter_map(|key| find(key))
            .find(|desc| matches!(desc.kind, ParamKind::Choice(_)));
        let gain = keys
            .iter()
            .filter_map(|key| find(key))
            .find(|desc| desc.kind == ParamKind::Continuous);
        let high_q = keys
            .iter()
            .filter_map(|key| find(key))
            .find(|desc| desc.kind == ParamKind::Toggle);
        let cell = Rect::from_min_max(body.min, Pos2::new(body.right(), body.bottom() - button));
        // Under the title, the band for the scale's words at the knob's top.
        let top = cell.top() + fit.over() - LINE + 4.0;
        let look = KnobLook {
            cap: colour,
            body: colour.gamma_multiply(0.7),
            shape: KnobShape::Round,
            ..CONSOLE_KNOB
        };
        match (freq, gain) {
            // On a touch screen the frequency and the gain are two knobs
            // side by side: a finger cannot take the thin ring of a
            // dual-concentric knob apart from its cap.
            (Some(freq), Some(gain)) if fit.touch => {
                let halves = columns(cell, &[1.0, 1.0]);
                let d = d.min(halves[0].width() - 2.0 * fit.side()).max(fit.least());
                for (half, desc, look, words) in [
                    (halves[0], freq, CONSOLE_KNOB, "Freq"),
                    (halves[1], gain, look, "Gain"),
                ] {
                    let center = Pos2::new(half.center().x, top + d / 2.0);
                    // A quiet word under each knob, between its end words.
                    legend(
                        ui,
                        Pos2::new(center.x, center.y + d / 2.0 + NOTE / 2.0),
                        Align2::CENTER_CENTER,
                        words,
                        Role::Label,
                        CONSOLE.legend.gamma_multiply(0.75),
                        d,
                    );
                    let reading = Rect::from_center_size(
                        Pos2::new(center.x, center.y + d / 2.0 + NOTE + WINDOW / 2.0),
                        Vec2::new((half.width() - 6.0).min(d + 30.0), WINDOW),
                    );
                    console_knob(
                        ui,
                        cx,
                        controls,
                        (desc, *part),
                        (center, d, reading, half.x_range()),
                        (&look, Some(fit)),
                    );
                }
            }
            _ => {
                let center = Pos2::new(cell.center().x, top + d / 2.0);
                // The frequency (or the high-pass's steps) on the outer
                // skirt, the gain on the inner cap; a section with one
                // control has it whole. Two windows side by side need the
                // room of `1.60 kHz` each.
                let both = gain.is_some() && freq.is_some();
                let window_width =
                    (cell.width() - 8.0).min((d + 40.0).max(if both { 140.0 } else { 70.0 }));
                let windows = Rect::from_min_size(
                    Pos2::new(
                        cell.center().x - window_width / 2.0,
                        center.y + d / 2.0 + NOTE,
                    ),
                    Vec2::new(window_width, WINDOW),
                );
                let halves = [
                    Rect::from_min_size(
                        windows.min,
                        Vec2::new(windows.width() / 2.0 - 2.0, WINDOW),
                    ),
                    Rect::from_min_max(
                        Pos2::new(windows.center().x + 2.0, windows.top()),
                        windows.max,
                    ),
                ];
                if let Some(freq) = freq {
                    let reading = if both { halves[0] } else { windows };
                    let outer = KnobLook {
                        cap: CONSOLE_KNOB.body,
                        ..CONSOLE_KNOB
                    };
                    console_knob(
                        ui,
                        cx,
                        controls,
                        (freq, *part),
                        (center, d, reading, area.x_range()),
                        (&outer, Some(fit)),
                    );
                }
                if let Some(gain) = gain {
                    let inner = if both { d * 0.56 } else { d * 0.8 };
                    let reading = if both { halves[1] } else { windows };
                    // The inner cap of a dual knob has no scale of its own.
                    let fit = if both { None } else { Some(fit) };
                    console_knob(
                        ui,
                        cx,
                        controls,
                        (gain, *part),
                        (center, inner, reading, area.x_range()),
                        (&look, fit),
                    );
                }
            }
        }
        if let Some(high_q) = high_q {
            let at = if in_row {
                // At the right of its section's title row.
                Rect::from_min_size(
                    Pos2::new(area.right() - 64.0, area.top()),
                    Vec2::new(60.0, LINE + 6.0),
                )
            } else {
                Rect::from_center_size(
                    Pos2::new(cell.center().x, body.bottom() - button / 2.0),
                    Vec2::new(76.0_f32.min(cell.width() - 6.0), 22.0),
                )
            };
            button_ui(ui, cx, controls, high_q, at, ("High Q", colour));
        }
    }
    let drive_output: Vec<&'static ParamDesc> = ["drive_db", "output_db"]
        .iter()
        .filter_map(|key| find(key))
        .collect();
    let small = KnobLook {
        cap: rgb(0x2A, 0x2E, 0x33),
        body: rgb(0x16, 0x18, 0x1B),
        ..CONSOLE_KNOB
    };
    if let Some(area) = sections.get(4).filter(|_| in_row) {
        // The drive and the output side by side, each with its word, and
        // the state lamp under them.
        ui.painter().vline(
            area.left(),
            (area.top() + 4.0)..=(area.bottom() - 4.0),
            egui::Stroke::new(1.0, Color32::from_black_alpha(90)),
        );
        let body = Rect::from_min_max(Pos2::new(area.left(), area.top() + title_room), area.max);
        let top = body.top() + fit.over() - LINE + 4.0;
        let halves = columns(body, &[1.0, 1.0]);
        let d = d.min(halves[0].width() - 2.0 * fit.side()).max(fit.least());
        for (half, desc) in halves.iter().zip(&drive_output) {
            legend(
                ui,
                Pos2::new(half.center().x, area.top() + LINE / 2.0),
                Align2::CENTER_CENTER,
                &control_name(desc),
                Role::Strong,
                CONSOLE.legend,
                half.width(),
            );
            let center = Pos2::new(half.center().x, top + d / 2.0);
            let reading = Rect::from_center_size(
                Pos2::new(center.x, center.y + d / 2.0 + NOTE + WINDOW / 2.0),
                Vec2::new((half.width() - 6.0).min(d + 30.0), WINDOW),
            );
            console_knob(
                ui,
                cx,
                controls,
                (desc, None),
                (center, d, reading, half.x_range()),
                (&small, Some(fit)),
            );
        }
        // The state lamp between the two names.
        state_lamp(
            ui,
            Pos2::new(area.center().x - 8.0, area.top() + LINE / 2.0),
            controls.fx,
            CONSOLE.legend,
        );
        return;
    }
    state_lamp(
        ui,
        Pos2::new(strip.right() - 76.0, strip.center().y),
        controls.fx,
        CONSOLE.legend,
    );
    let items: Vec<Item> = (drive_output.iter())
        .map(|desc| Item::Dial(Dial::new(desc, control_name(desc)).small()))
        .collect();
    let strip = Rect::from_min_max(strip.min, Pos2::new(strip.right() - 90.0, strip.bottom()));
    strip_ui(
        ui,
        cx,
        controls,
        (strip, fit),
        &items,
        (&CONSOLE, &small, CONSOLE.scale),
    );
}

/// A console EQ knob of `desc` (in band `part`) at `center`, `d` across,
/// its reading in `reading`: a frequency choice as a stepped knob with its
/// words, a gain as a continuous knob. It has its scale where `fit` is
/// given (the inner cap of a dual-concentric knob has none).
fn console_knob(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    (desc, part): (&ParamDesc, Option<usize>),
    (center, d, reading, bounds): (Pos2, f32, Rect, egui::Rangef),
    (look, fit): (&KnobLook, Option<Fit>),
) {
    const INDEXES: [f32; 8] = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0];
    let (steps, words, name) = match desc.kind {
        ParamKind::Choice(labels) => (
            Some(&INDEXES[..labels.len().min(INDEXES.len())]),
            Some(labels),
            "Frequency",
        ),
        _ => (None, None, "Gain"),
    };
    let knob = Knob {
        id: super::face_id(controls.fx.id, desc.id),
        pending: super::drag_id(controls.fx.id, desc.id),
        name,
        full: desc.name,
        value: value_of(controls.values, desc),
        scale: Scale::fx(desc),
        reset: desc.default,
        enabled: controls.editable,
        steps,
        words,
        over: None,
        active: true,
        reversed: false,
    };
    if let Some(fit) = fit {
        let large = !fit.compact && d >= 56.0;
        let all = marks(&knob, large);
        let ends_only = steps.is_none() && !large;
        let last = all.len().saturating_sub(1);
        // Each word stays in its own section (or half), so it never meets
        // the next knob's; the two end words show both or neither.
        let within = |place: f32, text: &str| {
            let at = crate::theme::hardware::at(center, d / 2.0 + 10.0, place);
            let width = text_width(ui, text, Role::MonoSmall);
            let (low, high) = if at.x > center.x + 3.0 {
                (at.x, at.x + width)
            } else if at.x < center.x - 3.0 {
                (at.x - width, at.x)
            } else {
                (at.x - width / 2.0, at.x + width / 2.0)
            };
            low >= bounds.min && high <= bounds.max
        };
        let ends = within(all[0].0, &all[0].1) && within(all[last].0, &all[last].1);
        let marks: Vec<(f32, &str)> = (all.iter().enumerate())
            .map(|(index, (place, text))| {
                let end = index == 0 || index == last;
                let shown = if end {
                    ends
                } else {
                    !ends_only && within(*place, text)
                };
                (*place, if shown { text.as_str() } else { "" })
            })
            .collect();
        paint_scale(ui, center, d / 2.0, &marks, None, &CONSOLE);
    }
    let dial = Rect::from_center_size(center, Vec2::splat(d));
    let turned = knob::knob(ui, dial, reading, &knob, look);
    console_turned(ui, cx, controls, desc, turned, part);
}

/// Acts on what a console EQ knob of `desc` did: sends its value, lets the
/// graph follow it, and selects its band when a pointer takes it.
fn console_turned(
    ui: &Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    desc: &ParamDesc,
    turned: crate::theme::rotary::Turned,
    part: Option<usize>,
) {
    let fx = controls.fx;
    if let Some(new) = turned.value {
        cx.set(ParamRef::Fx(fx.id, desc.id), ParamValue::Number(new));
        ui.data_mut(|data| {
            data.insert_temp(handle_id(fx.id, desc.id), Scale::fx(desc).position(new))
        });
    }
    if turned.touched {
        if let Some(part) = part {
            select_part(ui, fx.id, part);
        }
        if desc.kind == ParamKind::Continuous && Density::of(ui.ctx()) == Density::Touch {
            let param = desc.id;
            super::touch(ui, fx.id, super::Touched { param, face: None });
        }
    }
}

/// A bespoke face of a colour kind: the valve preamp or the amp and cab.
struct ColourFace {
    /// The name on the plate, and the words under it on a roomy face.
    name: &'static str,
    kind: &'static str,
    /// The panel's width over the height of its main part.
    aspect: f32,
    panel: Panel,
    knob: KnobLook,
    small: KnobLook,
    /// The lit colour of lamps and buttons.
    lit: Color32,
}

/// The valve preamp: a warm brown panel with brass-capped knobs.
const VALVE: ColourFace = ColourFace {
    name: "Valve Preamp",
    kind: "Two-stage tube preamp",
    aspect: 3.6,
    panel: Panel {
        top: rgb(0x4A, 0x2E, 0x22),
        foot: rgb(0x36, 0x21, 0x18),
        brushed: None,
        legend: rgb(0xF3, 0xE6, 0xC8),
        scale: rgb(0xFB, 0xBF, 0x24),
    },
    knob: KnobLook {
        body: rgb(0x1C, 0x15, 0x12),
        cap: rgb(0xC9, 0xA4, 0x6A),
        pointer: rgb(0x1A, 0x12, 0x0E),
        shape: KnobShape::Fluted,
    },
    small: KnobLook {
        body: rgb(0x1C, 0x15, 0x12),
        cap: rgb(0x2E, 0x24, 0x1E),
        pointer: rgb(0xF3, 0xE6, 0xC8),
        shape: KnobShape::Round,
    },
    lit: rgb(0xF5, 0x9E, 0x0B),
};

/// The amp and cab: a classic amp head's brushed gold plate with black
/// skirted knobs.
const AMP: ColourFace = ColourFace {
    name: "Amp + Cab",
    kind: "Amp head and cabinet",
    aspect: 4.6,
    panel: Panel {
        top: rgb(0xC9, 0xAE, 0x6B),
        foot: rgb(0xA9, 0x8E, 0x50),
        brushed: Some(Color32::from_rgba_premultiplied(0, 0, 0, 10)),
        legend: rgb(0x1E, 0x19, 0x10),
        scale: rgb(0x8B, 0x1E, 0x12),
    },
    knob: KnobLook {
        body: rgb(0x12, 0x12, 0x12),
        cap: rgb(0x1E, 0x1E, 0x1E),
        pointer: rgb(0xF4, 0xF4, 0xF4),
        shape: KnobShape::Skirted,
    },
    small: BLACK_KNOB,
    lit: rgb(0xF0, 0x3A, 0x2E),
};

/// The steps of the amp's drive LEDs, in dBFS into its stages, from the
/// foot up.
const DRIVE_LEDS: [(f32, &str); 10] = [
    (-24.0, "-24"),
    (-18.0, "-18"),
    (-12.0, "-12"),
    (-6.0, "-6"),
    (-3.0, "-3"),
    (0.0, "0"),
    (3.0, "+3"),
    (6.0, "+6"),
    (12.0, "+12"),
    (18.0, "+18"),
];

/// The face of `kind`, for a kind that has a bespoke colour face.
fn colour_face(kind: FxKind) -> Option<&'static ColourFace> {
    match kind {
        FxKind::ToneSaturation => Some(&VALVE),
        FxKind::AmpCab => Some(&AMP),
        _ => None,
    }
}

/// True for a kind with a bespoke colour face ([`colour_view`]).
pub(super) fn has_colour_face(kind: FxKind) -> bool {
    colour_face(kind).is_some()
}

/// The least height of a colour face's main part: its row of knobs, or
/// its side column (the plate over the tube or the amp buttons).
fn colour_least(fit: Fit) -> f32 {
    (fit.over() + fit.least_primary() + Fit::UNDER).max(LINE + 92.0) + 2.0 * fit.pad()
}

/// The fit of a colour face in a room `width` by `height`: the width's
/// ([`Fit::of`]), and compact also where a roomy face would not fit the
/// height.
fn colour_fit(ui: &Ui, (width, height): (f32, f32)) -> Fit {
    let fit = Fit::of(ui, width);
    if !fit.compact && colour_least(fit) + fit.strip() > height {
        Fit {
            compact: true,
            ..fit
        }
    } else {
        fit
    }
}

/// The height of a colour face's main part on a phone: the plate, the
/// side row (the tube and the stages, or the amp buttons and the LEDs),
/// then its knobs two in a row.
fn colour_portrait(fit: Fit, knobs: usize) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "a few rows")]
    let rows = knobs.div_ceil(2) as f32;
    2.0 * fit.pad() + 30.0 + 96.0 + rows * portrait_cell(fit)
}

/// The size of the colour face of `kind` in a room `width` by `height`:
/// its proportions at the width, lower where the height ends; never lower
/// than its row of knobs needs. A compact face takes the whole width.
pub(super) fn colour_size(ui: &Ui, kind: FxKind, (width, height): (f32, f32)) -> Vec2 {
    let Some(face) = colour_face(kind) else {
        return Vec2::ZERO;
    };
    let fit = colour_fit(ui, (width, height));
    if width < PORTRAIT {
        let knobs = if face.name == VALVE.name { 4 } else { 6 };
        return Vec2::new(width, colour_portrait(fit, knobs) + fit.strip());
    }
    let least = colour_least(fit);
    let main = (width / face.aspect)
        .min((height - fit.strip()).max(least))
        .max(least);
    let face_width = if fit.compact {
        width
    } else {
        (main * face.aspect).min(width).max(ROOMY_LEAST.min(width))
    };
    Vec2::new(face_width, main + fit.strip())
}

/// The view of a kind with a colour face: the face; under it (or beside
/// it, where the face leaves 240 px of width) the history of its levels
/// ([`history::strip`]); the meters at the right. As the character
/// compressor's view, the face takes what the history leaves over
/// [`LEAST_LIVE`], and is compact where a roomy face does not fit.
pub(super) fn colour_view(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    samples: &[history::Sample],
) {
    let kind = controls.fx.kind;
    let width = ui.available_width();
    let room = ui.available_height();
    let meters = super::meter_width(ui, controls.fx);
    if width < super::STACK {
        let size = colour_size(ui, kind, (width, f32::INFINITY));
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        colour(ui, cx, controls, rect);
        ui.add_space(space::S12);
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(width, super::PHONE_DISPLAY), Sense::hover());
        history::strip(ui, rect, (samples, cx.now), &[]);
        ui.add_space(space::S12);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, 150.0), Sense::hover());
        super::meter_column(ui, cx, controls, rect);
        return;
    }
    let face_width = width - meters - space::S16;
    let size = colour_size(ui, kind, (face_width, room - LEAST_LIVE - space::S12));
    let beside = face_width - size.x >= 240.0;
    let height = room.max(size.y);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let (area, _) = ui.allocate_exact_size(Vec2::new(face_width, height), Sense::hover());
        let face_rect = Rect::from_min_size(area.min, size);
        colour(ui, cx, controls, face_rect);
        let live = if beside {
            Rect::from_min_max(
                Pos2::new(face_rect.right() + space::S16, area.top()),
                area.max,
            )
        } else {
            Rect::from_min_max(
                Pos2::new(area.left(), face_rect.bottom() + space::S12),
                area.max,
            )
        };
        if live.height() >= 60.0 {
            history::strip(ui, live, (samples, cx.now), &[]);
        }
        ui.add_space(space::S16);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, height), Sense::hover());
        super::meter_column(ui, cx, controls, rect);
    });
}

/// The colour face of the kind of `controls` in `rect` ([`colour_size`]):
/// its panel, plate, live indicator, controls and strip.
#[allow(
    clippy::too_many_lines,
    reason = "one face: its plate, side part, knobs and strip"
)]
fn colour(ui: &mut Ui, cx: &mut Cx<'_>, controls: &Controls<'_>, rect: Rect) {
    let Some(face) = colour_face(controls.fx.kind) else {
        return;
    };
    let fit = colour_fit(ui, (rect.width(), rect.height()));
    let portrait = rect.width() < PORTRAIT;
    let panel = paint_panel(ui, rect, &face.panel, false);
    // The panel has screws in its corners: its parts keep clear.
    let main = Rect::from_min_max(
        panel.min + Vec2::new(10.0, 6.0),
        Pos2::new(panel.right() - 10.0, panel.bottom() - fit.strip()),
    )
    .shrink(fit.pad());
    let strip = Rect::from_min_max(
        Pos2::new(panel.left() + fit.pad(), panel.bottom() - fit.strip()),
        Pos2::new(panel.right() - fit.pad(), panel.bottom() - 4.0),
    );
    let ink = face.panel.legend;
    // The plate, then the side part and the knobs: a phone stacks them.
    let (side, knobs) = if portrait {
        let parts = rows_at(main, &[30.0, 96.0]);
        name_plate(ui, parts[0].min, (face.name, "", false), 17.0, ink);
        (parts[1], parts[2])
    } else {
        let parts = columns(main, &[0.24, 0.76]);
        let size = if fit.compact { 17.0 } else { 22.0 };
        let words = if fit.compact { "" } else { face.kind };
        let plate = name_plate(ui, parts[0].min, (face.name, words, false), size, ink);
        let under = Rect::from_min_max(
            Pos2::new(parts[0].left(), plate.bottom() + space::S4),
            Pos2::new(parts[0].right() - space::S8, parts[0].bottom()),
        );
        (under, parts[1])
    };
    let mut strip = Rect::from_min_max(strip.min, Pos2::new(strip.right() - 90.0, strip.bottom()));
    state_lamp(
        ui,
        Pos2::new(strip.right() + 14.0, strip.center().y),
        controls.fx,
        ink,
    );
    let find = |key: &str| (controls.fx.kind.params().iter()).find(|desc| desc.key == key);
    let mut dials = Vec::new();
    if face.name == VALVE.name {
        valve_side(ui, cx, controls, side, face);
        let single = find("stages").is_some_and(|desc| value_of(controls.values, desc) < 0.5);
        for (key, legend) in [
            ("drive_db", "Drive"),
            ("bass_db", "Bass"),
            ("treble_db", "Treble"),
            ("stage_two_drive_db", "Stage 2"),
        ] {
            if let Some(desc) = find(key) {
                let mut dial = Dial::new(desc, legend);
                // Stage two does not run with one triode.
                dial.active = !(single && key == "stage_two_drive_db");
                dials.push(dial);
            }
        }
    } else {
        amp_side(ui, cx, controls, side, (face, portrait));
        for key in [
            "drive_db",
            "bass_db",
            "mid_db",
            "treble_db",
            "presence_db",
            "output_db",
        ] {
            if let Some(desc) = find(key) {
                dials.push(Dial::new(desc, control_name(desc)));
            }
        }
        // The cab choice at the strip's left, the mix in what is left.
        if let Some(cab) = find("cab") {
            let width = (strip.width() * 0.7).min(strip.width() - 90.0);
            let cabs = Rect::from_min_size(strip.min, Vec2::new(width, strip.height()));
            // One band under the cab buttons and the mix.
            paint_strip(ui, cabs);
            choice_buttons(
                ui,
                cx,
                controls,
                (cabs.shrink2(Vec2::new(space::S6, 3.0)), cab, "Cab"),
                (ink, face.lit),
            );
            strip = Rect::from_min_max(Pos2::new(cabs.right(), strip.top()), strip.max);
        }
    }
    let cells = if portrait {
        let cell = Vec2::new(knobs.width() / 2.0, portrait_cell(fit));
        (0..dials.len())
            .map(|at| {
                #[allow(clippy::cast_precision_loss, reason = "a few cells")]
                let place = Pos2::new(
                    knobs.left() + cell.x * (at % 2) as f32,
                    knobs.top() + cell.y * (at / 2) as f32,
                );
                Rect::from_min_size(place, cell)
            })
            .collect()
    } else {
        columns(knobs, &vec![1.0; dials.len()])
    };
    let most = if fit.compact { 60.0 } else { 100.0 };
    for (dial, cell) in dials.iter().zip(&cells) {
        let d = diameter(fit, cell.size(), (fit.least_primary(), most));
        dial_ui(
            ui,
            cx,
            controls,
            (*cell, d, fit),
            dial,
            (&face.knob, &face.panel, ink),
        );
    }
    let items: Vec<Item> = ["output_db", "mix_percent"]
        .into_iter()
        .filter(|key| face.name == VALVE.name || *key == "mix_percent")
        .filter_map(find)
        .map(|desc| Item::Dial(Dial::new(desc, control_name(desc)).small()))
        .collect();
    strip_ui(
        ui,
        cx,
        controls,
        (strip, fit),
        &items,
        (&face.panel, &face.small, face.lit),
    );
}

/// `rect` cut down into rows of the given heights, the rest last.
fn rows_at(rect: Rect, heights: &[f32]) -> Vec<Rect> {
    let mut top = rect.top();
    let mut parts: Vec<Rect> = heights
        .iter()
        .map(|height| {
            let part = Rect::from_min_size(
                Pos2::new(rect.left(), top),
                Vec2::new(rect.width(), *height),
            );
            top += height;
            part
        })
        .collect();
    parts.push(Rect::from_min_max(Pos2::new(rect.left(), top), rect.max));
    parts
}

/// The valve preamp's side part in `rect`: the tube, whose glow follows
/// the live level into it and the drive (dark while the effect is
/// disabled, a faint heater glow while it rests), and the Stages switch
/// under it.
fn valve_side(ui: &Ui, cx: &mut Cx<'_>, controls: &Controls<'_>, rect: Rect, face: &ColourFace) {
    let fx = controls.fx;
    let find = |key: &str| (fx.kind.params().iter()).find(|desc| desc.key == key);
    // The Stages buttons in two rows of whole words where the tube keeps
    // 56 px, else in one row.
    let switch_height = if rect.height() - LINE - 2.0 * CHOICE_ROW >= 56.0 {
        LINE + 2.0 * CHOICE_ROW
    } else {
        LINE + CHOICE_ROW
    };
    let parts = rows_at(rect, &[(rect.height() - switch_height).max(20.0)]);
    let (tube, switch) = (parts[0], parts[1]);
    // The drive into the tube: stage one, and stage two when it runs.
    let value = |key: &str| find(key).map_or(0.0, |desc| value_of(controls.values, desc));
    let dual = value("stages") >= 0.5;
    let drive = value("drive_db")
        + if dual {
            value("stage_two_drive_db")
        } else {
            0.0
        };
    let input = super::levels(cx, fx).map(|levels| super::highest(cx, &levels.input));
    let id = Id::new(("fx-face-tube", fx.id));
    let warmth = if fx.disabled {
        ui.data_mut(|data| data.remove::<(f32, f64)>(id));
        0.0
    } else {
        let level = input.map_or(0.0, |db| ((db + 48.0) / 48.0).clamp(0.0, 1.0));
        let heat = (0.35 + 0.65 * (drive / 48.0).clamp(0.0, 1.0)) * level;
        // A running tube's heater glows a little with no signal.
        let target = if fx.bypass { 0.12 } else { 0.12 + 0.88 * heat };
        needle(ui, id, target * 100.0) / 100.0
    };
    paint_tube(ui, tube, warmth);
    let words = match input {
        _ if fx.disabled => "Tube: disabled, cold".to_owned(),
        Some(db) if db > super::FLOOR_DB => format!(
            "Tube glow {:.0}%: input {db:.1} dBFS, drive {drive:.1} dB",
            warmth * 100.0
        ),
        _ => format!("Tube glow {:.0}%: no input", warmth * 100.0),
    };
    ui.interact(tube, id, Sense::hover())
        .on_hover_text(&words)
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Image, true, &words));
    if let Some(stages) = find("stages") {
        choice_buttons(
            ui,
            cx,
            controls,
            (switch, stages, "Stages"),
            (face.panel.legend, face.lit),
        );
    }
}

/// A glass tube in `rect`, its heater and plate glowing by `warmth` (0
/// cold to 1 hot).
fn paint_tube(ui: &Ui, rect: Rect, warmth: f32) {
    let warmth = warmth.clamp(0.0, 1.0);
    let height = rect.height().min(rect.width() * 1.6);
    let width = height * 0.5;
    let glass = Rect::from_center_size(rect.center(), Vec2::new(width, height));
    let painter = ui.painter();
    let glow = rgb(0xFF, 0x8A, 0x2B);
    if warmth > 0.15 {
        painter.circle_filled(
            glass.center() + Vec2::new(0.0, height * 0.08),
            width * 0.9,
            glow.gamma_multiply(0.18 * warmth),
        );
    }
    // The base and its pins.
    let base = Rect::from_min_max(
        Pos2::new(glass.left() + width * 0.08, glass.bottom() - height * 0.16),
        Pos2::new(glass.right() - width * 0.08, glass.bottom()),
    );
    painter.rect_filled(base, 3.0, rgb(0x18, 0x14, 0x12));
    let body = Rect::from_min_max(glass.min, Pos2::new(glass.right(), base.top() + 2.0));
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a radius of 0 to 255 px"
    )]
    let top = (width / 2.0).clamp(0.0, 255.0) as u8;
    let round = egui::CornerRadius {
        nw: top,
        ne: top,
        sw: 2,
        se: 2,
    };
    painter.rect_filled(
        body,
        round,
        Color32::from_rgba_premultiplied(14, 12, 10, 220),
    );
    // The plate: a grey box in the glass, lit from inside.
    let plate = Rect::from_center_size(
        body.center() + Vec2::new(0.0, height * 0.04),
        Vec2::new(width * 0.56, height * 0.42),
    );
    painter.rect_filled(plate, 2.0, rgb(0x55, 0x52, 0x4E));
    painter.rect_filled(
        plate.shrink2(Vec2::new(plate.width() * 0.3, 2.0)),
        1.0,
        Color32::from_black_alpha(160),
    );
    // The heater: a line in the plate's slot, from dull red to orange.
    let heater = Rect::from_center_size(plate.center(), Vec2::new(2.5, plate.height() * 0.8));
    let dull = rgb(0x4A, 0x14, 0x08);
    let hot = Color32::from_rgb(
        lerp(dull.r(), glow.r(), warmth),
        lerp(dull.g(), glow.g(), warmth),
        lerp(dull.b(), glow.b(), warmth),
    );
    painter.rect_filled(heater, 1.0, hot);
    if warmth > 0.05 {
        painter.circle_filled(
            plate.center(),
            width * 0.3,
            glow.gamma_multiply(0.3 * warmth),
        );
    }
    // The glass: an outline and a highlight down one side.
    painter.rect_stroke(
        body,
        round,
        Stroke::new(1.0, Color32::from_white_alpha(70)),
        egui::StrokeKind::Inside,
    );
    painter.line_segment(
        [
            body.left_top() + Vec2::new(width * 0.2, height * 0.12),
            body.left_bottom() + Vec2::new(width * 0.2, -height * 0.1),
        ],
        Stroke::new(1.5, Color32::from_white_alpha(40)),
    );
}

/// The channel `from` to `to` at `amount` (0 to 1).
fn lerp(from: u8, to: u8, amount: f32) -> u8 {
    let value = f32::from(from) + (f32::from(to) - f32::from(from)) * amount.clamp(0.0, 1.0);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a colour channel in 0 to 255"
    )]
    let value = value.round().clamp(0.0, 255.0) as u8;
    value
}

/// The amp's side part in `rect`: the Amp model buttons and, beside them,
/// the drive LEDs: the live level into the amp's stages (the `Drive
/// level` meter), dark while the effect is disabled.
fn amp_side(
    ui: &Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    rect: Rect,
    (face, portrait): (&ColourFace, bool),
) {
    let fx = controls.fx;
    let ink = face.panel.legend;
    let leds_width = if portrait { rect.width() * 0.4 } else { 48.0 };
    let parts = columns(rect, &[rect.width() - leds_width, leds_width]);
    if let Some(amp) = (fx.kind.params().iter()).find(|desc| desc.key == "amp") {
        choice_buttons(ui, cx, controls, (parts[0], amp, "Amp"), (ink, face.lit));
    }
    let drive = (fx.kind.meters().iter())
        .find(|meter| meter.key == "drive_level_db")
        .and_then(|meter| super::levels(cx, fx)?.value(meter.id.0, cx.now))
        .filter(|db| db.is_finite());
    let leds = parts[1].shrink2(Vec2::new(space::S4, 0.0));
    legend(
        ui,
        leds.center_top(),
        Align2::CENTER_TOP,
        "Drive",
        Role::Label,
        ink,
        leds.width() + 8.0,
    );
    let column = Rect::from_min_max(Pos2::new(leds.left(), leds.top() + LINE), leds.max);
    paint_led_column(ui, column, drive.unwrap_or(f32::NEG_INFINITY), ink);
    let words = drive.map_or_else(
        || "Drive level: no live value".to_owned(),
        |db| format!("Drive level: {db:.1} dBFS into the amp's stages"),
    );
    ui.interact(leds, Id::new(("fx-face-drive", fx.id)), Sense::hover())
        .on_hover_text(&words)
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Image, true, &words));
}

/// A column of LEDs in `rect`, one per step of [`DRIVE_LEDS`] from the
/// foot up, lit when `db` reaches the step: green, then amber from 0
/// dBFS, red from +6. Numbers at the left of every other LED, where they
/// fit.
fn paint_led_column(ui: &Ui, rect: Rect, db: f32, ink: Color32) {
    let painter = ui.painter();
    #[allow(clippy::cast_precision_loss, reason = "ten LEDs")]
    let pitch = rect.height() / DRIVE_LEDS.len() as f32;
    let led = (pitch * 0.32).clamp(2.0, 5.0);
    let x = rect.right() - led - 3.0;
    let numbers = pitch * 2.0 >= 10.0 && rect.width() >= 30.0;
    for (index, (step, words)) in DRIVE_LEDS.iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "ten LEDs")]
        let y = rect.bottom() - pitch * (index as f32 + 0.5);
        let colour = if *step >= 6.0 {
            rgb(0xF0, 0x3A, 0x2E)
        } else if *step >= 0.0 {
            rgb(0xF5, 0x9E, 0x0B)
        } else {
            rgb(0x3D, 0xD6, 0x5A)
        };
        paint_lamp(
            painter,
            Pos2::new(x, y),
            led * 2.0,
            (db >= *step - 0.05, colour),
        );
        if numbers && index % 2 == 0 {
            legend(
                ui,
                Pos2::new(x - led - 4.0, y),
                Align2::RIGHT_CENTER,
                words,
                Role::MonoSmall,
                ink,
                rect.width() - 2.0 * led - 6.0,
            );
        }
    }
}

/// The height of a row of [`choice_buttons`].
const CHOICE_ROW: f32 = 26.0;

/// The choice `desc` as push buttons in `rect` under its `name`: one per
/// option, as many in a row as fit, the current one lit. A click sets an
/// option; each button's accessible name is `Name: option`. Where the
/// whole words need more rows than `rect` holds, each button has the
/// first word of its option (`Single` for `Single Triode`).
#[allow(
    clippy::too_many_lines,
    reason = "one control: its legend, its rows and its buttons"
)]
fn choice_buttons(
    ui: &Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    (rect, desc, name): (Rect, &ParamDesc, &str),
    (ink, lit): (Color32, Color32),
) {
    let ParamKind::Choice(labels) = desc.kind else {
        return;
    };
    let fx = controls.fx;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a choice index"
    )]
    let current = value_of(controls.values, desc).round().max(0.0) as usize;
    legend(
        ui,
        rect.left_top(),
        Align2::LEFT_TOP,
        name,
        Role::Label,
        ink,
        rect.width(),
    );
    let area = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + LINE), rect.max);
    let count = labels.len().max(1);
    // As many in a row as fit at their widest words, the rows even.
    let lines_of = |words: &[&str]| {
        let widest = (words.iter())
            .map(|words| text_width(ui, words, Role::Label) + 26.0)
            .fold(0.0, f32::max);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a few buttons"
        )]
        let fit = ((area.width() / widest).floor() as usize).clamp(1, count);
        count.div_ceil(fit)
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a few rows"
    )]
    let room = ((area.height() + 4.0) / CHOICE_ROW).floor().max(1.0) as usize;
    let short: Vec<&str> = (labels.iter())
        .map(|label| label.split(' ').next().unwrap_or(label))
        .collect();
    let (words, lines) = if lines_of(labels) <= room {
        (labels.to_vec(), lines_of(labels))
    } else {
        let lines = lines_of(&short);
        (short, lines)
    };
    let across = count.div_ceil(lines);
    #[allow(clippy::cast_precision_loss, reason = "a few buttons")]
    let (pitch_x, pitch_y) = (
        area.width() / across as f32,
        (area.height() / lines as f32).min(30.0),
    );
    let height = (pitch_y - 4.0).clamp(14.0, 24.0);
    for (index, label) in labels.iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "a few buttons")]
        let cell = Rect::from_min_size(
            Pos2::new(
                area.left() + pitch_x * (index % across) as f32,
                area.top() + pitch_y * (index / across) as f32,
            ),
            Vec2::new(pitch_x, pitch_y),
        );
        let place = Rect::from_center_size(cell.center(), Vec2::new(pitch_x - 4.0, height));
        let sense = if controls.editable {
            Sense::click()
        } else {
            Sense::hover()
        };
        // A finger's size, but never into a neighbour's cell.
        let hit = Density::of(ui.ctx())
            .hit(place)
            .intersect(cell.expand2(Vec2::new(0.0, 2.0)));
        let response = ui.interact(
            hit,
            Id::new(("fx-face-choice", fx.id, desc.id, index)),
            sense,
        );
        let on = index == current;
        paint_button(
            ui,
            place,
            words[index],
            (on, controls.editable, response.hovered()),
            lit,
        );
        crate::theme::widgets::focus_outline(ui, &response, place);
        let spoken = format!("{}: {label}", desc.name);
        let response = response.on_hover_text(&spoken);
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::RadioButton,
                controls.editable,
                on,
                &spoken,
            )
        });
        if response.clicked() && !on {
            #[allow(clippy::cast_precision_loss, reason = "a choice index")]
            let value = index as f32;
            cx.set(ParamRef::Fx(fx.id, desc.id), ParamValue::Number(value));
            super::sent(ui, fx.id, desc, value);
        }
    }
}
