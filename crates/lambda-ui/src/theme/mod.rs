//! The Quanta Bench theme, as Superposition implements it.
//!
//! One monospace face (IBM Plex Mono) on a 16 px line grid. UI text is 12 px
//! on the 16 px line; labels are 10 px. Hairline dividers, no cards, no
//! corner radii, no shadows. Selection is inverted video. Labels are
//! sentence case; only three-letter state tokens are uppercase. Colours come
//! from the Bench tokens (`plans/brand-pack/assets/bench-developed/tokens.json`
//! in the umbrella repo); warn, fault and info always go with a text token.
//! Only meters move.
//!
//! Every colour, size and font of the UI resolves through this module.

pub mod widgets;

use std::sync::Arc;

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, Vec2};

/// IBM Plex Mono Regular (400), SIL Open Font License 1.1.
const PLEX_MONO_REGULAR: &[u8] = include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf");
/// IBM Plex Mono Medium (500), SIL Open Font License 1.1.
const PLEX_MONO_MEDIUM: &[u8] = include_bytes!("../../assets/fonts/IBMPlexMono-Medium.ttf");

/// The egui family name of the medium weight.
const MEDIUM_FAMILY: &str = "plex-mono-medium";

/// A chrome colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    /// Window background (Bench graphite).
    Base,
    /// Primary text, lit meter segments and the inverted-selection fill
    /// (Bench warm white).
    Text,
    /// Labels, secondary text and tick marks.
    Dim,
    /// Empty slots, unlit borders and disabled text.
    Faint,
    /// Dividers and rules.
    Hairline,
    /// An unlit meter segment.
    SegmentOff,
    /// Row hover in lists.
    HoverFill,
    /// Mute lit, pending work and warnings.
    Warn,
    /// Rejections, faults and the top meter segments.
    Fault,
    /// Solo and bypass lit.
    Info,
    /// The fault line background.
    FaultTint,
}

impl Token {
    /// The sRGB value.
    pub const fn rgb(self) -> [u8; 3] {
        match self {
            Self::Base => [0x12, 0x13, 0x15],
            Self::Text => [0xD9, 0xDA, 0xD6],
            Self::Dim => [0x7C, 0x80, 0x88],
            Self::Faint => [0x3A, 0x3E, 0x45],
            Self::Hairline => [0x26, 0x29, 0x2E],
            Self::SegmentOff => [0x24, 0x27, 0x2C],
            Self::HoverFill => [0x1B, 0x1D, 0x21],
            Self::Warn => [0xD9, 0xA2, 0x1B],
            Self::Fault => [0xE5, 0x48, 0x4D],
            Self::Info => [0x7F, 0xB0, 0xFF],
            Self::FaultTint => [0x1A, 0x12, 0x14],
        }
    }

    /// The egui colour.
    pub const fn color(self) -> Color32 {
        let [r, g, b] = self.rgb();
        Color32::from_rgb(r, g, b)
    }

    /// A 1 px stroke in this colour.
    pub const fn hairline(self) -> Stroke {
        Stroke {
            width: HAIRLINE,
            color: self.color(),
        }
    }
}

/// The text line grid, in logical pixels.
pub const LINE: f32 = 16.0;
/// Divider and border width.
pub const HAIRLINE: f32 = 1.0;
/// Head height.
pub const HEAD: f32 = 56.0;
/// Fault line height, shown only while a notice shows.
pub const FAULT_LINE: f32 = 32.0;
/// Readout label height.
pub const CAPTION: f32 = 14.0;

/// The spacing scale: a 4 px unit with 2 px half-steps.
pub mod space {
    /// 2 px: meter segment gaps.
    pub const S2: f32 = 2.0;
    /// 4 px: the base unit.
    pub const S4: f32 = 4.0;
    /// 6 px: toggle padding.
    pub const S6: f32 = 6.0;
    /// 8 px: strip padding.
    pub const S8: f32 = 8.0;
    /// 12 px: column and popover padding.
    pub const S12: f32 = 12.0;
    /// 16 px: one line.
    pub const S16: f32 = 16.0;
    /// 24 px: gaps between head readouts.
    pub const S24: f32 = 24.0;
}

/// A typography role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// 12 px regular on the 16 px line.
    Body,
    /// 12 px medium: strip names and titles.
    Title,
    /// 10 px regular: readout labels, captions and tick labels.
    Label,
    /// 13 px medium: the wordmark.
    Wordmark,
}

impl Role {
    /// The egui font.
    pub fn font(self) -> FontId {
        let medium = || FontFamily::Name(MEDIUM_FAMILY.into());
        match self {
            Self::Body => FontId::new(12.0, FontFamily::Proportional),
            Self::Title => FontId::new(12.0, medium()),
            Self::Label => FontId::new(10.0, FontFamily::Proportional),
            Self::Wordmark => FontId::new(13.0, medium()),
        }
    }
}

/// Installs IBM Plex Mono and the token-driven egui style.
pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (name, bytes) in [
        ("plex-mono", PLEX_MONO_REGULAR),
        (MEDIUM_FAMILY, PLEX_MONO_MEDIUM),
    ] {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    // egui's bundled fonts supply the glyphs that Plex Mono lacks.
    let family = |first: &str| {
        let mut list = vec![first.to_owned()];
        list.extend(["Hack", "NotoEmoji-Regular", "emoji-icon-font"].map(str::to_owned));
        list
    };
    fonts
        .families
        .insert(FontFamily::Proportional, family("plex-mono"));
    fonts
        .families
        .insert(FontFamily::Monospace, family("plex-mono"));
    fonts.families.insert(
        FontFamily::Name(MEDIUM_FAMILY.into()),
        family(MEDIUM_FAMILY),
    );
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(style);
}

fn style(style: &mut egui::Style) {
    let visuals = &mut style.visuals;
    *visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(Token::Text.color());
    visuals.panel_fill = Token::Base.color();
    visuals.window_fill = Token::Base.color();
    visuals.extreme_bg_color = Token::Base.color();
    visuals.faint_bg_color = Token::HoverFill.color();
    visuals.code_bg_color = Token::Base.color();
    visuals.window_stroke = Token::Dim.hairline();
    visuals.window_corner_radius = egui::CornerRadius::ZERO;
    visuals.menu_corner_radius = egui::CornerRadius::ZERO;
    visuals.window_shadow = egui::Shadow::NONE;
    visuals.popup_shadow = egui::Shadow::NONE;
    visuals.selection.bg_fill = Token::Faint.color();
    visuals.selection.stroke = Token::Text.hairline();
    visuals.text_cursor.stroke = Token::Text.hairline();
    for (widget, border) in [
        (&mut visuals.widgets.noninteractive, Token::Hairline),
        (&mut visuals.widgets.inactive, Token::Faint),
        (&mut visuals.widgets.hovered, Token::Dim),
        (&mut visuals.widgets.active, Token::Text),
        (&mut visuals.widgets.open, Token::Text),
    ] {
        widget.corner_radius = egui::CornerRadius::ZERO;
        widget.bg_fill = Token::Base.color();
        widget.weak_bg_fill = Token::Base.color();
        widget.bg_stroke = border.hairline();
        widget.fg_stroke = Token::Text.hairline();
        widget.expansion = 0.0;
    }
    // Only meters move: no hover, scroll or popover transitions.
    style.animation_time = 0.0;
    style.spacing.item_spacing = Vec2::new(space::S8, 0.0);
    style.spacing.button_padding = Vec2::new(space::S6, 0.0);
    style.spacing.interact_size.y = LINE;
    style.spacing.scroll = egui::style::ScrollStyle::thin();
    for (text_style, role) in [
        (egui::TextStyle::Body, Role::Body),
        (egui::TextStyle::Button, Role::Body),
        (egui::TextStyle::Monospace, Role::Body),
        (egui::TextStyle::Small, Role::Label),
        (egui::TextStyle::Heading, Role::Title),
    ] {
        style.text_styles.insert(text_style, role.font());
    }
}

#[cfg(test)]
mod tests {
    use super::Token;

    /// WCAG relative luminance of an sRGB colour.
    fn luminance(token: Token) -> f64 {
        let channel = |value: u8| {
            let srgb = f64::from(value) / 255.0;
            if srgb <= 0.040_45 {
                srgb / 12.92
            } else {
                ((srgb + 0.055) / 1.055).powf(2.4)
            }
        };
        let [r, g, b] = token.rgb();
        0.212_6 * channel(r) + 0.715_2 * channel(g) + 0.072_2 * channel(b)
    }

    fn contrast(a: Token, b: Token) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Every text pairing that the UI draws meets WCAG AA (4.5:1), and every
    /// boundary that carries meaning meets 3:1.
    #[test]
    fn pairings_meet_wcag_aa() {
        let text = [
            (Token::Text, Token::Base),
            (Token::Dim, Token::Base),
            (Token::Warn, Token::Base),
            (Token::Fault, Token::Base),
            (Token::Info, Token::Base),
            (Token::Base, Token::Text),
            (Token::Base, Token::Warn),
            (Token::Base, Token::Info),
            (Token::Text, Token::FaultTint),
            (Token::Fault, Token::FaultTint),
            (Token::Warn, Token::FaultTint),
            (Token::Text, Token::HoverFill),
        ];
        for (fg, bg) in text {
            assert!(contrast(fg, bg) >= 4.5, "{fg:?} on {bg:?}");
        }
        let boundaries = [
            (Token::Text, Token::SegmentOff),
            (Token::Fault, Token::SegmentOff),
            (Token::Dim, Token::Base),
        ];
        for (fg, bg) in boundaries {
            assert!(contrast(fg, bg) >= 3.0, "{fg:?} on {bg:?}");
        }
    }
}
