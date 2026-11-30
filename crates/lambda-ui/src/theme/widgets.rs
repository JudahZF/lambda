//! The painted primitives that every screen shares: cards with hairline
//! borders and rounded corners, rounded controls that fill on hover, the
//! accent for selection, and states as a word beside a dot.

use std::sync::Arc;

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align2, Galley, Id, InnerResponse, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo, WidgetType,
};

use super::{
    CARD, CHIP, CONTROL, DOT, HAIRLINE, LINE, ROW, Role, TARGET, Token, fit, hit, least, radius,
    shadow, space,
};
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
    // The selected card: an accent wash and a 2 px accent border, so the
    // selection reads from across a room.
    if ring {
        painter.rect_filled(
            rect,
            radius::CARD,
            Token::Accent.color().gamma_multiply(0.12),
        );
        painter.rect_stroke(
            rect,
            radius::CARD,
            Stroke::new(space::S2, Token::Accent.color()),
            StrokeKind::Inside,
        );
    } else {
        painter.rect_stroke(
            rect,
            radius::CARD,
            Token::Hairline.hairline(),
            StrokeKind::Inside,
        );
    }
}

/// Cards in columns from the left, each at most [`CARD`] wide: `count`
/// columns side by side while they fit, else merged into fewer, in order.
/// `add` draws column `index` at `width`; its cards stack with a gap.
pub fn card_columns(ui: &mut Ui, count: usize, mut add: impl FnMut(&mut Ui, usize, f32)) {
    let count = count.max(1);
    let room = ui.available_width();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a few columns"
    )]
    let fit = (((room + space::S16) / (CARD + space::S16)).floor() as usize).clamp(1, count);
    #[allow(clippy::cast_precision_loss, reason = "a few columns")]
    let width = CARD.min((room - space::S16 * (fit - 1) as f32) / fit as f32);
    let per = count.div_ceil(fit);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = space::S16;
        for first in (0..count).step_by(per) {
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = space::S16;
                for index in first..(first + per).min(count) {
                    add(ui, index, width);
                }
            });
        }
    });
}

/// A card `width` wide with `title` at its top, as the mixer's cards: the
/// surface fill, a hairline border and rounded corners. Its rows are 8 px
/// apart.
pub fn titled_card(ui: &mut Ui, width: f32, title: &str, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(Token::Surface.color())
        .stroke(Token::Hairline.hairline())
        .corner_radius(radius::CARD)
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(width - space::S16 * 2.0);
            ui.spacing_mut().item_spacing.y = space::S8;
            text(ui, title, Role::Title, Token::Text);
            ui.add_space(space::S4);
            add_contents(ui);
        });
}

/// A heading inside a card, with a hairline over it.
pub fn card_heading(ui: &mut Ui, title: &str) {
    ui.add_space(space::S4);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, HAIRLINE), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Token::Hairline.hairline());
    ui.add_space(space::S8);
    text(ui, title, Role::Title, Token::Text);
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
    let size = least(Vec2::new(text.size().x + space::S10 * 2.0, CONTROL));
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    pressed_off(ui, &response, enabled);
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

/// How an action looks: one look for one kind, on every screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    /// A quiet button: a hairline border on the base fill.
    Quiet,
    /// The main action of a section (Recall, Store, Record, Stop): the
    /// accent fill.
    Primary,
    /// A destructive action (Remove, Delete, Revoke, Forget): fault text
    /// and border; armed for its second click, the fault fill.
    Danger,
}

/// The words that start a destructive action, and the main actions.
const DANGER: [&str; 4] = ["Remove", "Delete", "Revoke", "Forget"];
const PRIMARY: [&str; 4] = ["Recall", "Store", "Record", "Stop"];

impl ActionKind {
    /// The kind of an action labelled `label`, from its words.
    pub fn of(label: &str) -> Self {
        let first = label.split_whitespace().next().unwrap_or_default();
        if DANGER.contains(&first) {
            Self::Danger
        } else if PRIMARY.contains(&first) {
            Self::Primary
        } else {
            Self::Quiet
        }
    }
}

/// A button of control height, in the look of its kind
/// ([`ActionKind::of`]): quiet, primary or danger. `selected` fills it
/// (the accent; the fault colour for a danger action that waits for its
/// second click), and a disabled action is faint.
pub fn action(ui: &mut Ui, label: &str, enabled: bool, selected: bool) -> Response {
    action_in(
        ui,
        label,
        ActionKind::of(label),
        Token::Text,
        enabled,
        selected,
    )
}

/// The width of an [`action`] with `label`.
pub fn action_width(ui: &Ui, label: &str) -> f32 {
    let text = galley(ui, label, Role::Body, Token::Text, f32::INFINITY)
        .size()
        .x;
    least(Vec2::new(text + space::S8 * 2.0, CONTROL)).x
}

/// A secondary [`action`] in the dim text colour, such as a count of
/// more items. It is always enabled and never selected.
pub fn dim_action(ui: &mut Ui, label: &str) -> Response {
    action_in(ui, label, ActionKind::Quiet, Token::Dim, true, false)
}

/// Draws an action of `kind`, a quiet one's label in `token`.
fn action_in(
    ui: &mut Ui,
    label: &str,
    kind: ActionKind,
    token: Token,
    enabled: bool,
    selected: bool,
) -> Response {
    let size = Vec2::new(action_width(ui, label), CONTROL);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    pressed_off(ui, &response, enabled);
    if ui.is_rect_visible(rect) {
        let hovered = enabled && response.hovered();
        let (fill, border, text) = match (enabled, kind, selected) {
            (false, _, _) => (Token::Base, Token::HoverFill, Token::Faint),
            (true, ActionKind::Danger, true) => (Token::Fault, Token::Fault, Token::Base),
            (true, ActionKind::Danger, false) => (
                if hovered {
                    Token::FaultTint
                } else {
                    Token::Base
                },
                Token::Fault,
                Token::Fault,
            ),
            (true, ActionKind::Primary, _) | (true, ActionKind::Quiet, true) => {
                (Token::Accent, Token::Accent, Token::AccentText)
            }
            (true, ActionKind::Quiet, false) => (
                if hovered {
                    Token::HoverFill
                } else {
                    Token::Base
                },
                if hovered { Token::Dim } else { Token::Hairline },
                token,
            ),
        };
        let painter = ui.painter();
        let fill_colour = if hovered && matches!(fill, Token::Accent | Token::Fault) {
            fill.color().gamma_multiply(0.85)
        } else {
            fill.color()
        };
        painter.rect_filled(rect, radius::SMALL, fill_colour);
        let stroke = if kind == ActionKind::Danger && enabled && !selected {
            Stroke::new(HAIRLINE, border.color().gamma_multiply(0.6))
        } else {
            border.hairline()
        };
        painter.rect_stroke(rect, radius::SMALL, stroke, StrokeKind::Inside);
        paint_text(
            ui,
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            Role::Body,
            text,
            f32::INFINITY,
        );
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

/// A field that shows `value` and opens a list on a click, `width` wide
/// ([`picker_at`]).
pub fn picker(ui: &mut Ui, value: &str, token: Token, width: f32) -> Response {
    let height = ROW;
    let (id, rect) = ui.allocate_space(Vec2::new(width, height));
    picker_at(ui, rect, id, value, token, true)
}

/// A field in `rect` that shows `value` and opens a list on a click. A
/// field that takes no input (`enabled` false) has faint words and no
/// border change, and says so to screen readers.
pub fn picker_at(
    ui: &Ui,
    rect: Rect,
    id: Id,
    value: &str,
    token: Token,
    enabled: bool,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(hit(rect), id, sense);
    pressed_off(ui, &response, enabled);
    if ui.is_rect_visible(rect) {
        let border = if enabled && response.hovered() {
            Token::Dim
        } else {
            Token::Hairline
        };
        let painter = ui.painter();
        painter.rect_filled(rect, radius::CONTROL, Token::Base.color());
        painter.rect_stroke(rect, radius::CONTROL, border.hairline(), StrokeKind::Inside);
        let token = if enabled { token } else { Token::Faint };
        paint_text(
            ui,
            Pos2::new(rect.left() + space::S8, rect.center().y),
            Align2::LEFT_CENTER,
            value,
            Role::Body,
            token,
            rect.width() - space::S16,
        );
        focus_outline(ui, &response, rect);
    }
    response.widget_info(|| WidgetInfo::labeled(WidgetType::ComboBox, enabled, value));
    response
}

/// The width of a step button of [`number`].
const STEP: f32 = 52.0;

/// A number field: "− value +". The step buttons are [`ROW`] high and
/// move the value by `step`, in `range`; a tap on the value opens the
/// number pad ([`super::pad`]) titled `title`, which refuses a value out of
/// `range`. With a mouse, a drag on the value moves it by steps (the
/// wheel scrolls the page, as before). With the keyboard focus (Tab), the arrow keys step it, and
/// Enter or a typed character opens the pad. The value is `width` wide.
/// Returns the value's response; it is `changed` when the value changes.
#[allow(
    clippy::too_many_lines,
    reason = "one field: its three parts, its input and its pad"
)]
pub fn number<N: egui::emath::Numeric>(
    ui: &mut Ui,
    title: &str,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    step: f64,
    width: f32,
) -> Response {
    let enabled = ui.is_enabled();
    let (low, high) = (range.start().to_f64(), range.end().to_f64());
    let now = value.to_f64();
    let width = width.max(64.0);
    // The ID of its place: sibling rows have the same `ui.id()`.
    let (rect, place) = ui.allocate_exact_size(Vec2::new(STEP * 2.0 + width, ROW), Sense::hover());
    let minus = Rect::from_min_size(rect.min, Vec2::new(STEP, ROW));
    let plus = Rect::from_min_size(
        Pos2::new(rect.right() - STEP, rect.top()),
        Vec2::new(STEP, ROW),
    );
    let cell = Rect::from_min_max(minus.right_top(), plus.left_bottom());
    let id = place.id.with("number");
    let shown = number_text(now, N::INTEGRAL);
    let mut response = super::pad::field(ui, cell, id, (&shown, Token::Text, false), enabled);
    let step_key = |sign: f64| (now + sign * step).clamp(low, high);
    let mut next = None;
    for (rect, sign, glyph, room) in [
        (minus, -1.0, "\u{2212}", now > low),
        (plus, 1.0, "+", now < high),
    ] {
        let on = enabled && room;
        let sense = if on { Sense::click() } else { Sense::hover() };
        let part = ui.interact(rect, id.with(glyph), sense);
        pressed_off(ui, &part, on);
        if part.clicked() {
            next = Some(step_key(sign));
        }
        let token = if on { Token::Text } else { Token::Faint };
        if on && part.hovered() {
            ui.painter()
                .rect_filled(rect, radius::CONTROL, Token::HoverFill.color());
        }
        paint_text(
            ui,
            rect.center(),
            Align2::CENTER_CENTER,
            glyph,
            Role::Title,
            token,
            STEP,
        );
        let label = if sign < 0.0 { "Step down" } else { "Step up" };
        part.widget_info(|| WidgetInfo::labeled(WidgetType::Button, on, label));
    }
    // The three parts are one field: a border round them, dividers
    // between.
    let painter = ui.painter();
    painter.rect_stroke(
        rect,
        radius::CONTROL,
        Token::Hairline.hairline(),
        StrokeKind::Inside,
    );
    for x in [cell.left(), cell.right()] {
        painter.line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            Token::Hairline.hairline(),
        );
    }
    if enabled {
        if let Some(sign) = super::knob::key_step(ui, &response) {
            next = Some(step_key(f64::from(sign)));
        }
        // A mouse drag: a step for each 10 points, kept between frames.
        if response.dragged() {
            let key = id.with("drag");
            let delta = response.drag_delta();
            let kept: f32 = ui.data(|data| data.get_temp(key)).unwrap_or(0.0) + delta.x - delta.y;
            let steps = (kept / 10.0).trunc();
            ui.data_mut(|data| data.insert_temp(key, kept - steps * 10.0));
            if steps != 0.0 {
                next = Some(step_key(f64::from(steps)));
            }
        }
    }
    let limits = format!(
        "{} to {}",
        number_text(low, N::INTEGRAL),
        number_text(high, N::INTEGRAL)
    );
    let pad = super::pad::Pad {
        title,
        limits: &limits,
        current: &shown,
        keys: super::pad::Keys::number(low < 0.0, !N::INTEGRAL),
        default: false,
    };
    let read = |text: &str| {
        let number: f64 = text
            .trim()
            .replace(',', ".")
            .replace('\u{2212}', "-")
            .parse()
            .ok()
            .filter(|number: &f64| number.is_finite() && (!N::INTEGRAL || number.fract() == 0.0))
            .ok_or_else(|| {
                let kind = if N::INTEGRAL {
                    "a whole number"
                } else {
                    "a number"
                };
                format!("Not a number. Type {kind} from {limits}.")
            })?;
        if number < low || number > high {
            return Err(format!("{text} is out of range: {limits}."));
        }
        Ok(number)
    };
    if let Some(super::pad::Entered::Value(typed)) = super::pad::show(ui.ctx(), id, &pad, read) {
        next = Some(typed);
    }
    if let Some(next) = next {
        // A step on a fractional value stays on the step's grid.
        let next = if N::INTEGRAL {
            next
        } else {
            (next / step).round() * step
        };
        let next = N::from_f64(next.clamp(low, high));
        if next != *value {
            *value = next;
            response.mark_changed();
        }
    }
    response
}

/// The text of a number field's value: whole, or with at most two
/// decimals.
fn number_text(value: f64, integral: bool) -> String {
    if integral {
        format!("{value:.0}")
    } else {
        let text = format!("{value:.2}");
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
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
    let size = match width {
        Some(width) => least(Vec2::new(width, ROW)),
        None => Vec2::new(toggle_width(ui, label), ROW),
    };
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    pressed_off(ui, &response, enabled);
    paint_toggle(ui, rect, response, label, enabled, on, lit)
}

/// A [`toggle`] as high as an [`action`] ([`CONTROL`]), for a row that
/// holds actions too: one height for the row.
pub fn action_toggle(ui: &mut Ui, label: &str, enabled: bool, on: bool, lit: Token) -> Response {
    let size = Vec2::new(toggle_width(ui, label), CONTROL);
    // The ID of its place: sibling rows have the same `ui.id()`.
    let (rect, place) = ui.allocate_exact_size(size, Sense::hover());
    toggle_at(ui, rect, place.id.with("toggle"), label, enabled, on, lit)
}

/// The width of a [`toggle`] that is as wide as its label.
pub fn toggle_width(ui: &Ui, label: &str) -> f32 {
    let text = galley(ui, label, Role::Body, Token::Dim, f32::INFINITY)
        .size()
        .x;
    least(Vec2::new(text + space::S8 * 2.0, ROW)).x
}

/// A [`toggle`] that fills `rect`. It takes the pointer in at least a
/// finger's size around `rect` ([`hit`]).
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
    let response = ui.interact(hit(rect), id, sense);
    pressed_off(ui, &response, enabled);
    paint_toggle(ui, rect, response, label, enabled, on, lit)
}

/// The fill and the text of a toggle lit in `lit`: the colour itself with
/// dark text (white on the accent); a plain switch (`Text`) fills light
/// with dark text, so on reads apart from off at a glance.
pub const fn lit_look(lit: Token) -> (Token, Token) {
    match lit {
        Token::Text => (Token::Text, Token::Base),
        Token::Accent => (Token::Accent, Token::AccentText),
        lit => (lit, Token::Base),
    }
}

/// A choice of two in `rect`, as one control in two parts (`Pre | Post`):
/// the picked part fills with `lit` (dark text), the other has the off
/// look. The labels never change with the state. Each part takes a click,
/// at least [`TARGET`] high. Returns the part that a click
/// picks, when it is not the picked one.
pub fn segmented_at(
    ui: &Ui,
    rect: Rect,
    id: Id,
    labels: [&str; 2],
    picked: usize,
    enabled: bool,
    lit: Token,
) -> Option<usize> {
    // A choice never lights white: that is a switch's look.
    let lit = if lit == Token::Text {
        Token::Accent
    } else {
        lit
    };
    let half = Vec2::new(rect.width() / 2.0, rect.height());
    let mut clicked = None;
    for (index, label) in labels.into_iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "two parts")]
        let part = Rect::from_min_size(rect.min + Vec2::new(half.x * index as f32, 0.0), half);
        let ends = (index == 0, index == 1);
        let on = index == picked;
        if segment(ui, part, id.with(index), label, (on, enabled), lit, ends) {
            clicked = Some(index);
        }
    }
    segments_border(ui, rect, &[rect.center().x], enabled);
    clicked
}

/// One part of a segmented control in `part`: the picked one fills with
/// `lit`. `ends` says whether it is the first and the last of its row, for
/// the rounded corners. Returns true when a click picks it.
fn segment(
    ui: &Ui,
    part: Rect,
    id: Id,
    label: &str,
    (on, enabled): (bool, bool),
    lit: Token,
    (first, last): (bool, bool),
) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let area = part.expand2(Vec2::new(
        0.0,
        ((least(part.size()).y - part.height()) / 2.0).max(0.0),
    ));
    let response = ui.interact(area, id, sense);
    pressed_off(ui, &response, enabled);
    let (lit_fill, lit_text) = lit_look(lit);
    let (fill, text) = match (enabled, on) {
        (false, true) => (Token::HoverFill, Token::Dim),
        (false, false) => (Token::Base, Token::Faint),
        (true, true) => (lit_fill, lit_text),
        (true, false) if response.hovered() => (Token::SegmentOff, Token::Text),
        (true, false) => (Token::HoverFill, Token::Text),
    };
    let round = |round: bool| if round { radius::CONTROL.nw } else { 0 };
    let corner = egui::CornerRadius {
        nw: round(first),
        sw: round(first),
        ne: round(last),
        se: round(last),
    };
    if ui.is_rect_visible(part) {
        ui.painter().rect_filled(part, corner, fill.color());
        // In a narrow column the words take the smaller label size, so
        // `Post` stays whole.
        let room = part.width() - space::S4;
        let fits = galley(ui, label, Role::Body, text, f32::INFINITY).size().x <= room;
        let role = if fits { Role::Body } else { Role::Label };
        paint_text(
            ui,
            part.center(),
            Align2::CENTER_CENTER,
            label,
            role,
            text,
            room,
        );
    }
    focus_outline(ui, &response, part);
    response.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, enabled, on, label));
    response.clicked() && !on
}

/// The outline of a row of segments in `rect`, with a line at each x of
/// `dividers`.
fn segments_border(ui: &Ui, rect: Rect, dividers: &[f32], enabled: bool) {
    let border = if enabled {
        Token::Faint
    } else {
        Token::HoverFill
    };
    ui.painter()
        .rect_stroke(rect, radius::CONTROL, border.hairline(), StrokeKind::Inside);
    for x in dividers {
        ui.painter().vline(*x, rect.y_range(), border.hairline());
    }
}

/// An exclusive choice of one of `labels`, in the look of the segmented
/// control: each part as wide as its words, the picked one filled with
/// the accent. Parts that do not fit the width go on to a next row. Every
/// choice of one among a few (modes, formats, units, ramp times) uses it;
/// a lit white fill is for a switch only. Returns the part that a click
/// picks, when it is not the picked one. `enabled` is one flag for every
/// part, or one flag each ([`Parts`]): a part that is off is faint.
pub fn choice(
    ui: &mut Ui,
    labels: &[&str],
    picked: Option<usize>,
    enabled: impl Parts,
) -> Option<usize> {
    let height = ROW;
    let widths: Vec<f32> = (labels.iter())
        .map(|label| {
            let text = galley(ui, *label, Role::Body, Token::Text, f32::INFINITY)
                .size()
                .x;
            least(Vec2::new(text + space::S10 * 2.0, height)).x
        })
        .collect();
    let room = ui
        .available_size_before_wrap()
        .x
        .max(widths.iter().copied().fold(0.0, f32::max));
    // The rows: the parts in order, each row as wide as fits.
    let mut rows: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start = 0;
    let mut used = 0.0;
    for (index, width) in widths.iter().enumerate() {
        if index > start && used + width > room {
            rows.push(start..index);
            start = index;
            used = 0.0;
        }
        used += width;
    }
    rows.push(start..labels.len());
    let widest = (rows.iter())
        .map(|row| widths[row.clone()].iter().sum::<f32>())
        .fold(0.0, f32::max);
    #[allow(clippy::cast_precision_loss, reason = "a few rows")]
    let size = Vec2::new(widest, rows.len() as f32 * (height + space::S4) - space::S4);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let id = ui.auto_id_with(("choice", labels.first().copied().unwrap_or_default()));
    let mut clicked = None;
    for (line, row) in (0u8..).zip(&rows) {
        let top = rect.top() + f32::from(line) * (height + space::S4);
        let mut x = rect.left();
        let mut dividers = Vec::new();
        for index in row.clone() {
            let part = Rect::from_min_size(Pos2::new(x, top), Vec2::new(widths[index], height));
            let ends = (index == row.start, index + 1 == row.end);
            let on = picked == Some(index);
            if segment(
                ui,
                part,
                id.with(index),
                labels[index],
                (on, enabled.part(index)),
                Token::Accent,
                ends,
            ) {
                clicked = Some(index);
            }
            x += widths[index];
            if index + 1 < row.end {
                dividers.push(x);
            }
        }
        let line_rect = Rect::from_min_max(Pos2::new(rect.left(), top), Pos2::new(x, top + height));
        let any = row.clone().any(|index| enabled.part(index));
        segments_border(ui, line_rect, &dividers, any);
    }
    clicked
}

/// Which parts of a [`choice`] take a click: all or none (`bool`), or one
/// flag each (`&[bool]`; a part with no flag is off).
pub trait Parts: Copy {
    /// True when part `index` takes a click.
    fn part(self, index: usize) -> bool;
}

impl Parts for bool {
    fn part(self, _index: usize) -> bool {
        self
    }
}

impl Parts for &[bool] {
    fn part(self, index: usize) -> bool {
        self.get(index).copied().unwrap_or(false)
    }
}

/// A [`segmented_at`] in layout, `width` wide (or as wide as its labels),
/// one row high.
pub fn segmented(
    ui: &mut Ui,
    labels: [&str; 2],
    picked: usize,
    enabled: bool,
    lit: Token,
    width: Option<f32>,
) -> Option<usize> {
    let widest = labels
        .iter()
        .map(|label| {
            galley(ui, *label, Role::Body, Token::Text, f32::INFINITY)
                .size()
                .x
        })
        .fold(0.0, f32::max);
    let width = width.unwrap_or((widest + space::S16) * 2.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ROW), Sense::hover());
    let id = ui.auto_id_with(("segmented", labels[0], labels[1]));
    segmented_at(ui, rect, id, labels, picked, enabled, lit)
}

/// A [`toggle_at`] that is off but shows a state that something else
/// sets, such as a strip that a mute group mutes: the tint of `token`, its
/// border and `label` in it. It reads apart from a lit toggle, which fills
/// solid.
pub fn caused_at(
    ui: &Ui,
    rect: Rect,
    id: Id,
    label: &str,
    enabled: bool,
    token: Token,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(hit(rect), id, sense);
    pressed_off(ui, &response, enabled);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, radius::CONTROL, token.tint().color());
        painter.rect_stroke(rect, radius::CONTROL, token.hairline(), StrokeKind::Inside);
        paint_text(
            ui,
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            Role::Body,
            token,
            rect.width() - space::S4,
        );
        focus_outline(ui, &response, rect);
    }
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, false, label));
    response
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
        // A lit toggle fills solid with its colour, so Mute, a solo or a
        // pick reads from across a dark room; Text lit, as for A and B,
        // fills grey.
        let (lit_fill, lit_text) = lit_look(lit);
        // One grammar for every switch: off has a fill, a visible border
        // and full-strength text; on fills with its colour; disabled is
        // faint text in a faint outline with no fill (its reason is on
        // hover), so it still reads as a switch and not as a heading; a
        // disabled switch that is on keeps a dimmed border of its colour.
        let (fill, border, text) = match (enabled, on) {
            (false, true) => (None, Some(lit.color().gamma_multiply(0.6)), Token::Dim),
            (false, false) => (None, Some(Token::HoverFill.color()), Token::Faint),
            (true, true) => (Some(lit_fill), Some(lit.color()), lit_text),
            (true, false) if response.hovered() => (
                Some(Token::SegmentOff),
                Some(Token::Dim.color()),
                Token::Text,
            ),
            (true, false) => (
                Some(Token::HoverFill),
                Some(Token::Faint.color()),
                Token::Text,
            ),
        };
        let painter = ui.painter();
        if let Some(fill) = fill {
            painter.rect_filled(rect, radius::CONTROL, fill.color());
        }
        if let Some(border) = border {
            let stroke = egui::Stroke::new(crate::theme::HAIRLINE, border);
            painter.rect_stroke(rect, radius::CONTROL, stroke, StrokeKind::Inside);
        }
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
    /// A state that is on, such as a strip's own Mute or its solo: the
    /// colour solid, dark text ([`lit_look`]).
    Lit(Token),
}

/// The width of a chip that holds `text`.
pub fn chip_width(ui: &Ui, text: &str) -> f32 {
    galley(ui, text, Role::Mono, Token::Text, f32::INFINITY)
        .size()
        .x
        + space::S6 * 2.0
}

/// A small rounded mono chip in `rect`. A clickable chip shows its border
/// on hover, and takes a finger around it ([`hit`]).
pub fn chip_at(
    ui: &Ui,
    rect: Rect,
    id: Id,
    text: &str,
    tone: ChipTone,
    clickable: bool,
) -> Response {
    let (sense, hit) = if clickable {
        (Sense::click(), hit(rect))
    } else {
        (Sense::hover(), rect)
    };
    let response = ui.interact(hit, id, sense);
    if ui.is_rect_visible(rect) {
        let (fill, token) = match tone {
            ChipTone::Neutral => (Some(Token::SegmentOff), Token::Text),
            ChipTone::Quiet => (None, Token::Dim),
            ChipTone::Warn => (Some(Token::WarnTint), Token::Warn),
            ChipTone::Info => (Some(Token::InfoTint), Token::Info),
            ChipTone::Fault => (Some(Token::FaultTint), Token::Fault),
            ChipTone::Lit(lit) => {
                let (fill, text) = lit_look(lit);
                (Some(fill), text)
            }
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
    let inset = space::S2;
    let widths = tab_widths(ui, labels);
    let height = CONTROL;
    let size = Vec2::new(tabs_width(ui, labels), height + inset * 2.0);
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
            Vec2::new(width, height),
        );
        left += width + inset;
        let response = ui.interact(item, ui.id().with(("tab", *label)), Sense::click());
        let active = index == selected;
        // The picked tab has the look of every exclusive choice: the
        // accent fill ([`choice`]).
        if active {
            ui.painter()
                .rect_filled(item, radius::CONTROL, Token::Accent.color());
        } else if response.hovered() {
            ui.painter()
                .rect_filled(item, radius::CONTROL, Token::HoverFill.color());
        }
        let token = match (active, response.hovered()) {
            (true, _) => Token::AccentText,
            (false, true) => Token::Text,
            (false, false) => Token::Dim,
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
    let height = ROW;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    pressed_off(ui, &response, enabled);
    // The label comes first: when both do not fit, the detail is left out
    // and its words are in the hover.
    let measure = |text: &str| {
        galley(ui, text, Role::Body, Token::Text, f32::INFINITY)
            .size()
            .x
    };
    let fits = measure(label) + measure(detail) + space::S8 * 4.0 <= width;
    let (detail, response) = if fits || detail.is_empty() {
        (detail, response)
    } else {
        ("", response.hint(detail))
    };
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

/// A single-line text field. While it has the focus, it tells the
/// on-screen keyboard ([`super::keyboard`]) its hint (the keyboard's
/// label), its text and its caret.
pub fn text_field(ui: &mut Ui, value: &mut String, hint: &str, width: f32) -> Response {
    let margin = field_margin(ui);
    let output = egui::TextEdit::singleline(value)
        .font(Role::Body.font())
        .hint_text(
            egui::RichText::new(hint)
                .font(Role::Body.font())
                .color(Token::Faint.color()),
        )
        .margin(margin)
        .desired_width(width)
        .show(ui);
    let response = output.response.response;
    if response.has_focus() {
        let caret = output
            .cursor_range
            .map_or(value.chars().count(), |range| range.primary.index);
        let field = super::keyboard::Field {
            id: response.id,
            label: hint.to_owned(),
            text: value.clone(),
            caret,
            rect: response.rect,
        };
        super::keyboard::note_field(ui.ctx(), field);
    }
    response
}

/// The margin of a one-line text field in the body font that makes it a
/// [`ROW`] high.
pub fn field_margin(ui: &Ui) -> egui::Margin {
    let line = ui.fonts_mut(|fonts| fonts.row_height(&Role::Body.font()));
    #[allow(clippy::cast_possible_truncation, reason = "a margin of a few pixels")]
    let pad = ((ROW - line) / 2.0).ceil().clamp(0.0, 64.0) as i8;
    egui::Margin::symmetric(8, pad)
}

/// A popover card at `pos`: surface fill, hairline border, rounded
/// corners and a soft shadow. It stays in the window, narrower than it
/// when the window is narrow; its contents scroll when they are taller
/// than the window.
pub fn popover<R>(
    ctx: &egui::Context,
    id: Id,
    pos: Pos2,
    pivot: Align2,
    width: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> InnerResponse<R> {
    // The frame's margins and a gutter at the window's edges.
    const EDGES: f32 = space::S24 * 2.0;
    // A popover starts under the top bar, so the bar's states and their
    // actions stay in view.
    let top = ctx
        .data(|data| data.get_temp::<f32>(top_bar_key()))
        .unwrap_or(0.0);
    let full = ctx.content_rect();
    // It ends above the soft key bar and the name bar while that leaves
    // it room ([`foot`]).
    let window = Rect::from_min_max(
        Pos2::new(full.left(), full.top().max(top)),
        Pos2::new(full.right(), foot(ctx, top)),
    );
    let width = width.min(window.width() - EDGES);
    // While the on-screen keyboard shows, the popover moves up above it
    // as far as the top bar lets it. Its height does not change, so its
    // rows (and the focused field) stay as they are.
    let place = super::keyboard::top(ctx).map_or(window, |keyboard| {
        Rect::from_min_max(
            window.min,
            Pos2::new(window.right(), window.bottom().min(keyboard)),
        )
    });
    egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .pivot(pivot)
        .constrain_to(place.shrink(space::S12))
        .fade_in(false)
        // egui sizes a new area at most 400 px high; a popover's scroll
        // area would stay at that. The window's height is the bound.
        .default_height(window.height() - EDGES)
        .show(ctx, |ui| {
            popover_frame()
                .show(ui, |ui| {
                    ui.set_width(width);
                    // Every popover is bounded by the window and scrolls
                    // inside. A scroll area learns its content's height a
                    // frame late, and in an area it keeps the area's last
                    // height: a popover scrolls from the frame after the
                    // one that found it taller than the window, so a
                    // reopened popover with more rows grows to them.
                    let max = window.height() - EDGES;
                    let tall_key = id.with("tall");
                    let tall = ui
                        .data(|data| data.get_temp::<bool>(tall_key))
                        .unwrap_or(false);
                    if tall {
                        egui::ScrollArea::vertical()
                            .id_salt(id.with("scroll"))
                            .max_height(max)
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                            )
                            .show(ui, add_contents)
                            .inner
                    } else {
                        let inner = add_contents(ui);
                        let height = ui.min_rect().height();
                        ui.data_mut(|data| data.insert_temp(tall_key, height > max));
                        inner
                    }
                })
                .inner
        })
}

/// The egui memory key of the bottom of the top bar in this frame, which
/// the app keeps for [`popover`].
pub fn top_bar_key() -> Id {
    Id::new("top-bar-bottom")
}

/// The egui memory key of the top of the bars at the foot of the window
/// (the soft keys and the name bar) in this frame, which the app keeps.
pub fn foot_key() -> Id {
    Id::new("foot-bars-top")
}

/// The least height that a popover keeps above the bars at the foot of the
/// window; with less, it may run over them.
const ABOVE_FOOT: f32 = 480.0;

/// Where a popover under the top bar at `top` ends: above the soft key bar
/// and the name bar, while that leaves it [`ABOVE_FOOT`]; else at the foot
/// of the window.
fn foot(ctx: &egui::Context, top: f32) -> f32 {
    let bottom = ctx.content_rect().bottom();
    ctx.data(|data| data.get_temp::<f32>(foot_key()))
        .filter(|foot| *foot - top >= ABOVE_FOOT)
        .map_or(bottom, |foot| foot.min(bottom))
}

/// The height that a popover has between the top bar and the bars at the
/// foot of the window ([`popover`]). A list in a popover takes a share of
/// it: a height from the cursor would move with the popover, which moves
/// as it grows.
pub fn popover_room(ctx: &egui::Context) -> f32 {
    let top = ctx
        .data(|data| data.get_temp::<f32>(top_bar_key()))
        .unwrap_or(0.0);
    foot(ctx, top) - top - space::S24 * 2.0
}

/// The height from the cursor of `ui` down to what bounds it (the bottom
/// of its clip, and the bars at the foot of the window), less `below` for
/// the rows that follow: the room of a list on a page that grows with
/// the window. At least three rows.
pub fn free_height(ui: &Ui, below: f32) -> f32 {
    let top = ui
        .ctx()
        .data(|data| data.get_temp::<f32>(top_bar_key()))
        .unwrap_or(0.0);
    let bottom = ui.clip_rect().bottom().min(foot(ui.ctx(), top));
    (bottom - ui.cursor().top() - below).max(ROW * 3.0)
}

/// The frame of a popover or a modal.
pub(super) fn popover_frame() -> egui::Frame {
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

/// The width of each tab of [`tabs`].
fn tab_widths(ui: &Ui, labels: &[&str]) -> Vec<f32> {
    (labels.iter())
        .map(|label| {
            (galley(ui, *label, Role::Body, Token::Text, f32::INFINITY)
                .size()
                .x
                + space::S10 * 2.0)
                .max(TARGET)
        })
        .collect()
}

/// The width of [`tabs`] with `labels`.
pub fn tabs_width(ui: &Ui, labels: &[&str]) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "a few tabs")]
    let gaps = labels.len().saturating_sub(1) as f32 * space::S2;
    tab_widths(ui, labels).iter().sum::<f32>() + gaps + space::S2 * 2.0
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

/// A rounded 4 px track across `rect`'s middle with a 16 × 28 px thumb at
/// `position`. Returns the track.
fn paint_track(ui: &Ui, rect: Rect, position: f32, enabled: bool) -> Rect {
    let track = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 4.0));
    let painter = ui.painter();
    painter.rect_filled(track, radius::SMALL, Token::SegmentOff.color());
    let x = track.left() + track.width() * position;
    let thumb = Rect::from_center_size(Pos2::new(x, track.center().y), Vec2::new(16.0, 28.0));
    let token = if enabled { Token::Text } else { Token::Faint };
    painter.rect_filled(thumb, egui::CornerRadius::same(3), token.color());
    track
}

/// A label row and a rounded track for a continuous value: the name at the
/// left, the reading at the right, the track under them. Drag moves the
/// value ([`drag_speed`]: Shift, or a finger away from the track, moves it
/// finely); a click alone does not. Ctrl-click (Cmd-click on macOS) sets
/// `reset`. Returns the new value while the operator moves it. A disabled
/// slider is faint and does not react. The reading is the scale's label,
/// which a click, a tap or Enter on the track opens in the number pad
/// (with Default for `reset`), or `reading` when given (a plug-in's own
/// text), which is not typed. The track is [`ROW`] high.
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
    // Track height, its centre under the label row, and the whole height.
    let (track_height, track_centre, height) = (ROW, ROW / 2.0, LINE + ROW);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let label_row = Rect::from_min_size(rect.min, Vec2::new(width, LINE));
    let track_rect = Rect::from_center_size(
        Pos2::new(rect.center().x, label_row.bottom() + track_centre),
        Vec2::new(width - 8.0, track_height),
    );
    let typing = id.with("typed");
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
    let typed = if let Some(reading) = reading {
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
    } else {
        super::pad::open_on_enter(ui, &response, typing);
        let entry = super::pad::ValueEntry {
            title: name,
            scale: &scale,
            shown,
            default: Some(reset),
        };
        typed_reading(ui, typing, reading_rect, enabled, &entry, token)
    };
    let track = paint_track(ui, track_rect, position, enabled);
    focus_outline(ui, &response, track_rect);
    response.widget_info(|| WidgetInfo::slider(enabled, f64::from(shown), name));
    let reset = scale.position(reset);
    let target = horizontal_target(ui, &response, track, position, reset);
    keep_drag(ui, &response, id, target);
    target
        .map(|position| scale.value(position))
        .or(typed)
        .filter(|target| target.total_cmp(&shown).is_ne())
}

/// A one-row slider: a track, then the reading in mono at the right. It
/// acts as [`slider`]; `name` is for screen readers and the number pad's
/// title. Under 80 px wide it leaves out the reading and shows it on
/// hover. It is [`ROW`] high.
pub fn inline_slider(
    ui: &mut Ui,
    id: Id,
    name: &str,
    value: f32,
    scale: Scale,
    reset: f32,
    enabled: bool,
) -> Option<f32> {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ROW), Sense::hover());
    // The reading is as wide as the widest of the scale's ends and the value,
    // so "-6.0 dB" is whole and the track does not move as the value does.
    let widest = [scale.min, scale.max, value]
        .map(|value| {
            galley(
                ui,
                scale.label(value),
                Role::Mono,
                Token::Dim,
                f32::INFINITY,
            )
            .size()
            .x
        })
        .into_iter()
        .fold(0.0, f32::max);
    let reading_width = widest.max(30.0).min(width / 2.0);
    let reading = if width >= 80.0 {
        reading_width + space::S4
    } else {
        4.0
    };
    let track_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 4.0, rect.top()),
        Pos2::new(rect.right() - reading, rect.bottom()),
    );
    let typing = id.with("typed");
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
        super::pad::open_on_enter(ui, &response, typing);
        let reading = Rect::from_min_max(
            Pos2::new(rect.right() - reading_width, rect.top()),
            rect.max,
        );
        let entry = super::pad::ValueEntry {
            title: name,
            scale: &scale,
            shown,
            default: Some(reset),
        };
        let typed = typed_reading(ui, typing, reading, enabled, &entry, Token::Dim);
        (response, typed)
    } else {
        (response.hint(scale.label(shown)), None)
    };
    focus_outline(ui, &response, track_rect);
    response.widget_info(|| WidgetInfo::slider(enabled, f64::from(shown), name));
    let reset = scale.position(reset);
    let target = horizontal_target(ui, &response, track, position, reset);
    keep_drag(ui, &response, id, target);
    target
        .map(|position| scale.value(position))
        .or(typed)
        .filter(|target| target.total_cmp(&shown).is_ne())
}

/// The reading of `entry` at the right of `rect`, in mono, which a click
/// or a tap turns into the number pad ([`super::pad::reading`]). A reading
/// that does not fit leaves out its unit, so its number stays whole.
/// Returns the typed value, or the default, when the operator gives one.
pub fn typed_reading(
    ui: &Ui,
    id: Id,
    rect: Rect,
    enabled: bool,
    entry: &super::pad::ValueEntry<'_>,
    token: Token,
) -> Option<f32> {
    let label = entry.scale.label(entry.shown);
    let wide = galley(ui, label.as_str(), Role::Mono, token, f32::INFINITY)
        .size()
        .x;
    let shown = match label.rsplit_once(' ') {
        Some((number, _)) if wide > rect.width() => number.to_owned(),
        _ => label,
    };
    paint_text(
        ui,
        rect.right_center(),
        Align2::RIGHT_CENTER,
        shown,
        Role::Mono,
        token,
        rect.width(),
    );
    super::pad::reading(ui, id, rect, enabled, entry)
}

/// The value that `text` gives on `scale`, in its range: a number with an
/// optional unit of the scale (`-6`, `-6 dB`, `2k`, `1k2` or `2 kHz` for
/// hertz, `1.5 s` for milliseconds), `L30`, `30 L`, `C` or `R30` for pan,
/// and `off` or `-inf` for the bottom of a scale that goes to off. A delay
/// reads in its shown unit (`12 m` when it shows metres). The parser never
/// guesses: an unknown unit, a thousands separator (`1,500`), a pan side
/// with a sign (`L-30`) or a second number is `None`, and the field says
/// it cannot read it.
pub fn parse_value(scale: &Scale, text: &str) -> Option<f32> {
    read_value(scale, text).map(|value| value.clamp(scale.min, scale.max))
}

/// The value that `text` gives on `scale`, as [`parse_value`] reads it,
/// but not clamped to the scale's range: the number pad refuses a value
/// outside it.
pub fn read_value(scale: &Scale, text: &str) -> Option<f32> {
    // The minus sign and the dashes read as a minus. Every step works on
    // characters, so no text can cut a character in two.
    let text: String = text
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| match c {
            '\u{2212}' | '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' => '-',
            c => c,
        })
        .collect();
    if scale.min == f32::NEG_INFINITY && matches!(text.as_str(), "off" | "-inf" | "-∞") {
        return Some(f32::NEG_INFINITY);
    }
    let value = if scale.format == Format::Pan {
        pan_value(&text)?
    } else if let Some(hz) = (scale.format == Format::Hz)
        .then(|| kilo_digits(&text))
        .flatten()
    {
        hz
    } else {
        let (number, unit) = split_number(&text)?;
        number * unit_factor(scale.format, unit.trim())?
    };
    value.is_finite().then_some(value)
}

/// A number at the start of `text` and what follows it. The number is an
/// optional sign, digits and at most one decimal point or decimal comma. A
/// comma with three digits after it is a thousands separator, which reads
/// two ways, so it is refused. With a hertz `k` inside (`1k2`), see
/// [`unit_factor`].
fn split_number(text: &str) -> Option<(f32, &str)> {
    let mut end = 0;
    let mut point = None;
    for (at, c) in text.char_indices() {
        match c {
            '+' | '-' if at == 0 => {}
            '0'..='9' => {}
            '.' | ',' if point.is_none() => point = Some((at, c)),
            _ => break,
        }
        end = at + c.len_utf8();
    }
    let (number, rest) = text.split_at(end);
    if let Some((at, ',')) = point {
        let digits = text[at + 1..end].len();
        let after_digit = rest.chars().next().is_some_and(|c| c.is_ascii_digit());
        if digits == 3 || after_digit {
            return None;
        }
    }
    let number = number.replace(',', ".");
    if !number.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((number.parse().ok()?, rest))
}

/// Hertz in the `1k2` form (1.2 kHz): digits, `k`, digits, nothing else.
fn kilo_digits(text: &str) -> Option<f32> {
    let (whole, decimals) = text.split_once('k')?;
    let digits = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit());
    if !digits(whole) || !digits(decimals) {
        return None;
    }
    format!("{whole}.{decimals}")
        .parse::<f32>()
        .ok()
        .map(|khz| khz * 1000.0)
}

/// What `unit` after a number multiplies it by on a scale of `format`, or
/// `None` for a unit that the scale does not have.
fn unit_factor(format: Format, unit: &str) -> Option<f32> {
    match (format, unit) {
        // A delay that shows metres, feet or samples reads in that unit.
        (Format::Delay(unit, per_ms), typed)
            if unit != DelayUnit::Ms && (typed.is_empty() || typed == unit.symbol()) =>
        {
            Some(1.0 / per_ms)
        }
        (_, "")
        | (Format::Db, "db")
        | (Format::Hz, "hz")
        | (Format::Ms | Format::Delay(DelayUnit::Ms, _), "ms")
        | (Format::Ratio, ":1")
        | (Format::Percent, "%")
        | (Format::Semitones, "st")
        | (Format::Cents, "ct" | "cents")
        | (Format::Bpm, "bpm")
        | (Format::Degrees, "°" | "deg")
        | (Format::Celsius, "°c" | "c") => Some(1.0),
        (Format::Hz, "k" | "khz") | (Format::Ms | Format::Delay(DelayUnit::Ms, _), "s") => {
            Some(1000.0)
        }
        _ => None,
    }
}

/// A pan or balance: `C`, a signed number (`-15` is L15), or a side letter
/// before or after an unsigned number (`L30`, `30 L`, `r 20`). A side with
/// a sign (`L-30`) reads two ways and is refused.
fn pan_value(text: &str) -> Option<f32> {
    if text == "c" {
        return Some(0.0);
    }
    let side = |c: char| match c {
        'l' => Some(-1.0),
        'r' => Some(1.0),
        _ => None,
    };
    let first = text.chars().next()?;
    let last = text.chars().last()?;
    let (sign, number) = if let Some(sign) = side(first) {
        (sign, text[first.len_utf8()..].trim())
    } else if let Some(sign) = side(last) {
        (sign, text[..text.len() - last.len_utf8()].trim())
    } else {
        let (value, rest) = split_number(text)?;
        return rest.is_empty().then_some(value);
    };
    if number.starts_with(['+', '-']) {
        return None;
    }
    let (value, rest) = split_number(number)?;
    rest.is_empty().then_some(sign * value)
}

/// The distance from a control, in points, at which a drag moves at a
/// tenth of its speed (as the touch-and-slide fader of the plug-in page).
pub const FINE_DISTANCE: f32 = 120.0;

/// The speed of a drag whose pointer is `away` points outside its control:
/// full speed on the control, slower as the finger moves off it, a tenth
/// at [`FINE_DISTANCE`] and beyond. With `shift`, a tenth. So fine control
/// needs no modifier key on a touch screen.
pub fn drag_speed(away: f32, shift: bool) -> f32 {
    if shift {
        0.1
    } else {
        1.0 / (1.0 + 9.0 * (away.max(0.0) / FINE_DISTANCE).min(1.0))
    }
}

/// The position that a horizontal track gives for this frame's input. The
/// track is relative, as the fader is: a press or a click does not move the
/// value, so a stray click cannot jump a send level. A drag moves it by the
/// pointer's travel, at [`drag_speed`] for the pointer's distance above or
/// below the track. A track with no width does not move.
fn horizontal_target(
    ui: &Ui,
    response: &Response,
    track: Rect,
    position: f32,
    reset: f32,
) -> Option<f32> {
    let (command, shift) = ui.input(|input| (input.modifiers.command, input.modifiers.shift));
    if command {
        return response.clicked().then_some(reset);
    }
    if !response.dragged() || track.width() <= 0.0 {
        return None;
    }
    let area = response.rect;
    let away = response.interact_pointer_pos().map_or(0.0, |pos| {
        (pos.y - area.center().y).abs() - area.height() / 2.0
    });
    let delta = response.drag_delta().x / track.width() * drag_speed(away, shift);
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

/// How long an armed [`two_step`] waits for its second tap, in seconds.
pub const ARMED_TIME: f64 = 10.0;

/// The egui memory key of the armed [`two_step`]: its ID and when it was
/// armed.
fn armed_key() -> Id {
    Id::new("two-step-armed")
}

/// An action for a change that cannot be undone, such as a removal. The
/// first click arms it: `armed` holds `this`, and the action shows
/// `confirm`, selected, with Cancel beside it. The second click returns
/// true and disarms it. Cancel, or [`ARMED_TIME`] with no second click,
/// disarms it.
pub fn two_step<T: PartialEq>(
    ui: &mut Ui,
    armed: &mut Option<T>,
    this: T,
    label: &str,
    confirm: &str,
    enabled: bool,
) -> bool {
    let id = ui.id().with(("two-step", label));
    let now = ui.input(|input| input.time);
    if armed.as_ref() == Some(&this) {
        let since = ui.data(|data| data.get_temp::<(Id, f64)>(armed_key()));
        match since {
            Some((owner, at)) if owner == id && now - at >= ARMED_TIME => *armed = None,
            Some((owner, at)) if owner == id => {
                #[allow(clippy::cast_possible_truncation, reason = "a few seconds")]
                let left = (ARMED_TIME - (now - at)) as f32;
                ui.ctx().request_repaint_after_secs(left);
            }
            _ => {
                ui.data_mut(|data| data.insert_temp(armed_key(), (id, now)));
            }
        }
    }
    let confirming = armed.as_ref() == Some(&this);
    let shown = if confirming { confirm } else { label };
    // The confirm keeps the look of the action it confirms; Cancel is
    // beside it, on its row.
    let kind = ActionKind::of(label);
    let pair = |ui: &mut Ui| {
        let clicked = action_in(ui, shown, kind, Token::Text, enabled, true).clicked();
        (clicked, action(ui, "Cancel", true, false).clicked())
    };
    let (clicked, cancel) = match (confirming, ui.layout().is_horizontal()) {
        (true, true) => pair(ui),
        // In a column, the pair takes a row of its own.
        (true, false) => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S8;
                pair(ui)
            })
            .inner
        }
        (false, _) => {
            let clicked = action_in(ui, shown, kind, Token::Text, enabled, false).clicked();
            (clicked, false)
        }
    };
    if cancel {
        *armed = None;
        return false;
    }
    if !clicked {
        return false;
    }
    if confirming {
        *armed = None;
    } else {
        *armed = Some(this);
        ui.data_mut(|data| data.insert_temp(armed_key(), (id, now)));
    }
    confirming
}

/// The line next to an action that interrupts audio or removes something
/// from the show: it says what the action does before the first tap. While
/// the action is armed for its second tap ([`two_step`]), the line says
/// so in the fault colour.
pub fn guard_note(ui: &mut Ui, words: &str, armed: bool) {
    if armed {
        note(ui, &format!("Tap again to confirm. {words}"), Token::Fault);
    } else {
        note(ui, words, Token::Dim);
    }
}

/// How long the reason of a disabled control shows after a press on it,
/// in seconds.
const REASON_TIME: f64 = 4.0;

/// The egui memory key of the last press on a disabled control: its ID
/// and the pass.
fn pressed_off_key() -> Id {
    Id::new("pressed-off")
}

/// The egui memory key of the reason line ([`Reason`]).
fn reason_key() -> Id {
    Id::new("reason-line")
}

/// A line of text that shows for a few seconds next to a control: the
/// reason why a disabled control does not act, or the long word of a
/// short one.
#[derive(Clone, Debug)]
struct Reason {
    words: String,
    /// The control.
    rect: Rect,
    /// When it came, on the UI clock.
    since: f64,
}

/// Notes a press on a disabled shared control, so that its reason
/// ([`Hint::hint`]) shows as a line of text: a finger has no hover.
pub(super) fn pressed_off(ui: &Ui, response: &Response, enabled: bool) {
    if !enabled && response.contains_pointer() && ui.input(|input| input.pointer.primary_pressed())
    {
        let pass = ui.ctx().cumulative_pass_nr();
        ui.ctx()
            .data_mut(|data| data.insert_temp(pressed_off_key(), (response.id, pass)));
    }
}

/// Shows `words` as a line of text next to `rect` for a few seconds
/// ([`reason_line`]).
pub fn flash_line(ctx: &egui::Context, rect: Rect, words: &str) {
    let reason = Reason {
        words: words.to_owned(),
        rect,
        since: ctx.input(|input| input.time),
    };
    ctx.data_mut(|data| data.insert_temp(reason_key(), reason));
}

/// Hover text and reasons that a finger can read too.
#[allow(
    clippy::return_self_not_must_use,
    reason = "as `on_hover_text`: a caller may drop the response"
)]
pub trait Hint {
    /// Shows `text` on hover, as `on_hover_text` does, and as [`Hint::why`]
    /// on a press of a disabled control. Empty `text` shows nothing.
    fn hint(self, text: impl Into<egui::WidgetText>) -> Self;

    /// When the control is a disabled shared control that takes a press,
    /// shows `reason` as a line next to it for a few seconds: why it does
    /// not act. A finger has no hover.
    fn why(self, reason: &str) -> Self;
}

impl Hint for Response {
    fn hint(self, text: impl Into<egui::WidgetText>) -> Self {
        let text = text.into();
        if text.is_empty() {
            return self;
        }
        self.why(text.text()).on_hover_text(text)
    }

    fn why(self, reason: &str) -> Self {
        let pass = self.ctx.cumulative_pass_nr();
        let pressed = self
            .ctx
            .data(|data| data.get_temp::<(Id, u64)>(pressed_off_key()));
        if !reason.is_empty() && pressed == Some((self.id, pass)) {
            flash_line(&self.ctx, self.rect, reason);
        }
        self
    }
}

/// Draws the line of [`flash_line`] under its control, or over it at the
/// foot of the window, for [`REASON_TIME`] seconds.
pub fn reason_line(ctx: &egui::Context) {
    let Some(reason) = ctx.data(|data| data.get_temp::<Reason>(reason_key())) else {
        return;
    };
    let left = REASON_TIME - (ctx.input(|input| input.time) - reason.since);
    if left <= 0.0 {
        ctx.data_mut(|data| data.remove::<Reason>(reason_key()));
        return;
    }
    let window = ctx.content_rect();
    let below = reason.rect.bottom() + space::S6 + ROW < window.bottom();
    let (pos, pivot) = if below {
        (
            reason.rect.left_bottom() + Vec2::new(0.0, space::S6),
            Align2::LEFT_TOP,
        )
    } else {
        (
            reason.rect.left_top() - Vec2::new(0.0, space::S6),
            Align2::LEFT_BOTTOM,
        )
    };
    egui::Area::new(reason_key())
        .order(egui::Order::Tooltip)
        .fixed_pos(pos)
        .pivot(pivot)
        .constrain_to(window.shrink(space::S8))
        .interactable(false)
        .fade_in(false)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(Token::Surface.color())
                .stroke(Token::Dim.hairline())
                .corner_radius(radius::SMALL)
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_max_width(REASON_WIDTH);
                    note(ui, &reason.words, Token::Text);
                });
        });
    #[allow(clippy::cast_possible_truncation, reason = "a few seconds")]
    ctx.request_repaint_after_secs(left as f32);
}

/// The widest line of a reason ([`reason_line`]).
const REASON_WIDTH: f32 = 420.0;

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

/// A touch that a control holds: the touch, the control, the pass in which
/// the touch started, and where it was last.
#[derive(Clone, Copy, Debug)]
struct HeldTouch {
    touch: egui::TouchId,
    control: Id,
    started: u64,
    last: Pos2,
}

/// The egui memory key of the held touches.
fn touches_key() -> Id {
    Id::new("held-touches")
}

/// One touch that a control holds in this frame: where the finger is, and
/// how far it moved since the last frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchDrag {
    /// The finger's place.
    pub at: Pos2,
    /// The travel since the last frame.
    pub delta: Vec2,
}

/// The touch that the control `id` in `rect` holds, if any. A touch that
/// starts in `rect`, on this control's layer, belongs to the control until
/// it ends, so each control follows its own finger and several move at
/// once. egui also turns the first touch into the pointer; a control that
/// holds a touch ignores the pointer, so that touch does not count twice.
/// A disabled control takes no touch.
pub fn touch_drag(ui: &Ui, id: Id, rect: Rect, enabled: bool) -> Option<TouchDrag> {
    let ctx = ui.ctx();
    let pass = ctx.cumulative_pass_nr();
    let mut held: Vec<HeldTouch> = ctx
        .data(|data| data.get_temp(touches_key()))
        .unwrap_or_default();
    let mut drag = None;
    let events = ui.input(|input| {
        input
            .events
            .iter()
            .filter_map(|event| match event {
                egui::Event::Touch { id, phase, pos, .. } => Some((*id, *phase, *pos)),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    for (touch, phase, pos) in events {
        let index = held.iter().position(|held| held.touch == touch);
        match phase {
            egui::TouchPhase::Start => {
                // A touch that started in an earlier pass and never ended
                // (its control stopped drawing) is stale: the ID is free.
                if index.is_some_and(|index| held[index].started == pass) {
                    continue;
                }
                held.retain(|held| held.touch != touch);
                let free = !held.iter().any(|held| held.control == id);
                if enabled
                    && free
                    && rect.contains(pos)
                    && ctx.layer_id_at(pos) == Some(ui.layer_id())
                {
                    held.push(HeldTouch {
                        touch,
                        control: id,
                        started: pass,
                        last: pos,
                    });
                    drag = Some(TouchDrag {
                        at: pos,
                        delta: Vec2::ZERO,
                    });
                }
            }
            egui::TouchPhase::Move => {
                if let Some(held) = index
                    .map(|index| &mut held[index])
                    .filter(|h| h.control == id)
                {
                    let delta = pos - held.last;
                    held.last = pos;
                    let sum = drag.map_or(Vec2::ZERO, |drag: TouchDrag| drag.delta);
                    drag = Some(TouchDrag {
                        at: pos,
                        delta: sum + delta,
                    });
                }
            }
            egui::TouchPhase::End | egui::TouchPhase::Cancel => {
                held.retain(|held| held.touch != touch);
            }
        }
    }
    let drag = drag.or_else(|| {
        held.iter()
            .find(|held| held.control == id)
            .map(|held| TouchDrag {
                at: held.last,
                delta: Vec2::ZERO,
            })
    });
    ctx.data_mut(|data| data.insert_temp(touches_key(), held));
    drag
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
    use super::{ChipTone, chip_at, parse_value, toggle};
    use crate::scale::{Curve, DelayUnit, Format, Scale};
    use crate::theme::{ROW, TARGET, Token};

    /// The rectangles of a toggle in layout and of a small clickable chip.
    fn targets() -> (egui::Rect, egui::Rect) {
        let ctx = egui::Context::default();
        let mut rects = None;
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let toggle = toggle(ui, "Mute", true, false, Token::Warn, None).rect;
            let chip = egui::Rect::from_min_size(egui::pos2(10.0, 300.0), egui::vec2(28.0, 18.0));
            let chip = chip_at(
                ui,
                chip,
                egui::Id::new("chip"),
                "In 3",
                ChipTone::Neutral,
                true,
            );
            rects = Some((toggle, chip.rect));
        });
        rects.expect("the frame ran")
    }

    /// A toggle is a row high, and a small chip keeps its look but takes
    /// a finger-size target around it.
    #[test]
    fn small_controls_take_a_finger() {
        let (toggle, chip) = targets();
        assert!((toggle.height() - ROW).abs() < f32::EPSILON);
        assert!(chip.width() >= TARGET && chip.height() >= TARGET);
    }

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

    /// The parser never guesses: each text reads as the operator meant it,
    /// or not at all. A side letter goes before or after the number; a
    /// thousands comma, an unknown or misplaced unit, a side with a sign or
    /// a second number does not read.
    #[test]
    #[allow(clippy::float_cmp, reason = "the parsed values are exact")]
    fn typed_values_read_as_meant_or_not_at_all() {
        let pan = Scale::PAN;
        for (text, value) in [
            ("30 L", -30.0),
            ("30L", -30.0),
            ("L 30", -30.0),
            ("l30", -30.0),
            ("20 r", 20.0),
            ("R20", 20.0),
            ("+15", 15.0),
            ("c", 0.0),
        ] {
            assert_eq!(parse_value(&pan, text), Some(value), "{text:?}");
        }
        for text in [
            "L-30", "-30 L", "R+10", "L30R", "30 X", "L 3 0", "LR", "C30",
        ] {
            assert_eq!(parse_value(&pan, text), None, "{text:?}");
        }
        let hz = Scale {
            min: 20.0,
            max: 20_000.0,
            curve: Curve::Log,
            format: Format::Hz,
        };
        for (text, value) in [
            ("1k2", 1200.0),
            ("2k", 2000.0),
            ("2 k", 2000.0),
            ("2.5khz", 2500.0),
            ("1,5 kHz", 1500.0),
            ("440", 440.0),
            ("440 Hz", 440.0),
        ] {
            assert_eq!(parse_value(&hz, text), Some(value), "{text:?}");
        }
        for text in [
            "1k2k", "k2", "1 k2", "1,500", "1,500 Hz", "2 kHz x", "2 ms", "2 dB", "Hz 2",
        ] {
            assert_eq!(parse_value(&hz, text), None, "{text:?}");
        }
        let delay = Scale::bus_delay(Format::Delay(DelayUnit::Ms, 1.0));
        for text in [
            "1,500 ms", "1,500", "1.5 m", "15 db", "ms 15", "15 ms 2", "--15",
        ] {
            assert_eq!(parse_value(&delay, text), None, "{text:?}");
        }
        assert_eq!(parse_value(&delay, "1,5 ms"), Some(1.5));
        assert_eq!(parse_value(&delay, "2.125ms"), Some(2.125));
        let metres = Scale::bus_delay(Format::Delay(DelayUnit::Metres, 0.5));
        assert_eq!(parse_value(&metres, "3 m"), parse_value(&metres, "3"));
        assert_eq!(parse_value(&metres, "3 ft"), None);
        let fader = Scale::FADER;
        for text in ["-6 dB 3", "6 d", "dB -6", "- 6", "6-"] {
            assert_eq!(parse_value(&fader, text), None, "{text:?}");
        }
    }

    /// No text can make the parser panic, whatever the format: multi-byte
    /// characters (also at the start, where a pan side is read), control
    /// characters, long and odd input. The minus sign and the dashes read
    /// as a minus, a decimal comma as a point.
    #[test]
    #[allow(clippy::float_cmp, reason = "the parsed values are exact")]
    fn typed_values_never_panic_and_read_the_unicode_minus() {
        let formats = [
            Format::Db,
            Format::Hz,
            Format::Ms,
            Format::Ratio,
            Format::Percent,
            Format::Semitones,
            Format::Cents,
            Format::Bpm,
            Format::Degrees,
            Format::Pan,
            Format::Celsius,
            Format::Delay(DelayUnit::Ms, 1.0),
            Format::Delay(DelayUnit::Metres, 0.343),
            Format::Delay(DelayUnit::Feet, 1.125),
            Format::Delay(DelayUnit::Samples, 48.0),
            Format::Plain,
        ];
        let (long, digits) = ("x".repeat(4096), "9".repeat(400));
        let hostile = [
            "−30", "–6", "—6", "L−30", "Ł30", "é", "ℓ30", "🎚", "🎚-6", "R🎚", "l", "r", "c", "L",
            " R ", "-", "+", ".", "-.", "1..2", "--1", "1e40", "inf", "-inf", "NaN", "∞", "-∞",
            "\u{0}", "\t\n", "6\u{301}", "６", "1,5", "1,5,5", "k", "2k", "2 kHz", "1.5 s", "off",
            "OFF", "  ", &long, &digits,
        ];
        for format in formats {
            let scale = Scale {
                min: -100.0,
                max: 100.0,
                curve: Curve::Linear,
                format,
            };
            for text in hostile {
                if let Some(value) = parse_value(&scale, text) {
                    assert!((-100.0..=100.0).contains(&value), "{text:?} {format:?}");
                }
            }
        }
        let db = Scale::FADER;
        assert_eq!(parse_value(&db, "−6"), Some(-6.0));
        assert_eq!(parse_value(&db, "–6 dB"), Some(-6.0));
        assert_eq!(parse_value(&db, "-1,5"), Some(-1.5));
        assert_eq!(parse_value(&Scale::PAN, "L−"), None);
        assert_eq!(parse_value(&Scale::PAN, "Ł30"), None);
        assert_eq!(parse_value(&Scale::PAN, "−30"), Some(-30.0));
    }
}
