//! Visual language for LAMDA Console.
//!
//! Aesthetic direction: a quiet, engineering-grade mixing surface.
//! Deep ink background, a precise metal-like surface hierarchy, one reserved
//! cyan-teal accent for active/selected UI, and a warm amber-to-red
//! spectrum reserved for level metering. Per-strip color is introduced
//! only as a 3 px rail above each strip — it never washes the whole strip.

use eframe::egui::{self, Color32, CornerRadius, FontId, Margin, Stroke, TextStyle, Vec2};

// ---------- Core palette -------------------------------------------------

/// App-level background. Slightly blue-green ink so the accent reads cool.
pub const INK: Color32 = Color32::from_rgb(10, 14, 19);
/// Primary panel fill (top bar, bottom dock).
pub const PANEL: Color32 = Color32::from_rgb(14, 19, 26);
/// First-level raised surface (cards, tab content).
pub const SURFACE_1: Color32 = Color32::from_rgb(20, 26, 34);
/// Second-level surface (nested cards, strips).
pub const SURFACE_2: Color32 = Color32::from_rgb(26, 33, 43);
/// Pressed / deep-recess surface (slider trough, readout fields).
pub const SURFACE_SUNK: Color32 = Color32::from_rgb(8, 11, 16);

/// Hairline divider — barely visible, just enough to separate surfaces.
pub const HAIRLINE: Color32 = Color32::from_rgb(34, 42, 54);
/// A slightly stronger divider for section breaks.
pub const RULE: Color32 = Color32::from_rgb(46, 56, 72);

// ---------- Text --------------------------------------------------------

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(228, 234, 242);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(150, 162, 178);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(96, 108, 124);
pub const TEXT_DISABLED: Color32 = Color32::from_rgb(64, 74, 88);

// ---------- Accent (the one reserved UI color) --------------------------

/// A cool, clinical teal. Only used for selection, active modules,
/// focused controls, and level-zero marks.
pub const ACCENT: Color32 = Color32::from_rgb(110, 210, 200);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(62, 128, 122);
pub const ACCENT_GLOW: Color32 = Color32::from_rgb(142, 232, 222);

// ---------- Meter spectrum (never for UI chrome) ------------------------

pub const METER_LOW: Color32 = Color32::from_rgb(74, 184, 138);
pub const METER_MID: Color32 = Color32::from_rgb(212, 176, 92);
pub const METER_HIGH: Color32 = Color32::from_rgb(220, 120, 82);
pub const METER_CLIP: Color32 = Color32::from_rgb(228, 86, 96);

// ---------- Status (rare) -----------------------------------------------

pub const WARN: Color32 = Color32::from_rgb(232, 180, 102);
pub const DANGER: Color32 = Color32::from_rgb(224, 104, 108);

// ---------- Metrics -----------------------------------------------------

pub const RADIUS_CARD: u8 = 10;
pub const RADIUS_CHIP: u8 = 6;
/// Pill = effectively infinite radius (clamped to the actual geometry).
pub const RADIUS_PILL: u8 = 255;

pub const CARD_PAD: i8 = 14;
pub const CARD_PAD_TIGHT: i8 = 10;

/// Mini-mixer strip dimensions.
pub const STRIP_WIDTH: f32 = 68.0;
pub const STRIP_HEIGHT: f32 = 252.0;
pub const STRIP_FADER_HEIGHT: f32 = 130.0;

/// Top-bar height.
pub const TOPBAR_HEIGHT: f32 = 52.0;
/// Reserved minimum height for the tabbed stage editor section.
pub const STAGE_MIN_HEIGHT: f32 = 360.0;

// ---------- Application of style to egui --------------------------------

pub fn apply(ctx: &egui::Context) {
    let mut style = (*ctx.global_style()).clone();

    // Spacing — tighter than egui default. The console feels precise.
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.menu_margin = Margin::same(10);
    style.spacing.indent = 18.0;
    style.spacing.slider_width = 180.0;
    style.spacing.interact_size = Vec2::new(34.0, 22.0);
    style.spacing.scroll.bar_width = 10.0;
    style.spacing.scroll.floating_allocated_width = 0.0;

    // Typography — egui's default proportional is Ubuntu-Light which is fine.
    // We tighten the scale and bias everything toward weighty, legible sizes.
    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(17.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Body,
        FontId::new(12.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(12.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(10.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(11.5, egui::FontFamily::Monospace),
    );

    // Visual system.
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = SURFACE_SUNK;
    v.faint_bg_color = SURFACE_1;
    v.code_bg_color = SURFACE_SUNK;

    v.override_text_color = Some(TEXT_PRIMARY);
    v.hyperlink_color = ACCENT;

    v.widgets.noninteractive.bg_fill = SURFACE_1;
    v.widgets.noninteractive.weak_bg_fill = SURFACE_1;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, HAIRLINE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(RADIUS_CARD);

    v.widgets.inactive.bg_fill = SURFACE_2;
    v.widgets.inactive.weak_bg_fill = SURFACE_1;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, HAIRLINE);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_SECONDARY);
    v.widgets.inactive.corner_radius = CornerRadius::same(RADIUS_CHIP);

    v.widgets.hovered.bg_fill = Color32::from_rgb(32, 40, 52);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(28, 36, 46);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, RULE);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    v.widgets.hovered.corner_radius = CornerRadius::same(RADIUS_CHIP);

    v.widgets.active.bg_fill = Color32::from_rgb(36, 46, 60);
    v.widgets.active.weak_bg_fill = Color32::from_rgb(30, 40, 52);
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_DIM);
    v.widgets.active.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    v.widgets.active.corner_radius = CornerRadius::same(RADIUS_CHIP);

    v.widgets.open.bg_fill = SURFACE_2;
    v.widgets.open.weak_bg_fill = SURFACE_1;
    v.widgets.open.bg_stroke = Stroke::new(1.0, RULE);
    v.widgets.open.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);

    v.selection.bg_fill = Color32::from_rgba_unmultiplied(110, 210, 200, 38);
    v.selection.stroke = Stroke::new(1.0, ACCENT);

    v.window_stroke = Stroke::new(1.0, HAIRLINE);
    v.window_corner_radius = CornerRadius::same(RADIUS_CARD);
    v.menu_corner_radius = CornerRadius::same(RADIUS_CHIP);

    v.striped = false;

    style.visuals = v;
    ctx.set_global_style(style);
}

// ---------- Reusable frames ---------------------------------------------

pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE_1)
        .stroke(Stroke::new(1.0, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::same(CARD_PAD))
}

pub fn inset_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE_SUNK)
        .stroke(Stroke::new(1.0, HAIRLINE))
        .corner_radius(CornerRadius::same(RADIUS_CHIP))
        .inner_margin(Margin::same(CARD_PAD_TIGHT))
}

pub fn panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::NONE)
        .inner_margin(Margin::symmetric(14, 10))
}

/// Thin hairline above/below a region.
pub fn separator_stroke() -> Stroke {
    Stroke::new(1.0, HAIRLINE)
}

// ---------- Small helpers ------------------------------------------------

pub fn mono(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Monospace)
}

pub fn prop(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Proportional)
}

/// Linearly blend two colors in unmultiplied RGBA space.
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 * (1.0 - t) + y as f32 * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

/// Color for a meter at a given normalized level (0.0 = silent, 1.0 = clip).
pub fn meter_color(normalized: f32) -> Color32 {
    if normalized >= 0.98 {
        METER_CLIP
    } else if normalized >= 0.82 {
        lerp_color(METER_HIGH, METER_CLIP, (normalized - 0.82) / 0.16)
    } else if normalized >= 0.62 {
        lerp_color(METER_MID, METER_HIGH, (normalized - 0.62) / 0.20)
    } else {
        lerp_color(METER_LOW, METER_MID, (normalized / 0.62).min(1.0))
    }
}
