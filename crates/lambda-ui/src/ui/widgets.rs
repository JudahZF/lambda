//! Custom-painted widgets for LAMDA Console.
//!
//! These are deliberately hand-drawn with `egui::Painter` rather than
//! composed from stock widgets, because the look of the console rests on
//! precise metering, fader caps, and readout displays that egui does not
//! ship. Every widget here reads from the shared theme — they carry no
//! color decisions of their own.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2,
};

use crate::model::{StripColor, VolumeStage};
use crate::ui::theme;

// =========================================================================
//  Small text helpers
// =========================================================================

/// Small monospace readout label ("-6.2 dB", "1.25 kHz").
pub fn readout_text(value_db: f32) -> String {
    if value_db <= VolumeStage::MIN_DB + 0.05 {
        "-\u{221E}".to_owned()
    } else if value_db >= 0.0 {
        format!("+{value_db:>4.1}")
    } else {
        format!("{value_db:>5.1}")
    }
}

pub fn format_hz(hz: f32) -> String {
    if hz >= 1000.0 {
        format!("{:.2} kHz", hz / 1000.0)
    } else {
        format!("{hz:.0} Hz")
    }
}

// =========================================================================
//  Eyebrow + section label
// =========================================================================

pub fn eyebrow(ui: &mut Ui, text: &str) {
    let galley = ui.painter().layout_no_wrap(
        text.to_uppercase(),
        FontId::new(9.5, egui::FontFamily::Proportional),
        theme::TEXT_MUTED,
    );
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    // Letter-spacing approximation: egui can't tracking-space natively, so we
    // render character by character with a fixed gap. Cheap and looks tidy.
    let mut cursor = rect.left_top();
    for c in text.to_uppercase().chars() {
        let g = ui.painter().layout_no_wrap(
            c.to_string(),
            FontId::new(9.5, egui::FontFamily::Proportional),
            theme::TEXT_MUTED,
        );
        ui.painter().galley(cursor, g.clone(), theme::TEXT_MUTED);
        cursor.x += g.size().x + 1.4;
    }
}

// =========================================================================
//  Pill / chip
// =========================================================================

pub fn chip(ui: &mut Ui, text: &str, active: bool) -> Response {
    let (bg, fg, stroke) = if active {
        (
            Color32::from_rgba_unmultiplied(110, 210, 200, 28),
            theme::ACCENT_GLOW,
            Stroke::new(1.0, theme::ACCENT_DIM),
        )
    } else {
        (theme::SURFACE_2, theme::TEXT_SECONDARY, Stroke::new(1.0, theme::HAIRLINE))
    };
    let font = FontId::new(10.5, egui::FontFamily::Proportional);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font.clone(), fg);
    let padding = Vec2::new(10.0, 5.0);
    let size = galley.size() + padding * 2.0;
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS_PILL as u8),
        bg,
        stroke,
        StrokeKind::Inside,
    );
    let text_pos = rect.center() - galley.size() / 2.0;
    ui.painter().galley(text_pos, galley, fg);
    response
}

// =========================================================================
//  Segmented control (Channels/Busses, Mono/Stereo, Input A/B, etc.)
// =========================================================================

pub struct Segmented<'a, T: PartialEq + Copy> {
    pub value: &'a mut T,
    pub options: &'a [(T, &'a str)],
}

impl<'a, T: PartialEq + Copy> Segmented<'a, T> {
    pub fn new(value: &'a mut T, options: &'a [(T, &'a str)]) -> Self {
        Self { value, options }
    }

    pub fn ui(self, ui: &mut Ui) -> Response {
        let font = FontId::new(11.5, egui::FontFamily::Proportional);
        let pad = Vec2::new(12.0, 6.0);
        // Width derived from widest label.
        let widest = self
            .options
            .iter()
            .map(|(_, l)| {
                ui.painter()
                    .layout_no_wrap(l.to_string(), font.clone(), theme::TEXT_PRIMARY)
                    .size()
                    .x
            })
            .fold(0.0_f32, f32::max);
        let cell_w = widest + pad.x * 2.0;
        let height = 26.0;
        let size = Vec2::new(cell_w * self.options.len() as f32 + 4.0, height);
        let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());

        // Outer well.
        ui.painter().rect(
            rect,
            CornerRadius::same(theme::RADIUS_CHIP),
            theme::SURFACE_SUNK,
            Stroke::new(1.0, theme::HAIRLINE),
            StrokeKind::Inside,
        );

        let inner_pad = 2.0;
        let inner = rect.shrink(inner_pad);
        let cell_w = inner.width() / self.options.len() as f32;

        for (i, (opt, label)) in self.options.iter().enumerate() {
            let r = Rect::from_min_size(
                Pos2::new(inner.left() + cell_w * i as f32, inner.top()),
                Vec2::new(cell_w, inner.height()),
            );
            let is_active = *self.value == *opt;
            let hovered = ui.input(|i| i.pointer.hover_pos())
                .map(|p| r.contains(p))
                .unwrap_or(false);

            if is_active {
                ui.painter().rect(
                    r.shrink(1.0),
                    CornerRadius::same(theme::RADIUS_CHIP - 2),
                    theme::SURFACE_2,
                    Stroke::new(1.0, theme::ACCENT_DIM),
                    StrokeKind::Inside,
                );
                // Tiny top glow.
                let glow = Rect::from_min_size(
                    Pos2::new(r.left() + 10.0, r.top() + 2.0),
                    Vec2::new(r.width() - 20.0, 1.0),
                );
                ui.painter().rect_filled(glow, CornerRadius::same(1), theme::ACCENT);
            }

            let fg = if is_active {
                theme::TEXT_PRIMARY
            } else if hovered {
                theme::TEXT_SECONDARY
            } else {
                theme::TEXT_MUTED
            };

            let galley = ui
                .painter()
                .layout_no_wrap(label.to_string(), font.clone(), fg);
            let p = r.center() - galley.size() / 2.0;
            ui.painter().galley(p, galley, fg);

            // Click detection.
            let interact = ui.interact(r, ui.id().with(("segmented", i, label.to_string())), Sense::click());
            if interact.clicked() {
                *self.value = *opt;
                response.mark_changed();
            }
        }

        response
    }
}

// =========================================================================
//  Readout (value-in-a-well)
// =========================================================================

pub fn readout(ui: &mut Ui, label: &str, value: &str) {
    theme::inset_frame().show(ui, |ui| {
        ui.vertical(|ui| {
            ui.add_space(1.0);
            eyebrow(ui, label);
            ui.add_space(3.0);
            ui.label(
                egui::RichText::new(value)
                    .font(theme::mono(14.0))
                    .color(theme::TEXT_PRIMARY),
            );
        });
    });
}

// =========================================================================
//  Vertical LED meter
// =========================================================================

/// A vertical peak meter, value in [0.0, 1.0].
pub fn vertical_meter(ui: &mut Ui, size: Vec2, value: f32, peak: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);

    // Trough.
    painter.rect(
        rect,
        CornerRadius::same(3),
        theme::SURFACE_SUNK,
        Stroke::new(1.0, theme::HAIRLINE),
        StrokeKind::Inside,
    );

    let segments = 22;
    let seg_gap = 1.0_f32;
    let inner = rect.shrink(2.0);
    let seg_h = (inner.height() - seg_gap * (segments as f32 - 1.0)) / segments as f32;

    for i in 0..segments {
        let t = i as f32 / (segments - 1) as f32;
        let seg_rect = Rect::from_min_size(
            Pos2::new(
                inner.left(),
                inner.bottom() - (i as f32 + 1.0) * seg_h - i as f32 * seg_gap,
            ),
            Vec2::new(inner.width(), seg_h),
        );

        let color = theme::meter_color(t);
        let lit = t <= value + 0.0001;
        let is_peak = (t - peak).abs() <= 1.0 / segments as f32 * 0.55;

        let fill = if lit {
            color
        } else {
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 22)
        };
        painter.rect_filled(seg_rect, CornerRadius::same(1), fill);

        if is_peak && !lit {
            painter.rect_filled(
                seg_rect,
                CornerRadius::same(1),
                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 140),
            );
        }
    }

    response
}

// =========================================================================
//  Vertical fader (hardware-style cap, dB scale on the side)
// =========================================================================

/// Draw a vertical fader for a dB-scaled value and return a response.
pub fn vertical_fader(ui: &mut Ui, size: Vec2, value_db: &mut f32, enabled: bool) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let painter = ui.painter_at(rect);

    // Layout: scale | track | (cap draws over track)
    let track_width = 6.0;
    let scale_width = 18.0;
    let track_x = rect.left() + scale_width + (rect.width() - scale_width - track_width) / 2.0;
    let track = Rect::from_min_size(
        Pos2::new(track_x, rect.top() + 8.0),
        Vec2::new(track_width, rect.height() - 16.0),
    );

    // Track well.
    painter.rect(
        track,
        CornerRadius::same(3),
        theme::SURFACE_SUNK,
        Stroke::new(1.0, theme::HAIRLINE),
        StrokeKind::Inside,
    );

    // dB tick marks on the scale (left side).
    let scale_rect = Rect::from_min_size(
        Pos2::new(rect.left(), track.top()),
        Vec2::new(scale_width - 2.0, track.height()),
    );
    let tick_db_values = [10.0, 5.0, 0.0, -5.0, -10.0, -20.0, -30.0, -50.0];
    for db in tick_db_values {
        let t = db_to_fader_ratio(db);
        let y = scale_rect.bottom() - scale_rect.height() * t;
        let x1 = scale_rect.right() - 4.0;
        let x2 = scale_rect.right();
        let thick = if db == 0.0 { 1.5 } else { 0.75 };
        let color = if db == 0.0 {
            theme::ACCENT_DIM
        } else {
            theme::RULE
        };
        painter.line_segment([Pos2::new(x1, y), Pos2::new(x2, y)], Stroke::new(thick, color));

        // Compact labels only for 0 and -10.
        if db == 0.0 || db == -10.0 {
            painter.text(
                Pos2::new(scale_rect.left() + 1.0, y - 1.0),
                Align2::LEFT_CENTER,
                if db == 0.0 { "0" } else { "-10" },
                FontId::new(8.5, egui::FontFamily::Monospace),
                theme::TEXT_MUTED,
            );
        }
    }

    // Handle interaction.
    let min = VolumeStage::MIN_DB;
    let max = VolumeStage::MAX_DB;
    if enabled {
        if response.dragged() || response.clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let t = (1.0 - ((pos.y - track.top()) / track.height())).clamp(0.0, 1.0);
                *value_db = fader_ratio_to_db(t).clamp(min, max);
                response.mark_changed();
            }
        }
        // Scroll wheel fine adjust.
        if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.0 {
                *value_db = (*value_db + scroll * 0.05).clamp(min, max);
                response.mark_changed();
            }
        }
    }

    // Cap position.
    let cap_t = db_to_fader_ratio(*value_db);
    let cap_y = track.bottom() - track.height() * cap_t;
    let cap_width = 26.0;
    let cap_height = 14.0;
    let cap_rect = Rect::from_center_size(
        Pos2::new(track.center().x, cap_y),
        Vec2::new(cap_width, cap_height),
    );

    // Filled portion of track below the cap.
    let filled = Rect::from_min_max(
        Pos2::new(track.left(), cap_y),
        Pos2::new(track.right(), track.bottom()),
    );
    let fill_color = if enabled {
        theme::ACCENT_DIM
    } else {
        theme::TEXT_DISABLED
    };
    painter.rect_filled(filled.shrink(0.5), CornerRadius::same(2), fill_color);

    // Cap — metallic pill with center line.
    painter.rect(
        cap_rect,
        CornerRadius::same(3),
        theme::SURFACE_2,
        Stroke::new(1.0, theme::RULE),
        StrokeKind::Inside,
    );
    // Shadow under cap.
    let shadow_rect = cap_rect.translate(Vec2::new(0.0, 1.5));
    painter.rect_stroke(
        shadow_rect,
        CornerRadius::same(3),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(0, 0, 0, 80)),
        StrokeKind::Outside,
    );
    // Highlight on top edge.
    painter.line_segment(
        [
            Pos2::new(cap_rect.left() + 3.0, cap_rect.top() + 1.5),
            Pos2::new(cap_rect.right() - 3.0, cap_rect.top() + 1.5),
        ],
        Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 255, 255, 20),
        ),
    );
    // Indicator line.
    let center_stroke_color = if enabled {
        theme::ACCENT
    } else {
        theme::TEXT_DISABLED
    };
    painter.line_segment(
        [
            Pos2::new(cap_rect.left() + 5.0, cap_rect.center().y),
            Pos2::new(cap_rect.right() - 5.0, cap_rect.center().y),
        ],
        Stroke::new(1.25, center_stroke_color),
    );

    response
}

/// Map a dB value to a 0..=1 fader position using a non-linear curve so
/// that the useful -10..+10 dB range gets more travel than the quiet tail.
fn db_to_fader_ratio(db: f32) -> f32 {
    let min = VolumeStage::MIN_DB;
    let max = VolumeStage::MAX_DB;
    let db = db.clamp(min, max);
    // Piecewise: between 0 and max — linear. Below 0, a log-ish taper.
    if db >= 0.0 {
        let top_range = max;
        let t_top = 0.72 + (db / top_range) * 0.28;
        t_top.clamp(0.0, 1.0)
    } else {
        let t = (db - min) / (0.0 - min);
        (t.powf(1.6) * 0.72).clamp(0.0, 0.72)
    }
}

fn fader_ratio_to_db(t: f32) -> f32 {
    if t >= 0.72 {
        ((t - 0.72) / 0.28) * VolumeStage::MAX_DB
    } else {
        let u = (t / 0.72).powf(1.0 / 1.6);
        VolumeStage::MIN_DB + u * (0.0 - VolumeStage::MIN_DB)
    }
}

// =========================================================================
//  Rotary knob
// =========================================================================

pub struct Knob<'a> {
    pub value: &'a mut f32,
    pub range: std::ops::RangeInclusive<f32>,
    pub diameter: f32,
    pub label: Option<&'a str>,
    pub unit: &'a str,
    pub bipolar: bool,
    pub enabled: bool,
}

impl<'a> Knob<'a> {
    pub fn new(value: &'a mut f32, range: std::ops::RangeInclusive<f32>) -> Self {
        Self {
            value,
            range,
            diameter: 54.0,
            label: None,
            unit: "",
            bipolar: false,
            enabled: true,
        }
    }

    pub fn label(mut self, l: &'a str) -> Self {
        self.label = Some(l);
        self
    }

    pub fn unit(mut self, u: &'a str) -> Self {
        self.unit = u;
        self
    }

    pub fn bipolar(mut self, b: bool) -> Self {
        self.bipolar = b;
        self
    }

    pub fn diameter(mut self, d: f32) -> Self {
        self.diameter = d;
        self
    }

    pub fn enabled(mut self, e: bool) -> Self {
        self.enabled = e;
        self
    }

    pub fn ui(self, ui: &mut Ui) -> Response {
        let label_h = 14.0;
        let value_h = 14.0;
        let size = Vec2::new(
            self.diameter + 18.0,
            self.diameter
                + (if self.label.is_some() { label_h } else { 0.0 })
                + value_h
                + 6.0,
        );
        let (rect, mut response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter_at(rect);

        // Label on top.
        let mut y_cursor = rect.top();
        if let Some(l) = self.label {
            painter.text(
                Pos2::new(rect.center().x, y_cursor + label_h / 2.0),
                Align2::CENTER_CENTER,
                l,
                FontId::new(10.0, egui::FontFamily::Proportional),
                if self.enabled {
                    theme::TEXT_SECONDARY
                } else {
                    theme::TEXT_DISABLED
                },
            );
            y_cursor += label_h + 2.0;
        }

        let knob_rect = Rect::from_center_size(
            Pos2::new(rect.center().x, y_cursor + self.diameter / 2.0),
            Vec2::splat(self.diameter),
        );

        // Interaction — vertical drag.
        let min = *self.range.start();
        let max = *self.range.end();
        if self.enabled {
            if response.dragged() {
                let delta = -response.drag_delta().y;
                let span = max - min;
                let sensitivity = if ui.input(|i| i.modifiers.shift) {
                    0.0005
                } else {
                    0.004
                };
                *self.value = (*self.value + delta * span * sensitivity).clamp(min, max);
                response.mark_changed();
            }
            if response.hovered() {
                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll.abs() > 0.0 {
                    let span = max - min;
                    *self.value = (*self.value + scroll * span * 0.0015).clamp(min, max);
                    response.mark_changed();
                }
            }
            if response.double_clicked() {
                let default_val = if self.bipolar { (min + max) / 2.0 } else { min };
                *self.value = default_val;
                response.mark_changed();
            }
        }

        // Outer rim.
        painter.circle(
            knob_rect.center(),
            self.diameter / 2.0,
            theme::SURFACE_2,
            Stroke::new(1.0, theme::HAIRLINE),
        );
        // Inner face.
        painter.circle(
            knob_rect.center(),
            self.diameter / 2.0 - 4.0,
            theme::SURFACE_1,
            Stroke::new(1.0, theme::RULE),
        );

        // Arc: 240° total sweep, from bottom-left to bottom-right.
        let start_angle: f32 = 2.35; // 135° past east (rad)
        let end_angle: f32 = std::f32::consts::TAU - 2.35 + std::f32::consts::TAU * 0.0; // back around
        // We'll parameterize with a t in [0,1] along the arc.
        let sweep = std::f32::consts::TAU - 2.0 * 2.35; // ~ 240° in rad
        let _ = end_angle;

        let normalized = ((*self.value - min) / (max - min)).clamp(0.0, 1.0);
        let tick_ring_r = self.diameter / 2.0 - 1.5;
        let tick_inner_r = self.diameter / 2.0 - 4.0;

        // Track ring (dim).
        draw_arc_ring(
            &painter,
            knob_rect.center(),
            tick_ring_r,
            tick_inner_r,
            start_angle,
            start_angle + sweep,
            if self.enabled {
                Color32::from_rgba_unmultiplied(90, 108, 128, 50)
            } else {
                Color32::from_rgba_unmultiplied(60, 68, 80, 40)
            },
        );

        // Active ring portion.
        if self.bipolar {
            let center_a = start_angle + sweep * 0.5;
            let val_a = start_angle + sweep * normalized;
            let (a1, a2) = if normalized >= 0.5 {
                (center_a, val_a)
            } else {
                (val_a, center_a)
            };
            draw_arc_ring(
                &painter,
                knob_rect.center(),
                tick_ring_r,
                tick_inner_r,
                a1,
                a2,
                if self.enabled {
                    theme::ACCENT
                } else {
                    theme::TEXT_DISABLED
                },
            );
            // Center tick.
            let (sc, ss) = center_a.sin_cos();
            let p1 = knob_rect.center() + Vec2::new(ss, -sc) * tick_inner_r;
            let p2 = knob_rect.center() + Vec2::new(ss, -sc) * (tick_ring_r + 2.0);
            painter.line_segment([p1, p2], Stroke::new(1.0, theme::TEXT_MUTED));
        } else {
            draw_arc_ring(
                &painter,
                knob_rect.center(),
                tick_ring_r,
                tick_inner_r,
                start_angle,
                start_angle + sweep * normalized,
                if self.enabled {
                    theme::ACCENT
                } else {
                    theme::TEXT_DISABLED
                },
            );
        }

        // Indicator line from center.
        let indicator_a = start_angle + sweep * normalized;
        let (is, ic) = indicator_a.sin_cos();
        let center = knob_rect.center();
        let p_outer = center + Vec2::new(ic, is) * (self.diameter / 2.0 - 8.0);
        let p_inner = center + Vec2::new(ic, is) * (self.diameter / 2.0 - 18.0);
        painter.line_segment(
            [p_inner, p_outer],
            Stroke::new(
                2.0,
                if self.enabled {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_DISABLED
                },
            ),
        );
        // Center dot.
        painter.circle_filled(center, 2.0, theme::TEXT_SECONDARY);

        // Value readout beneath.
        let value_y = knob_rect.bottom() + 4.0;
        let value_text = format_knob_value(*self.value, self.unit);
        painter.text(
            Pos2::new(rect.center().x, value_y + value_h / 2.0),
            Align2::CENTER_CENTER,
            value_text,
            FontId::new(11.0, egui::FontFamily::Monospace),
            if self.enabled {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_DISABLED
            },
        );

        response
    }
}

fn format_knob_value(v: f32, unit: &str) -> String {
    let rounded = if v.abs() >= 1000.0 {
        format!("{:.2}k", v / 1000.0)
    } else if v.abs() >= 100.0 {
        format!("{:.0}", v)
    } else if v.abs() >= 10.0 {
        format!("{:.1}", v)
    } else {
        format!("{:.2}", v)
    };
    if unit.is_empty() {
        rounded
    } else {
        format!("{rounded} {unit}")
    }
}

/// Draw a ring (donut) sector between two radii and two angles.
fn draw_arc_ring(
    painter: &egui::Painter,
    center: Pos2,
    r_outer: f32,
    r_inner: f32,
    a0: f32,
    a1: f32,
    color: Color32,
) {
    if (a1 - a0).abs() < 0.002 {
        return;
    }
    let segments = ((a1 - a0).abs() / 0.07).ceil() as usize + 2;
    let mut pts = Vec::with_capacity(segments * 2 + 2);
    // Outer arc (a0 -> a1).
    for i in 0..=segments {
        let t = i as f32 / segments as f32;
        let a = a0 + (a1 - a0) * t;
        let (s, c) = a.sin_cos();
        pts.push(center + Vec2::new(c, s) * r_outer);
    }
    // Inner arc (a1 -> a0).
    for i in 0..=segments {
        let t = i as f32 / segments as f32;
        let a = a1 + (a0 - a1) * t;
        let (s, c) = a.sin_cos();
        pts.push(center + Vec2::new(c, s) * r_inner);
    }
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

// =========================================================================
//  Tab bar
// =========================================================================

pub struct TabBar<'a, T: PartialEq + Copy> {
    pub value: &'a mut T,
    pub tabs: &'a [(T, &'a str)],
    pub accent: Color32,
}

impl<'a, T: PartialEq + Copy> TabBar<'a, T> {
    pub fn new(value: &'a mut T, tabs: &'a [(T, &'a str)]) -> Self {
        Self {
            value,
            tabs,
            accent: theme::ACCENT,
        }
    }

    pub fn accent(mut self, c: Color32) -> Self {
        self.accent = c;
        self
    }

    pub fn ui(self, ui: &mut Ui) -> Response {
        let font = FontId::new(12.0, egui::FontFamily::Proportional);
        let height = 34.0;
        let pad_x = 14.0;

        // Measure total width.
        let tab_widths: Vec<f32> = self
            .tabs
            .iter()
            .map(|(_, l)| {
                ui.painter()
                    .layout_no_wrap(l.to_string(), font.clone(), theme::TEXT_PRIMARY)
                    .size()
                    .x
                    + pad_x * 2.0
            })
            .collect();
        let total_w: f32 = tab_widths.iter().sum::<f32>() + 2.0;

        let (rect, mut response) =
            ui.allocate_exact_size(Vec2::new(total_w.max(ui.available_width()), height), Sense::hover());

        // Baseline hairline.
        ui.painter().line_segment(
            [
                Pos2::new(rect.left(), rect.bottom() - 0.5),
                Pos2::new(rect.right(), rect.bottom() - 0.5),
            ],
            Stroke::new(1.0, theme::HAIRLINE),
        );

        let mut x = rect.left() + 1.0;
        for ((opt, label), w) in self.tabs.iter().zip(tab_widths.iter()) {
            let r = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(*w, height));
            let id = ui.id().with(("tab", label, x as i32));
            let interact = ui.interact(r, id, Sense::click());
            let is_active = *self.value == *opt;
            let hovered = interact.hovered();

            let fg = if is_active {
                theme::TEXT_PRIMARY
            } else if hovered {
                theme::TEXT_SECONDARY
            } else {
                theme::TEXT_MUTED
            };

            let galley = ui.painter().layout_no_wrap(
                label.to_string(),
                font.clone(),
                fg,
            );
            let p = r.center() - galley.size() / 2.0;
            ui.painter().galley(p, galley, fg);

            if is_active {
                // Solid underline in accent color.
                let underline = Rect::from_min_size(
                    Pos2::new(r.left() + pad_x * 0.6, r.bottom() - 2.0),
                    Vec2::new(r.width() - pad_x * 1.2, 2.0),
                );
                ui.painter().rect_filled(
                    underline,
                    CornerRadius::same(1),
                    self.accent,
                );
            } else if hovered {
                let underline = Rect::from_min_size(
                    Pos2::new(r.left() + pad_x * 0.6, r.bottom() - 2.0),
                    Vec2::new(r.width() - pad_x * 1.2, 1.0),
                );
                ui.painter().rect_filled(
                    underline,
                    CornerRadius::same(1),
                    theme::RULE,
                );
            }

            if interact.clicked() {
                *self.value = *opt;
                response.mark_changed();
            }

            x += *w;
        }

        response
    }
}

// =========================================================================
//  Mute / Solo square button
// =========================================================================

pub fn pill_toggle(
    ui: &mut Ui,
    label: &str,
    active: &mut bool,
    on_color: Color32,
) -> Response {
    let font = FontId::new(10.5, egui::FontFamily::Proportional);
    let size = Vec2::new(26.0, 18.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *active = !*active;
    }

    let (bg, fg, stroke) = if *active {
        (
            Color32::from_rgba_unmultiplied(on_color.r(), on_color.g(), on_color.b(), 70),
            on_color,
            Stroke::new(1.0, on_color),
        )
    } else {
        (theme::SURFACE_SUNK, theme::TEXT_MUTED, Stroke::new(1.0, theme::HAIRLINE))
    };

    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        bg,
        stroke,
        StrokeKind::Inside,
    );
    let galley = ui.painter().layout_no_wrap(label.to_string(), font.clone(), fg);
    let p = rect.center() - galley.size() / 2.0;
    ui.painter().galley(p, galley, fg);

    response
}

// =========================================================================
//  Strip color rail + picker popover
// =========================================================================

pub fn color_rail(ui: &mut Ui, width: f32, color: StripColor, selected: bool) {
    let height = if selected { 3.0 } else { 2.0 };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height + 2.0), Sense::hover());
    let rail = Rect::from_min_size(
        Pos2::new(rect.left(), rect.top()),
        Vec2::new(rect.width(), height),
    );
    ui.painter().rect_filled(rail, CornerRadius::same(1), color.rail());
}

/// A compact row of color chips for swapping strip color.
pub fn color_picker(ui: &mut Ui, current: &mut StripColor) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.spacing_mut().item_spacing.y = 6.0;
        for c in StripColor::ALL {
            let is_active = *current == c;
            let diameter = 20.0;
            let (rect, response) =
                ui.allocate_exact_size(Vec2::splat(diameter), Sense::click());
            let center = rect.center();
            let radius = diameter / 2.0 - 2.0;
            ui.painter().circle_filled(center, radius, c.rail());
            if is_active {
                ui.painter().circle_stroke(
                    center,
                    radius + 2.0,
                    Stroke::new(1.5, theme::ACCENT),
                );
            } else if response.hovered() {
                ui.painter().circle_stroke(
                    center,
                    radius + 2.0,
                    Stroke::new(1.0, theme::RULE),
                );
            }
            if response.clicked() {
                *current = c;
                changed = true;
            }
            response.on_hover_text(c.label());
        }
    });
    changed
}

// =========================================================================
//  Slider with embedded label + value (horizontal)
// =========================================================================

pub fn labeled_slider(
    ui: &mut Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    unit: &str,
) -> Response {
    ui.horizontal(|ui| {
        let desired_label_w = 80.0;
        let galley = ui.painter().layout_no_wrap(
            label.to_string(),
            FontId::new(11.5, egui::FontFamily::Proportional),
            theme::TEXT_SECONDARY,
        );
        let (label_rect, _) =
            ui.allocate_exact_size(Vec2::new(desired_label_w, galley.size().y + 2.0), Sense::hover());
        ui.painter().galley(
            Pos2::new(label_rect.left(), label_rect.top() + 1.0),
            galley,
            theme::TEXT_SECONDARY,
        );

        let r = ui.add(
            egui::Slider::new(value, range.clone())
                .show_value(false)
                .clamping(egui::SliderClamping::Always),
        );
        ui.add_space(6.0);
        let val_text = format_knob_value(*value, unit);
        ui.label(
            egui::RichText::new(val_text)
                .font(theme::mono(11.0))
                .color(theme::TEXT_PRIMARY),
        );
        r
    })
    .inner
}
