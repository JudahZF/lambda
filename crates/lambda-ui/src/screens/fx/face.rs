//! The hardware-style faces of the character kinds: the character
//! compressor, with one face for each model, and the console EQ.
//!
//! A face is a panel with its own material, knobs, meter and engraved
//! legends, drawn as vector shapes ([`hardware`]). Every control on a face
//! is a real parameter with its real range and taper: a knob
//! ([`knob::knob`]) for a continuous parameter, a stepped knob for a
//! model's steps or a choice of frequencies, a push button for a switch.
//! Each knob has its exact reading in a window under it, and its whole
//! name and value on hover; the panel says whether the effect is in.
//!
//! The character compressor's models are circuit families
//! (`spec/dsp/character.md`). Every model uses every control, so every
//! face has the same controls; the face shows how its model reads them: a
//! stepped knob where the model snaps to steps (Bus, and FET's ratio), the
//! lit part of a knob's scale where the model clamps (FET's attack), and a
//! reading in the warn colour when the value is outside that part. The
//! meter is the gain reduction: a needle where the model has a VU
//! character, an LED ladder elsewhere.

use egui::{Align2, Color32, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{FxKind, ParamDesc, ParamKind, ParamRef, ParamValue};

use super::{Controls, find, reduction, touched_id, value_of};
use crate::app::Cx;
use crate::scale::Scale;
use crate::theme::hardware::{
    KnobLook, KnobShape, Panel, legend, paint_button, paint_ladder, paint_lamp, paint_needle,
    paint_panel, paint_scale,
};
use crate::theme::knob::{self, Knob};
use crate::theme::widgets::{choice, galley, list_row, picker};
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

/// The look of one model's face.
struct Model {
    panel: Panel,
    knob: KnobLook,
    meter: Meter,
    /// The lit colour of the face's buttons and of its lamp words.
    lit: Color32,
    /// The rules of the ratio, the attack and the release.
    rules: [Rule; 3],
}

/// The gain reduction meter of a face.
#[derive(Clone, Copy, Debug)]
enum Meter {
    /// A needle on a lit scale: its face and its ink.
    Needle(Color32, Color32),
    /// An LED ladder: the first LEDs' colour and the deep ones'.
    Ladder(Color32, Color32),
}

const ANY_RATIO: Rule = Rule::Range(1.0, 20.0);

/// The faces of the models, in the order of the `model` choice.
static MODELS: [Model; 8] = [
    // VCA: graphite, black knobs, amber LEDs.
    Model {
        panel: Panel {
            top: Color32::from_rgb(0x2E, 0x31, 0x35),
            foot: Color32::from_rgb(0x1C, 0x1E, 0x21),
            brushed: Some(Color32::from_rgba_premultiplied(7, 7, 7, 7)),
            legend: Color32::from_rgb(0xD9, 0xDE, 0xE4),
            scale: Color32::from_rgb(0x7D, 0xD3, 0xFC),
        },
        knob: KnobLook {
            body: Color32::from_rgb(0x15, 0x17, 0x19),
            cap: Color32::from_rgb(0x2C, 0x30, 0x35),
            pointer: Color32::from_rgb(0xF2, 0xF2, 0xF2),
            shape: KnobShape::Fluted,
        },
        meter: Meter::Ladder(
            Color32::from_rgb(0xF5, 0x9E, 0x0B),
            Color32::from_rgb(0xEF, 0x44, 0x44),
        ),
        lit: Color32::from_rgb(0xF5, 0x9E, 0x0B),
        rules: [
            ANY_RATIO,
            Rule::Range(0.1, 100.0),
            Rule::Range(10.0, 4_000.0),
        ],
    },
    // VCA VU: brushed silver, black knobs, a needle.
    Model {
        panel: Panel {
            top: Color32::from_rgb(0xCD, 0xD0, 0xD4),
            foot: Color32::from_rgb(0xA4, 0xA9, 0xAF),
            brushed: Some(Color32::from_rgba_premultiplied(0, 0, 0, 10)),
            legend: Color32::from_rgb(0x1B, 0x1F, 0x24),
            scale: Color32::from_rgb(0xB4, 0x53, 0x09),
        },
        knob: KnobLook {
            body: Color32::from_rgb(0x1E, 0x1E, 0x1E),
            cap: Color32::from_rgb(0x34, 0x34, 0x34),
            pointer: Color32::from_rgb(0xF5, 0xF5, 0xF5),
            shape: KnobShape::Round,
        },
        meter: Meter::Needle(
            Color32::from_rgb(0xF1, 0xE8, 0xD0),
            Color32::from_rgb(0x2B, 0x21, 0x18),
        ),
        lit: Color32::from_rgb(0xB4, 0x53, 0x09),
        rules: [
            ANY_RATIO,
            Rule::Range(0.1, 100.0),
            Rule::Range(10.0, 4_000.0),
        ],
    },
    // Bus: painted steel blue, pointer knobs, a needle, stepped controls.
    Model {
        panel: Panel {
            top: Color32::from_rgb(0x3C, 0x4C, 0x5E),
            foot: Color32::from_rgb(0x29, 0x34, 0x41),
            brushed: None,
            legend: Color32::from_rgb(0xE6, 0xED, 0xF5),
            scale: Color32::from_rgb(0xFB, 0xBF, 0x24),
        },
        knob: KnobLook {
            body: Color32::from_rgb(0x18, 0x1C, 0x21),
            cap: Color32::from_rgb(0x2A, 0x30, 0x38),
            pointer: Color32::from_rgb(0xF8, 0xFA, 0xFC),
            shape: KnobShape::Pointer,
        },
        meter: Meter::Needle(
            Color32::from_rgb(0xF3, 0xEC, 0xD8),
            Color32::from_rgb(0x1D, 0x1A, 0x16),
        ),
        lit: Color32::from_rgb(0xFB, 0xBF, 0x24),
        rules: [
            Rule::Steps(&[2.0, 4.0, 10.0]),
            Rule::Steps(&[0.1, 0.3, 1.0, 3.0, 10.0, 30.0]),
            Rule::Steps(&[100.0, 300.0, 600.0, 1_200.0]),
        ],
    },
    // FET: black, silver knobs, green and red LEDs, stepped ratios.
    Model {
        panel: Panel {
            top: Color32::from_rgb(0x17, 0x17, 0x17),
            foot: Color32::from_rgb(0x0D, 0x0D, 0x0D),
            brushed: Some(Color32::from_rgba_premultiplied(5, 5, 5, 5)),
            legend: Color32::from_rgb(0xE8, 0xE8, 0xE8),
            scale: Color32::from_rgb(0xEF, 0x44, 0x44),
        },
        knob: KnobLook {
            body: Color32::from_rgb(0xB9, 0xBD, 0xC3),
            cap: Color32::from_rgb(0xDA, 0xDD, 0xE1),
            pointer: Color32::from_rgb(0x11, 0x11, 0x11),
            shape: KnobShape::Fluted,
        },
        meter: Meter::Ladder(
            Color32::from_rgb(0x22, 0xC5, 0x5E),
            Color32::from_rgb(0xEF, 0x44, 0x44),
        ),
        lit: Color32::from_rgb(0xEF, 0x44, 0x44),
        rules: [
            Rule::Steps(&[4.0, 8.0, 12.0, 20.0]),
            Rule::Range(0.02, 0.8),
            Rule::Range(50.0, 1_100.0),
        ],
    },
    // Opto: cream, large black knobs, a needle.
    Model {
        panel: Panel {
            top: Color32::from_rgb(0xEA, 0xE2, 0xCD),
            foot: Color32::from_rgb(0xD3, 0xC9, 0xB0),
            brushed: None,
            legend: Color32::from_rgb(0x2A, 0x24, 0x20),
            scale: Color32::from_rgb(0x9A, 0x34, 0x12),
        },
        knob: KnobLook {
            body: Color32::from_rgb(0x14, 0x14, 0x14),
            cap: Color32::from_rgb(0x26, 0x26, 0x26),
            pointer: Color32::from_rgb(0xF5, 0xF5, 0xF5),
            shape: KnobShape::Round,
        },
        meter: Meter::Needle(
            Color32::from_rgb(0xFF, 0xF6, 0xDD),
            Color32::from_rgb(0x2B, 0x21, 0x18),
        ),
        lit: Color32::from_rgb(0x9A, 0x34, 0x12),
        rules: [ANY_RATIO, Rule::Range(1.0, 100.0), Rule::Range(20.0, 500.0)],
    },
    // Opto tube: teal enamel, cream pointer knobs, an amber needle.
    Model {
        panel: Panel {
            top: Color32::from_rgb(0x21, 0x4D, 0x4C),
            foot: Color32::from_rgb(0x15, 0x34, 0x34),
            brushed: None,
            legend: Color32::from_rgb(0xE8, 0xF1, 0xEF),
            scale: Color32::from_rgb(0xFB, 0xBF, 0x24),
        },
        knob: KnobLook {
            body: Color32::from_rgb(0xF1, 0xE9, 0xD6),
            cap: Color32::from_rgb(0xE0, 0xD6, 0xBE),
            pointer: Color32::from_rgb(0x2A, 0x24, 0x20),
            shape: KnobShape::Pointer,
        },
        meter: Meter::Needle(
            Color32::from_rgb(0xFF, 0xE2, 0xA6),
            Color32::from_rgb(0x2B, 0x1D, 0x10),
        ),
        lit: Color32::from_rgb(0xFB, 0xBF, 0x24),
        rules: [ANY_RATIO, Rule::Range(5.0, 100.0), Rule::Range(30.0, 500.0)],
    },
    // Vari-mu: hammertone grey-blue, black pointer knobs, a needle.
    Model {
        panel: Panel {
            top: Color32::from_rgb(0x4B, 0x56, 0x61),
            foot: Color32::from_rgb(0x37, 0x40, 0x49),
            brushed: Some(Color32::from_rgba_premultiplied(6, 6, 6, 6)),
            legend: Color32::from_rgb(0xEE, 0xF2, 0xF6),
            scale: Color32::from_rgb(0xFC, 0xA5, 0xA5),
        },
        knob: KnobLook {
            body: Color32::from_rgb(0x12, 0x12, 0x12),
            cap: Color32::from_rgb(0x1F, 0x1F, 0x1F),
            pointer: Color32::from_rgb(0xF5, 0xF5, 0xF5),
            shape: KnobShape::Pointer,
        },
        meter: Meter::Needle(
            Color32::from_rgb(0xF2, 0xEA, 0xD6),
            Color32::from_rgb(0x22, 0x1C, 0x16),
        ),
        lit: Color32::from_rgb(0xFC, 0xA5, 0xA5),
        rules: [
            ANY_RATIO,
            Rule::Range(0.2, 100.0),
            Rule::Range(100.0, 4_000.0),
        ],
    },
    // Distortion: matte black, orange caps and legends, orange LEDs.
    Model {
        panel: Panel {
            top: Color32::from_rgb(0x1C, 0x1C, 0x1C),
            foot: Color32::from_rgb(0x10, 0x10, 0x10),
            brushed: None,
            legend: Color32::from_rgb(0xFB, 0x92, 0x3C),
            scale: Color32::from_rgb(0xF9, 0x73, 0x16),
        },
        knob: KnobLook {
            body: Color32::from_rgb(0x2A, 0x2A, 0x2A),
            cap: Color32::from_rgb(0xF9, 0x73, 0x16),
            pointer: Color32::from_rgb(0x11, 0x11, 0x11),
            shape: KnobShape::Round,
        },
        meter: Meter::Ladder(
            Color32::from_rgb(0xFB, 0x92, 0x3C),
            Color32::from_rgb(0xEF, 0x44, 0x44),
        ),
        lit: Color32::from_rgb(0xF9, 0x73, 0x16),
        rules: [
            ANY_RATIO,
            Rule::Range(0.02, 100.0),
            Rule::Range(10.0, 4_000.0),
        ],
    },
];

/// The console EQ's panel and knob.
const CONSOLE: Panel = Panel {
    top: Color32::from_rgb(0x34, 0x3B, 0x47),
    foot: Color32::from_rgb(0x24, 0x29, 0x32),
    brushed: None,
    legend: Color32::from_rgb(0xE1, 0xE7, 0xEE),
    scale: Color32::from_rgb(0x9C, 0xA3, 0xAF),
};
const CONSOLE_KNOB: KnobLook = KnobLook {
    body: Color32::from_rgb(0x16, 0x18, 0x1B),
    cap: Color32::from_rgb(0x3A, 0x3F, 0x46),
    pointer: Color32::from_rgb(0xF5, 0xF5, 0xF5),
    shape: KnobShape::Fluted,
};

/// How a face fits its room: roomy, or compact (a touch screen or a
/// narrow card), where the scales have ticks but no words, the name plate
/// is one row and its meter a small LED ladder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fit {
    compact: bool,
}

impl Fit {
    /// The fit of a face `width` wide.
    fn of(ui: &Ui, width: f32) -> Self {
        Self {
            compact: Density::of(ui.ctx()) == Density::Touch || width < 600.0,
        }
    }

    /// The margin inside the panel.
    const fn margin(self) -> f32 {
        if self.compact { 10.0 } else { 18.0 }
    }

    /// The space after a row of knob cells, and after the name plate.
    const fn gaps(self) -> (f32, f32) {
        if self.compact {
            (space::S2, space::S6)
        } else {
            (space::S8, space::S12)
        }
    }

    /// The room over a knob for its scale, and under it.
    const fn ring(self) -> (f32, f32) {
        if self.compact {
            (6.0, 4.0)
        } else {
            (24.0, 12.0)
        }
    }
}

/// The window under a knob, high.
const WINDOW: f32 = 18.0;

/// The diameter of a face's knobs in a cell `cell` wide.
fn diameter(ui: &Ui, cell: f32, fit: Fit) -> f32 {
    let least: f32 = match Density::of(ui.ctx()) {
        Density::Mouse => 30.0,
        Density::Touch => 44.0,
    };
    // A compact face keeps its knobs small, so they fit its height.
    let most = if fit.compact { least.max(40.0) } else { 72.0 };
    (cell - 2.0 * 34.0).clamp(least, most)
}

/// The height of a knob cell with a knob `diameter` across: its legend,
/// the scale's words, the knob and its window.
fn cell_height(diameter: f32, fit: Fit) -> f32 {
    let (over, under) = fit.ring();
    LINE + over + diameter + under + WINDOW
}

/// One knob on a face.
#[derive(Clone)]
struct Dial<'a> {
    desc: &'static ParamDesc,
    legend: &'a str,
    look: KnobLook,
    steps: Option<&'a [f32]>,
    words: Option<&'a [&'a str]>,
    /// The part of the range that the model uses, in values.
    active: Option<(f32, f32)>,
    /// Why the reading is in the warn colour, when it is.
    note: Option<String>,
}

/// A knob cell in `rect`: the legend, the scale, the knob and its window.
fn dial_ui(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    (rect, fit): (Rect, Fit),
    dial: &Dial<'_>,
    panel: &Panel,
) {
    let (over, under) = fit.ring();
    let fx = controls.fx;
    let desc = dial.desc;
    let d = diameter(ui, rect.width(), fit);
    legend(
        ui,
        Pos2::new(rect.center().x, rect.top() + LINE / 2.0),
        Align2::CENTER_CENTER,
        dial.legend,
        Role::Label,
        panel.legend,
        rect.width(),
    );
    let center = Pos2::new(rect.center().x, rect.top() + LINE + over + d / 2.0);
    let dial_rect = Rect::from_center_size(center, Vec2::splat(d));
    let control = Knob {
        // A stepped knob keeps the place of its step, not a place on the
        // scale, so it keeps it apart from the view's dragged values.
        id: if dial.steps.is_some() {
            super::drag_id(fx.id, desc.id).with("steps")
        } else {
            super::drag_id(fx.id, desc.id)
        },
        name: dial.legend,
        full: desc.name,
        value: value_of(controls.values, desc),
        scale: Scale::fx(desc),
        reset: desc.default,
        enabled: controls.editable,
        steps: dial.steps,
        words: dial.words,
    };
    let mut marks = marks(&control);
    if fit.compact {
        for (_, words) in &mut marks {
            words.clear();
        }
    }
    let marks: Vec<(f32, &str)> = marks
        .iter()
        .map(|(place, words)| (*place, words.as_str()))
        .collect();
    let active = dial
        .active
        .map(|(low, high)| (control.place(low), control.place(high)));
    paint_scale(ui, center, d / 2.0, &marks, active, panel);
    let reading = Rect::from_center_size(
        Pos2::new(center.x, dial_rect.bottom() + under + WINDOW / 2.0),
        Vec2::new((rect.width() - space::S8).min(d + 40.0), WINDOW),
    );
    let turned = knob::knob(ui, dial_rect, reading, &control, &dial.look);
    if let Some(note) = &dial.note {
        ui.painter().rect_stroke(
            reading,
            crate::theme::radius::SMALL,
            egui::Stroke::new(1.0, Token::Warn.color()),
            egui::StrokeKind::Outside,
        );
        ui.interact(
            reading,
            Id::new(("fx-face-note", fx.id, desc.id)),
            Sense::hover(),
        )
        .on_hover_text(note);
    }
    if let Some(new) = turned.value {
        cx.set(ParamRef::Fx(fx.id, desc.id), ParamValue::Number(new));
    }
    if turned.touched && dial.steps.is_none() && Density::of(ui.ctx()) == Density::Touch {
        ui.data_mut(|data| data.insert_temp(touched_id(fx.id), desc.id));
    }
}

/// The marks of a knob's scale: each step with its short number, or the
/// ends and the middle of a continuous scale with ticks between.
fn marks(knob: &Knob<'_>) -> Vec<(f32, String)> {
    match knob.steps {
        Some(steps) => {
            let count = steps.len();
            (steps.iter().enumerate())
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
                .collect()
        }
        // Ticks at each quarter, words at the ends and the middle.
        None => (0..=4u8)
            .map(|quarter| {
                let place = f32::from(quarter) / 4.0;
                let words = if quarter % 2 == 1 {
                    String::new()
                } else {
                    short_number(knob.scale.value(place))
                };
                (place, words)
            })
            .collect(),
    }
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
        on,
        lit,
        response.hovered() && controls.editable,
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

/// The in or bypassed state of `fx` on a panel at `at` (the left of the
/// words): a lamp and the word.
fn state_lamp(ui: &Ui, at: Pos2, bypassed: bool, panel: &Panel) {
    paint_lamp(
        ui.painter(),
        at,
        !bypassed,
        Color32::from_rgb(0x34, 0xD3, 0x99),
    );
    let words = if bypassed { "Bypassed" } else { "In" };
    legend(
        ui,
        at + Vec2::new(10.0, 0.0),
        Align2::LEFT_CENTER,
        words,
        Role::Label,
        panel.legend,
        80.0,
    );
}

/// The height of the model choice over the character compressor's face.
fn model_row(ui: &Ui, width: f32, fit: Fit) -> f32 {
    let row = Density::of(ui.ctx()).row();
    if fit.compact {
        return row;
    }
    let model = find(FxKind::CharacterCompressor, None, "model");
    let labels = match model.map(|desc| desc.kind) {
        Some(ParamKind::Choice(labels)) => labels,
        _ => &[],
    };
    let mut rows = 1.0;
    let mut used = 0.0;
    for label in labels {
        let part = galley(ui, *label, Role::Body, Token::Text, f32::INFINITY)
            .size()
            .x
            + space::S10 * 2.0;
        let part = Density::of(ui.ctx()).least(Vec2::new(part, row)).x;
        if used > 0.0 && used + part > width {
            rows += 1.0;
            used = 0.0;
        }
        used += part;
    }
    rows * (row + space::S4) - space::S4
}

/// The model choice as a picker field that opens the list of the models:
/// the compact face's. Returns the model that the operator picks.
fn model_picker(ui: &mut Ui, labels: &[&str], index: usize, editable: bool) -> Option<usize> {
    let current = labels.get(index).copied().unwrap_or_default();
    let field = picker(ui, &format!("Model: {current}"), Token::Text, 200.0);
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

/// The character compressor's face in `rect` ([`character_height`] high),
/// the model choice over it: its model's panel, meter, knobs and switches.
#[allow(
    clippy::too_many_lines,
    reason = "one face: its model choice, plate, meter, knobs and switches"
)]
pub(super) fn character(ui: &mut Ui, cx: &mut Cx<'_>, controls: &Controls<'_>, rect: Rect) {
    let fx = controls.fx;
    let kind = fx.kind;
    let param = |key: &str| kind.params().iter().find(|desc| desc.key == key);
    let (
        Some(model),
        Some(threshold),
        Some(ratio),
        Some(attack),
        Some(release),
        Some(auto),
        Some(makeup),
        Some(colour),
        Some(mix),
        Some(key_hp),
        Some(key_freq),
    ) = (
        param("model"),
        param("threshold_db"),
        param("ratio"),
        param("attack_ms"),
        param("release_ms"),
        param("auto_release"),
        param("makeup_db"),
        param("colour_percent"),
        param("mix_percent"),
        param("key_hp_enabled"),
        param("key_hp_freq_hz"),
    )
    else {
        return;
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a choice index"
    )]
    let index = (value_of(controls.values, model).round().max(0.0) as usize).min(MODELS.len() - 1);
    let face = &MODELS[index];
    let fit = Fit::of(ui, rect.width());
    // The model choice, in the app's style, over the panel.
    let choice_height = model_row(ui, rect.width(), fit);
    if let ParamKind::Choice(labels) = model.kind {
        let place = Rect::from_min_size(rect.min, Vec2::new(rect.width(), choice_height));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(place)
                .layout(egui::Layout::left_to_right(egui::Align::Min)),
        );
        let picked = if fit.compact {
            model_picker(&mut child, labels, index, controls.editable)
        } else {
            choice(&mut child, labels, Some(index), controls.editable)
        };
        if let Some(picked) = picked.filter(|picked| *picked != index) {
            cx.set(
                ParamRef::Fx(fx.id, model.id),
                ParamValue::Number(f32::from(u16::try_from(picked).unwrap_or(0))),
            );
        }
    }
    let panel_rect = Rect::from_min_max(
        Pos2::new(rect.left(), rect.top() + choice_height + space::S8),
        rect.max,
    );
    paint_panel(ui, panel_rect, &face.panel);
    let inner = panel_rect.shrink(fit.margin());
    let labels = match model.kind {
        ParamKind::Choice(labels) => labels,
        _ => &[],
    };
    // The top band: the name plate at the left, the meter at the right.
    let top_height = meter_height(face.meter, fit);
    let top = Rect::from_min_size(inner.min, Vec2::new(inner.width(), top_height));
    let mut font = Role::Wordmark.font();
    font.size = if fit.compact { 18.0 } else { 24.0 };
    let plate = ui.painter().layout_no_wrap(
        labels.get(index).copied().unwrap_or_default().to_owned(),
        font,
        face.panel.legend,
    );
    let plate_at = top.left_top() + Vec2::new(4.0, 2.0);
    ui.painter().galley(
        plate_at + Vec2::new(0.0, 1.0),
        plate.clone(),
        Color32::from_black_alpha(150),
    );
    let plate_size = plate.size();
    ui.painter().galley(plate_at, plate, face.panel.legend);
    if fit.compact {
        let at = Pos2::new(
            plate_at.x + plate_size.x + 14.0,
            plate_at.y + plate_size.y / 2.0,
        );
        state_lamp(ui, at, fx.bypass, &face.panel);
    } else {
        legend(
            ui,
            plate_at + Vec2::new(0.0, plate_size.y + 2.0),
            Align2::LEFT_TOP,
            "Character compressor",
            Role::Label,
            face.panel.legend,
            top.width() / 2.0,
        );
        state_lamp(
            ui,
            plate_at + Vec2::new(5.0, plate_size.y + LINE + 14.0),
            fx.bypass,
            &face.panel,
        );
    }
    let db = reduction(cx, fx);
    let plate_width = plate_size.x + if fit.compact { 90.0 } else { 0.0 };
    let meter_width = (top.width() * 0.5)
        .clamp(170.0, 300.0)
        .min(top.width() - plate_width - space::S16);
    let meter_rect = Rect::from_min_size(
        Pos2::new(top.right() - meter_width, top.top()),
        Vec2::new(meter_width, top_height),
    );
    let meter = match (face.meter, fit.compact) {
        (Meter::Needle(..), true) => Meter::Ladder(face.lit, Color32::from_rgb(0xEF, 0x44, 0x44)),
        (meter, _) => meter,
    };
    match meter {
        Meter::Needle(paper, ink) => {
            paint_needle(ui, meter_rect.shrink2(Vec2::new(0.0, 2.0)), db, paper, ink);
        }
        Meter::Ladder(low, high) if fit.compact => {
            paint_ladder(ui, meter_rect, db, (low, high), face.panel.legend);
        }
        Meter::Ladder(low, high) => {
            legend(
                ui,
                meter_rect.left_top(),
                Align2::LEFT_TOP,
                "Gain reduction, dB",
                Role::Label,
                face.panel.legend,
                meter_rect.width(),
            );
            let ladder = Rect::from_min_max(
                Pos2::new(meter_rect.left(), meter_rect.top() + LINE),
                meter_rect.max,
            );
            paint_ladder(ui, ladder, db, (low, high), face.panel.legend);
        }
    }
    ui.interact(
        meter_rect,
        Id::new(("fx-face-meter", fx.id)),
        Sense::hover(),
    )
    .on_hover_text(format!("Gain reduction: {db:.1} dB"));
    // The knob row under it: the compressor's knobs, then the key filter.
    let row = Rect::from_min_max(
        Pos2::new(inner.left(), top.bottom() + fit.gaps().1),
        inner.max,
    );
    let rules = face.rules;
    let rule_dial = |desc: &'static ParamDesc, rule: Rule, legend: &'static str| {
        let value = value_of(controls.values, desc);
        let (steps, active, note) = match rule {
            Rule::Steps(steps) => (Some(steps), None, None),
            Rule::Range(low, high) => {
                let used = value.clamp(low, high);
                let scale = Scale::fx(desc);
                let note =
                    ((used - value).abs() > f32::EPSILON * value.abs().max(1.0)).then(|| {
                        format!(
                            "{}: set to {}; this model uses {} (its range is {} to {})",
                            desc.name,
                            scale.label(value),
                            scale.label(used),
                            scale.label(low),
                            scale.label(high)
                        )
                    });
                // The lit part of the scale only where the model narrows it.
                let narrow = low > desc.min || high < desc.max;
                (None, narrow.then_some((low, high)), note)
            }
        };
        Dial {
            desc,
            legend,
            look: face.knob,
            steps,
            words: None,
            active,
            note,
        }
    };
    let plain = |desc: &'static ParamDesc, legend: &'static str| Dial {
        desc,
        legend,
        look: face.knob,
        steps: None,
        words: None,
        active: None,
        note: None,
    };
    let colour_legend = if index == 7 { "Drive" } else { "Colour" };
    let dials = [
        plain(threshold, "Threshold"),
        rule_dial(ratio, rules[0], "Ratio"),
        rule_dial(attack, rules[1], "Attack"),
        rule_dial(release, rules[2], "Release"),
        plain(makeup, "Make-up"),
        plain(colour, colour_legend),
        plain(mix, "Mix"),
        plain(key_freq, "Key HP"),
    ];
    let (columns, cell) = grid(ui, row.width(), dials.len(), fit);
    let d = diameter(ui, cell.x, fit);
    let button = Vec2::new(
        (d + 24.0).min(cell.x - space::S8),
        if fit.compact { 22.0 } else { 24.0 },
    );
    for (at, dial) in dials.iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "a few cells")]
        let cell_rect = Rect::from_min_size(
            row.min
                + Vec2::new(
                    (at % columns) as f32 * cell.x,
                    (at / columns) as f32 * cell.y,
                ),
            Vec2::new(cell.x, cell.y),
        );
        // The release does nothing while auto release is on.
        let auto_on = value_of(controls.values, auto) >= 0.5;
        let mut dial_note = dial.note.clone();
        if dial.desc.id == release.id && auto_on {
            dial_note = Some("Auto release is on: the model sets the release".to_owned());
        }
        let dial = Dial {
            note: dial_note,
            ..*dial
        };
        dial_ui(ui, cx, controls, (cell_rect, fit), &dial, &face.panel);
        let under = Rect::from_center_size(
            Pos2::new(
                cell_rect.center().x,
                cell_rect.top() + cell_height(d, fit) + space::S4 + button.y / 2.0,
            ),
            button,
        );
        if dial.desc.id == release.id {
            button_ui(ui, cx, controls, auto, under, ("Auto", face.lit));
        } else if dial.desc.id == key_freq.id {
            button_ui(ui, cx, controls, key_hp, under, ("Key HP in", face.lit));
        }
    }
}

/// The height of a face's meter.
const fn meter_height(meter: Meter, fit: Fit) -> f32 {
    match (meter, fit.compact) {
        (_, true) => 30.0,
        (Meter::Needle(..), false) => 112.0,
        (Meter::Ladder(..), false) => 64.0,
    }
}

/// The columns of a face's knob grid for `count` knobs in `width`, and the
/// size of a cell: as many in a row as fit at least 92 points each.
fn grid(ui: &Ui, width: f32, count: usize, fit: Fit) -> (usize, Vec2) {
    let least = match Density::of(ui.ctx()) {
        Density::Mouse => 92.0,
        Density::Touch => 104.0,
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a few columns"
    )]
    let columns = ((width / least).floor() as usize).clamp(1, count);
    #[allow(clippy::cast_precision_loss, reason = "a few columns")]
    let cell_width = width / columns as f32;
    let d = diameter(ui, cell_width, fit);
    let button = Density::of(ui.ctx()).row().min(24.0);
    let button = if fit.compact { 22.0 } else { button };
    (
        columns,
        Vec2::new(
            cell_width,
            cell_height(d, fit) + space::S4 + button + fit.gaps().0,
        ),
    )
}

/// The height of the character compressor's face, its model choice over
/// it, in `width`.
pub(super) fn character_height(ui: &Ui, controls: &Controls<'_>, width: f32) -> f32 {
    let model = find(controls.fx.kind, None, "model");
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a choice index"
    )]
    let index = model.map_or(0, |desc| {
        (value_of(controls.values, desc).round().max(0.0) as usize).min(MODELS.len() - 1)
    });
    let fit = Fit::of(ui, width);
    let inner = width - 2.0 * fit.margin();
    let (columns, cell) = grid(ui, inner, 8, fit);
    let rows = 8usize.div_ceil(columns);
    #[allow(clippy::cast_precision_loss, reason = "a few rows")]
    let knobs = rows as f32 * cell.y;
    model_row(ui, width, fit)
        + space::S8
        + fit.margin()
        + meter_height(MODELS[index].meter, fit)
        + fit.gaps().1
        + knobs
        + fit.margin()
}

/// The sections of the console EQ's face, left to right: a title and its
/// parameter keys.
const CONSOLE_SECTIONS: [(&str, &[&str]); 5] = [
    ("High-pass", &["high_pass"]),
    ("Low", &["low_freq", "low_gain_db"]),
    ("Mid", &["mid_freq", "mid_gain_db", "mid_high_q"]),
    ("High · 12 kHz", &["high_gain_db"]),
    ("Output", &["drive_db", "output_db"]),
];

/// The knobs of the console EQ's face, in its sections' order.
const CONSOLE_KNOBS: usize = 8;

/// The height of the console EQ's face in `width`.
pub(super) fn console_height(ui: &Ui, width: f32) -> f32 {
    let fit = Fit::of(ui, width);
    let inner = width - 2.0 * fit.margin();
    let (columns, cell) = grid(ui, inner, CONSOLE_KNOBS, fit);
    let rows = CONSOLE_KNOBS.div_ceil(columns);
    #[allow(clippy::cast_precision_loss, reason = "a few rows")]
    let knobs = rows as f32 * cell.y;
    fit.margin() + LINE + space::S4 + knobs + fit.margin()
}

/// The console EQ's face in `rect`: a section for each band (stepped knobs
/// for the stepped frequencies, knobs for the gains, High Q), then the
/// drive and the output. Each band's knob caps are in `colours`, the
/// colours of its nodes in the graph.
#[allow(
    clippy::too_many_lines,
    reason = "one face: its sections, knobs and switches"
)]
pub(super) fn console(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    controls: &Controls<'_>,
    rect: Rect,
    colours: &[Color32],
) {
    let kind = controls.fx.kind;
    paint_panel(ui, rect, &CONSOLE);
    let fit = Fit::of(ui, rect.width());
    let inner = rect.shrink(fit.margin());
    let (columns, cell) = grid(ui, inner.width(), CONSOLE_KNOBS, fit);
    let d = diameter(ui, cell.x, fit);
    let button = Vec2::new(
        (d + 24.0).min(cell.x - space::S8),
        if fit.compact { 22.0 } else { 24.0 },
    );
    let top = inner.top() + LINE + space::S4;
    let mut at = 0usize;
    // A choice's steps are its indexes, and its words its labels.
    let indexes: [f32; 8] = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0];
    for (section, (title, keys)) in CONSOLE_SECTIONS.iter().enumerate() {
        let first = at;
        let cap = colours.get(section).copied();
        let params = keys
            .iter()
            .filter_map(|key| kind.params().iter().find(|desc| desc.key == *key));
        let high_q = params.clone().find(|desc| desc.kind == ParamKind::Toggle);
        for desc in params.filter(|desc| desc.kind != ParamKind::Toggle) {
            #[allow(clippy::cast_precision_loss, reason = "a few cells")]
            let place = Rect::from_min_size(
                Pos2::new(
                    inner.left() + (at % columns) as f32 * cell.x,
                    top + (at / columns) as f32 * cell.y,
                ),
                cell,
            );
            let look = KnobLook {
                cap: cap.filter(|_| section < 4).unwrap_or(CONSOLE_KNOB.cap),
                ..CONSOLE_KNOB
            };
            let (steps, words) = match desc.kind {
                ParamKind::Choice(labels) => (
                    Some(&indexes[..labels.len().min(indexes.len())]),
                    Some(labels),
                ),
                _ => (None, None),
            };
            let legend_words = if desc.key == "high_pass" {
                std::borrow::Cow::Borrowed("Frequency")
            } else {
                super::control_name(desc)
            };
            let dial = Dial {
                desc,
                legend: &legend_words,
                look,
                steps,
                words,
                active: None,
                note: None,
            };
            dial_ui(ui, cx, controls, (place, fit), &dial, &CONSOLE);
            if let Some(toggle) = high_q.filter(|_| desc.key == "mid_gain_db") {
                let under = Rect::from_center_size(
                    Pos2::new(
                        place.center().x,
                        place.top() + cell_height(d, fit) + space::S4 + button.y / 2.0,
                    ),
                    button,
                );
                button_ui(
                    ui,
                    cx,
                    controls,
                    toggle,
                    under,
                    ("High Q", cap.unwrap_or(CONSOLE.scale)),
                );
            }
            at += 1;
        }
        // The section's title over its knobs, and a line before it.
        if at > first {
            #[allow(clippy::cast_precision_loss, reason = "a few cells")]
            let left = inner.left() + (first % columns) as f32 * cell.x;
            #[allow(clippy::cast_precision_loss, reason = "a few cells")]
            let right = inner.left() + ((at - 1) % columns + 1) as f32 * cell.x;
            #[allow(clippy::cast_precision_loss, reason = "a few rows")]
            let y = top + (first / columns) as f32 * cell.y - space::S4;
            let ink = cap.filter(|_| section < 4).unwrap_or(CONSOLE.legend);
            legend(
                ui,
                Pos2::new(f32::midpoint(left, right), y),
                Align2::CENTER_BOTTOM,
                title,
                Role::Strong,
                ink,
                right - left,
            );
            if !first.is_multiple_of(columns) {
                ui.painter().vline(
                    left,
                    (y - LINE + 2.0)..=(y + cell.y - space::S8),
                    egui::Stroke::new(1.0, Color32::from_black_alpha(110)),
                );
            }
        }
    }
    state_lamp(
        ui,
        Pos2::new(inner.left() + 16.0, rect.bottom() - fit.margin() / 2.0),
        controls.fx.bypass,
        &CONSOLE,
    );
}
