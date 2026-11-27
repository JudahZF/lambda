//! Painted parts of the hardware-style faces of the character effects: a
//! panel with its material, knobs with their caps and scales, a needle
//! meter, an LED ladder, lamps and engraved legends. Every part is a few
//! vector shapes, so a face costs little in each frame; nothing is a
//! picture.
//!
//! The colours of a face are its own (the material of its panel), so they
//! live here and not in the chrome tokens of [`super::Token`]. The text on
//! a panel keeps the contrast of the chrome: each [`Panel`] has a legend
//! colour that reads on it.

use egui::{Align2, Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, Vec2};

use super::{Role, radius};

/// The start of a knob's sweep, clockwise from 3 o'clock: 7:30.
pub const START: f32 = 0.75 * std::f32::consts::PI;
/// The length of a knob's sweep: to 4:30 over the top.
pub const SWEEP: f32 = 1.5 * std::f32::consts::PI;

/// The point at `position` (0 to 1) of a knob's sweep around `center`.
pub fn at(center: Pos2, radius: f32, position: f32) -> Pos2 {
    center + radius * Vec2::angled(START + SWEEP * position.clamp(0.0, 1.0))
}

/// The material of a face's panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Panel {
    /// The panel colour at its top.
    pub top: Color32,
    /// The panel colour at its foot.
    pub foot: Color32,
    /// Fine lines across, as on brushed metal; `None` for a painted panel.
    pub brushed: Option<Color32>,
    /// The engraved legends and the scale marks.
    pub legend: Color32,
    /// The colour of the lit scale where a model acts.
    pub scale: Color32,
}

/// The style of a knob.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KnobLook {
    /// The body (skirt).
    pub body: Color32,
    /// The cap on the body.
    pub cap: Color32,
    /// The pointer line on the cap.
    pub pointer: Color32,
    /// The form of the knob.
    pub shape: KnobShape,
}

/// The form of a knob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KnobShape {
    /// A round knob with a smooth skirt.
    Round,
    /// A round knob whose edge has flutes.
    Fluted,
    /// A pointer knob: a narrow bar across a round base.
    Pointer,
}

/// The laid-out `text` in `role` and `colour`, wrapped at `width`.
fn inked(
    ui: &Ui,
    text: &str,
    role: Role,
    colour: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    ui.painter()
        .layout(text.to_owned(), role.font(), colour, width)
}

/// Paints a panel in `rect`: the material, a bevel and four screws.
pub fn paint_panel(ui: &Ui, rect: Rect, panel: &Panel) {
    let painter = ui.painter();
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), panel.top);
    mesh.colored_vertex(rect.right_top(), panel.top);
    mesh.colored_vertex(rect.right_bottom(), panel.foot);
    mesh.colored_vertex(rect.left_bottom(), panel.foot);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
    if let Some(line) = panel.brushed {
        // A fixed set of lines, the same in every frame.
        let mut y = rect.top() + 3.0;
        let mut step = 0u32;
        while y < rect.bottom() - 2.0 {
            let alpha = [0.5_f32, 1.0, 0.3, 0.8, 0.6][(step % 5) as usize];
            painter.hline(
                (rect.left() + 2.0)..=(rect.right() - 2.0),
                y,
                Stroke::new(1.0, line.gamma_multiply(alpha)),
            );
            y += [3.0, 5.0, 2.0, 4.0][(step % 4) as usize];
            step += 1;
        }
    }
    painter.rect_stroke(
        rect,
        radius::CONTROL,
        Stroke::new(1.0, Color32::from_white_alpha(28)),
        StrokeKind::Inside,
    );
    painter.rect_stroke(
        rect.expand(1.0),
        radius::CONTROL,
        Stroke::new(1.0, Color32::from_black_alpha(200)),
        StrokeKind::Inside,
    );
    for corner in [
        rect.left_top() + Vec2::new(9.0, 9.0),
        rect.right_top() + Vec2::new(-9.0, 9.0),
        rect.left_bottom() + Vec2::new(9.0, -9.0),
        rect.right_bottom() + Vec2::new(-9.0, -9.0),
    ] {
        screw(painter, corner);
    }
}

/// A screw head at `center`.
fn screw(painter: &Painter, center: Pos2) {
    painter.circle_filled(center, 3.5, Color32::from_gray(58));
    painter.circle_stroke(
        center,
        3.5,
        Stroke::new(1.0, Color32::from_black_alpha(160)),
    );
    painter.line_segment(
        [center + Vec2::new(-2.2, 1.0), center + Vec2::new(2.2, -1.0)],
        Stroke::new(1.0, Color32::from_gray(24)),
    );
}

/// An engraved legend: `text` in the panel's legend colour with a dark
/// line under it, as if cut into the panel. Returns its rectangle.
pub fn legend(
    ui: &Ui,
    at: Pos2,
    align: Align2,
    text: &str,
    role: Role,
    colour: Color32,
    width: f32,
) -> Rect {
    let words = inked(ui, text, role, colour, width);
    let rect = align.anchor_size(at, words.size());
    let painter = ui.painter();
    let shadow = inked(ui, text, role, Color32::from_black_alpha(150), width);
    painter.galley(
        rect.min + Vec2::new(0.0, 1.0),
        shadow,
        Color32::from_black_alpha(150),
    );
    painter.galley(rect.min, words, colour);
    rect
}

/// Paints a knob of radius `radius` at `center`, turned to `position` (0
/// to 1). A knob that does not act is dimmed.
pub fn paint_knob(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    position: f32,
    look: &KnobLook,
    (enabled, hovered): (bool, bool),
) {
    let dim = |colour: Color32| {
        if enabled {
            colour
        } else {
            colour.gamma_multiply(0.55)
        }
    };
    // The shadow under the knob, then the skirt.
    painter.circle_filled(
        center + Vec2::new(0.0, radius * 0.12),
        radius,
        Color32::from_black_alpha(120),
    );
    match look.shape {
        KnobShape::Round => {
            painter.circle_filled(center, radius, dim(look.body));
        }
        KnobShape::Fluted => {
            painter.circle_filled(center, radius * 0.92, dim(look.body));
            for flute in 0..18u8 {
                let angle = f32::from(flute) * std::f32::consts::TAU / 18.0;
                painter.circle_filled(
                    center + radius * 0.88 * Vec2::angled(angle),
                    radius * 0.13,
                    dim(look.body),
                );
            }
        }
        KnobShape::Pointer => {
            painter.circle_filled(center, radius * 0.78, dim(look.body));
            // The bar, along the pointer, wide at its base.
            let along = Vec2::angled(START + SWEEP * position.clamp(0.0, 1.0));
            let across = along.rot90();
            let tip = center + along * radius;
            let tail = center - along * radius * 0.62;
            let bar = vec![
                tip + across * radius * 0.12,
                tail + across * radius * 0.34,
                tail - across * radius * 0.34,
                tip - across * radius * 0.12,
            ];
            painter.add(Shape::convex_polygon(bar, dim(look.body), Stroke::NONE));
        }
    }
    let rim = if hovered && enabled {
        Color32::from_white_alpha(90)
    } else {
        Color32::from_black_alpha(140)
    };
    let cap = radius
        * if look.shape == KnobShape::Pointer {
            0.5
        } else {
            0.66
        };
    painter.circle_stroke(center, radius * 0.97, Stroke::new(1.0, rim));
    painter.circle_filled(center, cap, dim(look.cap));
    // A soft light from the top left.
    painter.circle_filled(
        center + Vec2::new(-cap * 0.25, -cap * 0.3),
        cap * 0.55,
        Color32::from_white_alpha(22),
    );
    painter.circle_stroke(center, cap, Stroke::new(1.0, Color32::from_black_alpha(90)));
    painter.line_segment(
        [
            at(center, radius * 0.18, position),
            at(center, radius * 0.92, position),
        ],
        Stroke::new((radius * 0.1).clamp(1.5, 3.0), dim(look.pointer)),
    );
}

/// The scale around a knob: a tick at each mark (a place 0 to 1 and its
/// words), its words outside it, and the lit part of the sweep where the
/// model acts (`active`, places 0 to 1).
pub fn paint_scale(
    ui: &Ui,
    center: Pos2,
    radius: f32,
    marks: &[(f32, &str)],
    active: Option<(f32, f32)>,
    panel: &Panel,
) {
    let painter = ui.painter();
    let ring = radius + 4.0;
    if let Some((low, high)) = active {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a few dozen points"
        )]
        let steps = (((high - low) * 40.0).ceil().max(1.0)) as u16;
        let arc: Vec<Pos2> = (0..=steps)
            .map(|step| {
                at(
                    center,
                    ring,
                    low + (high - low) * f32::from(step) / f32::from(steps),
                )
            })
            .collect();
        painter.add(Shape::line(arc, Stroke::new(2.0, panel.scale)));
    }
    for (place, words) in marks {
        painter.line_segment(
            [at(center, ring, *place), at(center, ring + 4.0, *place)],
            Stroke::new(1.0, panel.legend),
        );
        if words.is_empty() {
            continue;
        }
        let out = at(center, ring + 6.0, *place) - center;
        // Words sit outside the tick, on the side that it points to.
        let align = Align2([
            if out.x > 3.0 {
                egui::Align::Min
            } else if out.x < -3.0 {
                egui::Align::Max
            } else {
                egui::Align::Center
            },
            if out.y > 3.0 {
                egui::Align::Min
            } else if out.y < -3.0 {
                egui::Align::Max
            } else {
                egui::Align::Center
            },
        ]);
        legend(
            ui,
            center + out,
            align,
            words,
            Role::MonoSmall,
            panel.legend,
            60.0,
        );
    }
}

/// A needle meter of the gain reduction in `rect`: a lit window with a
/// scale from 0 dB (at the right, where the needle rests) to 20 dB, and the
/// needle at `db`.
pub fn paint_needle(ui: &Ui, rect: Rect, db: f32, face: Color32, ink: Color32) {
    let painter = ui.painter();
    painter.rect_filled(rect.expand(3.0), radius::SMALL, Color32::from_gray(18));
    painter.rect_filled(rect, radius::SMALL, face);
    let pivot = Pos2::new(rect.center().x, rect.bottom() + rect.height() * 0.35);
    let length = rect.height() * 1.12;
    // The scale: 0 dB at the right end, 20 dB at the left end.
    let marks: [(f32, &str); 7] = [
        (0.0, "0"),
        (1.0, "1"),
        (2.0, "2"),
        (3.0, "3"),
        (5.0, "5"),
        (10.0, "10"),
        (20.0, "20"),
    ];
    let span = 0.42 * std::f32::consts::PI;
    let angle = |db: f32| {
        // A square-root scale opens the first decibels, as a real one does.
        let place = (db.clamp(0.0, 20.0) / 20.0).sqrt();
        -std::f32::consts::FRAC_PI_2 + span / 2.0 - span * place
    };
    let arc: Vec<Pos2> = (0..=30u8)
        .map(|step| {
            pivot
                + Vec2::angled(angle(
                    20.0 * f32::from(step) / 30.0 * f32::from(step) / 30.0,
                )) * length
                    * 0.86
        })
        .collect();
    painter.add(Shape::line(arc, Stroke::new(1.0, ink)));
    for (db, words) in marks {
        let direction = Vec2::angled(angle(db));
        painter.line_segment(
            [
                pivot + direction * length * 0.86,
                pivot + direction * length * 0.93,
            ],
            Stroke::new(1.0, ink),
        );
        let place = pivot + direction * length * 0.99;
        let shown = inked(ui, words, Role::MonoSmall, ink, 40.0);
        let at = Align2::CENTER_BOTTOM.anchor_size(place, shown.size()).min;
        painter.galley(at, shown, ink);
    }
    let words = inked(
        ui,
        "GR dB",
        Role::Label,
        ink.gamma_multiply(0.8),
        rect.width(),
    );
    let at = Align2::CENTER_CENTER
        .anchor_size(
            Pos2::new(rect.center().x, rect.bottom() - rect.height() * 0.28),
            words.size(),
        )
        .min;
    painter.galley(at, words, ink.gamma_multiply(0.8));
    let needle = Vec2::angled(angle(db));
    let clip = painter.with_clip_rect(rect);
    clip.line_segment(
        [
            pivot + needle * length * 0.3,
            pivot + needle * length * 0.97,
        ],
        Stroke::new(1.5, Color32::from_rgb(0x20, 0x18, 0x14)),
    );
    // The glass: a light band over the top of the window.
    let glass = Rect::from_min_max(
        rect.min,
        Pos2::new(rect.right(), rect.top() + rect.height() * 0.3),
    );
    painter.rect_filled(glass, radius::SMALL, Color32::from_white_alpha(10));
    painter.rect_stroke(
        rect,
        radius::SMALL,
        Stroke::new(1.0, Color32::from_black_alpha(180)),
        StrokeKind::Outside,
    );
}

/// The steps of an LED ladder of the gain reduction, in dB.
pub const LADDER: [(f32, &str); 10] = [
    (1.0, "1"),
    (2.0, "2"),
    (3.0, "3"),
    (4.0, "4"),
    (6.0, "6"),
    (8.0, "8"),
    (10.0, "10"),
    (15.0, "15"),
    (20.0, "20"),
    (30.0, "30"),
];

/// An LED ladder of the gain reduction in `rect`, one LED per step of
/// [`LADDER`] with its number over it: an LED lights when the reduction
/// reaches its step. The first steps light in `low`, the deep ones in
/// `high`.
pub fn paint_ladder(ui: &Ui, rect: Rect, db: f32, (low, high): (Color32, Color32), ink: Color32) {
    let painter = ui.painter();
    #[allow(clippy::cast_precision_loss, reason = "ten LEDs")]
    let pitch = rect.width() / LADDER.len() as f32;
    let led = (pitch * 0.34).clamp(3.0, 6.0);
    let y = rect.bottom() - led - 1.0;
    for (index, (step, words)) in LADDER.iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "ten LEDs")]
        let x = rect.left() + pitch * (index as f32 + 0.5);
        let lit = db >= *step - 0.05;
        let colour = if index < 6 { low } else { high };
        let center = Pos2::new(x, y);
        painter.circle_filled(center, led + 1.5, Color32::from_black_alpha(200));
        if lit {
            painter.circle_filled(center, led * 1.9, colour.gamma_multiply(0.18));
            painter.circle_filled(center, led, colour);
        } else {
            painter.circle_filled(center, led, colour.gamma_multiply(0.18));
        }
        legend(
            ui,
            Pos2::new(x, y - led - 4.0),
            Align2::CENTER_BOTTOM,
            words,
            Role::MonoSmall,
            ink,
            pitch,
        );
    }
}

/// A lamp at `center`: lit in `colour`, or dark.
pub fn paint_lamp(painter: &Painter, center: Pos2, lit: bool, colour: Color32) {
    painter.circle_filled(center, 5.5, Color32::from_black_alpha(200));
    if lit {
        painter.circle_filled(center, 9.0, colour.gamma_multiply(0.2));
        painter.circle_filled(center, 4.0, colour);
        painter.circle_filled(
            center + Vec2::new(-1.0, -1.2),
            1.4,
            Color32::from_white_alpha(140),
        );
    } else {
        painter.circle_filled(center, 4.0, colour.gamma_multiply(0.2));
    }
}

/// A push button of a face in `rect`: raised when out, lit in `colour`
/// when in, with its words.
pub fn paint_button(ui: &Ui, rect: Rect, words: &str, on: bool, colour: Color32, hovered: bool) {
    let painter = ui.painter();
    painter.rect_filled(
        rect.translate(Vec2::new(0.0, 1.5)),
        radius::SMALL,
        Color32::from_black_alpha(160),
    );
    let fill = if on {
        colour
    } else if hovered {
        Color32::from_gray(64)
    } else {
        Color32::from_gray(46)
    };
    painter.rect_filled(rect, radius::SMALL, fill);
    painter.rect_stroke(
        rect,
        radius::SMALL,
        Stroke::new(1.0, Color32::from_white_alpha(30)),
        StrokeKind::Inside,
    );
    let ink = if on {
        Color32::from_gray(16)
    } else {
        Color32::from_gray(226)
    };
    let shown = inked(ui, words, Role::Label, ink, rect.width());
    let at = Align2::CENTER_CENTER
        .anchor_size(rect.center(), shown.size())
        .min;
    painter.galley(at, shown, ink);
}

/// A small dark window with a reading in it, under a knob: the exact value
/// in mono, light on dark, as a console's value window.
pub fn paint_window(painter: &Painter, rect: Rect) {
    painter.rect_filled(rect, radius::SMALL, Color32::from_rgb(0x0C, 0x0E, 0x10));
    painter.rect_stroke(
        rect,
        radius::SMALL,
        Stroke::new(1.0, Color32::from_white_alpha(26)),
        StrokeKind::Outside,
    );
}
