//! Graphs for effect views: a frame with grid lines and labels, curves and
//! handles, and the mapping between screen points and values that drags
//! use. A frequency axis is logarithmic from 20 Hz to 20 kHz; a level axis
//! is linear in dB.

use egui::{Align2, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, Vec2};

use super::widgets::paint_text;
use super::{HAIRLINE, Role, Token, radius, space};

/// One axis of a graph: a range of values, linear or logarithmic.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axis {
    /// The value at the start: the left or the bottom.
    pub min: f32,
    /// The value at the end: the right or the top.
    pub max: f32,
    /// True for a logarithmic axis. `min` is above 0.
    pub log: bool,
}

impl Axis {
    /// Frequency: 20 Hz to 20 kHz, logarithmic.
    pub const FREQ: Self = Self {
        min: 20.0,
        max: 20_000.0,
        log: true,
    };

    /// A linear axis from `min` to `max`.
    pub const fn linear(min: f32, max: f32) -> Self {
        Self {
            min,
            max,
            log: false,
        }
    }

    /// The place of `value` on the axis: 0 at `min`, 1 at `max`. A value
    /// outside the range gives a place outside 0 to 1.
    pub fn fraction(&self, value: f32) -> f32 {
        if self.log {
            (value / self.min).ln() / (self.max / self.min).ln()
        } else {
            (value - self.min) / (self.max - self.min)
        }
    }

    /// The value at place `fraction`: the inverse of [`Axis::fraction`].
    pub fn value(&self, fraction: f32) -> f32 {
        if self.log {
            self.min * (self.max / self.min).powf(fraction)
        } else {
            self.min + fraction * (self.max - self.min)
        }
    }
}

/// Grid lines of a frequency axis, with their labels.
pub const FREQ_MARKS: [(f32, &str); 8] = [
    (50.0, "50"),
    (100.0, "100"),
    (200.0, "200"),
    (500.0, "500"),
    (1_000.0, "1k"),
    (2_000.0, "2k"),
    (5_000.0, "5k"),
    (10_000.0, "10k"),
];

/// A graph: a rectangle on the screen and an axis for each direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Graph {
    /// Where the graph is.
    pub rect: Rect,
    /// The horizontal axis, left to right.
    pub x: Axis,
    /// The vertical axis, bottom to top.
    pub y: Axis,
}

/// The farthest that a curve point goes outside the frame, as a fraction
/// of the frame: a level of `-inf` draws as a steep line out of the frame.
const OVERSHOOT: f32 = 0.5;

impl Graph {
    /// The screen point of the values `(x, y)`.
    pub fn point(&self, x: f32, y: f32) -> Pos2 {
        self.at(self.x.fraction(x), self.y.fraction(y))
    }

    /// The screen point at places `(x, y)` of the axes, 0 to 1 inside the
    /// frame. A place that is not a number draws at the edge.
    pub fn at(&self, x: f32, y: f32) -> Pos2 {
        let place = |fraction: f32| {
            if fraction.is_nan() {
                0.0
            } else {
                fraction.clamp(-OVERSHOOT, 1.0 + OVERSHOOT)
            }
        };
        Pos2::new(
            self.rect.left() + self.rect.width() * place(x),
            self.rect.bottom() - self.rect.height() * place(y),
        )
    }

    /// The values `(x, y)` at screen point `pos`: the inverse of
    /// [`Graph::point`].
    pub fn value(&self, pos: Pos2) -> (f32, f32) {
        (
            self.x.value((pos.x - self.rect.left()) / self.rect.width()),
            self.y
                .value((self.rect.bottom() - pos.y) / self.rect.height()),
        )
    }

    /// The change of place on each axis for a pointer move of `delta`.
    pub fn travel(&self, delta: Vec2) -> (f32, f32) {
        (delta.x / self.rect.width(), -delta.y / self.rect.height())
    }

    /// Paints the frame: the base fill, a hairline border, a grid line
    /// at each mark and its label. `x_marks` and `y_marks` are values of
    /// the axes; `zero` gets a brighter line. A label that would touch the
    /// one before it is left out (its grid line stays), so a small graph
    /// keeps its labels apart.
    pub fn paint_frame(
        &self,
        ui: &Ui,
        x_marks: &[(f32, &str)],
        y_marks: &[(f32, &str)],
        zero: Option<f32>,
    ) {
        let painter = ui.painter();
        let rect = self.rect;
        painter.rect_filled(rect, radius::SMALL, Token::Base.color());
        let mut last_right = f32::NEG_INFINITY;
        for &(x, label) in x_marks {
            let at = self.point(x, self.y.min).x;
            if at <= rect.left() + 1.0 || at >= rect.right() - 1.0 {
                continue;
            }
            painter.vline(at, rect.y_range(), Token::Hairline.hairline());
            let width =
                super::widgets::galley(ui, label, Role::MonoSmall, Token::Dim, f32::INFINITY)
                    .size()
                    .x;
            if at + space::S2 < last_right + space::S6 || at + space::S2 + width > rect.right() {
                continue;
            }
            last_right = at + space::S2 + width;
            paint_text(
                ui,
                Pos2::new(at + space::S2, rect.bottom() - space::S2),
                Align2::LEFT_BOTTOM,
                label,
                Role::MonoSmall,
                Token::Dim,
                f32::INFINITY,
            );
        }
        let mut last_y = f32::NEG_INFINITY;
        for &(y, label) in y_marks {
            let at = self.point(self.x.min, y).y;
            if at <= rect.top() + 1.0 || at >= rect.bottom() - 1.0 {
                continue;
            }
            // Labels sit over their line, about 12 px high; one too near
            // the one before keeps only its line. The bottom row is the x
            // labels'.
            let crowded = (at - last_y).abs() < 14.0 || at > rect.bottom() - 14.0;
            let token = if zero == Some(y) {
                Token::Faint
            } else {
                Token::Hairline
            };
            painter.hline(rect.x_range(), at, token.hairline());
            if crowded {
                continue;
            }
            last_y = at;
            paint_text(
                ui,
                Pos2::new(rect.left() + space::S2, at - space::S2),
                Align2::LEFT_BOTTOM,
                label,
                Role::MonoSmall,
                Token::Dim,
                f32::INFINITY,
            );
        }
        painter.rect_stroke(
            rect,
            radius::SMALL,
            Token::Hairline.hairline(),
            StrokeKind::Inside,
        );
    }

    /// Paints a curve through `points`, places `(x, y)` of the axes, cut at
    /// the frame.
    pub fn paint_curve(&self, ui: &Ui, points: impl Iterator<Item = (f32, f32)>, stroke: Stroke) {
        let line: Vec<Pos2> = points.map(|(x, y)| self.at(x, y)).collect();
        ui.painter()
            .with_clip_rect(self.rect)
            .add(Shape::line(line, stroke));
    }

    /// Paints a bar from the bottom of the frame up to place `top`, across
    /// places `left` to `right` of the x axis: one band of an analyser.
    pub fn paint_bar(&self, ui: &Ui, left: f32, right: f32, top: f32, token: Token) {
        let bar = Rect::from_min_max(self.at(left, top.clamp(0.0, 1.0)), self.at(right, 0.0));
        ui.painter()
            .with_clip_rect(self.rect)
            .rect_filled(bar, 0.0, token.color());
    }
}

/// The radius of a curve handle.
pub const HANDLE: f32 = 7.0;

/// The hit area of a graph handle `size` across at `center` (a finger's
/// 40 px on a touch screen, [`super::Density::hit`]), cut half-way to each
/// of the handles at `others`, so where two areas would meet, the nearer
/// handle takes the touch.
pub fn handle_area(ui: &Ui, center: Pos2, size: Vec2, others: &[Pos2]) -> Rect {
    let mut area = super::Density::of(ui.ctx()).hit(Rect::from_center_size(center, size));
    for other in others {
        let apart = *other - center;
        if apart.length() < 1.0 || apart.length() > area.size().max_elem() {
            continue;
        }
        let middle = center + apart / 2.0;
        // Cut across the axis where they stand furthest apart, never into
        // the handle's own drawn size.
        if apart.x.abs() >= apart.y.abs() {
            if apart.x > 0.0 {
                area.max.x = area.max.x.min(middle.x).max(center.x + size.x / 2.0);
            } else {
                area.min.x = area.min.x.max(middle.x).min(center.x - size.x / 2.0);
            }
        } else if apart.y > 0.0 {
            area.max.y = area.max.y.min(middle.y).max(center.y + size.y / 2.0);
        } else {
            area.min.y = area.min.y.max(middle.y).min(center.y - size.y / 2.0);
        }
    }
    area
}

/// How a handle looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleLook {
    /// A part that acts: a ring in the text colour.
    On,
    /// The selected part: an accent fill.
    Selected,
    /// A part that is out, or a handle that does not react: faint.
    Out,
}

/// Paints a round handle at `center` with a short `label` (a band number)
/// in it. A hovered handle that reacts gets a wider ring.
pub fn paint_handle(ui: &Ui, center: Pos2, label: &str, look: HandleLook, hovered: bool) {
    let painter = ui.painter();
    let (fill, ring, text) = match look {
        HandleLook::On => (Token::Surface, Token::Text, Token::Text),
        HandleLook::Selected => (Token::Accent, Token::Accent, Token::AccentText),
        HandleLook::Out => (Token::Surface, Token::Faint, Token::Dim),
    };
    painter.circle_filled(center, HANDLE, fill.color());
    let width = if hovered && look != HandleLook::Out {
        HAIRLINE * 2.0
    } else {
        HAIRLINE
    };
    painter.circle_stroke(center, HANDLE, Stroke::new(width, ring.color()));
    paint_text(
        ui,
        center,
        Align2::CENTER_CENTER,
        label,
        Role::MonoSmall,
        text,
        HANDLE * 2.0,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph() -> Graph {
        Graph {
            rect: Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(300.0, 200.0)),
            x: Axis::FREQ,
            y: Axis::linear(-18.0, 18.0),
        }
    }

    /// The frequency axis is logarithmic: 20 Hz and 20 kHz are the edges
    /// and 632 Hz (their geometric mean) the middle. 0 dB is the middle of
    /// a ±18 dB axis. Points map back to their values, at the ends, at
    /// 1 kHz and at 0 dB, as drags need.
    #[test]
    fn graph_maps_values_to_points_and_back() {
        let graph = graph();
        assert_eq!(graph.point(20.0, -18.0), graph.rect.left_bottom());
        let top_right = graph.point(20_000.0, 18.0);
        assert!((top_right - graph.rect.right_top()).length() < 1e-3);
        let middle = graph.point(632.455_5, 0.0);
        assert!((middle - graph.rect.center()).length() < 1e-2);
        let at_1k = graph.point(1_000.0, 0.0);
        let expected_x = 100.0 + 300.0 * (1_000.0_f32 / 20.0).log10() / 3.0;
        assert!((at_1k.x - expected_x).abs() < 1e-3 && (at_1k.y - 150.0).abs() < 1e-3);
        for (hz, db) in [(20.0, -18.0), (1_000.0, 0.0), (20_000.0, 18.0), (63.0, 7.5)] {
            let (back_hz, back_db) = graph.value(graph.point(hz, db));
            assert!(
                (back_hz / hz - 1.0).abs() < 1e-4,
                "{hz} Hz came back as {back_hz}"
            );
            assert!(
                (back_db - db).abs() < 1e-4,
                "{db} dB came back as {back_db}"
            );
        }
        // A level of -inf or NaN draws at a bounded place.
        let low = graph.point(1_000.0, f32::NEG_INFINITY);
        assert!(low.y.is_finite() && low.y > graph.rect.bottom());
        assert!(graph.point(f32::NAN, 0.0).x.is_finite());
    }
}
