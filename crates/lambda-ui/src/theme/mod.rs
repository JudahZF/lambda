//! The Lambda theme: Superposition's tokens, after T3 Code's dark theme.
//!
//! Near-black surfaces, cards with hairline borders and rounded corners,
//! one blue accent for selection and primary actions. Inter for text and
//! IBM Plex Mono for numbers, routes and key hints, on a 16 px line.
//! Sentence case everywhere. A state shows as a word beside a coloured dot,
//! never as colour alone. Only meters move. The colours are those of
//! `sp-ui::design::tokens` in Superposition; `docs/ui-design.md` is the
//! design contract.
//!
//! Every colour, size and font of the UI resolves through this module.

pub mod graph;
pub mod hardware;
pub mod knob;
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
pub const LINE: f32 = 16.0;
/// Divider and border width.
pub const HAIRLINE: f32 = 1.0;
/// Top bar height.
pub const TOP_BAR: f32 = 52.0;
/// The height of one banner row: a 36 px card and its margin.
pub const BANNER: f32 = 42.0;
/// Name bar height.
pub const NAME_BAR: f32 = 64.0;
/// Height of buttons and tabs.
pub const CONTROL: f32 = 26.0;
/// Height of toggles, pickers and list rows.
pub const ROW: f32 = 22.0;
/// Height of chips.
pub const CHIP: f32 = 18.0;
/// Diameter of status dots.
pub const DOT: f32 = 6.0;
/// The least width and height of a touch target in touch mode.
pub const TOUCH: f32 = 40.0;
/// Height of buttons and tabs in touch mode.
pub const TOUCH_CONTROL: f32 = 44.0;

/// How large the controls are: for a mouse, or for a finger
/// (`docs/ui-design.md` §2, "Touch mode"). The app puts the density of the
/// frame into the context ([`Density::install`]); the shared widgets and
/// the mixer read it ([`Density::of`]), so a size follows it with no
/// argument. The constants [`CONTROL`], [`ROW`] and [`CHIP`] are the mouse
/// sizes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Density {
    /// Mouse sizes: the layout of a desktop.
    #[default]
    Mouse,
    /// Every control that acts during a show is at least [`TOUCH`] high,
    /// and the mixer has fewer, wider columns.
    Touch,
}

/// The operator's choice of touch mode, in Setup. The program around the
/// app keeps it for this client ([`crate::LambdaApp::touch_mode`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TouchMode {
    /// Touch sizes from the first touch on: the web client on a touch
    /// device starts with them.
    #[default]
    Auto,
    /// Always touch sizes.
    On,
    /// Always mouse sizes.
    Off,
}

impl TouchMode {
    /// Every mode, in the order of the Setup switches.
    pub const ALL: [Self; 3] = [Self::Auto, Self::On, Self::Off];

    /// The density of this mode, when the client `touched` (it had a touch
    /// or is a touch device).
    pub const fn density(self, touched: bool) -> Density {
        match (self, touched) {
            (Self::On, _) | (Self::Auto, true) => Density::Touch,
            (Self::Off, _) | (Self::Auto, false) => Density::Mouse,
        }
    }

    /// The word that Setup shows, and the word that a client stores.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::On => "On",
            Self::Off => "Off",
        }
    }

    /// The mode that `word` names ([`Self::word`]).
    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.word() == word)
    }
}

/// The operator's choice of display scale, in Setup: how large the whole UI
/// draws on this client, text and controls together (`docs/ui-design.md`
/// §2.1, "Display scale"). The layout has the window's size divided by the
/// scale. The steps suit a 1920 × 1080 screen: 120 % lays out as
/// 1600 × 900, the widest that keeps 12 touch columns on one page, and
/// 150 % as 1280 × 720, which keeps 8. The program around the app keeps the
/// choice for this client ([`crate::LambdaApp::display_scale`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisplayScale {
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
    pub const ALL: [Self; 4] = [Self::X100, Self::X120, Self::X150, Self::X200];

    /// The zoom of the egui context: system pixels per layout pixel.
    pub const fn factor(self) -> f32 {
        match self {
            Self::X100 => 1.0,
            Self::X120 => 1.2,
            Self::X150 => 1.5,
            Self::X200 => 2.0,
        }
    }

    /// The word that Setup shows, and the word that a client stores.
    pub const fn word(self) -> &'static str {
        match self {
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
}

impl Density {
    /// The egui memory key of the density of the frame.
    fn key() -> egui::Id {
        egui::Id::new("lambda-density")
    }

    /// Makes this the density of the frames of `ctx`, from now on.
    pub fn install(self, ctx: &egui::Context) {
        ctx.data_mut(|data| data.insert_temp(Self::key(), self));
    }

    /// The density of the frame; a context with none installed is a mouse.
    pub fn of(ctx: &egui::Context) -> Self {
        ctx.data(|data| data.get_temp(Self::key()))
            .unwrap_or_default()
    }

    /// The height of buttons and tabs.
    pub const fn control(self) -> f32 {
        match self {
            Self::Mouse => CONTROL,
            Self::Touch => TOUCH_CONTROL,
        }
    }

    /// The height of the name bar: in touch mode taller, so a tile's Mix
    /// chip takes a finger under the name and not over it.
    pub const fn name_bar(self) -> f32 {
        match self {
            Self::Mouse => NAME_BAR,
            Self::Touch => NAME_BAR + space::S8,
        }
    }

    /// The height of toggles, pickers, list rows and one-row sliders.
    pub const fn row(self) -> f32 {
        match self {
            Self::Mouse => ROW,
            Self::Touch => TOUCH,
        }
    }

    /// The size of a control laid out at `size`: as it is, or in touch
    /// mode at least [`TOUCH`] in each direction, so a short label such as
    /// `On` or `‹` still gives a finger-size target.
    pub fn least(self, size: Vec2) -> Vec2 {
        match self {
            Self::Mouse => size,
            Self::Touch => size.max(Vec2::splat(TOUCH)),
        }
    }

    /// The area that takes the pointer for a control drawn in `rect`: the
    /// rectangle itself, or in touch mode at least [`TOUCH`] in each
    /// direction, around the same centre. A small chip or an IN button then
    /// keeps its look and takes a finger.
    pub fn hit(self, rect: egui::Rect) -> egui::Rect {
        match self {
            Self::Mouse => rect,
            Self::Touch => {
                egui::Rect::from_center_size(rect.center(), rect.size().max(Vec2::splat(TOUCH)))
            }
        }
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
    /// 16 px: one line.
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
    /// Inter 12 px: most text.
    Body,
    /// Inter semibold 12 px: strip and FX names.
    Strong,
    /// Inter semibold 13 px: card, section and popover titles.
    Title,
    /// Inter 11 px: secondary labels and captions.
    Label,
    /// Inter semibold 14 px: the wordmark.
    Wordmark,
    /// Plex Mono 11 px: levels, routes, counts and key hints.
    Mono,
    /// Plex Mono 10 px: meter and fader scales.
    MonoSmall,
}

impl Role {
    /// The egui font.
    pub fn font(self) -> FontId {
        let semibold = || FontFamily::Name(SANS_SEMIBOLD.into());
        match self {
            Self::Body => FontId::new(12.0, FontFamily::Proportional),
            Self::Strong => FontId::new(12.0, semibold()),
            Self::Title => FontId::new(13.0, semibold()),
            Self::Label => FontId::new(11.0, FontFamily::Proportional),
            Self::Wordmark => FontId::new(14.0, semibold()),
            Self::Mono => FontId::new(11.0, FontFamily::Monospace),
            Self::MonoSmall => FontId::new(10.0, FontFamily::Monospace),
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
    style.spacing.item_spacing = Vec2::new(space::S8, 0.0);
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
