//! The rotary control of the effect editors, and the touch-and-slide fader
//! that a touched rotary control gets on a touch screen.
//!
//! A rotary control is a small cell: the name over it, a knob with the
//! value as an arc (from the low end, or from 0 on a scale that crosses
//! 0), and the value under it. It acts as Lambda's faders and sliders do:
//!
//! - A vertical drag moves it relative to where it is ([`TRAVEL`] points
//!   for the whole range); a press alone does not move it. Shift, or the
//!   pointer far to the side of the cell, moves it finely
//!   ([`drag_speed`]).
//! - A double click, or Ctrl-click (Cmd-click on macOS), resets it.
//! - A click on the value types one; with the keyboard focus, Enter does.
//! - The wheel over it steps it; Shift steps finely.
//! - Tab gives it the keyboard focus; then the arrow keys step it, and the
//!   mixer's arrow keys do not act ([`holds_keys`]).
//! - Its accessible name is the parameter's name, and its value both the
//!   number and the reading.
//!
//! In touch mode the knob is at least [`TOUCH`] across, and the value under
//! it is a reading only: a touched control comes to the tall
//! touch-and-slide fader beside the view's meters ([`slide`]), which types
//! a value and moves finely.

use egui::{Align2, Id, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, WidgetInfo};

use super::widgets::{
    drag_position, drag_speed, focus_outline, galley, keep_drag, open_on_enter, paint_text,
    typed_reading, typed_reset, typing_open,
};
use super::{Density, LINE, Role, TOUCH, Token, radius, space};
use crate::scale::Scale;

/// Points of vertical drag that move a control over its whole range.
pub const TRAVEL: f32 = 200.0;
/// The step of an arrow key, as a part of the range; Shift: a tenth.
const KEY_STEP: f32 = 0.01;
/// Points of wheel travel that move a control over its whole range.
const WHEEL: f32 = 2_000.0;
/// The start of the arc, clockwise from 3 o'clock, and its sweep: from 7:30
/// to 4:30 over the top.
const START: f32 = 0.75 * std::f32::consts::PI;
const SWEEP: f32 = 1.5 * std::f32::consts::PI;
/// The space between the name, the knob and the value.
const GAP: f32 = 2.0;
/// The widest that a cell grows for its name.
const WIDEST: f32 = 96.0;
/// The width of the touch-and-slide fader.
pub const SLIDE: f32 = 72.0;

/// The size of a rotary control at `density`, `large` or not, and of its
/// knob. Touch mode has one size.
fn sizes(density: Density, large: bool) -> (Vec2, f32) {
    let (knob, width) = match (density, large) {
        (Density::Mouse, false) => (34.0, 60.0),
        (Density::Mouse, true) => (46.0, 76.0),
        (Density::Touch, _) => (TOUCH + 4.0, 56.0),
    };
    (Vec2::new(width, LINE + GAP + knob + GAP + LINE), knob)
}

/// The size of the cell of a rotary control named `name` on `scale`,
/// `large` or not: as wide as the name and the widest reading of the
/// scale's ends and `reset` (so it keeps its width while it moves), from
/// the narrowest cell to [`WIDEST`].
pub fn cell_size(ui: &Ui, name: &str, scale: &Scale, reset: f32, large: bool) -> Vec2 {
    let (size, _) = sizes(Density::of(ui.ctx()), large);
    let width = |text: &str, role: Role| galley(ui, text, role, Token::Dim, f32::INFINITY).size().x;
    let readings = [scale.min, scale.max, reset]
        .map(|value| width(&scale.label(value), Role::Mono))
        .into_iter()
        .fold(width(name, Role::Label), f32::max);
    Vec2::new((readings + space::S4).clamp(size.x, WIDEST), size.y)
}

/// One rotary control's facts.
#[derive(Clone, Copy, Debug)]
pub struct Knob<'a> {
    /// Where the control keeps its drag and its typed value.
    pub id: Id,
    /// The name over the knob.
    pub name: &'a str,
    /// The name for screen readers and the hover, when it is longer.
    pub full: &'a str,
    /// The value to show.
    pub value: f32,
    /// The mapping of the control's travel to values, and the reading.
    pub scale: Scale,
    /// The value of a reset.
    pub reset: f32,
    /// False: faint, and it takes no input.
    pub enabled: bool,
    /// The step larger size, where the view has the room (with a mouse).
    pub large: bool,
}

/// What a rotary control did in one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Turned {
    /// The new value while the operator moves it.
    pub value: Option<f32>,
    /// True on the frame that a pointer or a finger takes the control.
    pub touched: bool,
}

/// The egui memory key of the rotary control that has the keyboard.
fn keys_id() -> Id {
    Id::new("rotary-keys")
}

/// True while a rotary control has the keyboard focus: its arrow keys step
/// it, so the mixer's arrow keys do not act.
pub fn holds_keys(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<Id>(keys_id()))
        .is_some_and(|id| ctx.memory(|memory| memory.has_focus(id)))
}

/// A rotary control in a cell of [`cell_size`]. Returns the new value
/// while the operator moves it, and whether a pointer took it.
#[allow(
    clippy::too_many_lines,
    reason = "one control: its input, its look and its access"
)]
pub fn rotary(ui: &mut Ui, knob: &Knob<'_>) -> Turned {
    let density = Density::of(ui.ctx());
    let (_, diameter) = sizes(density, knob.large);
    let size = cell_size(ui, knob.name, &knob.scale, knob.reset, knob.large);
    let (cell, _) = ui.allocate_exact_size(size, Sense::hover());
    let name_row = Rect::from_min_size(cell.min, Vec2::new(cell.width(), LINE));
    let dial = Rect::from_center_size(
        Pos2::new(cell.center().x, name_row.bottom() + GAP + diameter / 2.0),
        Vec2::splat(diameter),
    );
    let value_row = Rect::from_min_max(Pos2::new(cell.left(), dial.bottom() + GAP), cell.max);
    let scale = knob.scale;
    let typing = knob.id.with("typed");
    let open = typing_open(ui.ctx(), typing);
    let sense = if knob.enabled && !open {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    // While the typed value is open, Reset covers the knob and takes the
    // click, as it covers a slider's track.
    let reset_typed = typed_reset(ui, typing, dial, knob.enabled);
    // The whole cell over the value takes the pointer: a finger needs it.
    let area = Rect::from_min_max(
        Pos2::new(cell.left(), name_row.top()),
        Pos2::new(cell.right(), dial.bottom()),
    );
    let response = ui.interact(area, knob.id, sense);
    let position = drag_position(ui, &response, knob.id, scale.position(knob.value));
    let shown = scale.value(position);
    let reset = scale.position(knob.reset);
    let target = if knob.enabled && !open {
        turn(ui, &response, cell, position, reset)
    } else {
        None
    }
    .or(reset_typed.then_some(reset));
    paint_text(
        ui,
        name_row.center(),
        Align2::CENTER_CENTER,
        knob.name,
        Role::Label,
        Token::Dim,
        cell.width(),
    );
    if !open {
        paint_dial(
            ui,
            dial,
            &scale,
            target.unwrap_or(position),
            knob.enabled,
            &response,
        );
    }
    focus_outline(ui, &response, dial);
    let reading = scale.label(target.map_or(shown, |target| scale.value(target)));
    let token = if knob.enabled {
        Token::Text
    } else {
        Token::Dim
    };
    // A touch reading is a reading only: the slide fader types a value.
    let typed = if density == Density::Mouse {
        open_on_enter(ui, &response, typing);
        let words = galley(ui, &reading, Role::Mono, token, f32::INFINITY)
            .size()
            .x;
        let field = if open {
            value_row
        } else {
            Rect::from_center_size(
                value_row.center(),
                Vec2::new((words + space::S4).min(cell.width()), LINE),
            )
        };
        typed_reading(ui, typing, field, knob.enabled, &scale, shown, token)
    } else {
        paint_text(
            ui,
            value_row.center(),
            Align2::CENTER_CENTER,
            &reading,
            Role::Mono,
            token,
            cell.width(),
        );
        None
    };
    let response = if knob.full == knob.name {
        response
    } else {
        response.on_hover_text(knob.full)
    };
    response.widget_info(|| {
        let mut info = WidgetInfo::slider(knob.enabled, f64::from(shown), knob.full);
        info.current_text_value = Some(scale.label(shown));
        info
    });
    keep_drag(ui, &response, knob.id, target);
    let touched = response.drag_started() || response.clicked();
    let value = target
        .map(|position| scale.value(position))
        .or(typed)
        .filter(|value| value.total_cmp(&shown).is_ne());
    Turned { value, touched }
}

/// The position that this frame's input gives a rotary control in `cell`
/// at `position`: a reset, a drag, the wheel or an arrow key.
fn turn(ui: &Ui, response: &Response, cell: Rect, position: f32, reset: f32) -> Option<f32> {
    let (command, shift) = ui.input(|input| (input.modifiers.command, input.modifiers.shift));
    if response.double_clicked() || (command && response.clicked()) {
        return Some(reset);
    }
    if response.dragged() {
        // The pointer to the side of the cell moves it finely.
        let away = response.interact_pointer_pos().map_or(0.0, |pos| {
            (pos.x - cell.center().x).abs() - cell.width() / 2.0
        });
        let delta = -response.drag_delta().y / TRAVEL * drag_speed(away, shift);
        return Some((position + delta).clamp(0.0, 1.0));
    }
    let fine = if shift { 0.1 } else { 1.0 };
    if response.hovered() {
        // Shift turns a vertical wheel into a horizontal one: take both.
        let wheel = ui.input(|input| input.smooth_scroll_delta);
        let travel = wheel.x + wheel.y;
        if travel != 0.0 {
            // The wheel moves the control; the page under it does not scroll.
            ui.ctx()
                .input_mut(|input| input.smooth_scroll_delta = Vec2::ZERO);
            return Some((position + travel / WHEEL * fine).clamp(0.0, 1.0));
        }
    }
    key_step(ui, response).map(|step| (position + step * KEY_STEP * fine).clamp(0.0, 1.0))
}

/// The direction that an arrow key gives while `response` has the keyboard
/// focus: Up or Right +1, Down or Left −1. The arrows then do not move the
/// focus, and [`holds_keys`] is true.
fn key_step(ui: &Ui, response: &Response) -> Option<f32> {
    use egui::{EventFilter, Key};
    if !response.has_focus() {
        return None;
    }
    let filter = EventFilter {
        horizontal_arrows: true,
        vertical_arrows: true,
        ..EventFilter::default()
    };
    ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
    ui.data_mut(|data| data.insert_temp(keys_id(), response.id));
    ui.input(|input| {
        let up = input.key_pressed(Key::ArrowUp) || input.key_pressed(Key::ArrowRight);
        let down = input.key_pressed(Key::ArrowDown) || input.key_pressed(Key::ArrowLeft);
        match (up, down) {
            (true, false) => Some(1.0),
            (false, true) => Some(-1.0),
            _ => None,
        }
    })
}

/// The point at `position` (0 to 1) of the arc around `center`.
fn at(center: Pos2, radius: f32, position: f32) -> Pos2 {
    let angle = START + SWEEP * position.clamp(0.0, 1.0);
    center + radius * Vec2::angled(angle)
}

/// The arc around `center` from `from` to `to` (positions 0 to 1).
fn arc(center: Pos2, radius: f32, from: f32, to: f32) -> Vec<Pos2> {
    let (low, high) = if from <= to { (from, to) } else { (to, from) };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a few dozen points"
    )]
    let steps = ((high - low) * 48.0).ceil().max(1.0) as usize;
    #[allow(clippy::cast_precision_loss, reason = "a few dozen points")]
    (0..=steps)
        .map(|step| {
            at(
                center,
                radius,
                low + (high - low) * step as f32 / steps as f32,
            )
        })
        .collect()
}

/// The knob in `dial` at `position`: the track arc, the value arc from the
/// low end (or from 0 on a scale across 0), the body and its pointer.
fn paint_dial(
    ui: &Ui,
    dial: Rect,
    scale: &Scale,
    position: f32,
    enabled: bool,
    response: &Response,
) {
    let painter = ui.painter();
    let center = dial.center();
    let outer = dial.width() / 2.0 - 1.5;
    let width = if dial.width() > 40.0 { 3.5 } else { 3.0 };
    painter.add(Shape::line(
        arc(center, outer, 0.0, 1.0),
        Stroke::new(width, Token::SegmentOff.color()),
    ));
    let origin = if scale.min < 0.0 && scale.max > 0.0 {
        scale.position(0.0)
    } else {
        0.0
    };
    let lit = if enabled { Token::Accent } else { Token::Faint };
    if (position - origin).abs() > 0.002 {
        painter.add(Shape::line(
            arc(center, outer, origin, position),
            Stroke::new(width, lit.color()),
        ));
    }
    let body = outer - width - 2.0;
    let fill = if enabled && (response.hovered() || response.dragged()) {
        Token::SegmentOff
    } else {
        Token::HoverFill
    };
    painter.circle_filled(center, body, fill.color());
    painter.circle_stroke(center, body, Token::Hairline.hairline());
    let needle = if enabled { Token::Text } else { Token::Faint };
    painter.line_segment(
        [
            at(center, body * 0.3, position),
            at(center, body * 0.9, position),
        ],
        Stroke::new(2.0, needle.color()),
    );
}

/// The touch-and-slide fader of a touched rotary control in `rect`, a
/// tall fader beside the meters: its name at the top, its reading at the
/// foot (a tap types a value, with Reset), and the track between. A drag
/// moves it relative to its value; Shift, or a finger far to the side of
/// the track, moves it at down to a tenth of the speed. With no control, a
/// hint. Returns the new value while it moves.
#[allow(
    clippy::too_many_lines,
    reason = "one control: its input, its look and its access"
)]
pub fn slide(ui: &mut Ui, rect: Rect, knob: Option<&Knob<'_>>) -> Option<f32> {
    let painter = ui.painter();
    painter.rect_filled(rect, radius::TILE, Token::Base.color());
    painter.rect_stroke(
        rect,
        radius::TILE,
        Token::Hairline.hairline(),
        egui::StrokeKind::Inside,
    );
    let inner = rect.shrink2(Vec2::new(space::S4, space::S6));
    let Some(knob) = knob else {
        let lines = ["Touch a", "control", "for fine", "control"];
        #[allow(clippy::cast_precision_loss, reason = "four lines")]
        let top = rect.center().y - LINE * lines.len() as f32 / 2.0;
        for (line, words) in (0u8..).zip(lines) {
            paint_text(
                ui,
                Pos2::new(rect.center().x, top + LINE * (f32::from(line) + 0.5)),
                Align2::CENTER_CENTER,
                words,
                Role::Label,
                Token::Dim,
                inner.width(),
            );
        }
        return None;
    };
    let scale = knob.scale;
    let id = knob.id.with("slide");
    let typing = id.with("typed");
    let open = typing_open(ui.ctx(), typing);
    let reading = Rect::from_min_max(Pos2::new(inner.left(), inner.bottom() - LINE), inner.max);
    let track = Rect::from_min_max(
        Pos2::new(inner.left(), inner.top() + LINE + space::S6),
        Pos2::new(inner.right(), reading.top() - space::S6),
    );
    let reset_typed = typed_reset(ui, typing, track, knob.enabled);
    let sense = if knob.enabled && !open {
        Sense::drag()
    } else {
        Sense::hover()
    };
    let response = ui.interact(track, id, sense);
    let position = drag_position(ui, &response, id, scale.position(knob.value));
    let shown = scale.value(position);
    let target = if response.dragged() && track.height() > 0.0 {
        let finger = response.interact_pointer_pos().unwrap_or(track.center());
        let away = (finger.x - track.center().x).abs() - track.width() / 2.0;
        let shift = ui.input(|input| input.modifiers.shift);
        let delta = -response.drag_delta().y / track.height() * drag_speed(away, shift);
        Some((position + delta).clamp(0.0, 1.0))
    } else {
        None
    }
    .or(reset_typed.then_some(scale.position(knob.reset)));
    paint_text(
        ui,
        Pos2::new(inner.center().x, inner.top() + LINE / 2.0),
        Align2::CENTER_CENTER,
        knob.name,
        Role::Label,
        Token::Dim,
        inner.width(),
    );
    let typed = typed_reading(
        ui,
        typing,
        reading,
        knob.enabled,
        &scale,
        shown,
        Token::Text,
    );
    if !open {
        let painter = ui.painter();
        let bar = Rect::from_center_size(track.center(), Vec2::new(8.0, track.height()));
        painter.rect_filled(bar, radius::SMALL, Token::SegmentOff.color());
        let now = target.unwrap_or(position);
        let y = bar.bottom() - bar.height() * now;
        let fill = Rect::from_min_max(Pos2::new(bar.left(), y), bar.max);
        let lit = if knob.enabled {
            Token::Accent
        } else {
            Token::Faint
        };
        painter.rect_filled(fill, radius::SMALL, lit.color());
        let thumb =
            Rect::from_center_size(Pos2::new(bar.center().x, y), Vec2::new(track.width(), 14.0));
        let token = if knob.enabled {
            Token::Text
        } else {
            Token::Faint
        };
        painter.rect_filled(thumb, radius::SMALL, token.color());
    }
    response.widget_info(|| {
        let mut info = WidgetInfo::slider(knob.enabled, f64::from(shown), knob.full);
        info.current_text_value = Some(scale.label(shown));
        info
    });
    keep_drag(ui, &response, id, target);
    target
        .map(|position| scale.value(position))
        .or(typed)
        .filter(|value| value.total_cmp(&shown).is_ne())
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "a reset and a typed value are exact")]
mod tests {
    use egui::{Event, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

    use super::{Knob, rotary};
    use crate::scale::{Curve, Format, Scale};

    /// A rotary control from -10 to +10 dB, reset at 0, alone at the top
    /// left of a window, and the value that its moves left.
    struct Rig {
        ctx: egui::Context,
        time: f64,
        value: f32,
        modifiers: Modifiers,
        output: Option<egui::FullOutput>,
    }

    const SCALE: Scale = Scale {
        min: -10.0,
        max: 10.0,
        curve: Curve::Linear,
        format: Format::Db,
    };

    /// The centre of the knob, and of the value under it.
    const DIAL: Pos2 = Pos2::new(30.0, 35.0);
    const VALUE: Pos2 = Pos2::new(30.0, 63.0);

    impl Rig {
        fn new() -> Self {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            Self {
                ctx,
                time: 0.0,
                value: 0.0,
                modifiers: Modifiers::NONE,
                output: None,
            }
        }

        fn frame(&mut self, events: Vec<Event>) {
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
                let knob = Knob {
                    id: Id::new("knob"),
                    name: "Gain",
                    full: "Band 2 gain",
                    value,
                    scale: SCALE,
                    reset: 0.0,
                    enabled: true,
                    large: false,
                };
                if let Some(new) = rotary(ui, &knob).value {
                    value = new;
                }
            });
            self.value = value;
            self.output = Some(output);
        }

        fn press(&self, at: Pos2, pressed: bool) -> Event {
            Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: self.modifiers,
            }
        }

        /// A drag from the knob by `travel`, in `steps` frames.
        fn drag(&mut self, travel: Vec2, steps: u8) {
            self.frame(vec![Event::PointerMoved(DIAL)]);
            self.frame(vec![self.press(DIAL, true)]);
            for step in 1..=steps {
                let at = DIAL + travel * f32::from(step) / f32::from(steps);
                self.frame(vec![Event::PointerMoved(at)]);
            }
            let end = DIAL + travel;
            self.frame(vec![self.press(end, false)]);
            self.frame(Vec::new());
        }

        fn click(&mut self, at: Pos2) {
            self.frame(vec![Event::PointerMoved(at)]);
            self.frame(vec![self.press(at, true)]);
            self.frame(vec![self.press(at, false)]);
        }

        fn key(&mut self, key: Key) {
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: self.modifiers,
            }]);
            self.frame(Vec::new());
        }
    }

    /// A vertical drag moves the control relative to where it is: up
    /// raises it, by the whole range over `TRAVEL` points. Shift moves it
    /// at a tenth, and so does the pointer far to the side of the cell.
    #[test]
    fn a_drag_moves_it_and_shift_or_the_side_moves_it_finely() {
        let mut rig = Rig::new();
        rig.frame(Vec::new());
        rig.drag(Vec2::new(0.0, -50.0), 5);
        assert!(
            (rig.value - 5.0).abs() < 0.2,
            "a quarter of the range up: {}",
            rig.value
        );
        rig.drag(Vec2::new(0.0, 100.0), 5);
        assert!((rig.value + 5.0).abs() < 0.2, "half down: {}", rig.value);
        rig.modifiers = Modifiers::SHIFT;
        rig.drag(Vec2::new(0.0, -100.0), 5);
        assert!(
            (rig.value + 4.0).abs() < 0.1,
            "a tenth with Shift: {}",
            rig.value
        );
        rig.modifiers = Modifiers::NONE;
        // Far to the side: a tenth of the speed. The pointer goes out
        // first, then up.
        let start = rig.value;
        rig.frame(vec![Event::PointerMoved(DIAL)]);
        rig.frame(vec![rig.press(DIAL, true)]);
        let side = DIAL + Vec2::new(200.0, 0.0);
        rig.frame(vec![Event::PointerMoved(side)]);
        for step in 1..=5u8 {
            let at = side + Vec2::new(0.0, -20.0 * f32::from(step));
            rig.frame(vec![Event::PointerMoved(at)]);
        }
        rig.frame(vec![rig.press(side, false)]);
        assert!(
            (rig.value - start - 1.0).abs() < 0.2,
            "a tenth far to the side: {start} to {}",
            rig.value
        );
    }

    /// A double click resets the control, and so does Ctrl-click
    /// (Cmd-click); a single click does not move it.
    #[test]
    fn a_double_click_or_a_command_click_resets_it() {
        let mut rig = Rig::new();
        rig.value = 6.0;
        rig.frame(Vec::new());
        rig.click(DIAL);
        assert!((rig.value - 6.0).abs() < f32::EPSILON, "a click alone");
        rig.click(DIAL);
        assert_eq!(rig.value, 0.0, "the second click resets it");
        rig.value = 6.0;
        rig.time += 1.0;
        rig.modifiers = Modifiers::COMMAND;
        rig.click(DIAL);
        assert_eq!(rig.value, 0.0, "a command click resets it");
    }

    /// A click on the value types one; Enter sets it.
    #[test]
    fn a_click_on_the_value_types_one() {
        let mut rig = Rig::new();
        rig.frame(Vec::new());
        rig.click(VALUE);
        // The field takes the focus in the frame after the click.
        rig.frame(Vec::new());
        rig.frame(vec![Event::Text("-6.5".into())]);
        rig.key(Key::Enter);
        assert_eq!(rig.value, -6.5);
    }

    /// With the keyboard focus the arrow keys step it, a hundredth of the
    /// range a press, and the wheel over it moves it.
    #[test]
    fn the_keys_and_the_wheel_step_it() {
        let mut rig = Rig::new();
        rig.frame(Vec::new());
        rig.ctx
            .memory_mut(|memory| memory.request_focus(Id::new("knob")));
        rig.frame(Vec::new());
        rig.key(Key::ArrowUp);
        assert!((rig.value - 0.2).abs() < 1e-4, "up: {}", rig.value);
        rig.key(Key::ArrowLeft);
        rig.key(Key::ArrowLeft);
        assert!((rig.value + 0.2).abs() < 1e-4, "left twice: {}", rig.value);
        assert!(super::holds_keys(&rig.ctx), "the mixer's arrows do not act");
        let before = rig.value;
        rig.frame(vec![Event::PointerMoved(DIAL)]);
        rig.frame(vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, 100.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        }]);
        rig.frame(Vec::new());
        assert!(rig.value > before, "the wheel up raises it");
    }

    /// Its accessible name is the parameter's whole name, and its value
    /// both the number and the reading.
    #[test]
    fn it_has_an_accessible_name_and_value() {
        let mut rig = Rig::new();
        rig.value = -3.0;
        rig.frame(Vec::new());
        let output = rig.output.take().expect("a frame");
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
}
