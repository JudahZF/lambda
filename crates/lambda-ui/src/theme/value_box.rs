//! The value box: the one value control of the effect editors, and the
//! band colours that tie an editor's blocks to its graph.
//!
//! A value box is one row: the name at its left, the reading at its right
//! in mono, and a thin level bar along its foot in the colour of its band
//! (from the low end, or from 0 on a scale that crosses 0). Where columns
//! are narrow it is two lines ([`stacked_height`]): the name over the
//! reading. It acts as
//! Lambda's faders and rotary controls do:
//!
//! - A vertical drag moves it relative to where it is ([`TRAVEL`] points
//!   for the whole range); a press alone does not move it. Shift, or the
//!   pointer far to the side, moves it finely.
//! - The wheel over it moves it; Shift moves it finely. Wheel travel is
//!   kept while the engine's answer is on its way, so no notch is lost.
//! - A double click resets it, as on every control of an effect editor
//!   (a knob, a node); so does Ctrl-click (Cmd-click).
//! - A click with no drag, or Enter while it has the focus, types a value:
//!   a small field opens under the box with Reset at its right.
//! - Tab gives it the focus; then the arrow keys step it.
//! - Its accessible name is the parameter's whole name, and its value the
//!   number and the reading.
//!
//! In touch mode it is [`TOUCH`] high, takes the drag of a finger, and a
//! tap brings it to the touch-and-slide fader beside the view's meters
//! ([`super::rotary::slide`]), which types a value and moves finely.

use egui::{Align2, Color32, Id, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2};

use super::knob::key_step;
use super::rotary::{Turned, held, keep_pending, wheel_notches};
use super::widgets::{
    drag_position, drag_speed, focus_outline, galley, keep_drag, open_on_enter, open_typing,
    paint_text, typed_reading, typed_reset, typing_open,
};
use super::{Density, Role, TOUCH, Token, radius, space};
use crate::scale::Scale;

/// Points of vertical drag that move a value box over its whole range.
pub const TRAVEL: f32 = 200.0;
/// The notches of the wheel that move a value box over its whole range.
const NOTCHES: f32 = 50.0;
/// The time after a click in which a second click makes a double click,
/// in seconds: a click types a value only when no second click follows.
const DOUBLE: f64 = 0.3;
/// The least width of the typed entry under a box.
const ENTRY: f32 = 168.0;
/// The step of an arrow key, as a part of the range; Shift: a tenth.
const KEY_STEP: f32 = 0.01;
/// The height of the level bar along the foot of the box.
const BAR: f32 = 2.0;
/// The space between the name and the reading.
const GAP: f32 = space::S4;

/// The colours of the bands of an editor, in band order: the fill under a
/// band's part of the curve, its node, its block and the bar of its
/// values. Every colour reads as text on the dark surfaces (WCAG AA).
pub const BANDS: [Color32; 8] = [
    Color32::from_rgb(0xE8, 0x79, 0xF9),
    Color32::from_rgb(0x2D, 0xD4, 0xBF),
    Color32::from_rgb(0x81, 0x8C, 0xF8),
    Color32::from_rgb(0xFB, 0x92, 0x3C),
    Color32::from_rgb(0xFA, 0xCC, 0x15),
    Color32::from_rgb(0x38, 0xBD, 0xF8),
    Color32::from_rgb(0xFB, 0x71, 0x85),
    Color32::from_rgb(0xA3, 0xE6, 0x35),
];

/// The colour of a filter that cuts (a high-pass or low-pass block).
pub const FILTER: Color32 = Color32::from_rgb(0x4A, 0xDE, 0x80);

/// The colour of band `band` (from 0).
pub fn band(band: usize) -> Color32 {
    BANDS[band % BANDS.len()]
}

/// One value box's facts.
#[derive(Clone, Copy, Debug)]
pub struct ValueBox<'a> {
    /// Where the box keeps its drag and its typed value.
    pub id: Id,
    /// The name at its left.
    pub name: &'a str,
    /// The name for screen readers and the hover, when it is longer.
    pub full: &'a str,
    /// The value to show.
    pub value: f32,
    /// The mapping of the travel to values, and the reading.
    pub scale: Scale,
    /// The value of a reset.
    pub reset: f32,
    /// False: faint, and it takes no input.
    pub enabled: bool,
    /// False: the value does nothing now (its switch is off, such as a key
    /// filter's frequency while the filter is out): dim, still editable.
    pub active: bool,
    /// The colour of the level bar: its band's, or the accent.
    pub colour: Color32,
}

/// The height of a value box at the frame's density.
pub fn height(ctx: &egui::Context) -> f32 {
    match Density::of(ctx) {
        Density::Mouse => 24.0,
        Density::Touch => TOUCH,
    }
}

/// The height of a two-line value box (the name over the reading).
pub fn stacked_height(ctx: &egui::Context) -> f32 {
    match Density::of(ctx) {
        Density::Mouse => 34.0,
        Density::Touch => TOUCH,
    }
}

/// True for a value box `rect` that has two lines.
fn stacked(ctx: &egui::Context, rect: Rect) -> bool {
    rect.height() >= stacked_height(ctx) - 0.5
}

/// The space at each side of the words of a value box `rect`: less in a
/// two-line box, which is narrow ([`stacked_width`]).
fn side(ctx: &egui::Context, rect: Rect) -> f32 {
    if stacked(ctx, rect) {
        space::S4
    } else {
        space::S6
    }
}

/// The least width of a two-line value box named `name` on `scale`: the
/// wider of the name and the widest reading.
pub fn stacked_width(ui: &Ui, name: &str, scale: &Scale, reset: f32) -> f32 {
    let words = |text: &str, role: Role| galley(ui, text, role, Token::Dim, f32::INFINITY).size().x;
    let reading = [scale.min, scale.max, reset]
        .map(|value| words(&scale.label(value), Role::Mono))
        .into_iter()
        .fold(0.0, f32::max);
    reading.max(words(name, Role::Label)) + space::S4 * 2.0
}

/// The least width of a value box named `name` on `scale`: the name and
/// the widest reading of the scale's ends and `reset`, so the box keeps
/// its width while it moves.
pub fn width(ui: &Ui, name: &str, scale: &Scale, reset: f32) -> f32 {
    let words = |text: &str, role: Role| galley(ui, text, role, Token::Dim, f32::INFINITY).size().x;
    let reading = [scale.min, scale.max, reset]
        .map(|value| words(&scale.label(value), Role::Mono))
        .into_iter()
        .fold(0.0, f32::max);
    let name = if name.is_empty() {
        0.0
    } else {
        words(name, Role::Label) + GAP
    };
    name + reading + space::S6 * 2.0
}

/// A value box in `rect`. Returns the new value while the operator moves
/// it, and whether a pointer took it.
pub fn value_box(ui: &mut Ui, rect: Rect, value: &ValueBox<'_>) -> Turned {
    let density = Density::of(ui.ctx());
    let scale = value.scale;
    let typing = value.id.with("typed");
    let open = typing_open(ui.ctx(), typing);
    let sense = if value.enabled && !open {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let response = ui.interact(density.hit(rect), value.id, sense);
    let held = held(ui, value.id);
    let base = scale.position(held.unwrap_or(value.value));
    let position = drag_position(ui, &response, value.id, base);
    let shown = scale.value(position);
    let reset = scale.position(value.reset);
    let turned = if value.enabled && !open {
        turn(ui, &response, rect, position, reset)
    } else {
        None
    };
    let target = turned.map(|(place, _)| place);
    if density == Density::Mouse && value.enabled {
        open_on_enter(ui, &response, typing);
        click_to_type(ui, &response, typing);
    }
    let now = target.unwrap_or(position);
    paint(ui, rect, value, now, (&response, open));
    focus_outline(ui, &response, rect);
    let token = if value.enabled && value.active {
        Token::Text
    } else {
        Token::Dim
    };
    let reading = scale.label(scale.value(now));
    let inner = rect.shrink2(Vec2::new(side(ui.ctx(), rect), 0.0));
    let y = if stacked(ui.ctx(), rect) {
        rect.bottom() - BAR - space::S4 - 7.0
    } else {
        rect.center().y - BAR / 2.0
    };
    paint_text(
        ui,
        Pos2::new(inner.right(), y),
        Align2::RIGHT_CENTER,
        &reading,
        Role::Mono,
        token,
        inner.width(),
    );
    let typed = if typing_open(ui.ctx(), typing) {
        typing_card(ui, rect, (typing, value.enabled), &scale, (shown, false))
    } else {
        None
    }
    .map(|entry| match entry {
        Entry::Typed(typed) => typed,
        Entry::Reset => value.reset,
    });
    let response = if value.full == value.name && value.active {
        response
    } else if value.active {
        response.on_hover_text(value.full)
    } else {
        response.on_hover_text(format!(
            "{}: off now; it acts when its switch is on",
            value.full
        ))
    };
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::slider(value.enabled, f64::from(shown), value.full);
        info.current_text_value = Some(scale.label(shown));
        info
    });
    keep_drag(ui, &response, value.id, target);
    let touched = response.drag_started() || response.clicked();
    let moved = target
        .map(|position| scale.value(position))
        .or(typed)
        .filter(|new| new.total_cmp(&shown).is_ne());
    // What this box sends replaces what it kept, whatever way it came.
    if let Some(new) = moved {
        keep_pending(ui, value.id, new);
    }
    Turned {
        value: moved,
        touched,
    }
}

/// Opens the typed value `typing` after a click with no drag on
/// `response`, once the time for a second click has passed with none: a
/// double click resets instead.
fn click_to_type(ui: &Ui, response: &Response, typing: Id) {
    let key = typing.with("click");
    let now = ui.input(|input| input.time);
    let command = ui.input(|input| input.modifiers.command);
    if response.double_clicked() {
        // The release of the second click must not start a new wait.
        ui.data_mut(|data| data.insert_temp(key, (f64::INFINITY, now + DOUBLE)));
        return;
    }
    let kept = ui.data(|data| data.get_temp::<(f64, f64)>(key));
    if response.clicked() && !command && kept.is_none_or(|(_, quiet)| now >= quiet) {
        ui.data_mut(|data| data.insert_temp(key, (now, 0.0)));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(DOUBLE));
        return;
    }
    // A press elsewhere before the wait ends (a drag of another control)
    // cancels it: the card opens only after a lone click.
    let elsewhere = ui.input(|input| input.pointer.any_pressed()) && !response.contains_pointer();
    if let Some((at, quiet)) = kept {
        if at.is_finite() && elsewhere {
            ui.data_mut(|data| data.remove::<(f64, f64)>(key));
        } else if at.is_finite() && now - at >= DOUBLE {
            ui.data_mut(|data| data.remove::<(f64, f64)>(key));
            open_typing(ui.ctx(), typing);
        } else if at.is_infinite() && now >= quiet {
            ui.data_mut(|data| data.remove::<(f64, f64)>(key));
        } else if at.is_finite() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(DOUBLE));
        }
    }
}

/// The width of the reading of `value` at `position`, in mono.
fn scale_reading_width(ui: &Ui, value: &ValueBox<'_>, position: f32) -> f32 {
    let reading = value.scale.label(value.scale.value(position));
    galley(ui, &reading, Role::Mono, Token::Text, f32::INFINITY)
        .size()
        .x
}

/// What the typing card gave in a frame.
pub enum Entry {
    /// A typed value, in the scale's range.
    Typed(f32),
    /// Reset.
    Reset,
}

/// The typing card of a control in `rect` while its typed value `typing` is
/// open: a field and Reset in a small card under the control (over it,
/// with `above`, where the card would cover the controls under it), at
/// least [`ENTRY`] wide, so a narrow control still has room to type. Every
/// effect control types in it, a value box and a face's knob alike.
pub fn typing_card(
    ui: &Ui,
    rect: Rect,
    (typing, enabled): (Id, bool),
    scale: &Scale,
    (shown, above): (f32, bool),
) -> Option<Entry> {
    let density = Density::of(ui.ctx());
    let height = density.row();
    let reset_width = galley(ui, "Reset", Role::Body, Token::Text, f32::INFINITY)
        .size()
        .x
        + space::S8 * 2.0;
    let width = rect.width().max(ENTRY);
    let mut result = None;
    let (pivot, at) = if above {
        (
            Align2::LEFT_BOTTOM,
            rect.left_top() - Vec2::new(0.0, space::S2),
        )
    } else {
        (
            Align2::LEFT_TOP,
            rect.left_bottom() + Vec2::new(0.0, space::S2),
        )
    };
    egui::Area::new(typing.with("entry"))
        .order(egui::Order::Foreground)
        .pivot(pivot)
        .fixed_pos(at)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style())
                .inner_margin(space::S4)
                .show(ui, |ui| {
                    let (row, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
                    let reset_rect = Rect::from_min_max(
                        egui::pos2(row.right() - reset_width, row.top()),
                        row.max,
                    );
                    if typed_reset(ui, typing, reset_rect, enabled) {
                        result = Some(Entry::Reset);
                    }
                    let field = Rect::from_min_max(
                        row.min,
                        egui::pos2(reset_rect.left() - space::S4, row.bottom()),
                    );
                    if let Some(typed) =
                        typed_reading(ui, typing, field, enabled, scale, shown, Token::Text)
                    {
                        result = Some(Entry::Typed(typed));
                    }
                });
        });
    result
}

/// The position that this frame's input gives a value box in `rect` at
/// `position`, and whether a notch or a key gave it (a place to keep while
/// the engine answers): a reset, a drag, the wheel or an arrow key.
fn turn(
    ui: &Ui,
    response: &Response,
    rect: Rect,
    position: f32,
    reset: f32,
) -> Option<(f32, bool)> {
    let (command, shift) = ui.input(|input| (input.modifiers.command, input.modifiers.shift));
    if response.double_clicked() || (command && response.clicked()) {
        return Some((reset, false));
    }
    if response.dragged() {
        let away = response.interact_pointer_pos().map_or(0.0, |pos| {
            (pos.x - rect.center().x).abs() - rect.width() / 2.0
        });
        let delta = -response.drag_delta().y / TRAVEL * drag_speed(away, shift);
        return Some(((position + delta).clamp(0.0, 1.0), false));
    }
    let fine = if shift { 0.1 } else { 1.0 };
    let notches = wheel_notches(ui, response.hovered());
    if notches != 0.0 {
        return Some(((position + notches / NOTCHES * fine).clamp(0.0, 1.0), true));
    }
    key_step(ui, response).map(|step| ((position + step * KEY_STEP * fine).clamp(0.0, 1.0), true))
}

/// The box, its name and its level bar at `position`.
fn paint(
    ui: &Ui,
    rect: Rect,
    value: &ValueBox<'_>,
    position: f32,
    (response, open): (&Response, bool),
) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let active = open || value.enabled && (response.hovered() || response.dragged());
    let fill = if active {
        Token::HoverFill
    } else {
        Token::Base
    };
    painter.rect_filled(rect, radius::SMALL, fill.color());
    let border = if active {
        value.colour
    } else {
        Token::Hairline.color()
    };
    painter.rect_stroke(
        rect,
        radius::SMALL,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    if !value.name.is_empty() {
        let (y, room) = if stacked(ui.ctx(), rect) {
            (rect.top() + space::S4 + 6.0, rect.width() - space::S4 * 2.0)
        } else {
            // The name takes what the reading leaves, so it is cut only
            // where the two do not fit side by side.
            let reading = scale_reading_width(ui, value, position);
            let inner = rect.width() - 2.0 * side(ui.ctx(), rect);
            (
                rect.center().y - BAR / 2.0,
                (inner - reading - space::S6).max(inner * 0.3),
            )
        };
        paint_text(
            ui,
            Pos2::new(rect.left() + side(ui.ctx(), rect), y),
            Align2::LEFT_CENTER,
            value.name,
            Role::Label,
            Token::Dim,
            room,
        );
    }
    let scale = value.scale;
    let track = Rect::from_min_max(
        Pos2::new(rect.left() + space::S4, rect.bottom() - BAR - space::S2),
        Pos2::new(rect.right() - space::S4, rect.bottom() - space::S2),
    );
    painter.rect_filled(track, 0.0, Token::SegmentOff.color());
    let origin = if scale.min < 0.0 && scale.max > 0.0 {
        scale.position(0.0)
    } else {
        0.0
    };
    let (low, high) = if position < origin {
        (position, origin)
    } else {
        (origin, position)
    };
    let x = |place: f32| track.left() + track.width() * place.clamp(0.0, 1.0);
    let lit = match (value.enabled, value.active) {
        (true, true) => value.colour,
        (true, false) => value.colour.gamma_multiply(0.35),
        (false, _) => Token::Faint.color(),
    };
    painter.rect_filled(
        Rect::from_min_max(
            Pos2::new(x(low), track.top()),
            Pos2::new(x(high).max(x(low) + 1.0), track.bottom()),
        ),
        0.0,
        lit,
    );
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "a reset and a typed value are exact")]
mod tests {
    use egui::{Event, Id, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

    use super::{BANDS, FILTER, ValueBox, value_box};
    use crate::scale::{Curve, Format, Scale};

    const SCALE: Scale = Scale {
        min: -10.0,
        max: 10.0,
        curve: Curve::Linear,
        format: Format::Db,
    };
    const BOX: Rect = Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(130.0, 34.0));

    /// A value box from -10 to +10 dB, reset at 0, and the value that its
    /// moves left.
    struct Rig {
        ctx: egui::Context,
        time: f64,
        value: f32,
        modifiers: Modifiers,
    }

    impl Rig {
        fn new() -> Self {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            Self {
                ctx,
                time: 0.0,
                value: 0.0,
                modifiers: Modifiers::NONE,
            }
        }

        fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.time += 1.0 / 60.0;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
                time: Some(self.time),
                modifiers: self.modifiers,
                events,
                ..RawInput::default()
            };
            let mut value = self.value;
            let output = self.ctx.run_ui(input, |ui| {
                // As the view does: the show's value, or the value that the
                // box sent while the engine's answer is on its way.
                let held =
                    crate::theme::rotary::pending(ui, Id::new("box"), value).unwrap_or(value);
                let shown = ValueBox {
                    id: Id::new("box"),
                    name: "Gain",
                    full: "Band 2 gain",
                    value: held,
                    scale: SCALE,
                    reset: 0.0,
                    enabled: true,
                    active: true,
                    colour: BANDS[1],
                };
                if let Some(new) = value_box(ui, BOX, &shown).value {
                    value = new;
                }
            });
            self.value = value;
            output
        }

        fn press(&self, pressed: bool) -> Event {
            Event::PointerButton {
                pos: BOX.center(),
                button: PointerButton::Primary,
                pressed,
                modifiers: self.modifiers,
            }
        }

        fn click(&mut self) {
            self.frame(vec![Event::PointerMoved(BOX.center())]);
            self.frame(vec![self.press(true)]);
            self.frame(vec![self.press(false)]);
        }
    }

    /// A vertical drag moves the box relative to where it is: a quarter of
    /// the travel up raises it by a quarter of the range.
    #[test]
    fn a_drag_moves_it() {
        let mut rig = Rig::new();
        rig.frame(Vec::new());
        rig.frame(vec![Event::PointerMoved(BOX.center())]);
        rig.frame(vec![rig.press(true)]);
        for step in 1..=5u8 {
            let at = BOX.center() + Vec2::new(0.0, -10.0 * f32::from(step));
            rig.frame(vec![Event::PointerMoved(at)]);
        }
        rig.frame(vec![rig.press(false)]);
        assert!((rig.value - 5.0).abs() < 0.2, "a quarter up: {}", rig.value);
    }

    /// The one click rule of the effect controls: a click with no drag
    /// types a value (once no second click follows), and Enter sets it; a
    /// double click resets it; so does a Ctrl-click (Cmd-click).
    #[test]
    fn a_click_types_and_a_double_click_resets() {
        let mut rig = Rig::new();
        rig.frame(Vec::new());
        rig.click();
        assert_eq!(rig.value, 0.0, "a click alone moves nothing");
        // The field opens when the time for a second click has passed.
        rig.time += 0.4;
        rig.frame(Vec::new());
        rig.frame(Vec::new());
        rig.frame(vec![Event::Text("-6.5".into())]);
        rig.frame(vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        rig.frame(Vec::new());
        assert_eq!(rig.value, -6.5, "the typed value");
        rig.time += 1.0;
        rig.click();
        rig.click();
        assert_eq!(rig.value, 0.0, "a double click resets it");
        rig.time += 1.0;
        rig.frame(Vec::new());
        assert!(
            !crate::theme::widgets::typing_open(&rig.ctx, egui::Id::new("box").with("typed")),
            "a double click opens no field"
        );
        rig.value = 4.0;
        rig.modifiers = Modifiers::COMMAND;
        rig.click();
        assert_eq!(rig.value, 0.0, "a command click resets it");
    }

    /// One wheel notch moves the box by a notch's travel, and the next
    /// notch adds to it while the engine's answer is on its way: no travel
    /// is lost.
    #[test]
    fn the_wheel_keeps_its_travel() {
        let mut rig = Rig::new();
        rig.frame(vec![Event::PointerMoved(BOX.center())]);
        let notch = || Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        // The engine does not answer: the box keeps its own place.
        let start = rig.value;
        let mut sent = Vec::new();
        for _ in 0..3 {
            rig.value = start;
            rig.frame(vec![notch()]);
            sent.push(rig.value);
        }
        let step = 20.0 / 50.0;
        assert!((sent[0] - start - step).abs() < 1e-3, "one notch: {sent:?}");
        assert!(
            (sent[2] - start - 3.0 * step).abs() < 1e-3,
            "three notches add up: {sent:?}"
        );
    }

    /// Its accessible name is the parameter's whole name, and its value
    /// both the number and the reading.
    #[test]
    fn it_has_an_accessible_name_and_value() {
        let mut rig = Rig::new();
        rig.value = -3.0;
        let output = rig.frame(Vec::new());
        let update = output
            .platform_output
            .accesskit_update
            .expect("an AccessKit update");
        let node = (update.nodes.iter())
            .map(|(_, node)| node)
            .find(|node| node.label() == Some("Band 2 gain"))
            .expect("a node named after the parameter");
        assert_eq!(node.role(), egui::accesskit::Role::Slider);
        assert_eq!(node.numeric_value(), Some(-3.0));
        assert_eq!(node.value(), Some("-3.0 dB"));
    }

    /// Every band colour reads as text on the dark surfaces (WCAG AA), so a
    /// band's name in its colour is legible.
    #[test]
    fn band_colours_read_as_text() {
        let luminance = |colour: egui::Color32| {
            let channel = |value: u8| {
                let srgb = f64::from(value) / 255.0;
                if srgb <= 0.040_45 {
                    srgb / 12.92
                } else {
                    ((srgb + 0.055) / 1.055).powf(2.4)
                }
            };
            0.212_6 * channel(colour.r())
                + 0.715_2 * channel(colour.g())
                + 0.072_2 * channel(colour.b())
        };
        let surface = luminance(crate::theme::Token::Surface.color());
        for colour in BANDS.into_iter().chain([FILTER]) {
            let contrast = (luminance(colour) + 0.05) / (surface + 0.05);
            assert!(contrast >= 4.5, "{colour:?}: {contrast:.2}");
        }
    }
}
