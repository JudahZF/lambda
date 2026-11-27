//! Painted parts of the hardware-style faces of the character effects: a
//! panel with its finish, rack ears and screws, knobs with skirts and caps,
//! a VU meter with its bezel, LED ladders, lamps, push buttons and engraved
//! legends. Every part is a few vector shapes drawn in Lambda's own design,
//! so a face costs little in each frame; nothing is a picture.
//!
//! The colours of a face are its own (the material of its panel), so they
//! live here and in the faces, not in the chrome tokens of
//! [`super::Token`]. Each [`Panel`] has a legend colour that reads on it.

use egui::{Align2, Color32, Id, Mesh, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, Vec2};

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
    /// A round knob with a smooth skirt and a pointer line.
    Round,
    /// A round knob whose edge has flutes, as a machined metal knob.
    Fluted,
    /// A pointer ("chicken-head") knob: a bar across a round base.
    Pointer,
    /// A round knob on a wide skirt disk with ticks that turn with it.
    Skirted,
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

/// The laid-out `text` on one line, never wrapped.
fn one_line(ui: &Ui, text: &str, role: Role, colour: Color32) -> std::sync::Arc<egui::Galley> {
    ui.painter()
        .layout_no_wrap(text.to_owned(), role.font(), colour)
}

/// A vertical blend from `top` to `foot` over `rect`.
fn blend(rect: Rect, top: Color32, foot: Color32) -> Shape {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), foot);
    mesh.colored_vertex(rect.left_bottom(), foot);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    Shape::mesh(mesh)
}

/// The brushed lines of a panel in `rect` in `line`: a fixed set of thin
/// lines, built once into a mesh and kept while the panel's place and
/// colour stay.
fn brushed(ui: &Ui, rect: Rect, line: Color32) -> std::sync::Arc<Mesh> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    for value in [rect.min.x, rect.min.y, rect.max.x, rect.max.y] {
        value.to_bits().hash(&mut hasher);
    }
    line.hash(&mut hasher);
    let key = hasher.finish();
    let id = egui::Id::new("hardware-brushed");
    if let Some((kept, mesh)) = ui.data(|data| data.get_temp::<(u64, std::sync::Arc<Mesh>)>(id))
        && kept == key
    {
        return mesh;
    }
    let mut mesh = Mesh::default();
    let mut y = rect.top() + 3.0;
    let mut step = 0usize;
    while y < rect.bottom() - 2.0 {
        let alpha = [0.5_f32, 1.0, 0.3, 0.8, 0.6][step % 5];
        mesh.add_colored_rect(
            Rect::from_min_max(
                Pos2::new(rect.left() + 2.0, y - 0.5),
                Pos2::new(rect.right() - 2.0, y + 0.5),
            ),
            line.gamma_multiply(alpha),
        );
        y += [3.0, 5.0, 2.0, 4.0][step % 4];
        step += 1;
    }
    let mesh = std::sync::Arc::new(mesh);
    ui.data_mut(|data| data.insert_temp(id, (key, mesh.clone())));
    mesh
}

/// The width of a rack ear at a panel `height` high.
pub fn ear_width(height: f32) -> f32 {
    (height * 0.09).clamp(12.0, 26.0)
}

/// Paints a panel in `rect`: the finish, a bevel and its screws. With
/// `ears`, a rack ear with two slotted holes stands at each side (they are
/// in `rect`), and the screws go in the ears. Returns the face inside the
/// ears.
pub fn paint_panel(ui: &Ui, rect: Rect, panel: &Panel, ears: bool) -> Rect {
    let painter = ui.painter();
    // The shadow of the unit on the card.
    painter.rect_filled(
        rect.translate(Vec2::new(0.0, 3.0)),
        radius::CONTROL,
        Color32::from_black_alpha(110),
    );
    painter.add(blend(rect, panel.top, panel.foot));
    if let Some(line) = panel.brushed {
        painter.add(Shape::Mesh(brushed(ui, rect, line)));
    }
    // A bevel: light along the top edge, dark along the foot.
    painter.hline(
        rect.x_range(),
        rect.top() + 0.5,
        Stroke::new(1.0, Color32::from_white_alpha(46)),
    );
    painter.hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, Color32::from_black_alpha(150)),
    );
    painter.rect_stroke(
        rect,
        radius::SMALL,
        Stroke::new(1.0, Color32::from_black_alpha(190)),
        StrokeKind::Outside,
    );
    if ears {
        let ear = ear_width(rect.height());
        for (left, right) in [
            (rect.left(), rect.left() + ear),
            (rect.right() - ear, rect.right()),
        ] {
            let ear_rect = Rect::from_x_y_ranges(left..=right, rect.y_range());
            painter.rect_filled(ear_rect, 0.0, Color32::from_black_alpha(26));
            let x = ear_rect.center().x;
            for y in [
                rect.top() + rect.height() * 0.2,
                rect.bottom() - rect.height() * 0.2,
            ] {
                slot(painter, Pos2::new(x, y), ear * 0.32);
            }
        }
        painter.vline(
            rect.left() + ear,
            rect.y_range(),
            Stroke::new(1.0, Color32::from_black_alpha(90)),
        );
        painter.vline(
            rect.right() - ear,
            rect.y_range(),
            Stroke::new(1.0, Color32::from_black_alpha(90)),
        );
        Rect::from_min_max(
            Pos2::new(rect.left() + ear, rect.top()),
            Pos2::new(rect.right() - ear, rect.bottom()),
        )
    } else {
        for corner in [
            rect.left_top() + Vec2::new(9.0, 9.0),
            rect.right_top() + Vec2::new(-9.0, 9.0),
            rect.left_bottom() + Vec2::new(9.0, -9.0),
            rect.right_bottom() + Vec2::new(-9.0, -9.0),
        ] {
            screw(painter, corner);
        }
        rect
    }
}

/// A slotted rack hole with a screw in it at `center`.
fn slot(painter: &Painter, center: Pos2, half: f32) {
    let hole = Rect::from_center_size(center, Vec2::new(half * 2.6, half * 1.6));
    painter.rect_filled(hole, radius::PILL, Color32::from_black_alpha(170));
    screw(painter, center);
}

/// A screw head at `center`.
fn screw(painter: &Painter, center: Pos2) {
    painter.circle_filled(center, 3.8, Color32::from_gray(150));
    painter.circle_filled(center + Vec2::new(-0.6, -0.6), 2.6, Color32::from_gray(190));
    painter.circle_stroke(
        center,
        3.8,
        Stroke::new(1.0, Color32::from_black_alpha(170)),
    );
    painter.line_segment(
        [center + Vec2::new(-2.4, 1.0), center + Vec2::new(2.4, -1.0)],
        Stroke::new(1.2, Color32::from_gray(70)),
    );
}

/// An inset plate in `rect` (a darker plate set into a frame): a fill, a
/// dark line round it and a light one under it.
pub fn paint_plate(ui: &Ui, rect: Rect, colour: Color32) {
    let painter = ui.painter();
    painter.rect_filled(rect, radius::SMALL, colour);
    painter.rect_stroke(
        rect,
        radius::SMALL,
        Stroke::new(2.0, Color32::from_black_alpha(130)),
        StrokeKind::Inside,
    );
    painter.rect_stroke(
        rect.expand(1.0),
        radius::SMALL,
        Stroke::new(1.0, Color32::from_white_alpha(40)),
        StrokeKind::Outside,
    );
}

/// An engraved legend: `text` in `colour` with a dark line under it, as if
/// cut into the panel, on one line (never wrapped; cut to `width`).
/// Returns its rectangle.
pub fn legend(
    ui: &Ui,
    at: Pos2,
    align: Align2,
    text: &str,
    role: Role,
    colour: Color32,
    width: f32,
) -> Rect {
    // Shaped once (twice where it is too wide), then painted as the shadow
    // and as the ink. Too wide, it is set smaller (to 80 %), and then cut
    // with an ellipsis: it never wraps.
    let mut words = one_line(ui, text, role, Color32::PLACEHOLDER);
    if words.size().x > width + 0.5 {
        let mut font = role.font();
        font.size *= (width / words.size().x).max(0.8);
        let mut job =
            egui::text::LayoutJob::simple_singleline(text.to_owned(), font, Color32::PLACEHOLDER);
        job.wrap = egui::text::TextWrapping {
            max_width: width.max(1.0),
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('\u{2026}'),
        };
        words = ui.painter().layout_job(job);
    }
    let rect = align.anchor_size(at, words.size());
    let painter = ui.painter();
    painter.galley_with_override_text_color(
        rect.min + Vec2::new(0.0, 1.0),
        words.clone(),
        Color32::from_black_alpha(150),
    );
    painter.galley_with_override_text_color(rect.min, words, colour);
    rect
}

/// The width of `text` in `role` on one line.
pub fn text_width(ui: &Ui, text: &str, role: Role) -> f32 {
    one_line(ui, text, role, Color32::WHITE).size().x
}

/// Paints a knob of radius `radius` at `center`, turned to `position` (0
/// to 1): its shadow, skirt, cap with a soft light from the top left, and
/// its pointer. A knob that does not act is dimmed.
#[allow(
    clippy::too_many_lines,
    reason = "one knob: its shadow, skirt, cap, light and pointer"
)]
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
    let along = Vec2::angled(START + SWEEP * position.clamp(0.0, 1.0));
    painter.circle_filled(
        center + Vec2::new(radius * 0.08, radius * 0.16),
        radius * 1.02,
        Color32::from_black_alpha(130),
    );
    let cap_radius = match look.shape {
        KnobShape::Round => {
            painter.circle_filled(center, radius, dim(look.body));
            // The skirt's lit upper rim and its darker lower rim.
            painter.circle_stroke(
                center,
                radius - 1.0,
                Stroke::new(2.0, Color32::from_black_alpha(70)),
            );
            radius * 0.72
        }
        KnobShape::Fluted => {
            painter.circle_filled(center, radius * 0.9, dim(look.body));
            for flute in 0..20u8 {
                let angle = f32::from(flute) * std::f32::consts::TAU / 20.0;
                painter.circle_filled(
                    center + radius * 0.86 * Vec2::angled(angle),
                    radius * 0.13,
                    dim(look.body),
                );
            }
            radius * 0.68
        }
        KnobShape::Skirted => {
            // A wide skirt disk with ticks that turn with the knob.
            painter.circle_filled(center, radius, dim(look.body));
            for tick in 0..=10u8 {
                let place = f32::from(tick) / 10.0;
                let turned = place + position - 0.5;
                if !(0.0..=1.0).contains(&turned) {
                    continue;
                }
                painter.line_segment(
                    [
                        at(center, radius * 0.8, turned),
                        at(center, radius * 0.96, turned),
                    ],
                    Stroke::new(1.0, dim(look.pointer).gamma_multiply(0.6)),
                );
            }
            painter.circle_stroke(
                center,
                radius - 0.5,
                Stroke::new(1.0, Color32::from_black_alpha(110)),
            );
            radius * 0.62
        }
        KnobShape::Pointer => {
            // A chicken-head: a small dark base, and on it a long bar in
            // the cap's colour, tapered to its tip and round at its tail.
            painter.circle_filled(center, radius * 0.56, dim(look.body));
            let across = along.rot90();
            let tip = center + along * radius;
            let tail = center - along * radius * 0.58;
            let bar = vec![
                tip + across * radius * 0.13,
                tail + across * radius * 0.36,
                tail - across * radius * 0.36,
                tip - across * radius * 0.13,
            ];
            painter.circle_filled(
                tail + Vec2::new(0.0, 1.5),
                radius * 0.36,
                Color32::from_black_alpha(90),
            );
            painter.add(Shape::convex_polygon(
                bar,
                dim(look.cap),
                Stroke::new(1.0, Color32::from_black_alpha(130)),
            ));
            painter.circle_filled(tail, radius * 0.36, dim(look.cap));
            painter.circle_stroke(
                tail,
                radius * 0.36,
                Stroke::new(1.0, Color32::from_black_alpha(110)),
            );
            radius * 0.2
        }
    };
    let rim = if hovered && enabled {
        Color32::from_white_alpha(110)
    } else {
        Color32::from_black_alpha(150)
    };
    painter.circle_stroke(center, radius * 0.99, Stroke::new(1.0, rim));
    // The cap: a darker ring, then the cap, then two lights from the top
    // left, as a turned cap catches the light.
    painter.circle_filled(center, cap_radius, dim(look.cap));
    let light = center + Vec2::new(-cap_radius * 0.22, -cap_radius * 0.28);
    painter.circle_filled(light, cap_radius * 0.66, Color32::from_white_alpha(14));
    painter.circle_filled(light, cap_radius * 0.38, Color32::from_white_alpha(18));
    painter.circle_stroke(
        center,
        cap_radius,
        Stroke::new(1.0, Color32::from_black_alpha(110)),
    );
    let inner = if look.shape == KnobShape::Pointer {
        0.1
    } else {
        0.18
    };
    painter.line_segment(
        [
            center + along * radius * inner,
            center
                + along
                    * radius
                    * if look.shape == KnobShape::Pointer {
                        0.95
                    } else {
                        0.9
                    },
        ],
        Stroke::new((radius * 0.09).clamp(1.5, 3.0), dim(look.pointer)),
    );
}

/// The scale round a knob: a tick at each mark (a place 0 to 1 and its
/// words), the words outside it, and the lit part of the sweep where the
/// model acts (`active`, places 0 to 1). Words never wrap.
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
        let steps = ((high - low) * 40.0).ceil().max(1.0) as u16;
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

/// The look of a VU meter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vu {
    /// The meter's face (its paper) and the ink of its scale.
    pub face: Color32,
    /// The ink of the scale and the needle.
    pub ink: Color32,
    /// The colour of the scale over 0 VU.
    pub red: Color32,
    /// The bezel round the window.
    pub bezel: Color32,
    /// True for a lamp behind the face: a warm glow.
    pub lit: bool,
}

/// The place of `vu` (in VU, -20 to +3) on a VU meter's arc, 0 to 1: the
/// scale of a VU meter is even in voltage, not in decibels.
fn vu_place(vu: f32) -> f32 {
    10f32.powf(vu.clamp(-23.0, 3.0) / 20.0) / 10f32.powf(3.0 / 20.0)
}

/// The angle of `place` (0 to 1) on a meter's arc, from the left end.
fn vu_angle(place: f32) -> f32 {
    let span = 0.58 * std::f32::consts::PI;
    -std::f32::consts::FRAC_PI_2 - span / 2.0 + span * place
}

/// A VU meter of the gain reduction in `rect`: a bezel, the face with the
/// classic VU scale (-20 to +3, red over 0), the needle with its hub, and
/// the glass. The needle rests at 0 and falls to the left by the gain
/// reduction `db` (already smoothed: [`needle`]); `words` name the meter.
#[allow(
    clippy::too_many_lines,
    reason = "one meter: its bezel, face, scale, needle and glass"
)]
pub fn paint_vu(ui: &Ui, rect: Rect, db: f32, vu: &Vu, words: &str) {
    let painter = ui.painter();
    let bezel = (rect.height() * 0.08).clamp(3.0, 9.0);
    painter.rect_filled(
        rect.translate(Vec2::new(0.0, 2.0)),
        radius::SMALL,
        Color32::from_black_alpha(120),
    );
    painter.rect_filled(rect, radius::SMALL, vu.bezel);
    painter.rect_stroke(
        rect,
        radius::SMALL,
        Stroke::new(1.0, Color32::from_white_alpha(40)),
        StrokeKind::Inside,
    );
    let window = rect.shrink(bezel);
    painter.add(blend(window, vu.face, vu.face.gamma_multiply(0.86)));
    let clip = painter.with_clip_rect(window);
    if vu.lit {
        // The lamp behind the face: a warm glow from below, in the window.
        clip.circle_filled(
            Pos2::new(window.center().x, window.bottom()),
            window.height() * 0.9,
            Color32::from_rgba_unmultiplied(255, 186, 80, 22),
        );
    }
    let pivot = Pos2::new(window.center().x, window.bottom() + window.height() * 0.32);
    let length = window.height() * 1.08;
    let arc_radius = length * 0.84;
    let point = |place: f32, radius: f32| pivot + Vec2::angled(vu_angle(place)) * radius;
    // The arc: black to 0 VU, red over it.
    let zero = vu_place(0.0);
    for (from, to, colour, width) in [(0.0, zero, vu.ink, 1.2), (zero, 1.0, vu.red, 3.0)] {
        let arc: Vec<Pos2> = (0..=24u8)
            .map(|step| point(from + (to - from) * f32::from(step) / 24.0, arc_radius))
            .collect();
        clip.add(Shape::line(arc, Stroke::new(width, colour)));
    }
    let size = if window.height() > 70.0 {
        Role::Label
    } else {
        Role::MonoSmall
    };
    for (mark, words) in [
        (-20.0, "20"),
        (-10.0, "10"),
        (-7.0, "7"),
        (-5.0, "5"),
        (-3.0, "3"),
        (-2.0, "2"),
        (-1.0, "1"),
        (0.0, "0"),
        (1.0, "1"),
        (2.0, "2"),
        (3.0, "3"),
    ] {
        let place = vu_place(mark);
        let ink = if mark > 0.0 { vu.red } else { vu.ink };
        clip.line_segment(
            [point(place, arc_radius), point(place, arc_radius * 1.07)],
            Stroke::new(1.0, ink),
        );
        // Thin the words where they would touch.
        let thin = window.width() < 150.0 && matches!(words, "7" | "2" | "1");
        if thin {
            continue;
        }
        let shown = one_line(ui, words, size, ink);
        let at = Align2::CENTER_BOTTOM
            .anchor_size(point(place, arc_radius * 1.1), shown.size())
            .min;
        clip.galley(at, shown, ink);
    }
    let name = one_line(ui, words, Role::Label, vu.ink.gamma_multiply(0.85));
    let at = Align2::CENTER_CENTER
        .anchor_size(
            Pos2::new(window.center().x, window.bottom() - window.height() * 0.3),
            name.size(),
        )
        .min;
    clip.galley(at, name, vu.ink.gamma_multiply(0.85));
    // The needle: from 0 VU down to the left by the reduction.
    let needle = Vec2::angled(vu_angle(vu_place(-db.max(0.0))));
    clip.line_segment(
        [
            pivot + needle * length * 0.32,
            pivot + needle * length * 0.99,
        ],
        Stroke::new(1.6, Color32::from_rgb(0x1A, 0x14, 0x10)),
    );
    // The hub where the needle comes into the window.
    let hub = Pos2::new(window.center().x, window.bottom());
    clip.circle_filled(hub, window.height() * 0.16, vu.bezel.gamma_multiply(0.9));
    clip.circle_stroke(
        hub,
        window.height() * 0.16,
        Stroke::new(1.0, Color32::from_black_alpha(140)),
    );
    // The glass: a light band over the top of the window.
    let glass = Rect::from_min_max(
        window.min,
        Pos2::new(window.right(), window.top() + window.height() * 0.35),
    );
    painter.rect_filled(glass, radius::SMALL, Color32::from_white_alpha(14));
    painter.rect_stroke(
        window,
        radius::SMALL,
        Stroke::new(1.0, Color32::from_black_alpha(190)),
        StrokeKind::Outside,
    );
}

/// The needle of the meter `id` at `db` after its ballistics: it moves
/// towards `db` with a VU meter's time (about 300 ms to settle), so a meter
/// frame does not make it jump. Asks for a repaint while it moves.
pub fn needle(ui: &Ui, id: Id, db: f32) -> f32 {
    let (now, dt) = ui.input(|input| (input.time, input.stable_dt));
    let kept = ui.data(|data| data.get_temp::<(f32, f64)>(id));
    let shown = match kept {
        Some((last, at)) if now - at < 1.0 => {
            let step = 1.0 - (-dt.max(0.0) / 0.065).exp();
            last + (db - last) * step
        }
        _ => db,
    };
    ui.data_mut(|data| data.insert_temp(id, (shown, now)));
    if (shown - db).abs() > 0.05 {
        ui.ctx().request_repaint();
    }
    shown
}

/// An LED ladder of the gain reduction in `rect`: one LED per step of
/// `steps` with its number over it; an LED lights when the reduction
/// reaches its step. The first LEDs light in `low`, the deep ones in
/// `high`. Numbers never wrap: where an LED's pitch is too small for its
/// number, every other number is left out.
pub fn paint_ladder(
    ui: &Ui,
    rect: Rect,
    db: f32,
    steps: &[(f32, &str)],
    (low, high): (Color32, Color32),
    ink: Color32,
) {
    let painter = ui.painter();
    #[allow(clippy::cast_precision_loss, reason = "a few LEDs")]
    let pitch = rect.width() / steps.len().max(1) as f32;
    // The LEDs leave room over them for their numbers: a ladder always
    // has some.
    let led = (pitch * 0.3)
        .clamp(2.5, 5.5)
        .min((rect.height() - 15.0) / 2.0)
        .max(2.0);
    let y = rect.bottom() - led - 1.0;
    let widest = steps
        .iter()
        .map(|(_, words)| text_width(ui, words, Role::MonoSmall))
        .fold(0.0, f32::max);
    // Every LED, every second or every third, as the numbers fit.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a small count"
    )]
    let every = ((widest + 3.0) / pitch).ceil().clamp(1.0, 4.0) as usize;
    let words_room = rect.height() - led * 2.0 - 2.0 >= 9.0;
    for (index, (step, words)) in steps.iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "a few LEDs")]
        let x = rect.left() + pitch * (index as f32 + 0.5);
        let lit = db >= *step - 0.05;
        let colour = if index * 3 < steps.len() * 2 {
            low
        } else {
            high
        };
        let center = Pos2::new(x, y);
        painter.circle_filled(center, led + 1.5, Color32::from_black_alpha(210));
        if lit {
            painter.circle_filled(center, led * 2.0, colour.gamma_multiply(0.2));
            painter.circle_filled(center, led, colour);
            painter.circle_filled(
                center + Vec2::new(-led * 0.3, -led * 0.3),
                led * 0.35,
                Color32::from_white_alpha(120),
            );
        } else {
            painter.circle_filled(center, led, colour.gamma_multiply(0.16));
        }
        if words_room && index % every == 0 {
            legend(
                ui,
                Pos2::new(x, y - led - 3.0),
                Align2::CENTER_BOTTOM,
                words,
                Role::MonoSmall,
                ink,
                pitch * 2.0,
            );
        }
    }
}

/// A lamp at `center`, `size` across: lit in `colour`, or dark.
pub fn paint_lamp(painter: &Painter, center: Pos2, size: f32, (lit, colour): (bool, Color32)) {
    let radius = size / 2.0;
    painter.circle_filled(center, radius + 1.5, Color32::from_black_alpha(210));
    if lit {
        painter.circle_filled(center, radius * 2.2, colour.gamma_multiply(0.22));
        painter.circle_filled(center, radius, colour);
        painter.circle_filled(
            center + Vec2::new(-radius * 0.3, -radius * 0.35),
            radius * 0.38,
            Color32::from_white_alpha(140),
        );
    } else {
        painter.circle_filled(center, radius, colour.gamma_multiply(0.2));
    }
}

/// A push button of a face in `rect`, with its words and an LED in it lit
/// in `colour` when it is in. A button that takes no input is flat and
/// faint.
pub fn paint_button(
    ui: &Ui,
    rect: Rect,
    words: &str,
    (on, enabled, hovered): (bool, bool, bool),
    colour: Color32,
) {
    let painter = ui.painter();
    if enabled {
        painter.rect_filled(
            rect.translate(Vec2::new(0.0, 1.5)),
            radius::SMALL,
            Color32::from_black_alpha(170),
        );
    }
    let face = match (enabled, hovered) {
        (false, _) => Color32::from_gray(38),
        (true, true) => Color32::from_gray(70),
        (true, false) => Color32::from_gray(54),
    };
    painter.add(blend(rect, face, face.gamma_multiply(0.75)));
    painter.rect_stroke(
        rect,
        radius::SMALL,
        Stroke::new(
            1.0,
            Color32::from_white_alpha(if enabled { 36 } else { 14 }),
        ),
        StrokeKind::Inside,
    );
    let led = Pos2::new(rect.left() + rect.height() * 0.42, rect.center().y);
    paint_lamp(
        painter,
        led,
        (rect.height() * 0.28).clamp(4.0, 8.0),
        (on && enabled, colour),
    );
    let ink = if enabled {
        Color32::from_gray(230)
    } else {
        Color32::from_gray(110)
    };
    let text_left = led.x + rect.height() * 0.3;
    let room = rect.right() - text_left - 3.0;
    let shown = inked(ui, words, Role::Label, ink, room.max(1.0));
    let at = Align2::CENTER_CENTER
        .anchor_size(
            Pos2::new(f32::midpoint(text_left, rect.right()), rect.center().y),
            shown.size(),
        )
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
