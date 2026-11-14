//! The painted primitives that every screen shares: cards with hairline
//! borders and rounded corners, rounded controls that fill on hover, the
//! accent for selection, and states as a word beside a dot.

use std::sync::Arc;

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align2, Galley, Id, InnerResponse, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo, WidgetType,
};

use super::{CHIP, CONTROL, DOT, HAIRLINE, LINE, ROW, Role, Token, fit, radius, shadow, space};
use crate::meters::{Peak, fraction};
use crate::scale::{DelayUnit, Format, Scale};

/// Lays out one line of text, cut with an ellipsis at `max_width`.
pub fn galley(
    ui: &Ui,
    text: impl Into<String>,
    role: Role,
    token: Token,
    max_width: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.into(), role.font(), token.color());
    job.wrap = TextWrapping::truncate_at_width(max_width);
    ui.painter().layout_job(job)
}

/// Paints one line of text anchored at `pos`. Returns its rectangle.
pub fn paint_text(
    ui: &Ui,
    pos: Pos2,
    anchor: Align2,
    text: impl Into<String>,
    role: Role,
    token: Token,
    max_width: f32,
) -> Rect {
    let galley = galley(ui, text, role, token, max_width);
    let rect = anchor.anchor_size(pos, galley.size());
    ui.painter().galley(rect.min, galley, token.color());
    rect
}

/// One line of text in a role and colour.
pub fn text(ui: &mut Ui, text: impl Into<String>, role: Role, token: Token) {
    let galley = galley(ui, text, role, token, ui.available_width());
    let size = Vec2::new(galley.size().x, galley.size().y.max(LINE));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let top = rect.center().y - galley.size().y / 2.0;
    ui.painter()
        .galley(Pos2::new(rect.left(), top), galley, token.color());
}

/// Wrapped text, for notes and explanations.
pub fn note(ui: &mut Ui, text: &str, token: Token) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .font(Role::Body.font())
                .color(token.color()),
        )
        .wrap(),
    );
}

/// A section title with a hairline rule under it, full width.
pub fn section(ui: &mut Ui, title: &str) {
    ui.add_space(space::S16);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, LINE + space::S6), Sense::hover());
    paint_text(
        ui,
        Pos2::new(rect.left(), rect.top() + LINE / 2.0),
        Align2::LEFT_CENTER,
        title,
        Role::Title,
        Token::Text,
        width,
    );
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - HAIRLINE,
        Token::Hairline.hairline(),
    );
    ui.add_space(space::S8);
}

/// The accent ring around a control with keyboard focus.
pub fn focus_outline(ui: &Ui, response: &Response, rect: Rect) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(space::S2),
            radius::CONTROL,
            Token::Accent.hairline(),
            StrokeKind::Outside,
        );
    }
}

/// A card: surface fill, hairline border and rounded corners. With `ring`,
/// the accent selection ring in place of the border.
pub fn card(ui: &Ui, rect: Rect, ring: bool) {
    let painter = ui.painter();
    painter.rect_filled(rect, radius::CARD, Token::Surface.color());
    if ring {
        painter.rect_stroke(
            rect.expand(space::S2),
            radius::CARD,
            Stroke::new(space::S2, Token::Accent.color().gamma_multiply(0.3)),
            StrokeKind::Outside,
        );
    }
    let border = if ring { Token::Accent } else { Token::Hairline };
    painter.rect_stroke(rect, radius::CARD, border.hairline(), StrokeKind::Inside);
}

/// A dashed outline with rounded corners: an empty slot or an add target.
pub fn dashed_rect(ui: &Ui, rect: Rect, token: Token, corner: egui::CornerRadius) {
    const ARC_STEPS: usize = 4;
    let rect = rect.shrink(HAIRLINE / 2.0);
    let r = f32::from(fit(corner, rect).nw);
    let corners = [
        (Pos2::new(rect.right() - r, rect.top() + r), -90.0_f32),
        (Pos2::new(rect.right() - r, rect.bottom() - r), 0.0),
        (Pos2::new(rect.left() + r, rect.bottom() - r), 90.0),
        (Pos2::new(rect.left() + r, rect.top() + r), 180.0),
    ];
    let mut points = vec![Pos2::new(rect.left() + r, rect.top())];
    for (center, start) in corners {
        for step in 0..=ARC_STEPS {
            #[allow(clippy::cast_precision_loss, reason = "four arc steps")]
            let angle = (start + 90.0 * step as f32 / ARC_STEPS as f32).to_radians();
            points.push(center + Vec2::angled(angle) * r);
        }
    }
    points.push(Pos2::new(rect.left() + r, rect.top()));
    ui.painter().extend(egui::Shape::dashed_line(
        &points,
        token.hairline(),
        space::S4,
        space::S4,
    ));
}

/// Diagonal hairlines across `rect`: a place that does not exist here,
/// such as the routing cell of a bus to itself.
pub fn hatched_rect(ui: &Ui, rect: Rect) {
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_stroke(
        rect,
        fit(radius::CONTROL, rect),
        Token::HoverFill.hairline(),
        StrokeKind::Inside,
    );
    let step = space::S6;
    let mut x = rect.left() - rect.height();
    while x < rect.right() {
        painter.line_segment(
            [
                Pos2::new(x, rect.bottom()),
                Pos2::new(x + rect.height(), rect.top()),
            ],
            Token::HoverFill.hairline(),
        );
        x += step;
    }
}

/// A status dot of `token` centred at `center`.
pub fn dot(ui: &Ui, center: Pos2, token: Token) {
    ui.painter().circle_filled(center, DOT / 2.0, token.color());
}

/// A state: a dot of `dot_token`, then `word` in `token`, from `left` on
/// the line through `center_y`. Returns the rectangle of both.
pub fn paint_state(
    ui: &Ui,
    left: f32,
    center_y: f32,
    dot_token: Token,
    word: &str,
    token: Token,
    max_width: f32,
) -> Rect {
    dot(ui, Pos2::new(left + DOT / 2.0, center_y), dot_token);
    let text = paint_text(
        ui,
        Pos2::new(left + DOT + space::S6, center_y),
        Align2::LEFT_CENTER,
        word,
        Role::Body,
        token,
        (max_width - DOT - space::S6).max(0.0),
    );
    Rect::from_min_max(Pos2::new(left, text.top()), text.right_bottom())
}

/// A [`paint_state`] in layout, on the 16 px line.
pub fn state(ui: &mut Ui, dot_token: Token, word: &str, token: Token) {
    let width = galley(ui, word, Role::Body, token, f32::INFINITY).size().x + DOT + space::S6;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, LINE), Sense::hover());
    paint_state(
        ui,
        rect.left(),
        rect.center().y,
        dot_token,
        word,
        token,
        width,
    );
}

/// How a button is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// Accent fill: the one main action of a place.
    Primary,
    /// Hairline border.
    Outline,
    /// No border until hovered.
    Ghost,
    /// Fault fill: a removal that the operator confirms.
    Danger,
}

/// A rounded button of control height, sized to its label.
pub fn button(ui: &mut Ui, label: &str, kind: ButtonKind, enabled: bool) -> Response {
    let text_token = match (enabled, kind) {
        (false, _) => Token::Faint,
        (true, ButtonKind::Primary | ButtonKind::Danger) => Token::AccentText,
        (true, _) => Token::Text,
    };
    let text = galley(ui, label, Role::Body, text_token, f32::INFINITY);
    let size = Vec2::new(text.size().x + space::S10 * 2.0, CONTROL);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let hovered = enabled && response.hovered();
        let painter = ui.painter();
        match kind {
            ButtonKind::Primary | ButtonKind::Danger => {
                let fill = match (enabled, kind) {
                    (false, _) => Token::SegmentOff,
                    (true, ButtonKind::Danger) => Token::Fault,
                    (true, _) => Token::Accent,
                }
                .color();
                let fill = if hovered {
                    fill.gamma_multiply(0.85)
                } else {
                    fill
                };
                painter.rect_filled(rect, radius::CONTROL, fill);
            }
            ButtonKind::Outline | ButtonKind::Ghost => {
                if hovered {
                    painter.rect_filled(rect, radius::CONTROL, Token::HoverFill.color());
                }
                if kind == ButtonKind::Outline {
                    painter.rect_stroke(
                        rect,
                        radius::CONTROL,
                        Token::Hairline.hairline(),
                        StrokeKind::Inside,
                    );
                }
            }
        }
        let pos = rect.center() - text.size() / 2.0;
        painter.galley(pos, text, text_token.color());
        focus_outline(ui, &response, rect);
    }
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    response
}

/// A large primary button of `width` and 44 px, its label in the title
/// face: the one action that an operator hits during a show (Go).
pub fn large_button(ui: &mut Ui, label: &str, width: f32, enabled: bool) -> Response {
    let token = if enabled {
        Token::AccentText
    } else {
        Token::Faint
    };
    let text = galley(ui, label, Role::Title, token, width - space::S16);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 44.0), sense);
    if ui.is_rect_visible(rect) {
        let fill = match (enabled, response.hovered()) {
            (false, _) => Token::SegmentOff.color(),
            (true, false) => Token::Accent.color(),
            (true, true) => Token::Accent.color().gamma_multiply(0.85),
        };
        let painter = ui.painter();
        painter.rect_filled(rect, radius::CONTROL, fill);
        painter.galley(rect.center() - text.size() / 2.0, text, token.color());
        focus_outline(ui, &response, rect);
    }
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    response
}

/// Text that acts as a button on a 20 px row: hover fills it, `selected`
/// fills it with the accent, and a disabled action is faint.
pub fn action(ui: &mut Ui, label: &str, enabled: bool, selected: bool) -> Response {
    let token = match (enabled, selected) {
        (false, _) => Token::Faint,
        (true, true) => Token::AccentText,
        (true, false) => Token::Text,
    };
    action_in(ui, label, token, enabled, selected)
}

/// A secondary [`action`] in the dim text colour, such as a count of
/// more items. It is always enabled and never selected.
pub fn dim_action(ui: &mut Ui, label: &str) -> Response {
    action_in(ui, label, Token::Dim, true, false)
}

/// Draws an action with its label in `token`.
fn action_in(ui: &mut Ui, label: &str, token: Token, enabled: bool, selected: bool) -> Response {
    let galley = galley(ui, label, Role::Body, token, f32::INFINITY);
    let pad = space::S6;
    let size = Vec2::new(galley.size().x + pad * 2.0, LINE + space::S4);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if selected {
            painter.rect_filled(rect, radius::SMALL, Token::Accent.color());
        } else if enabled && response.hovered() {
            painter.rect_filled(rect, radius::SMALL, Token::HoverFill.color());
        }
        let pos = Pos2::new(rect.left() + pad, rect.center().y - galley.size().y / 2.0);
        painter.galley(pos, galley, token.color());
        focus_outline(ui, &response, rect);
    }
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, enabled, selected, label));
    response
}

/// One line of text in a cell of `width`, cut with an ellipsis: a column
/// of a table row.
pub fn cell(ui: &mut Ui, text: &str, width: f32, role: Role, token: Token) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ROW), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_text(
            ui,
            rect.left_center(),
            Align2::LEFT_CENTER,
            text,
            role,
            token,
            width,
        );
    }
}

/// A rounded field that shows a choice and opens a picker: its value in
/// `token`, a hairline border that brightens on hover.
pub fn picker(ui: &mut Ui, value: &str, token: Token, width: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW), Sense::click());
    if ui.is_rect_visible(rect) {
        let border = if response.hovered() {
            Token::Dim
        } else {
            Token::Hairline
        };
        let painter = ui.painter();
        painter.rect_filled(rect, radius::CONTROL, Token::Base.color());
        painter.rect_stroke(rect, radius::CONTROL, border.hairline(), StrokeKind::Inside);
        paint_text(
            ui,
            Pos2::new(rect.left() + space::S8, rect.center().y),
            Align2::LEFT_CENTER,
            value,
            Role::Body,
            token,
            width - space::S16,
        );
        focus_outline(ui, &response, rect);
    }
    response.widget_info(|| WidgetInfo::labeled(WidgetType::ComboBox, true, value));
    response
}

/// A whole-number field: drag or type a value in `range`. Returns the
/// response; the value changes in place.
pub fn number<N: egui::emath::Numeric>(
    ui: &mut Ui,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    width: f32,
) -> Response {
    ui.add_sized(
        Vec2::new(width, ROW),
        egui::DragValue::new(value).range(range).speed(0.1),
    )
}

/// A rounded toggle, as wide as its label or `width`. When on, it fills
/// with the tint of `lit` and draws in `lit`. A disabled toggle is faint
/// and does not react.
pub fn toggle(
    ui: &mut Ui,
    label: &str,
    enabled: bool,
    on: bool,
    lit: Token,
    width: Option<f32>,
) -> Response {
    let width = width.unwrap_or_else(|| {
        galley(ui, label, Role::Body, Token::Dim, f32::INFINITY)
            .size()
            .x
            + space::S8 * 2.0
    });
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW), sense);
    paint_toggle(ui, rect, response, label, enabled, on, lit)
}

/// A [`toggle`] that fills `rect`.
pub fn toggle_at(
    ui: &Ui,
    rect: Rect,
    id: Id,
    label: &str,
    enabled: bool,
    on: bool,
    lit: Token,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    paint_toggle(ui, rect, response, label, enabled, on, lit)
}

fn paint_toggle(
    ui: &Ui,
    rect: Rect,
    response: Response,
    label: &str,
    enabled: bool,
    on: bool,
    lit: Token,
) -> Response {
    if ui.is_rect_visible(rect) {
        // Text lit, as for A and B, fills grey: there is no text tint.
        let lit_fill = if lit == Token::Text {
            Token::SegmentOff
        } else {
            lit.tint()
        };
        let (fill, border, text) = match (enabled, on) {
            (false, true) => (Some(Token::HoverFill), Token::Hairline, Token::Dim),
            (false, false) => (None, Token::HoverFill, Token::Faint),
            (true, true) => (Some(lit_fill), lit, lit),
            (true, false) if response.hovered() => {
                (Some(Token::HoverFill), Token::Faint, Token::Text)
            }
            (true, false) => (Some(Token::Base), Token::Hairline, Token::Dim),
        };
        let painter = ui.painter();
        if let Some(fill) = fill {
            painter.rect_filled(rect, radius::CONTROL, fill.color());
        }
        let stroke = if enabled && on {
            Stroke::new(HAIRLINE, border.color().gamma_multiply(0.5))
        } else {
            border.hairline()
        };
        painter.rect_stroke(rect, radius::CONTROL, stroke, StrokeKind::Inside);
        paint_text(
            ui,
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            Role::Body,
            text,
            rect.width() - space::S4,
        );
        focus_outline(ui, &response, rect);
    }
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, on, label));
    response
}

/// The colouring of a chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipTone {
    /// Routes and counts: text on a grey fill.
    Neutral,
    /// Secondary facts: dim text in a hairline border.
    Quiet,
    /// A route that is missing or that the device lacks.
    Warn,
    /// A pre-fader tap or a lit solo.
    Info,
    /// A rejection.
    Fault,
}

/// The width of a chip that holds `text`.
pub fn chip_width(ui: &Ui, text: &str) -> f32 {
    galley(ui, text, Role::Mono, Token::Text, f32::INFINITY)
        .size()
        .x
        + space::S6 * 2.0
}

/// A small rounded mono chip in `rect`. A clickable chip shows its border
/// on hover.
pub fn chip_at(
    ui: &Ui,
    rect: Rect,
    id: Id,
    text: &str,
    tone: ChipTone,
    clickable: bool,
) -> Response {
    let sense = if clickable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    if ui.is_rect_visible(rect) {
        let (fill, token) = match tone {
            ChipTone::Neutral => (Some(Token::SegmentOff), Token::Text),
            ChipTone::Quiet => (None, Token::Dim),
            ChipTone::Warn => (Some(Token::WarnTint), Token::Warn),
            ChipTone::Info => (Some(Token::InfoTint), Token::Info),
            ChipTone::Fault => (Some(Token::FaultTint), Token::Fault),
        };
        let painter = ui.painter();
        if let Some(fill) = fill {
            painter.rect_filled(rect, radius::SMALL, fill.color());
        }
        let border = match (fill, clickable && response.hovered()) {
            (_, true) => Some(Token::Dim),
            (None, false) => Some(Token::Hairline),
            (Some(_), false) => None,
        };
        if let Some(border) = border {
            painter.rect_stroke(rect, radius::SMALL, border.hairline(), StrokeKind::Inside);
        }
        paint_text(
            ui,
            rect.center(),
            Align2::CENTER_CENTER,
            text,
            Role::Mono,
            token,
            rect.width() - space::S4,
        );
        focus_outline(ui, &response, rect);
    }
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, clickable, text));
    response
}

/// A chip sized to its text, in layout.
pub fn chip(ui: &mut Ui, text: &str, tone: ChipTone, clickable: bool) -> Response {
    let size = Vec2::new(chip_width(ui, text), CHIP);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let id = ui.auto_id_with(("chip", text));
    chip_at(ui, rect, id, text, tone, clickable)
}

/// A bordered pill: a dot of `dot_token`, then `text`.
pub fn pill(ui: &mut Ui, dot_token: Token, text: &str) -> Response {
    let galley = galley(ui, text, Role::Body, Token::Text, 240.0);
    let pad = space::S10;
    let size = Vec2::new(galley.size().x + pad * 2.0 + DOT + space::S6, CONTROL);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, radius::PILL, Token::Surface.color());
        painter.rect_stroke(
            rect,
            radius::PILL,
            Token::Hairline.hairline(),
            StrokeKind::Inside,
        );
        dot(
            ui,
            Pos2::new(rect.left() + pad + DOT / 2.0, rect.center().y),
            dot_token,
        );
        ui.painter().galley(
            Pos2::new(
                rect.left() + pad + DOT + space::S6,
                rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            Token::Text.color(),
        );
    }
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, text));
    response
}

/// Segmented tabs in a rounded box: the selected tab is filled. Returns
/// the index of the tab that the operator clicked.
pub fn tabs(ui: &mut Ui, labels: &[&str], selected: usize) -> Option<usize> {
    let pad = space::S10;
    let inset = space::S2;
    let widths: Vec<f32> = labels
        .iter()
        .map(|label| {
            galley(ui, *label, Role::Body, Token::Text, f32::INFINITY)
                .size()
                .x
                + pad * 2.0
        })
        .collect();
    #[allow(clippy::cast_precision_loss, reason = "a few tabs")]
    let gaps = labels.len().saturating_sub(1) as f32 * inset;
    let size = Vec2::new(
        widths.iter().sum::<f32>() + gaps + inset * 2.0,
        CONTROL + inset * 2.0,
    );
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, radius::TILE, Token::Surface.color());
    painter.rect_stroke(
        rect,
        radius::TILE,
        Token::Hairline.hairline(),
        StrokeKind::Inside,
    );
    let mut left = rect.left() + inset;
    let mut clicked = None;
    for (index, (label, width)) in labels.iter().zip(widths).enumerate() {
        let item = Rect::from_min_size(
            Pos2::new(left, rect.top() + inset),
            Vec2::new(width, CONTROL),
        );
        left += width + inset;
        let response = ui.interact(item, ui.id().with(("tab", *label)), Sense::click());
        let active = index == selected;
        if active {
            ui.painter()
                .rect_filled(item, radius::CONTROL, Token::SegmentOff.color());
        } else if response.hovered() {
            ui.painter()
                .rect_filled(item, radius::CONTROL, Token::HoverFill.color());
        }
        let token = if active || response.hovered() {
            Token::Text
        } else {
            Token::Dim
        };
        paint_text(
            ui,
            item.center(),
            Align2::CENTER_CENTER,
            *label,
            Role::Body,
            token,
            item.width(),
        );
        focus_outline(ui, &response, item);
        response.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, active, *label));
        if response.clicked() {
            clicked = Some(index);
        }
    }
    clicked
}

/// A full-width list row: filled on hover, the accent when `current`, a
/// dim detail at the right. A disabled row is faint and does not react.
pub fn list_row(ui: &mut Ui, label: &str, detail: &str, current: bool, enabled: bool) -> Response {
    let width = ui.available_width();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW), sense);
    if ui.is_rect_visible(rect) {
        let (fill, text, secondary) = match (enabled, current, response.hovered()) {
            (false, _, _) => (None, Token::Faint, Token::Faint),
            (true, true, _) => (Some(Token::Accent), Token::AccentText, Token::AccentText),
            (true, false, true) => (Some(Token::HoverFill), Token::Text, Token::Text),
            (true, false, false) => (None, Token::Text, Token::Dim),
        };
        if let Some(fill) = fill {
            ui.painter()
                .rect_filled(rect, radius::CONTROL, fill.color());
        }
        let inset = space::S8;
        let right = paint_text(
            ui,
            Pos2::new(rect.right() - inset, rect.center().y),
            Align2::RIGHT_CENTER,
            detail,
            Role::Body,
            secondary,
            rect.width() / 2.0,
        );
        paint_text(
            ui,
            Pos2::new(rect.left() + inset, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            Role::Body,
            text,
            (right.left() - rect.left() - inset * 2.0).max(0.0),
        );
        focus_outline(ui, &response, rect);
    }
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, enabled, current, label));
    response
}

/// A single-line text field.
pub fn text_field(ui: &mut Ui, value: &mut String, hint: &str, width: f32) -> Response {
    ui.add(
        egui::TextEdit::singleline(value)
            .font(Role::Body.font())
            .hint_text(
                egui::RichText::new(hint)
                    .font(Role::Body.font())
                    .color(Token::Faint.color()),
            )
            .margin(egui::Margin::symmetric(8, 3))
            .desired_width(width),
    )
}

/// A popover card at `pos`: surface fill, hairline border, rounded
/// corners and a soft shadow.
pub fn popover<R>(
    ctx: &egui::Context,
    id: Id,
    pos: Pos2,
    pivot: Align2,
    width: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> InnerResponse<R> {
    egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .pivot(pivot)
        .constrain(true)
        .fade_in(false)
        .show(ctx, |ui| {
            popover_frame()
                .show(ui, |ui| {
                    ui.set_width(width);
                    add_contents(ui)
                })
                .inner
        })
}

/// The frame of a popover or a modal.
fn popover_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Token::Surface.color())
        .stroke(Token::Hairline.hairline())
        .corner_radius(radius::CARD)
        .shadow(shadow())
        .inner_margin(egui::Margin::symmetric(12, 10))
}

/// A popover in the middle of the screen over a dimmed backdrop. The UI
/// under it gets no pointer input and no keyboard focus. Returns what
/// `add_contents` returns, and true when the operator presses Esc.
pub fn modal<R>(
    ctx: &egui::Context,
    id: Id,
    width: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> (R, bool) {
    let response = egui::Modal::new(id)
        .area(egui::Modal::default_area(id).fade_in(false))
        .backdrop_color(Token::Base.color().gamma_multiply(0.6))
        .frame(popover_frame())
        .show(ctx, |ui| {
            ui.set_width(width);
            add_contents(ui)
        });
    let escape = response.is_top_modal
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    (response.inner, escape)
}

/// A popover title: semibold text at the left, a dim detail at the right.
pub fn popover_title(ui: &mut Ui, title: &str, detail: &str) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, LINE), Sense::hover());
    let right = paint_text(
        ui,
        rect.right_center(),
        Align2::RIGHT_CENTER,
        detail,
        Role::Body,
        Token::Dim,
        width / 2.0,
    );
    paint_text(
        ui,
        rect.left_center(),
        Align2::LEFT_CENTER,
        title,
        Role::Title,
        Token::Text,
        (right.left() - rect.left() - space::S12).max(0.0),
    );
    ui.add_space(space::S8);
}

/// A rounded 4 px track across `rect`'s middle with an 8 × 14 px thumb at
/// `position`. Returns the track.
fn paint_track(ui: &Ui, rect: Rect, position: f32, enabled: bool) -> Rect {
    let track = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 4.0));
    let painter = ui.painter();
    painter.rect_filled(track, radius::SMALL, Token::SegmentOff.color());
    let x = track.left() + track.width() * position;
    let thumb = Rect::from_center_size(Pos2::new(x, track.center().y), Vec2::new(8.0, 14.0));
    let token = if enabled { Token::Text } else { Token::Faint };
    painter.rect_filled(thumb, egui::CornerRadius::same(3), token.color());
    track
}

/// A label row and a rounded track for a continuous value: the name at the
/// left, the reading at the right, the track under them. Drag moves the
/// value (Shift: finely); a click alone does not. Ctrl-click (Cmd-click on
/// macOS) sets `reset`. Returns the new value while the operator moves it.
/// A disabled slider is faint and does not react. The reading is the
/// scale's label, which a double-click lets the operator type, or `reading`
/// when given (a plug-in's own text), which is not typed.
#[allow(clippy::too_many_arguments, reason = "one control's facts")]
pub fn slider(
    ui: &mut Ui,
    id: Id,
    name: &str,
    value: f32,
    scale: Scale,
    reset: f32,
    enabled: bool,
    reading: Option<&str>,
) -> Option<f32> {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, LINE * 2.0), Sense::hover());
    let label_row = Rect::from_min_size(rect.min, Vec2::new(width, LINE));
    let track_rect = Rect::from_center_size(
        Pos2::new(rect.center().x, label_row.bottom() + space::S6),
        Vec2::new(width - 8.0, 14.0),
    );
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let response = ui.interact(track_rect.expand2(Vec2::new(4.0, 2.0)), id, sense);
    // The drag keeps a position, not a value, so it can leave "Off".
    let position = drag_position(ui, &response, id, scale.position(value));
    let shown = scale.value(position);
    paint_text(
        ui,
        label_row.left_center(),
        Align2::LEFT_CENTER,
        name,
        Role::Body,
        Token::Dim,
        width / 2.0,
    );
    let reading_rect = Rect::from_min_max(
        Pos2::new(label_row.center().x, label_row.top()),
        label_row.max,
    );
    let token = if enabled { Token::Text } else { Token::Dim };
    let typed = match reading {
        Some(reading) => {
            paint_text(
                ui,
                reading_rect.right_center(),
                Align2::RIGHT_CENTER,
                reading,
                Role::Mono,
                token,
                reading_rect.width(),
            );
            None
        }
        None => typed_reading(
            ui,
            id.with("typed"),
            reading_rect,
            enabled,
            &scale,
            shown,
            token,
        ),
    };
    let track = paint_track(ui, track_rect, position, enabled);
    focus_outline(ui, &response, track_rect);
    response.widget_info(|| WidgetInfo::slider(enabled, f64::from(shown), name));
    let target = horizontal_target(ui, &response, track, position, scale.position(reset));
    keep_drag(ui, &response, id, target);
    target
        .map(|position| scale.value(position))
        .or(typed)
        .filter(|target| target.total_cmp(&shown).is_ne())
}

/// A one-row slider: a track, then the reading in mono at the right. It
/// acts as [`slider`]; `name` is for screen readers. Under 80 px wide it
/// leaves out the reading and shows it on hover.
pub fn inline_slider(
    ui: &mut Ui,
    id: Id,
    name: &str,
    value: f32,
    scale: Scale,
    reset: f32,
    enabled: bool,
) -> Option<f32> {
    const READING: f32 = 30.0;
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, LINE), Sense::hover());
    let reading = if width >= 80.0 {
        READING + space::S4
    } else {
        4.0
    };
    let track_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 4.0, rect.top()),
        Pos2::new(rect.right() - reading, rect.bottom()),
    );
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let response = ui.interact(track_rect, id, sense);
    let position = drag_position(ui, &response, id, scale.position(value));
    let shown = scale.value(position);
    let track = paint_track(ui, track_rect, position, enabled);
    let (response, typed) = if width >= 80.0 {
        let reading = Rect::from_min_max(Pos2::new(rect.right() - READING, rect.top()), rect.max);
        let typed = typed_reading(
            ui,
            id.with("typed"),
            reading,
            enabled,
            &scale,
            shown,
            Token::Dim,
        );
        (response, typed)
    } else {
        (response.on_hover_text(scale.label(shown)), None)
    };
    focus_outline(ui, &response, track_rect);
    response.widget_info(|| WidgetInfo::slider(enabled, f64::from(shown), name));
    let target = horizontal_target(ui, &response, track, position, scale.position(reset));
    keep_drag(ui, &response, id, target);
    target
        .map(|position| scale.value(position))
        .or(typed)
        .filter(|target| target.total_cmp(&shown).is_ne())
}

/// The egui memory key of the open typed value: the ID of its reading,
/// the text so far, and whether the field had its first focus. One typed
/// value is open at a time.
fn typing_key() -> Id {
    Id::new("typed-value")
}

/// What a typed value did in one frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Typed {
    /// No field: the caller paints the reading.
    Closed,
    /// The field is open in place of the reading.
    Open,
    /// The operator pressed Enter on this text. The field is closed.
    Entered(String),
}

/// A reading in `rect` that a double-click turns into a text field in its
/// place, with the reading as the hint. Enter gives the text; Esc
/// ([`cancel_typing`]) or a click elsewhere closes the field with no
/// change. A disabled reading does not open.
pub fn typed(ui: &mut Ui, id: Id, rect: Rect, enabled: bool, hint: &str) -> Typed {
    let open = ui
        .data(|data| data.get_temp::<(Id, String, bool)>(typing_key()))
        .filter(|(owner, ..)| *owner == id);
    let Some((_, mut text, focused)) = open else {
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui.interact(rect, id.with("reading"), sense);
        if response.double_clicked() {
            ui.data_mut(|data| data.insert_temp(typing_key(), (id, String::new(), false)));
        }
        return Typed::Closed;
    };
    let field = egui::TextEdit::singleline(&mut text)
        .id(id.with("field"))
        .font(Role::Mono.font())
        .hint_text(
            egui::RichText::new(hint)
                .font(Role::Mono.font())
                .color(Token::Dim.color()),
        )
        .margin(egui::Margin::symmetric(4, 0))
        .desired_width(rect.width());
    let response = ui.put(rect, field);
    if !focused {
        response.request_focus();
    } else if !response.has_focus() {
        ui.data_mut(|data| data.remove::<(Id, String, bool)>(typing_key()));
        let entered =
            response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        return if entered {
            Typed::Entered(text)
        } else {
            Typed::Closed
        };
    }
    ui.data_mut(|data| data.insert_temp(typing_key(), (id, text, true)));
    Typed::Open
}

/// Closes the open typed value, if any, with no change. Returns true when
/// one was open: Esc then does nothing else.
pub fn cancel_typing(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| {
        let open = data.get_temp::<(Id, String, bool)>(typing_key()).is_some();
        data.remove::<(Id, String, bool)>(typing_key());
        open
    })
}

/// The reading of `shown` on `scale` at the right of `rect`, which a
/// double-click turns into a typed value ([`typed`]). Returns the typed
/// value, in the scale's range, when the operator presses Enter on one
/// that reads ([`parse_value`]).
pub fn typed_reading(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    enabled: bool,
    scale: &Scale,
    shown: f32,
    token: Token,
) -> Option<f32> {
    let reading = scale.label(shown);
    match typed(ui, id, rect, enabled, &reading) {
        Typed::Closed => {
            paint_text(
                ui,
                rect.right_center(),
                Align2::RIGHT_CENTER,
                reading,
                Role::Mono,
                token,
                rect.width(),
            );
            None
        }
        Typed::Open => None,
        Typed::Entered(text) => parse_value(scale, &text),
    }
}

/// The value that `text` gives on `scale`, in its range: a number with an
/// optional unit (`-6`, `-6 dB`, `2k` or `2 kHz` for hertz, `1.5 s` for
/// milliseconds), `L30`, `C` or `R30` for pan, and `off` or `-inf` for
/// the bottom of a scale that goes to off. A delay reads in its shown unit
/// (`12 m` when it shows metres). `None` when it does not read.
pub fn parse_value(scale: &Scale, text: &str) -> Option<f32> {
    let text = text.trim().to_lowercase();
    if scale.min == f32::NEG_INFINITY && matches!(text.as_str(), "off" | "-inf" | "-∞") {
        return Some(f32::NEG_INFINITY);
    }
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '+' | '-' | '.')))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let unit = unit.trim();
    let value = match (scale.format, unit) {
        (Format::Pan, "c") if number.is_empty() => 0.0,
        (Format::Pan, side) if number.is_empty() && !side.is_empty() => {
            let (side, amount) = side.split_at(1);
            let amount: f32 = amount.trim().parse().ok()?;
            match side {
                "l" => -amount,
                "r" => amount,
                _ => return None,
            }
        }
        (Format::Hz, "k" | "khz") | (Format::Ms | Format::Delay(DelayUnit::Ms, _), "s") => {
            number.parse::<f32>().ok()? * 1000.0
        }
        (Format::Delay(unit, per_ms), _) if unit != DelayUnit::Ms => {
            number.parse::<f32>().ok()? / per_ms
        }
        _ => number.parse().ok()?,
    };
    value.is_finite().then(|| value.clamp(scale.min, scale.max))
}

/// The position that a horizontal track gives for this frame's input. The
/// track is relative, as the fader is: a press or a click does not move the
/// value, so a stray click cannot jump a send level. A drag moves it by the
/// pointer's travel.
fn horizontal_target(
    ui: &Ui,
    response: &Response,
    track: Rect,
    position: f32,
    reset: f32,
) -> Option<f32> {
    let (command, fine) = ui.input(|input| (input.modifiers.command, input.modifiers.shift));
    if command {
        return response.clicked().then_some(reset);
    }
    if !response.dragged() {
        return None;
    }
    let fine = if fine { 0.1 } else { 1.0 };
    let delta = response.drag_delta().x / track.width() * fine;
    Some((position + delta).clamp(0.0, 1.0))
}

/// Where a drag drops, under the pointer: an accent wash and ring over
/// everything else, and `words` that say what the drop does, such as
/// "Move here".
pub fn drop_target(ui: &Ui, rect: Rect, corner: egui::CornerRadius, words: &str) {
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        Id::new("drop-target"),
    ));
    painter.rect_filled(rect, corner, Token::Accent.color().gamma_multiply(0.18));
    painter.rect_stroke(
        rect,
        corner,
        Stroke::new(space::S2, Token::Accent.color()),
        StrokeKind::Inside,
    );
    let words = galley(ui, words, Role::Label, Token::Text, rect.width());
    painter.galley(
        Align2::CENTER_CENTER
            .anchor_size(rect.center(), words.size())
            .min,
        words,
        Token::Text.color(),
    );
}

/// An action for a change that cannot be undone, such as a removal. The
/// first click arms it: `armed` holds `this`, and the action shows
/// `confirm`, selected. The second click returns true and disarms it.
pub fn two_step<T: PartialEq>(
    ui: &mut Ui,
    armed: &mut Option<T>,
    this: T,
    label: &str,
    confirm: &str,
    enabled: bool,
) -> bool {
    let confirming = armed.as_ref() == Some(&this);
    let shown = if confirming { confirm } else { label };
    if !action(ui, shown, enabled, confirming).clicked() {
        return false;
    }
    if confirming {
        *armed = None;
    } else {
        *armed = Some(this);
    }
    confirming
}

/// The position to show: while the operator drags, the dragged position
/// (the engine's echo may lag behind); else the model's.
pub fn drag_position(ui: &Ui, response: &Response, id: Id, position: f32) -> f32 {
    if response.is_pointer_button_down_on() {
        ui.data(|data| data.get_temp::<f32>(id)).unwrap_or(position)
    } else {
        position
    }
}

/// Keeps the dragged position for [`drag_position`] while the pointer is
/// down, and forgets it on release.
pub fn keep_drag(ui: &Ui, response: &Response, id: Id, target: Option<f32>) {
    if !response.is_pointer_button_down_on() {
        ui.data_mut(|data| data.remove::<f32>(id));
    } else if let Some(target) = target {
        ui.data_mut(|data| data.insert_temp(id, target));
    }
}

/// The colour of one segment of a segmented meter.
fn segment_token(lit: bool, hot: bool, online: bool) -> Token {
    match (lit, hot, online) {
        (false, _, _) => Token::SegmentOff,
        (true, _, false) => Token::Faint,
        (true, true, true) => Token::Fault,
        (true, false, true) => Token::Text,
    }
}

/// A meter segment's length and the gap after it: fine segments.
const SEGMENT: f32 = 2.0;
const SEGMENT_GAP: f32 = 1.0;

/// The number of segments that fit `length`.
fn segment_count(length: f32) -> usize {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a meter is a few hundred pixels long"
    )]
    let count = ((length + SEGMENT_GAP) / (SEGMENT + SEGMENT_GAP))
        .floor()
        .max(1.0) as usize;
    count
}

/// Segments in the fault colour at the top of every meter: above -3 dBFS.
const HOT_DB: f32 = -3.0;

/// A vertical segmented meter in `rect`: one column per peak, fine
/// segments, the held peak lit, the top segments in the fault colour. The
/// top segment is the peak lamp: warn while the held peak is within 3 dB
/// of full scale ([`Peak::lamp`]). `online` false draws lit segments
/// faint.
pub fn vertical_meter(ui: &Ui, rect: Rect, peaks: &[Peak], now: f64, online: bool) {
    let columns = peaks.len().max(1);
    // A surround bus has many narrow columns with a hairline gap.
    let gap = if columns > 2 { HAIRLINE } else { space::S2 };
    #[allow(clippy::cast_precision_loss, reason = "at most 12 columns")]
    let column_width = (rect.width() - gap * (columns - 1) as f32) / columns as f32;
    let count = segment_count(rect.height());
    let painter = ui.painter();
    for column in 0..columns {
        let peak = peaks.get(column).copied().unwrap_or_default();
        let level = fraction(peak.level(now));
        let held = fraction(peak.held(now));
        #[allow(clippy::cast_precision_loss, reason = "small counts")]
        let left = rect.left() + column as f32 * (column_width + gap);
        for index in 0..count {
            #[allow(clippy::cast_precision_loss, reason = "small counts")]
            let (bottom, base_fraction, top_fraction) = (
                rect.bottom() - index as f32 * (SEGMENT + SEGMENT_GAP),
                index as f32 / count as f32,
                (index + 1) as f32 / count as f32,
            );
            let lit = level > base_fraction
                || (held > base_fraction && held <= top_fraction && held > 0.0);
            let hot = top_fraction > fraction(HOT_DB);
            let token = if online && index + 1 == count && peak.lamp(now) {
                Token::Warn
            } else {
                segment_token(lit, hot, online)
            };
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(left, bottom - SEGMENT),
                    Pos2::new(left + column_width, bottom),
                ),
                0.0,
                token.color(),
            );
        }
    }
}

/// A horizontal segmented meter in `rect`, one row per peak, filling to
/// the right. The last segment is the peak lamp, as in
/// [`vertical_meter`].
pub fn horizontal_meter(ui: &Ui, rect: Rect, peaks: &[Peak], now: f64, online: bool) {
    let rows = peaks.len().max(1);
    #[allow(clippy::cast_precision_loss, reason = "one or two rows")]
    let row_height = (rect.height() - HAIRLINE * (rows - 1) as f32) / rows as f32;
    let count = segment_count(rect.width());
    let painter = ui.painter();
    for row in 0..rows {
        let peak = peaks.get(row).copied().unwrap_or_default();
        let level = fraction(peak.level(now));
        #[allow(clippy::cast_precision_loss, reason = "small counts")]
        let top = rect.top() + row as f32 * (row_height + HAIRLINE);
        for index in 0..count {
            #[allow(clippy::cast_precision_loss, reason = "small counts")]
            let (left, base_fraction, top_fraction) = (
                rect.left() + index as f32 * (SEGMENT + SEGMENT_GAP),
                index as f32 / count as f32,
                (index + 1) as f32 / count as f32,
            );
            let hot = top_fraction > fraction(HOT_DB);
            let token = if online && index + 1 == count && peak.lamp(now) {
                Token::Warn
            } else {
                segment_token(level > base_fraction, hot, online)
            };
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(left, top),
                    Pos2::new(left + SEGMENT, top + row_height),
                ),
                0.0,
                token.color(),
            );
        }
    }
}

/// A vertical gain-reduction bar in `rect`: a track that fills down from
/// the top, 0 to 24 dB, in the warn colour.
pub fn reduction_bar(ui: &Ui, rect: Rect, db: f32) {
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, Token::SegmentOff.color());
    let lit = (db / 24.0).clamp(0.0, 1.0);
    if lit > 0.0 {
        let fill = Rect::from_min_size(rect.min, Vec2::new(rect.width(), rect.height() * lit));
        painter.rect_filled(fill, 0.0, Token::Warn.color());
    }
}

/// A horizontal gain-reduction bar in `rect`: fills from the right, 0 to
/// 24 dB, in the warn colour.
pub fn reduction_meter(ui: &Ui, rect: Rect, db: f32) {
    let count = segment_count(rect.width());
    let lit = (db / 24.0).clamp(0.0, 1.0);
    let painter = ui.painter();
    for index in 0..count {
        #[allow(clippy::cast_precision_loss, reason = "small counts")]
        let (right, base_fraction) = (
            rect.right() - index as f32 * (SEGMENT + SEGMENT_GAP),
            index as f32 / count as f32,
        );
        let token = if lit > base_fraction && db > 0.05 {
            Token::Warn
        } else {
            Token::SegmentOff
        };
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(right - SEGMENT, rect.top()),
                Pos2::new(right, rect.bottom()),
            ),
            0.0,
            token.color(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::parse_value;
    use crate::scale::{Curve, DelayUnit, Format, Scale};

    /// A typed value reads with or without its unit, in the scale's own
    /// words (off, L and R, k, s), and stays in the range.
    #[test]
    #[allow(clippy::float_cmp, reason = "the parsed values are exact")]
    fn typed_values_read_with_or_without_a_unit_and_clamp() {
        let fader = Scale::FADER;
        for (text, db) in [("-6", -6.0), ("-6 dB", -6.0), ("+3db", 3.0), ("20", 10.0)] {
            assert_eq!(parse_value(&fader, text), Some(db), "{text}");
        }
        for text in ["off", "Off", "-inf"] {
            assert_eq!(parse_value(&fader, text), Some(f32::NEG_INFINITY), "{text}");
        }
        assert_eq!(parse_value(&Scale::TRIM, "off"), None, "trim has no off");
        for (text, pan) in [("L30", -30.0), ("r 20", 20.0), ("C", 0.0), ("-15", -15.0)] {
            assert_eq!(parse_value(&Scale::PAN, text), Some(pan), "{text}");
        }
        let hz = Scale {
            min: 20.0,
            max: 20_000.0,
            curve: Curve::Log,
            format: Format::Hz,
        };
        assert_eq!(parse_value(&hz, "2k"), Some(2000.0));
        assert_eq!(parse_value(&hz, "2.5 kHz"), Some(2500.0));
        let delay = Scale::bus_delay(Format::Delay(DelayUnit::Ms, 1.0));
        assert_eq!(parse_value(&delay, "0.5 s"), parse_value(&delay, "500"));
        for text in ["", "loud", "x1"] {
            assert_eq!(parse_value(&fader, text), None, "{text:?}");
        }
    }
}
