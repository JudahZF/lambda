//! The on-screen keyboard (`docs/ui-design.md` §3.3, "On-screen
//! keyboard"): a panel docked at the foot of the window, over the soft key
//! bar and the name bar, for a console with no hardware keyboard.
//!
//! - It shows when a text field takes the focus by a touch; not when the
//!   focus comes from a mouse click or Tab. A touch on the focused field
//!   brings it back after Done.
//! - It hides on Done, when the field loses the focus, and at once when a
//!   hardware key is pressed (that key still reaches the field), so a
//!   hardware keyboard works as before.
//! - Its top row repeats the field's label and its text with the caret, so
//!   the operator sees the text where the panel covers the field.
//! - A key sends egui's own input events (text, Backspace, the arrows,
//!   Enter) to the focused field in the next frame: every field of
//!   [`super::widgets::text_field`] takes them with no code of its own. A
//!   press on the panel does not take the focus from the field.
//!
//! The program around the app turns it on or off ([`crate::View::keyboard`]):
//! on in the native app, off in a browser, which has its own.

use egui::{Align2, Event, Id, Key, Modifiers, Pos2, Rect, Stroke, Ui, Vec2};

use super::pad::{KeyFace, KeyLook, key};
use super::widgets::{galley, paint_text};
use super::{HAIRLINE, ROW, Role, Token, radius, space};

/// The height of a key.
pub const KEY: f32 = 60.0;
/// The width of a letter key.
const LETTER: f32 = 132.0;
/// The width of a wide key (Backspace, Enter, Shift, 123, Done).
const WIDE: f32 = 202.0;
/// The width of the space bar.
const SPACE: f32 = 820.0;
/// The gap between keys.
const GAP: f32 = space::S8;
/// The time after a touch in which a field that takes the focus brings
/// the keyboard, in seconds: a field that opens with the focus after a tap
/// on Rename takes it a frame or two later.
const TOUCH_WINDOW: f64 = 1.0;

/// The height of the panel: its top row, four rows of keys, and its
/// padding.
pub const HEIGHT: f32 = space::S12 * 2.0 + ROW + (KEY + GAP) * 4.0;

/// The focused text field of this frame, as [`super::widgets::text_field`]
/// notes it.
#[derive(Clone, Debug)]
pub struct Field {
    /// The field's ID: the focus.
    pub id: Id,
    /// Its label: the field's hint.
    pub label: String,
    /// Its text.
    pub text: String,
    /// The caret, in characters from the start.
    pub caret: usize,
    /// Where it is.
    pub rect: Rect,
}

/// Shift: off, for one letter, or held until a third tap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Shift {
    #[default]
    Off,
    Once,
    Lock,
}

/// The keyboard's state between frames.
#[derive(Clone, Debug, Default)]
struct State {
    /// The field that the keyboard types into, while it shows.
    target: Option<Id>,
    shift: Shift,
    /// True: the digits and signs; false: the letters.
    symbols: bool,
    /// The events of the keys tapped in the last frame, for the field.
    queued: Vec<Event>,
    /// The panel, while it shows.
    panel: Option<Rect>,
    /// True when the last press came from a touch.
    touch: bool,
    /// The time and place of the last press.
    pressed: Option<(f64, Pos2)>,
    /// The focus at the end of the last frame.
    focused: Option<Id>,
}

/// The egui memory key of the keyboard's state.
fn state_key() -> Id {
    Id::new("on-screen-keyboard")
}

/// The egui memory key of this frame's focused text field ([`Field`]).
fn field_key() -> Id {
    Id::new("on-screen-keyboard-field")
}

/// Notes `field`, the text field that has the focus in this frame.
pub fn note_field(ctx: &egui::Context, field: Field) {
    ctx.data_mut(|data| data.insert_temp(field_key(), field));
}

/// The top of the panel while it shows: popovers end above it
/// ([`super::widgets::popover`]).
pub fn top(ctx: &egui::Context) -> Option<f32> {
    ctx.data(|data| data.get_temp::<State>(state_key()))
        .and_then(|state| state.target.and(state.panel))
        .map(|panel| panel.top())
}

/// True while the keyboard shows.
pub fn shows(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<State>(state_key()))
        .is_some_and(|state| state.target.is_some())
}

/// The start of a frame, before any widget: notes whether a press came
/// from a touch, hides the keyboard on a hardware key, and gives the
/// field the events of the keys tapped in the last frame. With the
/// keyboard off (`enabled` false), it only keeps it hidden.
pub fn begin(ctx: &egui::Context, enabled: bool) {
    let mut state: State = ctx
        .data(|data| data.get_temp(state_key()))
        .unwrap_or_default();
    let now = ctx.input(|input| input.time);
    let (hardware, touch, press) = ctx.input(|input| {
        let mut hardware = false;
        let mut touch = None;
        let mut press = None;
        for event in &input.raw.events {
            match event {
                Event::Key { pressed: true, .. }
                | Event::Text(_)
                | Event::Paste(_)
                | Event::Copy
                | Event::Cut => hardware = true,
                Event::Touch {
                    phase: egui::TouchPhase::Start,
                    pos,
                    ..
                } => touch = Some(*pos),
                Event::PointerButton {
                    pressed: true, pos, ..
                } => press = Some(*pos),
                _ => {}
            }
        }
        (hardware, touch, press)
    });
    if let Some(pos) = touch {
        state.touch = true;
        state.pressed = Some((now, pos));
    } else if let Some(pos) = press {
        state.touch = false;
        state.pressed = Some((now, pos));
    }
    if !enabled || hardware {
        state.target = None;
        state.queued.clear();
    }
    let queued = std::mem::take(&mut state.queued);
    let mut on_panel = false;
    if state.target.is_some() {
        ctx.input_mut(|input| input.events.extend(queued));
        // A press or a release on the panel does not take the focus from
        // the field.
        on_panel = ctx.input(|input| {
            input.raw.events.iter().any(|event| match event {
                Event::PointerButton { pos, .. } => {
                    state.panel.is_some_and(|rect| rect.contains(*pos))
                }
                _ => false,
            })
        });
    }
    ctx.options_mut(|options| {
        options.input_options.surrender_focus_on = if on_panel {
            egui::SurrenderFocusOn::Never
        } else {
            egui::SurrenderFocusOn::default()
        };
    });
    ctx.data_mut(|data| data.insert_temp(state_key(), state));
}

/// The end of a frame, after every widget: shows the keyboard for a text
/// field that took the focus by a touch, hides it when its field lost the
/// focus, and draws it.
pub fn end(ctx: &egui::Context, enabled: bool) {
    let mut state: State = ctx
        .data(|data| data.get_temp(state_key()))
        .unwrap_or_default();
    let field: Option<Field> = ctx.data_mut(|data| {
        let field = data.get_temp(field_key());
        data.remove::<Field>(field_key());
        field
    });
    let focused = ctx.memory(egui::Memory::focused);
    let field = field.filter(|field| Some(field.id) == focused);
    let now = ctx.input(|input| input.time);
    if state.target.is_some() && state.target != focused {
        state.target = None;
    }
    if enabled
        && state.target.is_none()
        && state.touch
        && let Some(field) = &field
        && let Some((at, pos)) = state.pressed
        && now - at <= TOUCH_WINDOW
        && (state.focused != Some(field.id) || (at >= now && field.rect.contains(pos)))
    {
        state.target = Some(field.id);
        state.shift = Shift::Off;
        state.symbols = false;
    }
    state.focused = focused;
    if let (Some(_), Some(field)) = (state.target, &field) {
        let (panel, tapped) = panel(ctx, &mut state, field);
        state.panel = Some(panel);
        match tapped {
            Some(Tap::Done) => state.target = None,
            Some(Tap::Events(events)) => state.queued = events,
            None => {}
        }
    } else {
        state.target = None;
        state.panel = None;
    }
    ctx.data_mut(|data| data.insert_temp(state_key(), state));
}

/// What a tap on the keyboard did.
enum Tap {
    /// Done: the keyboard hides; the field keeps the focus.
    Done,
    /// Events for the field in the next frame.
    Events(Vec<Event>),
}

/// A key's action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Text(&'static str),
    Key(Key),
    Shift,
    Layer,
    Done,
}

/// The rows of letters: the keys and the wide key at the end of the row.
const LETTERS: [&[&str]; 3] = [
    &["q", "w", "e", "r", "t", "y", "u", "i", "o", "p"],
    &["a", "s", "d", "f", "g", "h", "j", "k", "l"],
    &["z", "x", "c", "v", "b", "n", "m", "-", "."],
];

/// The rows of digits and signs: what names and addresses need.
const SYMBOLS: [&[&str]; 3] = [
    &["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
    &["@", "#", "%", "&", "(", ")", "-", "_", "/"],
    &[".", ",", ":", ";", "'", "\"", "+", "=", "!", "?"],
];

/// Draws the panel for `field` at the foot of the window. Returns the
/// panel and what a tap did.
fn panel(ctx: &egui::Context, state: &mut State, field: &Field) -> (Rect, Option<Tap>) {
    let window = ctx.content_rect();
    let rect = Rect::from_min_max(
        Pos2::new(
            window.left() + space::S12,
            window.bottom() - space::S12 - HEIGHT,
        ),
        Pos2::new(window.right() - space::S12, window.bottom() - space::S12),
    );
    let mut tap = None;
    egui::Area::new(state_key())
        .order(egui::Order::Tooltip)
        .fixed_pos(rect.min)
        .fade_in(false)
        .show(ctx, |ui| {
            let painter = ui.painter();
            painter.rect_filled(rect, radius::CARD, Token::Surface.color());
            painter.rect_stroke(
                rect,
                radius::CARD,
                Token::Hairline.hairline(),
                egui::StrokeKind::Inside,
            );
            // The panel takes every press on it, so nothing under it acts.
            ui.allocate_rect(rect, egui::Sense::click());
            let inner = rect.shrink(space::S12);
            top_row(
                ui,
                Rect::from_min_size(inner.min, Vec2::new(inner.width(), ROW)),
                field,
            );
            let keys_top = inner.top() + ROW + GAP;
            let rows = rows(state);
            for (index, row) in (0u8..).zip(&rows) {
                let y = keys_top + f32::from(index) * (KEY + GAP);
                #[allow(clippy::cast_precision_loss, reason = "a dozen keys")]
                let gaps = GAP * row.len().saturating_sub(1) as f32;
                let width: f32 = row.iter().map(|key| key.1).sum::<f32>() + gaps;
                let mut x = inner.center().x - width / 2.0;
                for (face, width, look, action) in row {
                    let place = Rect::from_min_size(Pos2::new(x, y), Vec2::new(*width, KEY));
                    x += width + GAP;
                    let Some(action) = action else {
                        continue;
                    };
                    let id = state_key().with(("key", index, place.left().to_bits()));
                    let face = match face {
                        Face::Text(words) => KeyFace::Text(words),
                        Face::Backspace => KeyFace::Backspace,
                    };
                    if key(ui, place, id, face, *look, (true, "")).clicked()
                        && let Some(done) = act(state, *action)
                    {
                        tap = Some(done);
                    }
                }
            }
        });
    (rect, tap)
}

/// What a key of the panel shows.
#[derive(Clone, Debug)]
enum Face {
    Text(String),
    Backspace,
}

/// One key of a row: its face, width, look and action (`None`: a gap).
type RowKey = (Face, f32, KeyLook, Option<Action>);

/// The four rows of keys for the layer and Shift of `state`.
fn rows(state: &State) -> Vec<Vec<RowKey>> {
    let upper = state.shift != Shift::Off && !state.symbols;
    let glyphs = |row: &[&'static str]| -> Vec<RowKey> {
        row.iter()
            .map(|glyph| {
                let face = if upper {
                    glyph.to_uppercase()
                } else {
                    (*glyph).to_owned()
                };
                (
                    Face::Text(face),
                    LETTER,
                    KeyLook::Glyph,
                    Some(Action::Text(glyph)),
                )
            })
            .collect()
    };
    let table = if state.symbols { SYMBOLS } else { LETTERS };
    let words = |words: &str| Face::Text(words.to_owned());
    let mut first = glyphs(table[0]);
    first.push((
        Face::Backspace,
        WIDE,
        KeyLook::Function,
        Some(Action::Key(Key::Backspace)),
    ));
    let mut second = glyphs(table[1]);
    second.push((
        words("Enter"),
        WIDE,
        KeyLook::Function,
        Some(Action::Key(Key::Enter)),
    ));
    let mut third = glyphs(table[2]);
    if state.symbols {
        // No Shift for signs: the row keeps its width.
        third.push((words(""), WIDE - LETTER - GAP, KeyLook::Function, None));
    } else {
        let (shift, look) = match state.shift {
            Shift::Off => ("Shift", KeyLook::Function),
            Shift::Once => ("Shift", KeyLook::Lit),
            Shift::Lock => ("Caps lock", KeyLook::Lit),
        };
        third.push((words(shift), WIDE, look, Some(Action::Shift)));
    }
    let layer = if state.symbols { "ABC" } else { "123" };
    let fourth = vec![
        (words(layer), WIDE, KeyLook::Function, Some(Action::Layer)),
        (
            words("Space"),
            SPACE,
            KeyLook::Function,
            Some(Action::Text(" ")),
        ),
        (
            words("‹"),
            LETTER,
            KeyLook::Glyph,
            Some(Action::Key(Key::ArrowLeft)),
        ),
        (
            words("›"),
            LETTER,
            KeyLook::Glyph,
            Some(Action::Key(Key::ArrowRight)),
        ),
        (words("Done"), WIDE, KeyLook::Primary, Some(Action::Done)),
    ];
    vec![first, second, third, fourth]
}

/// Does `action`: changes Shift or the layer, or gives the events of the
/// key. A letter with Shift once turns Shift off.
fn act(state: &mut State, action: Action) -> Option<Tap> {
    let event = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    match action {
        Action::Text(text) => {
            let text = if state.shift != Shift::Off && !state.symbols {
                text.to_uppercase()
            } else {
                text.to_owned()
            };
            if state.shift == Shift::Once && !state.symbols {
                state.shift = Shift::Off;
            }
            Some(Tap::Events(vec![Event::Text(text)]))
        }
        Action::Key(key) => Some(Tap::Events(vec![event(key)])),
        Action::Shift => {
            state.shift = match state.shift {
                Shift::Off => Shift::Once,
                Shift::Once => Shift::Lock,
                Shift::Lock => Shift::Off,
            };
            None
        }
        Action::Layer => {
            state.symbols = !state.symbols;
            None
        }
        Action::Done => Some(Tap::Done),
    }
}

/// The top row: the field's label, its text with the caret in a box with
/// the accent ring, and a line that says how the keyboard hides.
fn top_row(ui: &Ui, rect: Rect, field: &Field) {
    let label = paint_text(
        ui,
        rect.left_center(),
        Align2::LEFT_CENTER,
        &field.label,
        Role::Label,
        Token::Dim,
        200.0,
    );
    let boxed = Rect::from_min_size(
        Pos2::new(label.right() + space::S8, rect.top()),
        Vec2::new(520.0, ROW),
    );
    let painter = ui.painter();
    painter.rect_filled(boxed, radius::CONTROL, Token::Base.color());
    painter.rect_stroke(
        boxed,
        radius::CONTROL,
        Stroke::new(HAIRLINE * 2.0, Token::Accent.color()),
        egui::StrokeKind::Inside,
    );
    let inner = boxed.shrink2(Vec2::new(space::S12, 0.0));
    // The end of the text shows when it is longer than the box.
    let before: String = field.text.chars().take(field.caret).collect();
    let caret_x = galley(ui, &before, Role::Body, Token::Text, f32::INFINITY)
        .size()
        .x;
    let shift = (caret_x - inner.width() + space::S4).max(0.0);
    let text = galley(ui, &field.text, Role::Body, Token::Text, f32::INFINITY);
    let clip = ui.painter().with_clip_rect(inner);
    let origin = Pos2::new(inner.left() - shift, inner.center().y - text.size().y / 2.0);
    clip.galley(origin, text, Token::Text.color());
    let x = origin.x + caret_x;
    clip.line_segment(
        [
            Pos2::new(x, inner.center().y - 11.0),
            Pos2::new(x, inner.center().y + 11.0),
        ],
        Stroke::new(2.0, Token::Accent.color()),
    );
    paint_text(
        ui,
        rect.right_center(),
        Align2::RIGHT_CENTER,
        "A hardware key hides this keyboard.",
        Role::Label,
        Token::Dim,
        rect.right() - boxed.right() - space::S12,
    );
}
