//! The painted primitives that every screen shares. Each is plain text on
//! the 16 px line with hairline borders, inverted video for selection, no
//! radii and no shadows.

use std::sync::Arc;

use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align2, Galley, Id, InnerResponse, Pos2, Rect, Response, Sense, StrokeKind, Ui, Vec2,
    WidgetInfo, WidgetType,
};

use super::{CAPTION, HAIRLINE, LINE, Role, Token, space};
use crate::meters::{Peak, fraction};
use crate::scale::Scale;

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
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, LINE + space::S4), Sense::hover());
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

/// A 1 px text-colour outline around a control with keyboard focus.
pub fn focus_outline(ui: &Ui, response: &Response, rect: Rect) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(space::S2),
            0.0,
            Token::Text.hairline(),
            StrokeKind::Outside,
        );
    }
}

/// Plain text that acts as a button: hover underlines it, `selected`
/// inverts it, and a disabled action is faint.
pub fn action(ui: &mut Ui, label: &str, enabled: bool, selected: bool) -> Response {
    let token = match (enabled, selected) {
        (false, _) => Token::Faint,
        (true, true) => Token::Base,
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
    let size = Vec2::new(galley.size().x + pad * 2.0, LINE);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if selected {
            painter.rect_filled(rect, 0.0, Token::Text.color());
        }
        let pos = Pos2::new(rect.left() + pad, rect.center().y - galley.size().y / 2.0);
        let width = galley.size().x;
        painter.galley(pos, galley, token.color());
        if enabled && !selected && response.hovered() {
            painter.hline(
                pos.x..=pos.x + width,
                rect.bottom() - space::S2,
                token.hairline(),
            );
        }
        focus_outline(ui, &response, rect);
    }
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, enabled, selected, label));
    response
}

/// One line of text in a cell of `width`, cut with an ellipsis: a column
/// of a table row.
pub fn cell(ui: &mut Ui, text: &str, width: f32, role: Role, token: Token) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, LINE), Sense::hover());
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

/// A bordered box that shows a choice and opens a picker: its value in
/// `token`, a faint border that brightens on hover.
pub fn picker(ui: &mut Ui, value: &str, token: Token, width: f32) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, LINE + HAIRLINE * 2.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let border = if response.hovered() {
            Token::Dim
        } else {
            Token::Faint
        };
        ui.painter()
            .rect_stroke(rect, 0.0, border.hairline(), StrokeKind::Inside);
        paint_text(
            ui,
            Pos2::new(rect.left() + space::S6, rect.center().y),
            Align2::LEFT_CENTER,
            value,
            Role::Body,
            token,
            width - space::S12,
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
        Vec2::new(width, LINE + HAIRLINE * 2.0),
        egui::DragValue::new(value).range(range).speed(0.1),
    )
}

/// A bordered text toggle, as wide as its label or `width`. When on, it
/// fills with `lit`. A disabled toggle is faint and does not react.
pub fn toggle(
    ui: &mut Ui,
    label: &str,
    enabled: bool,
    on: bool,
    lit: Token,
    width: Option<f32>,
) -> Response {
    let galley = galley(ui, label, Role::Body, Token::Dim, f32::INFINITY);
    let width = width.unwrap_or(galley.size().x + space::S6 * 2.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, LINE + HAIRLINE * 2.0), sense);
    if ui.is_rect_visible(rect) {
        let (fill, border, text) = match (enabled, on) {
            (false, true) => (Some(Token::Faint), Token::Faint, Token::Dim),
            (false, false) => (None, Token::Faint, Token::Faint),
            (true, true) => (Some(lit), lit, Token::Base),
            (true, false) if response.hovered() => (None, Token::Dim, Token::Text),
            (true, false) => (None, Token::Faint, Token::Dim),
        };
        let painter = ui.painter();
        if let Some(fill) = fill {
            painter.rect_filled(rect, 0.0, fill.color());
        }
        painter.rect_stroke(rect, 0.0, border.hairline(), StrokeKind::Inside);
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            Role::Body.font(),
            text.color(),
        );
        focus_outline(ui, &response, rect);
    }
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, on, label));
    response
}

/// A readout cell: a 10 px dim label over a 12 px value. Draws nothing
/// and returns false when the cell does not fit the available width.
pub fn readout(ui: &mut Ui, label: &str, value: &str, token: Token) -> bool {
    let label_galley = galley(ui, label, Role::Label, Token::Dim, f32::INFINITY);
    let value_galley = galley(ui, value, Role::Body, token, 240.0);
    let size = Vec2::new(
        label_galley.size().x.max(value_galley.size().x),
        CAPTION * 2.0,
    );
    if size.x > ui.available_width() {
        return false;
    }
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.galley(rect.min, label_galley, Token::Dim.color());
    painter.galley(
        Pos2::new(rect.left(), rect.top() + CAPTION),
        value_galley,
        token.color(),
    );
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(WidgetType::Label, true, label);
        info.current_text_value = Some(value.to_owned());
        info
    });
    true
}

/// A full-width list row: inverted when `current` or hovered, a dim detail
/// at the right. A disabled row is faint and does not react.
pub fn list_row(ui: &mut Ui, label: &str, detail: &str, current: bool, enabled: bool) -> Response {
    let width = ui.available_width();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, LINE), sense);
    if ui.is_rect_visible(rect) {
        let inverted = enabled && (current || response.hovered());
        let (text, secondary) = match (enabled, inverted) {
            (false, _) => (Token::Faint, Token::Faint),
            (true, true) => (Token::Base, Token::Faint),
            (true, false) => (Token::Text, Token::Dim),
        };
        if inverted {
            ui.painter().rect_filled(rect, 0.0, Token::Text.color());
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
            .margin(egui::Margin::symmetric(6, 2))
            .desired_width(width),
    )
}

/// A bordered popover box at `pos`: base fill, dim border, 12 × 8 px
/// padding, no shadow.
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

/// The frame of a popover: the base fill and a dim hairline border.
fn popover_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Token::Base.color())
        .stroke(Token::Dim.hairline())
        .inner_margin(egui::Margin::symmetric(12, 8))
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

/// A popover title: medium text at the left, a dim detail at the right.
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

/// A label row and a horizontal track for a continuous value: the name at
/// the left, the reading at the right, a 2 px track with a 2 × 12 px
/// marker under them. Drag moves the value (Shift: finely); a click alone
/// does not. Ctrl-click (Cmd-click on macOS) sets `reset`. Returns the new value
/// while the operator moves it. A disabled slider is faint and does not
/// react.
pub fn slider(
    ui: &mut Ui,
    id: Id,
    name: &str,
    value: f32,
    scale: Scale,
    reset: f32,
    enabled: bool,
) -> Option<f32> {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, LINE * 2.0), Sense::hover());
    let label_row = Rect::from_min_size(rect.min, Vec2::new(width, LINE));
    let track = Rect::from_center_size(
        Pos2::new(rect.center().x, label_row.bottom() + space::S6),
        Vec2::new(width, 2.0),
    );
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let response = ui.interact(track.expand2(Vec2::Y * space::S6), id, sense);
    // The drag keeps a position, not a value, so it can leave "Off".
    let position = drag_position(ui, &response, id, scale.position(value));
    let shown = scale.value(position);
    let painter = ui.painter();
    paint_text(
        ui,
        label_row.left_center(),
        Align2::LEFT_CENTER,
        name,
        Role::Body,
        Token::Dim,
        width / 2.0,
    );
    paint_text(
        ui,
        label_row.right_center(),
        Align2::RIGHT_CENTER,
        scale.label(shown),
        Role::Body,
        if enabled { Token::Text } else { Token::Dim },
        width / 2.0,
    );
    painter.rect_filled(track, 0.0, Token::Faint.color());
    let x = track.left() + track.width() * position;
    let marker = match (enabled, response.hovered() || response.dragged()) {
        (false, _) => Token::Faint,
        (true, true) => Token::Text,
        (true, false) => Token::Dim,
    };
    painter.rect_filled(
        Rect::from_center_size(Pos2::new(x, track.center().y), Vec2::new(2.0, 12.0)),
        0.0,
        marker.color(),
    );
    focus_outline(ui, &response, track);
    response.widget_info(|| WidgetInfo::slider(enabled, f64::from(shown), name));
    let target = horizontal_target(ui, &response, track, position, scale.position(reset));
    keep_drag(ui, &response, id, target);
    target
        .map(|position| scale.value(position))
        .filter(|target| target.total_cmp(&shown).is_ne())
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

/// An action for a change that cannot be undone, such as a removal. The
/// first click arms it: `armed` holds `this`, and the action shows
/// `confirm`, inverted. The second click returns true and disarms it.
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

/// The number of segments that fit `length` at 3 px plus a 2 px gap.
fn segment_count(length: f32) -> usize {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a meter is a few hundred pixels long"
    )]
    let count = ((length + space::S2) / (3.0 + space::S2)).floor().max(1.0) as usize;
    count
}

/// Segments in the fault colour at the top of every meter: above -3 dBFS.
const HOT_DB: f32 = -3.0;

/// A vertical segmented meter in `rect`: one column per peak, 3 px
/// segments with 2 px gaps, the held peak lit, the top segments in the
/// fault colour. `online` false draws lit segments faint.
pub fn vertical_meter(ui: &Ui, rect: Rect, peaks: &[Peak], now: f64, online: bool) {
    let columns = peaks.len().max(1);
    #[allow(clippy::cast_precision_loss, reason = "one or two columns")]
    let column_width = (rect.width() - space::S2 * (columns - 1) as f32) / columns as f32;
    let count = segment_count(rect.height());
    let painter = ui.painter();
    for column in 0..columns {
        let peak = peaks.get(column).copied().unwrap_or_default();
        let level = fraction(peak.level(now));
        let held = fraction(peak.held(now));
        #[allow(clippy::cast_precision_loss, reason = "small counts")]
        let left = rect.left() + column as f32 * (column_width + space::S2);
        for index in 0..count {
            #[allow(clippy::cast_precision_loss, reason = "small counts")]
            let (bottom, top_fraction) = (
                rect.bottom() - index as f32 * (3.0 + space::S2),
                (index + 1) as f32 / count as f32,
            );
            #[allow(clippy::cast_precision_loss, reason = "small counts")]
            let base_fraction = index as f32 / count as f32;
            let lit = level > base_fraction
                || (held > base_fraction && held <= top_fraction && held > 0.0);
            let hot = top_fraction > fraction(HOT_DB);
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(left, bottom - 3.0),
                    Pos2::new(left + column_width, bottom),
                ),
                0.0,
                segment_token(lit, hot, online).color(),
            );
        }
    }
}

/// A horizontal segmented meter in `rect`, one row per peak, filling to
/// the right.
pub fn horizontal_meter(ui: &Ui, rect: Rect, peaks: &[Peak], now: f64, online: bool) {
    let rows = peaks.len().max(1);
    #[allow(clippy::cast_precision_loss, reason = "one or two rows")]
    let row_height = (rect.height() - space::S2 * (rows - 1) as f32) / rows as f32;
    let count = segment_count(rect.width());
    let painter = ui.painter();
    for row in 0..rows {
        let peak = peaks.get(row).copied().unwrap_or_default();
        let level = fraction(peak.level(now));
        #[allow(clippy::cast_precision_loss, reason = "small counts")]
        let top = rect.top() + row as f32 * (row_height + space::S2);
        for index in 0..count {
            #[allow(clippy::cast_precision_loss, reason = "small counts")]
            let (left, base_fraction, top_fraction) = (
                rect.left() + index as f32 * (3.0 + space::S2),
                index as f32 / count as f32,
                (index + 1) as f32 / count as f32,
            );
            let hot = top_fraction > fraction(HOT_DB);
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(left, top),
                    Pos2::new(left + 3.0, top + row_height),
                ),
                0.0,
                segment_token(level > base_fraction, hot, online).color(),
            );
        }
    }
}

/// A horizontal gain-reduction bar in `rect`: fills from the right, 0 to
/// 24 dB, in the text colour.
pub fn reduction_meter(ui: &Ui, rect: Rect, db: f32) {
    let count = segment_count(rect.width());
    let lit = (db / 24.0).clamp(0.0, 1.0);
    let painter = ui.painter();
    for index in 0..count {
        #[allow(clippy::cast_precision_loss, reason = "small counts")]
        let (right, base_fraction) = (
            rect.right() - index as f32 * (3.0 + space::S2),
            index as f32 / count as f32,
        );
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(right - 3.0, rect.top()),
                Pos2::new(right, rect.bottom()),
            ),
            0.0,
            segment_token(lit > base_fraction && db > 0.05, false, true).color(),
        );
    }
}
