//! Numbers and PINs on glass (`docs/ui-design.md` §3.3, "Typed values"):
//! the number pad, the PIN pad, and the keys that they and the on-screen
//! keyboard ([`super::keyboard`]) share.
//!
//! The number pad is one modal popover for every typed number: a number
//! field ([`super::widgets::number`]), the reading of a fader, a slider,
//! a rotary control or a preamp, and the pairing code. It shows what is
//! set, its limits, the value in the Display role, and keys a finger high.
//! OK takes only a value that reads and is in range; else the reason shows
//! in words. A hardware keyboard types into it too: any text, Backspace,
//! Enter (OK) and Esc (Cancel).
//!
//! The owner of the pad (the control that opened it) draws it in each
//! frame with [`show`], as long as it is open, and gets the value on OK.

use egui::{Align2, Event, Id, Key, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2, WidgetInfo};

use super::widgets::{Hint as _, action, focus_outline, paint_text, pressed_off};
use super::{HAIRLINE, LINE, ROW, Role, Token, radius, space};
use crate::scale::{Format, Scale};

/// The height of a key of the number pad and the PIN pad.
pub const KEY: f32 = 68.0;
/// The width of the number pad.
const WIDTH: f32 = 396.0;
/// The most characters that the number pad takes.
const MAX_TEXT: usize = 16;
/// The most digits of a PIN.
pub const PIN_MAX: usize = 8;

/// The look of a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyLook {
    /// A digit or a letter: the base fill, the text colour, the key role.
    Glyph,
    /// A function (Shift, Enter, Default): the base fill, dim body text.
    Function,
    /// A function that is on (Shift while it holds): the accent tint.
    Lit,
    /// The key that confirms (OK, Unlock, Done): the accent fill.
    Primary,
}

/// What a key shows: words, or the backspace mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyFace<'a> {
    /// Words or a glyph.
    Text(&'a str),
    /// The backspace mark; screen readers read "Backspace".
    Backspace,
}

/// One key in `rect`: a rounded box that fills on hover, its face in the
/// middle. A disabled key is faint, and a press on it shows `why`.
pub fn key(
    ui: &Ui,
    rect: Rect,
    id: Id,
    face: KeyFace<'_>,
    look: KeyLook,
    (enabled, why): (bool, &str),
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    pressed_off(ui, &response, enabled);
    if ui.is_rect_visible(rect) {
        let hovered = enabled && response.hovered();
        let (fill, border, token) = match (enabled, look) {
            (false, KeyLook::Primary) => (Token::SegmentOff, Token::SegmentOff, Token::Faint),
            (false, _) => (Token::Base, Token::Hairline, Token::Faint),
            (true, KeyLook::Primary) => (Token::Accent, Token::Accent, Token::AccentText),
            (true, KeyLook::Lit) => (Token::InfoTint, Token::Accent, Token::Text),
            (true, KeyLook::Glyph) => (Token::Base, Token::Hairline, Token::Text),
            (true, KeyLook::Function) => (Token::Base, Token::Hairline, Token::Dim),
        };
        let fill = match (hovered, fill) {
            (true, Token::Accent) => fill.color().gamma_multiply(0.85),
            (true, Token::Base) => Token::HoverFill.color(),
            _ => fill.color(),
        };
        let painter = ui.painter();
        painter.rect_filled(rect, radius::TILE, fill);
        painter.rect_stroke(
            rect,
            radius::TILE,
            border.hairline(),
            egui::StrokeKind::Inside,
        );
        match face {
            KeyFace::Text(words) => {
                let role = match look {
                    KeyLook::Glyph => Role::Key,
                    KeyLook::Primary => Role::Strong,
                    KeyLook::Function | KeyLook::Lit => Role::Body,
                };
                paint_text(
                    ui,
                    rect.center(),
                    Align2::CENTER_CENTER,
                    words,
                    role,
                    token,
                    rect.width() - space::S8,
                );
            }
            KeyFace::Backspace => paint_backspace(ui, rect.center(), token),
        }
        focus_outline(ui, &response, rect);
    }
    let label = match face {
        KeyFace::Text(words) => words,
        KeyFace::Backspace => "Backspace",
    };
    response.widget_info(|| WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response.why(why)
}

/// The backspace mark at `center`: an arrow-shaped outline with a cross.
fn paint_backspace(ui: &Ui, center: Pos2, token: Token) {
    let stroke = Stroke::new(1.5, token.color());
    let point = |x: f32, y: f32| center + Vec2::new(x, y);
    let outline = vec![
        point(-13.0, 0.0),
        point(-6.0, -8.0),
        point(12.0, -8.0),
        point(12.0, 8.0),
        point(-6.0, 8.0),
    ];
    let painter = ui.painter();
    painter.add(egui::Shape::closed_line(outline, stroke));
    painter.line_segment([point(0.0, -3.5), point(7.0, 3.5)], stroke);
    painter.line_segment([point(0.0, 3.5), point(7.0, -3.5)], stroke);
}

/// The keys of a number pad beside 0 (the sign or L at its left, the
/// point or R at its right), and Off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Keys {
    /// The key at the left of 0: "−" or "L".
    pub left: Option<&'static str>,
    /// The key at the right of 0: "." or "R".
    pub right: Option<&'static str>,
    /// Off, for a level that goes to off.
    pub off: bool,
}

impl Keys {
    /// The keys of a number: a sign where it goes below 0, a point where
    /// it is not whole.
    pub fn number(sign: bool, point: bool) -> Self {
        Self {
            left: sign.then_some(MINUS),
            right: point.then_some("."),
            off: false,
        }
    }

    /// The keys for a value on `scale`: a point, a sign where the scale
    /// goes below 0; L and R for a pan; Off for a fader.
    pub fn of(scale: &Scale) -> Self {
        let off = scale.min == f32::NEG_INFINITY;
        if scale.format == Format::Pan {
            Self {
                left: Some("L"),
                right: Some("R"),
                off,
            }
        } else {
            Self {
                off,
                ..Self::number(scale.min < 0.0, true)
            }
        }
    }
}

/// The minus sign of the sign key. The pad's text reads it as a minus.
const MINUS: &str = "\u{2212}";

/// The digits of the pads, as their keys show them from the top left.
const DIGITS: [&str; 10] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];

/// What a number pad sets, and how.
#[derive(Clone, Copy, Debug)]
pub struct Pad<'a> {
    /// What is being set, such as "PTP priority 1".
    pub title: &'a str,
    /// The allowed range and the unit, such as "0 to 254".
    pub limits: &'a str,
    /// The value now, the hint of the empty display.
    pub current: &'a str,
    /// The keys beside the digits.
    pub keys: Keys,
    /// True: a Default key sets the value's default.
    pub default: bool,
}

/// What the operator gave on the number pad.
#[derive(Clone, Debug, PartialEq)]
pub enum Entered<T> {
    /// A value that reads and is in range (OK).
    Value(T),
    /// The value's default (Default).
    Default,
}

/// The open number pad: its owner, the text so far, and the pass in which
/// its owner drew it last.
#[derive(Clone, Debug)]
struct Open {
    owner: Id,
    text: String,
    drawn: u64,
}

/// The egui memory key of the open number pad. One pad is open at a time.
fn open_key() -> Id {
    Id::new("number-pad")
}

/// Opens the number pad for `owner`, with `text` typed, in place of any
/// other.
pub fn open(ctx: &egui::Context, owner: Id, text: String) {
    let open = Open {
        owner,
        text,
        drawn: ctx.cumulative_pass_nr(),
    };
    ctx.data_mut(|data| data.insert_temp(open_key(), open));
}

/// The open pad, while its owner still draws it: an owner that is gone
/// (its screen or popover closed) leaves no pad open.
fn current(ctx: &egui::Context) -> Option<Open> {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|data| data.get_temp::<Open>(open_key()))
        .filter(|open| open.drawn + 1 >= pass)
}

/// True while a number pad is open: no key of the keyboard map acts.
pub fn is_open(ctx: &egui::Context) -> bool {
    current(ctx).is_some()
}

/// True while the number pad of `owner` is open.
pub fn is_open_for(ctx: &egui::Context, owner: Id) -> bool {
    current(ctx).is_some_and(|open| open.owner == owner)
}

/// Closes the open number pad, if any, with no change. Returns true when
/// one was open: Esc then does nothing else.
pub fn cancel(ctx: &egui::Context) -> bool {
    let open = is_open(ctx);
    ctx.data_mut(|data| data.remove::<Open>(open_key()));
    open
}

/// The text and the keys that a hardware keyboard typed in this frame:
/// the printable text, the count of Backspace presses, and Enter.
fn typed(ui: &Ui) -> (String, usize, bool) {
    ui.input(|input| {
        let mut text = String::new();
        let mut back = 0;
        let mut enter = false;
        for event in &input.events {
            match event {
                Event::Text(typed) => text.extend(typed.chars().filter(|c| !c.is_control())),
                Event::Key {
                    key: Key::Backspace,
                    pressed: true,
                    ..
                } => back += 1,
                Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    ..
                } => enter = true,
                _ => {}
            }
        }
        (text, back, enter)
    })
}

/// Draws the number pad of `owner` while it is open, and returns what the
/// operator gave: a value that `read` takes, or Default. `read` gives the
/// value of the text, or the reason in words why OK does not take it.
/// Cancel, Esc and a press outside close it with no change.
pub fn show<T>(
    ctx: &egui::Context,
    owner: Id,
    pad: &Pad<'_>,
    read: impl Fn(&str) -> Result<T, String>,
) -> Option<Entered<T>> {
    let mut open = current(ctx).filter(|open| open.owner == owner)?;
    open.drawn = ctx.cumulative_pass_nr();
    let mut outcome = None;
    let mut close = false;
    let modal = egui::Modal::new(open_key())
        .area(egui::Modal::default_area(open_key()).fade_in(false))
        .backdrop_color(Token::Base.color().gamma_multiply(0.6))
        .frame(super::widgets::popover_frame())
        .show(ctx, |ui| {
            ui.set_width(WIDTH);
            let (text, back, enter) = typed(ui);
            for _ in 0..back {
                open.text.pop();
            }
            push(&mut open.text, &text);
            let verdict = (!open.text.is_empty()).then(|| read(&open.text));
            super::widgets::popover_title(ui, pad.title, pad.limits);
            display(ui, &open.text, pad.current, verdict.as_ref());
            let refused = match &verdict {
                None => Some("Type a value first.".to_owned()),
                Some(Err(reason)) => Some(reason.clone()),
                Some(Ok(_)) => None,
            };
            let pressed = keys(ui, owner, pad.keys, refused.as_deref());
            match pressed {
                Some(Press::Text(text)) => push(&mut open.text, text),
                Some(Press::Back) => {
                    open.text.pop();
                }
                Some(Press::Ok) | None => {}
            }
            if (enter || pressed == Some(Press::Ok))
                && let Some(Ok(value)) = verdict
            {
                outcome = Some(Entered::Value(value));
            }
            ui.add_space(space::S4);
            ui.horizontal(|ui| {
                if pad.default
                    && action(ui, "Default", true, false)
                        .hint("Set the default value")
                        .clicked()
                {
                    outcome = Some(Entered::Default);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if action(ui, "Cancel", true, false).clicked() {
                        close = true;
                    }
                });
            });
        });
    let escape = modal.is_top_modal
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape));
    // OK is off while the text does not read, and Enter on such text
    // leaves the pad open with the reason.
    if outcome.is_some() || escape || close || modal.backdrop_response.clicked() {
        ctx.data_mut(|data| data.remove::<Open>(open_key()));
    } else {
        ctx.data_mut(|data| data.insert_temp(open_key(), open));
    }
    outcome
}

/// Adds `text` to `entry`, up to [`MAX_TEXT`] characters.
fn push(entry: &mut String, text: &str) {
    for c in text.chars() {
        if entry.chars().count() >= MAX_TEXT {
            break;
        }
        entry.push(c);
    }
}

/// The display of the number pad: the text in the Display role in a field
/// with an accent ring (the value now in faint text while it is empty),
/// and under it the reason why OK does not take the text.
fn display<T>(ui: &mut Ui, text: &str, current: &str, verdict: Option<&Result<T, String>>) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 60.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, radius::CONTROL, Token::Base.color());
    let ring = if matches!(verdict, Some(Err(_))) {
        Token::Warn
    } else {
        Token::Accent
    };
    painter.rect_stroke(
        rect,
        radius::CONTROL,
        Stroke::new(HAIRLINE * 2.0, ring.color()),
        egui::StrokeKind::Inside,
    );
    let (words, token) = if text.is_empty() {
        (current, Token::Faint)
    } else {
        (text, Token::Text)
    };
    let at = paint_text(
        ui,
        Pos2::new(rect.left() + space::S12, rect.center().y),
        Align2::LEFT_CENTER,
        words,
        Role::Display,
        token,
        rect.width() - space::S24,
    );
    if !text.is_empty() {
        // The caret after the text.
        let x = at.right() + space::S2;
        painter.line_segment(
            [
                Pos2::new(x, at.top() + 4.0),
                Pos2::new(x, at.bottom() - 4.0),
            ],
            Stroke::new(2.0, Token::Text.color()),
        );
    }
    // Two lines under the display for the reason, so the keys do not
    // move and a long reason wraps whole.
    let (lines, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), LINE * 2.0), Sense::hover());
    if let Some(Err(reason)) = verdict {
        let mut job = egui::text::LayoutJob::simple(
            reason.clone(),
            Role::Label.font(),
            Token::Warn.color(),
            lines.width(),
        );
        job.wrap.max_rows = 2;
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        ui.painter()
            .galley(lines.left_top(), galley, Token::Warn.color());
    }
}

/// A press on a key of the number pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press<'a> {
    /// A digit, a point, a sign, L, R or Off.
    Text(&'a str),
    /// Backspace.
    Back,
    /// OK.
    Ok,
}

/// The keys of the number pad: three columns of [`KEY`] high keys. With
/// no key beside 0, the last row is Backspace, 0 and OK; else a row of the
/// sign (or L), 0 and the point (or R), then Backspace, Off and OK. OK is
/// off with `refused` as its reason.
fn keys<'a>(ui: &mut Ui, owner: Id, extra: Keys, refused: Option<&str>) -> Option<Press<'a>> {
    let width = ui.available_width();
    let gap = space::S8;
    let column = (width - gap * 2.0) / 3.0;
    let beside = extra.left.is_some() || extra.right.is_some();
    let rows = if beside { 5.0 } else { 4.0 };
    let (area, _) = ui.allocate_exact_size(
        Vec2::new(width, KEY * rows + gap * (rows - 1.0)),
        Sense::hover(),
    );
    let cell = |row: f32, col: f32, span: f32| {
        Rect::from_min_size(
            area.min + Vec2::new(col * (column + gap), row * (KEY + gap)),
            Vec2::new(column * span + gap * (span - 1.0), KEY),
        )
    };
    let id = |name: &str| owner.with(("pad-key", name.to_owned()));
    let tapped = |rect: Rect, face: KeyFace<'_>, look: KeyLook, name: &str, why: &str| {
        let enabled = why.is_empty();
        key(ui, rect, id(name), face, look, (enabled, why)).clicked()
    };
    let mut pressed = None;
    for (index, digit) in (0u8..).zip(&DIGITS[..9]) {
        let place = cell(f32::from(index / 3), f32::from(index % 3), 1.0);
        if tapped(place, KeyFace::Text(digit), KeyLook::Glyph, digit, "") {
            pressed = Some(Press::Text(digit));
        }
    }
    if tapped(
        cell(3.0, 1.0, 1.0),
        KeyFace::Text("0"),
        KeyLook::Glyph,
        "0",
        "",
    ) {
        pressed = Some(Press::Text("0"));
    }
    for (side, col) in [(extra.left, 0.0), (extra.right, 2.0)] {
        if let Some(text) = side
            && tapped(
                cell(3.0, col, 1.0),
                KeyFace::Text(text),
                KeyLook::Glyph,
                text,
                "",
            )
        {
            pressed = Some(Press::Text(text));
        }
    }
    let last = if beside { 4.0 } else { 3.0 };
    if tapped(
        cell(last, 0.0, 1.0),
        KeyFace::Backspace,
        KeyLook::Function,
        "back",
        "",
    ) {
        pressed = Some(Press::Back);
    }
    let ok = match (beside, extra.off) {
        (true, true) => {
            if tapped(
                cell(last, 1.0, 1.0),
                KeyFace::Text("Off"),
                KeyLook::Function,
                "off",
                "",
            ) {
                pressed = Some(Press::Text("off"));
            }
            cell(last, 2.0, 1.0)
        }
        (true, false) => cell(last, 1.0, 2.0),
        (false, _) => cell(last, 2.0, 1.0),
    };
    let why = refused.unwrap_or_default();
    if tapped(ok, KeyFace::Text("OK"), KeyLook::Primary, "ok", why) {
        pressed = Some(Press::Ok);
    }
    pressed
}

/// The PIN pad: a dot for each digit typed (at least `slots` circles),
/// then the digits, Backspace and the confirm key `confirm` ("Unlock",
/// "Set") in rows of [`KEY`] high keys. A hardware keyboard types digits,
/// Backspace and Enter into it. Returns true on the confirm key or Enter.
/// A PIN has at most [`PIN_MAX`] digits.
pub fn pin_pad(ui: &mut Ui, id: Id, entry: &mut String, slots: usize, confirm: &str) -> bool {
    let (text, back, enter) = typed(ui);
    for _ in 0..back {
        entry.pop();
    }
    for c in text.chars().filter(char::is_ascii_digit) {
        if entry.len() < PIN_MAX {
            entry.push(c);
        }
    }
    dots(ui, entry.len(), slots.max(entry.len()));
    let width = ui.available_width();
    let gap = space::S8;
    let column = (width - gap * 2.0) / 3.0;
    let (area, _) = ui.allocate_exact_size(Vec2::new(width, KEY * 4.0 + gap * 3.0), Sense::hover());
    let cell = |row: f32, col: f32| {
        Rect::from_min_size(
            area.min + Vec2::new(col * (column + gap), row * (KEY + gap)),
            Vec2::new(column, KEY),
        )
    };
    for (index, digit) in (0u8..).zip(DIGITS) {
        let (row, col) = if index == 9 {
            (3.0, 1.0)
        } else {
            (f32::from(index / 3), f32::from(index % 3))
        };
        let full = entry.len() >= PIN_MAX;
        if key(
            ui,
            cell(row, col),
            id.with(("pin", index)),
            KeyFace::Text(digit),
            KeyLook::Glyph,
            (!full, "A PIN has at most 8 digits."),
        )
        .clicked()
        {
            entry.push_str(digit);
        }
    }
    if key(
        ui,
        cell(3.0, 0.0),
        id.with("pin-back"),
        KeyFace::Backspace,
        KeyLook::Function,
        (true, ""),
    )
    .clicked()
    {
        entry.pop();
    }
    let confirmed = key(
        ui,
        cell(3.0, 2.0),
        id.with("pin-confirm"),
        KeyFace::Text(confirm),
        KeyLook::Primary,
        (true, ""),
    )
    .clicked();
    confirmed || enter
}

/// A row of `slots` circles, the first `filled` of them filled: how many
/// digits of a PIN are in, never the digits.
fn dots(ui: &mut Ui, filled: usize, slots: usize) {
    const SIZE: f32 = 16.0;
    const GAP: f32 = 14.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::hover());
    #[allow(clippy::cast_precision_loss, reason = "at most 8 dots")]
    let width = slots as f32 * SIZE + slots.saturating_sub(1) as f32 * GAP;
    let painter = ui.painter();
    for slot in 0..slots {
        #[allow(clippy::cast_precision_loss, reason = "at most 8 dots")]
        let x = rect.center().x - width / 2.0 + slot as f32 * (SIZE + GAP) + SIZE / 2.0;
        let center = Pos2::new(x, rect.center().y);
        if slot < filled {
            painter.circle_filled(center, SIZE / 2.0, Token::Text.color());
        } else {
            painter.circle_stroke(
                center,
                SIZE / 2.0 - 1.0,
                Stroke::new(2.0, Token::Faint.color()),
            );
        }
    }
    let words = format!("{filled} digits in");
    ui.interact(rect, ui.id().with("pin-dots"), Sense::hover())
        .widget_info(|| WidgetInfo::labeled(egui::WidgetType::Label, true, &words));
}

/// A field in `rect` that shows `shown` in `token` (centred, or at the
/// left with `left`) and opens the number pad of `id` on a click or a
/// tap. With the keyboard focus (Tab), Enter opens the pad and a typed
/// character opens it with that character. A disabled field is faint and
/// does not open. It takes a finger around it.
pub fn field(
    ui: &Ui,
    rect: Rect,
    id: Id,
    (shown, token, left): (&str, Token, bool),
    enabled: bool,
) -> Response {
    // A drag is for a number field's mouse steps; a tap still opens.
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let response = ui.interact(super::hit(rect), id, sense);
    pressed_off(ui, &response, enabled);
    if enabled && response.clicked() {
        open(ui.ctx(), id, String::new());
    } else if enabled && response.has_focus() {
        let (text, _, enter) = typed(ui);
        if !text.is_empty() || enter {
            open(ui.ctx(), id, text);
        }
    }
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let border = if is_open_for(ui.ctx(), id) {
            Token::Accent
        } else if enabled && response.hovered() {
            Token::Dim
        } else {
            Token::Hairline
        };
        painter.rect_filled(rect, radius::CONTROL, Token::Base.color());
        painter.rect_stroke(
            rect,
            radius::CONTROL,
            border.hairline(),
            egui::StrokeKind::Inside,
        );
        let token = if enabled { token } else { Token::Faint };
        let (pos, anchor) = if left {
            (
                Pos2::new(rect.left() + space::S8, rect.center().y),
                Align2::LEFT_CENTER,
            )
        } else {
            (rect.center(), Align2::CENTER_CENTER)
        };
        paint_text(
            ui,
            pos,
            anchor,
            shown,
            Role::Body,
            token,
            rect.width() - space::S16,
        );
        focus_outline(ui, &response, rect);
    }
    response.widget_info(|| WidgetInfo::labeled(egui::WidgetType::TextEdit, enabled, shown));
    response
}

/// What a typed value on a scale sets: its name, its scale, the value now
/// and its default.
#[derive(Clone, Copy, Debug)]
pub struct ValueEntry<'a> {
    /// The pad's title: the name of the control.
    pub title: &'a str,
    /// The control's scale: its range, unit and reading.
    pub scale: &'a Scale,
    /// The value now.
    pub shown: f32,
    /// The value that Default sets; `None`: no Default.
    pub default: Option<f32>,
}

/// The number pad of a value on a scale (a fader, a slider, a rotary
/// control, a preamp): the keys of the scale ([`Keys::of`]), its range in
/// its unit, and Default. A typed value reads as [`super::widgets::parse_value`]
/// reads it; one outside the range is refused with the reason. Returns
/// the value on OK, or the default.
pub fn value(ctx: &egui::Context, id: Id, entry: &ValueEntry<'_>) -> Option<f32> {
    let scale = entry.scale;
    let limits = format!("{} to {}", scale.label(scale.min), scale.label(scale.max));
    let current = scale.label(entry.shown);
    let pad = Pad {
        title: entry.title,
        limits: &limits,
        current: &current,
        keys: Keys::of(scale),
        default: entry.default.is_some(),
    };
    let read = |text: &str| {
        let value = super::widgets::read_value(scale, text).ok_or_else(|| {
            "Cannot read this. Type a number with an optional unit: -6, -6 dB, 2k, 1.5 s, L30, C, off."
                .to_owned()
        })?;
        if value < scale.min || value > scale.max {
            return Err(format!("{} is out of range: {limits}.", scale.label(value)));
        }
        Ok(value)
    };
    match show(ctx, id, &pad, read)? {
        Entered::Value(value) => Some(value),
        Entered::Default => entry.default,
    }
}

/// A reading in `rect` that opens the number pad of `entry` on a click or
/// a tap. The caller paints the reading. Returns the typed value or the
/// default ([`value`]).
pub fn reading(ui: &Ui, id: Id, rect: Rect, enabled: bool, entry: &ValueEntry<'_>) -> Option<f32> {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(super::hit(rect), id.with("reading"), sense);
    if response.hint("Tap to type a value").clicked() {
        open(ui.ctx(), id, String::new());
    }
    value(ui.ctx(), id, entry)
}

/// Opens the number pad of `id` when Enter is pressed while `control` (a
/// track or a fader) has the keyboard focus: the keyboard's way to type a
/// value.
pub fn open_on_enter(ui: &Ui, control: &Response, id: Id) {
    if control.has_focus() && ui.input(|input| input.key_pressed(Key::Enter)) {
        open(ui.ctx(), id, String::new());
    }
}
