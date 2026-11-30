//! The Lambda theme: Superposition's tokens, after T3 Code's dark theme.
//!
//! Near-black surfaces, cards with hairline borders and rounded corners,
//! one blue accent for selection and primary actions. Inter for text and
//! IBM Plex Mono for numbers, routes and key hints, on a 22 px line. One
//! set of sizes serves a finger, a mouse and a keyboard.
//! Sentence case everywhere. A state shows as a word beside a coloured dot,
//! never as colour alone. Only meters move. The colours are those of
//! `sp-ui::design::tokens` in Superposition; `docs/ui-design.md` is the
//! design contract.
//!
//! Every colour, size and font of the UI resolves through this module.

pub mod graph;
pub mod hardware;
pub mod keyboard;
pub mod knob;
pub mod pad;
pub mod rotary;
pub mod value_box;
pub mod widgets;

use std::sync::Arc;

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, Vec2};

/// Inter Regular (400), SIL Open Font License 1.1.
const INTER_REGULAR: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular.ttf");
/// Inter semibold (600), SIL Open Font License 1.1.
const INTER_SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold.ttf");
/// IBM Plex Mono Regular (400), SIL Open Font License 1.1.
const PLEX_MONO_REGULAR: &[u8] = include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf");

/// The egui family names of the faces.
const SANS: &str = "inter";
const SANS_SEMIBOLD: &str = "inter-semibold";
const MONO: &str = "plex-mono";

/// A chrome colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    /// Window background.
    Base,
    /// Cards, popovers and the name bar tiles.
    Surface,
    /// Primary text and lit meter segments.
    Text,
    /// Labels, secondary text and tick marks.
    Dim,
    /// Disabled text and decorative marks, such as empty-slot outlines.
    Faint,
    /// Card borders and dividers.
    Hairline,
    /// An unlit meter segment, and the fill of tracks and chips.
    SegmentOff,
    /// Row and button hover.
    HoverFill,
    /// Selection rings, the active tab and primary buttons.
    Accent,
    /// Text on an accent fill.
    AccentText,
    /// The ready dot.
    Success,
    /// Mute lit, pending work and warnings.
    Warn,
    /// Behind lit warn controls.
    WarnTint,
    /// Rejections, faults and the top meter segments.
    Fault,
    /// The fault banner background.
    FaultTint,
    /// Solo and bypass lit, pre-fader taps.
    Info,
    /// Behind lit info controls.
    InfoTint,
}

impl Token {
    /// The sRGB value.
    pub const fn rgb(self) -> [u8; 3] {
        match self {
            Self::Base => [0x0A, 0x0A, 0x0A],
            Self::Surface => [0x11, 0x11, 0x11],
            Self::Text => [0xF5, 0xF5, 0xF5],
            Self::Dim => [0x81, 0x81, 0x81],
            Self::Faint => [0x4D, 0x4D, 0x4D],
            Self::Hairline => [0x23, 0x23, 0x23],
            Self::SegmentOff => [0x26, 0x26, 0x26],
            Self::HoverFill => [0x1A, 0x1A, 0x1A],
            Self::Accent => [0x34, 0x6B, 0xF1],
            Self::AccentText => [0xFF, 0xFF, 0xFF],
            Self::Success => [0x10, 0xB9, 0x81],
            Self::Warn => [0xFE, 0x9A, 0x00],
            Self::WarnTint => [0x31, 0x21, 0x08],
            Self::Fault => [0xFB, 0x41, 0x4A],
            Self::FaultTint => [0x30, 0x12, 0x14],
            Self::Info => [0x3B, 0x82, 0xF6],
            Self::InfoTint => [0x11, 0x1C, 0x2D],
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

    /// The fill behind a lit control of this colour: the tint of warn,
    /// info and fault, else the hover fill.
    #[must_use]
    pub const fn tint(self) -> Self {
        match self {
            Self::Warn => Self::WarnTint,
            Self::Info => Self::InfoTint,
            Self::Fault => Self::FaultTint,
            _ => Self::HoverFill,
        }
    }
}

/// The text line grid, in logical pixels.
pub const LINE: f32 = 22.0;
/// Divider and border width.
pub const HAIRLINE: f32 = 1.0;
/// Top bar height. The soft key bar has the same height.
pub const TOP_BAR: f32 = 64.0;
/// The height of one banner row: a card that holds its [`CONTROL`]-high
/// actions with 2 px to spare at each side, and its 6 px margin.
pub const BANNER: f32 = CONTROL + space::S4 + space::S6;
/// Name bar height.
pub const NAME_BAR: f32 = 84.0;
/// Height of buttons, tabs, Mute and Solo.
pub const CONTROL: f32 = 52.0;
/// Height of rows, toggles, pickers, fields and status rows.
pub const ROW: f32 = 48.0;
/// The widest card of a page of settings (Setup, Connect, Recorder, the
/// right pane of Scenes): a label and its value stay close.
pub const CARD: f32 = 620.0;
/// Height of chips.
pub const CHIP: f32 = 24.0;
/// Diameter of status dots.
pub const DOT: f32 = 6.0;
/// The least width and height of a target for a finger.
pub const TARGET: f32 = 48.0;

/// The size of a control laid out at `size`, at least [`TARGET`] in each
/// direction, so a short label such as `On` or `‹` still takes a finger.
pub fn least(size: Vec2) -> Vec2 {
    size.max(Vec2::splat(TARGET))
}

/// The area that takes the pointer for a control drawn in `rect`: at least
/// [`TARGET`] in each direction, around the same centre. A small chip or an
/// IN button then keeps its look and takes a finger.
pub fn hit(rect: egui::Rect) -> egui::Rect {
    egui::Rect::from_center_size(rect.center(), rect.size().max(Vec2::splat(TARGET)))
}

/// The operator's choice of display scale: how large the whole UI draws
/// on this client, text and controls together (`docs/ui-design.md` §2.1,
/// "Display scale"). The layout has the window's size divided by the
/// scale. 100 % suits a 15.6-inch 1920 × 1080 console screen. The program
/// around the app keeps the choice for this client
/// ([`crate::LambdaApp::display_scale`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisplayScale {
    /// 85 %: more strips on a small or a dense screen.
    X85,
    /// One layout pixel is one pixel of the system.
    #[default]
    X100,
    /// 120 %.
    X120,
    /// 150 %.
    X150,
    /// 200 %.
    X200,
}

impl DisplayScale {
    /// Every scale, in the order of the Setup switches.
    pub const ALL: [Self; 5] = [Self::X85, Self::X100, Self::X120, Self::X150, Self::X200];

    /// The least width of the layout, in logical pixels, that a scale must
    /// leave ([`Self::fits`]): the smallest window that the UI supports is
    /// 1920 × 1080.
    pub const LEAST_WIDTH: f32 = 1920.0;

    /// The zoom of the egui context: system pixels per layout pixel.
    pub const fn factor(self) -> f32 {
        match self {
            Self::X85 => 0.85,
            Self::X100 => 1.0,
            Self::X120 => 1.2,
            Self::X150 => 1.5,
            Self::X200 => 2.0,
        }
    }

    /// The word that Setup shows, and the word that a client stores.
    pub const fn word(self) -> &'static str {
        match self {
            Self::X85 => "85 %",
            Self::X100 => "100 %",
            Self::X120 => "120 %",
            Self::X150 => "150 %",
            Self::X200 => "200 %",
        }
    }

    /// The scale that `word` names ([`Self::word`]).
    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|scale| scale.word() == word)
    }

    /// True when this scale leaves at least [`Self::LEAST_WIDTH`] logical
    /// pixels of a window `pixels` wide in system pixels.
    pub fn fits(self, pixels: f32) -> bool {
        pixels / self.factor() >= Self::LEAST_WIDTH
    }
}

/// The spacing scale: a 4 px unit with 2 px half-steps.
pub mod space {
    /// 2 px: meter segment gaps.
    pub const S2: f32 = 2.0;
    /// 4 px: the base unit.
    pub const S4: f32 = 4.0;
    /// 6 px: gaps between cards and between chips.
    pub const S6: f32 = 6.0;
    /// 8 px: card padding in dense places.
    pub const S8: f32 = 8.0;
    /// 10 px: button and popover padding.
    pub const S10: f32 = 10.0;
    /// 12 px: card padding and the window gutter.
    pub const S12: f32 = 12.0;
    /// 16 px: padding of large cards.
    pub const S16: f32 = 16.0;
    /// 24 px: gaps between groups.
    pub const S24: f32 = 24.0;
}

/// Corner radii.
pub mod radius {
    use egui::CornerRadius;

    /// 4 px: small marks, chips and meter tracks.
    pub const SMALL: CornerRadius = CornerRadius::same(4);
    /// 6 px: buttons, toggles, rows and slots.
    pub const CONTROL: CornerRadius = CornerRadius::same(6);
    /// 8 px: name bar tiles.
    pub const TILE: CornerRadius = CornerRadius::same(8);
    /// 10 px: cards, banners and popovers.
    pub const CARD: CornerRadius = CornerRadius::same(10);
    /// Fully rounded: pills.
    pub const PILL: CornerRadius = CornerRadius::same(255);
}

/// A typography role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Inter 16 px: most text.
    Body,
    /// Inter semibold 16 px: strip and FX names.
    Strong,
    /// Inter semibold 18 px: card, section and popover titles.
    Title,
    /// Inter 14 px: secondary labels and captions.
    Label,
    /// Inter semibold 20 px: the wordmark.
    Wordmark,
    /// Plex Mono 14 px: levels, routes, counts and key hints.
    Mono,
    /// Plex Mono 12 px: meter and fader scales only.
    MonoSmall,
    /// Plex Mono 28 px: one value in a pad, or a pairing code.
    Display,
    /// Inter 22 px: a digit or a letter on a key of a pad or the
    /// on-screen keyboard.
    Key,
}

impl Role {
    /// The egui font.
    pub fn font(self) -> FontId {
        let semibold = || FontFamily::Name(SANS_SEMIBOLD.into());
        match self {
            Self::Body => FontId::new(16.0, FontFamily::Proportional),
            Self::Strong => FontId::new(16.0, semibold()),
            Self::Title => FontId::new(18.0, semibold()),
            Self::Label => FontId::new(14.0, FontFamily::Proportional),
            Self::Wordmark => FontId::new(20.0, semibold()),
            Self::Mono => FontId::new(14.0, FontFamily::Monospace),
            Self::MonoSmall => FontId::new(12.0, FontFamily::Monospace),
            Self::Display => FontId::new(28.0, FontFamily::Monospace),
            Self::Key => FontId::new(22.0, FontFamily::Proportional),
        }
    }
}

/// The soft shadow under popovers and modals.
pub fn shadow() -> egui::Shadow {
    egui::Shadow {
        offset: [0, 6],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(180),
    }
}

/// Installs Inter, IBM Plex Mono and the token-driven egui style, and turns
/// egui's zoom keys off ([`DisplayScale`]).
pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (name, bytes) in [
        (SANS, INTER_REGULAR),
        (SANS_SEMIBOLD, INTER_SEMIBOLD),
        (MONO, PLEX_MONO_REGULAR),
    ] {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    // egui's bundled fonts supply the glyphs that the faces lack.
    let family = |first: &[&str]| {
        first
            .iter()
            .copied()
            .chain(["Hack", "NotoEmoji-Regular", "emoji-icon-font"])
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    fonts
        .families
        .insert(FontFamily::Proportional, family(&[SANS]));
    fonts
        .families
        .insert(FontFamily::Monospace, family(&[MONO, SANS]));
    fonts.families.insert(
        FontFamily::Name(SANS_SEMIBOLD.into()),
        family(&[SANS_SEMIBOLD, SANS]),
    );
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(style);
    // The display scale of Setup is the one zoom: egui's own zoom keys
    // would change it for a frame, and nothing would keep their value.
    ctx.options_mut(|options| options.zoom_with_keyboard = false);
}

fn style(style: &mut egui::Style) {
    let visuals = &mut style.visuals;
    *visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(Token::Text.color());
    visuals.panel_fill = Token::Base.color();
    visuals.window_fill = Token::Surface.color();
    visuals.extreme_bg_color = Token::Base.color();
    visuals.faint_bg_color = Token::HoverFill.color();
    visuals.code_bg_color = Token::Base.color();
    visuals.window_stroke = Token::Hairline.hairline();
    visuals.window_corner_radius = radius::CARD;
    visuals.menu_corner_radius = radius::CONTROL;
    visuals.window_shadow = shadow();
    visuals.popup_shadow = shadow();
    visuals.selection.bg_fill = Token::Accent.color().gamma_multiply(0.45);
    visuals.selection.stroke = Token::Accent.hairline();
    visuals.text_cursor.stroke = Token::Text.hairline();
    for (widget, border) in [
        (&mut visuals.widgets.noninteractive, Token::Hairline),
        (&mut visuals.widgets.inactive, Token::Hairline),
        (&mut visuals.widgets.hovered, Token::Dim),
        (&mut visuals.widgets.active, Token::Accent),
        (&mut visuals.widgets.open, Token::Accent),
    ] {
        widget.corner_radius = radius::CONTROL;
        widget.bg_fill = Token::Base.color();
        widget.weak_bg_fill = Token::Base.color();
        widget.bg_stroke = border.hairline();
        widget.fg_stroke = Token::Text.hairline();
        widget.expansion = 0.0;
    }
    // Only meters move: no hover, scroll or popover transitions.
    style.animation_time = 0.0;
    style.spacing.item_spacing = Vec2::new(space::S8, space::S8);
    style.spacing.button_padding = Vec2::new(space::S6, 0.0);
    style.spacing.interact_size.y = LINE;
    // The widgets fill with the base colour, so the scroll handle takes
    // the text colour, dimmed: a list that scrolls shows it at rest.
    style.spacing.scroll = egui::style::ScrollStyle {
        foreground_color: true,
        dormant_handle_opacity: 0.35,
        active_handle_opacity: 0.5,
        interact_handle_opacity: 0.7,
        ..egui::style::ScrollStyle::thin()
    };
    for (text_style, role) in [
        (egui::TextStyle::Body, Role::Body),
        (egui::TextStyle::Button, Role::Body),
        (egui::TextStyle::Monospace, Role::Mono),
        (egui::TextStyle::Small, Role::Label),
        (egui::TextStyle::Heading, Role::Title),
    ] {
        style.text_styles.insert(text_style, role.font());
    }
}

/// The corner radius of `rect`'s rounded form, capped at half its short
/// side, so a thin bar does not overflow its radius.
pub fn fit(radius: CornerRadius, rect: egui::Rect) -> CornerRadius {
    let cap = (rect.width().min(rect.height()) / 2.0).floor();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a radius of a few pixels"
    )]
    let cap = cap.clamp(0.0, 255.0) as u8;
    CornerRadius::same(radius.nw.min(cap))
}

#[cfg(test)]
mod tests {
    use super::{DisplayScale, Token};

    /// Setup offers the scales that leave 1920 layout pixels: 85 and 100 %
    /// on a 1920 px window, every scale on a 3840 px one. A stored word of
    /// an older version still reads.
    #[test]
    fn the_scales_that_fit_a_window() {
        use DisplayScale::{X85, X100};
        let fits = |pixels: f32| -> Vec<DisplayScale> {
            (DisplayScale::ALL.into_iter())
                .filter(|scale| scale.fits(pixels))
                .collect()
        };
        assert_eq!(fits(1920.0), [X85, X100]);
        assert_eq!(fits(3840.0), DisplayScale::ALL);
        assert_eq!(DisplayScale::from_word("120 %"), Some(DisplayScale::X120));
        assert_eq!(DisplayScale::from_word("Auto"), None);
    }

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
            (Token::Text, Token::Surface),
            (Token::Text, Token::HoverFill),
            (Token::Dim, Token::Base),
            (Token::Dim, Token::Surface),
            (Token::Warn, Token::Base),
            (Token::Warn, Token::WarnTint),
            (Token::Fault, Token::Base),
            (Token::Fault, Token::FaultTint),
            (Token::Text, Token::FaultTint),
            (Token::Text, Token::WarnTint),
            (Token::Text, Token::InfoTint),
            (Token::Info, Token::Base),
            (Token::Info, Token::InfoTint),
            (Token::AccentText, Token::Accent),
            (Token::Text, Token::SegmentOff),
            // Lit toggles: dark text on a solid fill.
            (Token::Base, Token::Text),
            (Token::Base, Token::Warn),
            (Token::Base, Token::Info),
            (Token::Base, Token::Fault),
            (Token::Base, Token::Success),
        ];
        for (fg, bg) in text {
            assert!(contrast(fg, bg) >= 4.5, "{fg:?} on {bg:?}");
        }
        let boundaries = [
            (Token::Fault, Token::SegmentOff),
            (Token::Success, Token::Surface),
            (Token::Accent, Token::Surface),
        ];
        for (fg, bg) in boundaries {
            assert!(contrast(fg, bg) >= 3.0, "{fg:?} on {bg:?}");
        }
    }
}
