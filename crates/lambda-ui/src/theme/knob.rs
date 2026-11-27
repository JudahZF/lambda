//! The rotary control of the hardware-style faces.
//!
//! A rotary control is a knob ([`super::hardware::paint_knob`]) and a
//! small window under it with its reading. It acts as Lambda's faders and
//! value boxes do:
//!
//! - A vertical drag moves it relative to where it is ([`TRAVEL`] points
//!   for the whole range); a press alone does not move it. Shift, or the
//!   pointer far to the side of the knob, moves it finely
//!   ([`drag_speed`]).
//! - A double click, or Ctrl-click (Cmd-click on macOS), resets it.
//! - A click on the reading, or Enter with the keyboard focus, opens the
//!   typing card under it (the value box's), with Reset.
//! - The wheel over it moves it, a stepped control one step a notch;
//!   Shift moves it finely. Wheel travel is kept while the engine's answer
//!   is on its way, so no notch is lost.
//! - Tab gives it the keyboard focus; then the arrow keys step it, and the
//!   mixer's arrow keys do not act ([`super::rotary::holds_keys`]).
//! - Its accessible name is the parameter's name, and its value both the
//!   number and the reading.
//!
//! A stepped control (a switch with positions, such as a ratio of 2, 4 or
//! 10) has its steps evenly round its sweep; it moves from step to step
//! and sends only step values. A control whose
//! scale is part of its parameter's range travels over that part only; a
//! stored value outside it still reads as it is.
//!
//! In touch mode the reading is a reading only: a touched control comes
//! to the tall touch-and-slide fader beside the view's meters
//! ([`super::rotary::slide`]), which types a value and moves finely.

use egui::{Align2, Id, Rect, Response, Sense, Ui, WidgetInfo};

use super::hardware::{KnobLook, paint_knob, paint_window};
use super::rotary::{Turned, held, keep_pending, keys_id, wheel_notches, whole_notches};
use super::value_box::{Entry, typing_card};
use super::widgets::{
    drag_position, drag_speed, focus_outline, keep_drag, open_on_enter, open_typing, paint_text,
    typing_open,
};
use super::{Density, Role, Token};
use crate::scale::Scale;

/// Points of vertical drag that move a control over its whole range.
pub const TRAVEL: f32 = 200.0;
/// The step of an arrow key, as a part of the range; Shift: a tenth.
const KEY_STEP: f32 = 0.01;
/// The notches of the wheel that move a control over its whole range.
const NOTCHES: f32 = 50.0;

/// One rotary control's facts.
#[derive(Clone, Copy, Debug)]
pub struct Knob<'a> {
    /// Where the control keeps its drag and its typed value.
    pub id: Id,
    /// Where the value that it sent waits for the engine's answer: one
    /// for each parameter, shared with its other controls
    /// ([`super::rotary::pending`]).
    pub pending: Id,
    /// The short name of the control.
    pub name: &'a str,
    /// The name for screen readers and the hover, when it is longer.
    pub full: &'a str,
    /// The value to show.
    pub value: f32,
    /// The mapping of the control's travel to values, and the reading.
    pub scale: Scale,
    /// The value of a reset.
    pub reset: f32,
    /// False: dimmed, and it takes no input.
    pub enabled: bool,
    /// The values of a stepped control, low to high; `None`: continuous.
    pub steps: Option<&'a [f32]>,
    /// The reading of each step, for a choice (`80 Hz`); `None`: the
    /// scale's reading.
    pub words: Option<&'a [&'a str]>,
    /// Words that the window shows in place of the reading, such as
    /// `Auto` on a release that auto release sets.
    pub over: Option<&'a str>,
    /// False: its switch is off, so it does not act now (a key filter's
    /// frequency while the filter is out): dim, and it still takes a
    /// change.
    pub active: bool,
    /// True: clockwise lowers the value, as an original's knob that sets
    /// the same thing from the other side (the opto's peak reduction is a
    /// threshold that goes down as the knob turns up).
    pub reversed: bool,
}

impl Knob<'_> {
    /// The place of the knob (0 to 1) at `value`: on the scale, or the
    /// place of the nearest step.
    pub fn place(&self, value: f32) -> f32 {
        let place = self.forward_place(value);
        if self.reversed { 1.0 - place } else { place }
    }

    /// The place of `value` with the scale running clockwise.
    fn forward_place(&self, value: f32) -> f32 {
        match self.steps {
            Some(steps) if steps.len() > 1 => {
                #[allow(clippy::cast_precision_loss, reason = "a few steps")]
                let place = nearest_step(steps, value) as f32 / (steps.len() - 1) as f32;
                place
            }
            Some(_) => 0.0,
            None => self.scale.position(value),
        }
    }

    /// The reading of `value`: its step's words, or the scale's reading.
    pub fn reading(&self, value: f32) -> String {
        match (self.steps, self.words) {
            (Some(steps), Some(words)) => words
                .get(nearest_step(steps, value))
                .map_or_else(|| self.scale.label(value), |words| (*words).to_owned()),
            _ => self.scale.label(value),
        }
    }

    /// The value at place `place` (0 to 1): on the scale, or the nearest
    /// step.
    fn value_at(&self, place: f32) -> f32 {
        let place = if self.reversed { 1.0 - place } else { place };
        match self.steps {
            Some(steps) if !steps.is_empty() => {
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    clippy::cast_precision_loss,
                    reason = "a few steps"
                )]
                let index = (place.clamp(0.0, 1.0) * (steps.len() - 1) as f32).round() as usize;
                steps[index.min(steps.len() - 1)]
            }
            _ => self.scale.value(place),
        }
    }

    /// The value that the control reads now: a stepped control's step, or
    /// the stored value as it is (also outside the scale's part of the
    /// range).
    fn shown(&self) -> f32 {
        if self.steps.is_some() {
            self.value_at(self.place(self.value))
        } else {
            self.value
        }
    }
}

/// The index of the step of `steps` nearest to `value` on a log scale (a
/// tie takes the lower step), as a model snaps a value to its steps.
pub fn nearest_step(steps: &[f32], value: f32) -> usize {
    // Steps from 0 (the indexes of a choice) are evenly apart.
    let linear = steps.iter().any(|step| *step <= 0.0) || value <= 0.0;
    let distance = |step: f32| {
        if linear {
            (value - step).abs()
        } else {
            (value / step).ln().abs()
        }
    };
    let mut best = 0;
    for (index, step) in steps.iter().enumerate().skip(1) {
        if distance(*step) < distance(steps[best]) {
            best = index;
        }
    }
    best
}

/// A rotary control: the knob in `dial`, in `look`, and its reading in the
/// window `reading` under it. Returns the new value while the operator
/// moves it, and whether a pointer took it.
#[allow(
    clippy::too_many_lines,
    reason = "one control: its input, knob, window, typing and access"
)]
pub fn knob(ui: &mut Ui, dial: Rect, reading: Rect, knob: &Knob<'_>, look: &KnobLook) -> Turned {
    let density = Density::of(ui.ctx());
    let scale = knob.scale;
    let typing = knob.id.with("typed");
    let open = typing_open(ui.ctx(), typing);
    let sense = if knob.enabled && !open {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let response = ui.interact(density.hit(dial), knob.id, sense);
    // The value that this knob sent last, while the engine's answer is on
    // its way.
    let held = held(ui, knob.pending);
    let base = knob.place(held.unwrap_or(knob.value));
    let position = drag_position(ui, &response, knob.id, base);
    let command = ui.input(|input| input.modifiers.command);
    // A reset sends the parameter's default, also where the knob's travel
    // (the model's part of the range) does not reach it.
    let resetting =
        knob.enabled && !open && (response.double_clicked() || (command && response.clicked()));
    let turned = if knob.enabled && !open && !resetting {
        turn(
            ui,
            &response,
            (knob.id, dial),
            position,
            knob.steps.map(<[f32]>::len),
        )
    } else {
        None
    };
    let target = turned.map(|(place, _)| place);
    let now = if resetting {
        knob.place(knob.reset)
    } else {
        target.unwrap_or(position)
    };
    let shown = knob.shown();
    let current = if resetting {
        knob.reset
    } else if target.is_some() || response.dragged() {
        knob.value_at(now)
    } else {
        held.unwrap_or(shown)
    };
    let moving = resetting || target.is_some() || response.dragged() || held.is_some();
    // The knob shows while its typing card is open too.
    paint_knob(
        ui.painter(),
        dial.center(),
        dial.width() / 2.0,
        now,
        look,
        (
            knob.enabled && knob.active,
            response.hovered() || response.dragged(),
        ),
    );
    focus_outline(ui, &response, dial);
    paint_window(ui.painter(), reading);
    let token = if knob.enabled && knob.active {
        Token::Text
    } else {
        Token::Dim
    };
    let over = knob.over.filter(|_| !moving);
    let words = over.map_or_else(|| knob.reading(current), str::to_owned);
    paint_text(
        ui,
        reading.center(),
        Align2::CENTER_CENTER,
        &words,
        Role::Mono,
        token,
        reading.width(),
    );
    // A choice's steps have words, and words over the reading (`Auto`)
    // are no value: neither reads back. A click on the reading (or Enter)
    // opens the typing card under it, as on a value box.
    let typed = if density == Density::Mouse && knob.words.is_none() && over.is_none() {
        open_on_enter(ui, &response, typing);
        if open {
            // Over the window, on the knob that it types for: the controls
            // under it stay in view.
            typing_card(ui, reading, (typing, knob.enabled), &scale, (current, true))
                // A typed value on a stepped control takes the nearest step;
                // Reset sends the default as it is.
                .map(|entry| match entry {
                    Entry::Typed(value) if knob.steps.is_some() => knob.value_at(knob.place(value)),
                    Entry::Typed(value) => value,
                    Entry::Reset => knob.reset,
                })
        } else {
            let sense = if knob.enabled {
                Sense::click()
            } else {
                Sense::hover()
            };
            let window = ui.interact(reading, knob.id.with("reading"), sense);
            if window.on_hover_text("Click to type a value").clicked() {
                open_typing(ui.ctx(), typing);
            }
            None
        }
    } else {
        None
    };
    let response = if knob.active {
        response.on_hover_text(format!("{}: {}", knob.full, knob.reading(shown)))
    } else {
        response.on_hover_text(format!(
            "{}: {}, off now; it acts when its switch is on",
            knob.full,
            knob.reading(shown)
        ))
    };
    response.widget_info(|| {
        let mut info = WidgetInfo::slider(knob.enabled, f64::from(shown), knob.full);
        info.current_text_value = Some(knob.reading(shown));
        info
    });
    keep_drag(ui, &response, knob.id, target);
    let touched = response.drag_started() || response.clicked();
    let value = target
        .map(|place| knob.value_at(place))
        .or(resetting.then_some(knob.reset))
        .or(typed)
        .filter(|value| value.total_cmp(&held.unwrap_or(shown)).is_ne());
    // What this knob sends replaces what it kept, whatever way it came.
    if let Some(value) = value {
        keep_pending(ui, knob.pending, value);
    }
    Turned { value, touched }
}

/// The place that this frame's input gives a rotary control `id` in
/// `dial` at `position`, and whether a notch or a key gave it: a drag, the
/// wheel or an arrow key. A control of `steps` steps moves a whole step for a wheel notch or
/// an arrow key.
fn turn(
    ui: &Ui,
    response: &Response,
    (id, dial): (Id, Rect),
    position: f32,
    steps: Option<usize>,
) -> Option<(f32, bool)> {
    let shift = ui.input(|input| input.modifiers.shift);
    if response.dragged() {
        // The pointer to the side of the knob moves it finely.
        let away = response.interact_pointer_pos().map_or(0.0, |pos| {
            (pos.x - dial.center().x).abs() - dial.width() / 2.0
        });
        let delta = -response.drag_delta().y / TRAVEL * drag_speed(away, shift);
        return Some(((position + delta).clamp(0.0, 1.0), false));
    }
    #[allow(clippy::cast_precision_loss, reason = "a few steps")]
    let step = steps
        .filter(|count| *count > 1)
        .map(|count| 1.0 / (count - 1) as f32);
    let fine = if shift { 0.1 } else { 1.0 };
    let notches = wheel_notches(ui, response.hovered());
    if notches != 0.0 {
        let moved = match step {
            Some(step) => step * whole_notches(ui, id, notches),
            None => notches / NOTCHES * fine,
        };
        return (moved != 0.0).then(|| ((position + moved).clamp(0.0, 1.0), true));
    }
    key_step(ui, response).map(|sign| {
        let moved = sign * step.unwrap_or(KEY_STEP * fine);
        ((position + moved).clamp(0.0, 1.0), true)
    })
}

/// The direction that an arrow key gives while `response` has the keyboard
/// focus: Up or Right +1, Down or Left −1. The arrows then do not move the
/// focus, and [`super::rotary::holds_keys`] is true.
pub fn key_step(ui: &Ui, response: &Response) -> Option<f32> {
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

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "a reset and a step are exact")]
mod tests {
    use egui::{Color32, Event, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

    use super::{Knob, knob as rotary, nearest_step};
    use crate::scale::{Curve, Format, Scale};
    use crate::theme::hardware::{KnobLook, KnobShape};

    const LOOK: KnobLook = KnobLook {
        body: Color32::DARK_GRAY,
        cap: Color32::GRAY,
        pointer: Color32::WHITE,
        shape: KnobShape::Round,
    };
    const DIAL: Rect = Rect::from_min_max(Pos2::new(20.0, 20.0), Pos2::new(60.0, 60.0));
    const READING: Rect = Rect::from_min_max(Pos2::new(10.0, 66.0), Pos2::new(70.0, 82.0));

    /// A control on `scale`, reset at `reset`, with `steps`, alone in a
    /// window, and the value that its moves left.
    struct Rig {
        ctx: egui::Context,
        time: f64,
        value: f32,
        modifiers: Modifiers,
        scale: Scale,
        reset: f32,
        steps: Option<&'static [f32]>,
        output: Option<egui::FullOutput>,
        /// False: the engine does not answer, so `value` stays and the
        /// sent values go to `sent`.
        answers: bool,
        sent: Vec<f32>,
    }

    impl Rig {
        fn new(scale: Scale, value: f32, steps: Option<&'static [f32]>) -> Self {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            Self {
                ctx,
                time: 0.0,
                value,
                modifiers: Modifiers::NONE,
                scale,
                reset: value,
                steps,
                output: None,
                answers: true,
                sent: Vec::new(),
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
            let (scale, reset, steps) = (self.scale, self.reset, self.steps);
            let output = self.ctx.run_ui(input, |ui| {
                // As the view does: the show's value, or the value that the
                // knob sent while the engine's answer is on its way.
                let shown =
                    crate::theme::rotary::pending(ui, Id::new("knob"), value).unwrap_or(value);
                let knob = Knob {
                    id: Id::new("knob"),
                    pending: Id::new("knob"),
                    name: "Ratio",
                    full: "Ratio",
                    value: shown,
                    scale,
                    reset,
                    enabled: true,
                    steps,
                    words: None,
                    over: None,
                    active: true,
                    reversed: false,
                };
                if let Some(new) = rotary(ui, DIAL, READING, &knob, &LOOK).value {
                    value = new;
                }
            });
            if value.total_cmp(&self.value).is_ne() {
                self.sent.push(value);
                if self.answers {
                    self.value = value;
                }
            }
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

        /// A drag from the knob by `travel`, in five frames.
        fn drag(&mut self, travel: Vec2) {
            let from = DIAL.center();
            self.frame(vec![Event::PointerMoved(from)]);
            self.frame(vec![self.press(from, true)]);
            for step in 1..=5u8 {
                let at = from + travel * f32::from(step) / 5.0;
                self.frame(vec![Event::PointerMoved(at)]);
            }
            self.frame(vec![self.press(from + travel, false)]);
            self.frame(Vec::new());
        }
    }

    const DB: Scale = Scale {
        min: -10.0,
        max: 10.0,
        curve: Curve::Linear,
        format: Format::Db,
    };
    const RATIO: Scale = Scale {
        min: 1.0,
        max: 20.0,
        curve: Curve::Log,
        format: Format::Ratio,
    };

    /// A vertical drag moves the control relative to where it is; a
    /// double click resets it; with the focus, an arrow key steps it.
    #[test]
    fn a_drag_moves_it_a_double_click_resets_it_and_the_keys_step_it() {
        let mut rig = Rig::new(DB, 0.0, None);
        rig.frame(Vec::new());
        rig.drag(Vec2::new(0.0, -50.0));
        assert!((rig.value - 5.0).abs() < 0.2, "a quarter up: {}", rig.value);
        let at = DIAL.center();
        for _ in 0..2 {
            rig.frame(vec![rig.press(at, true)]);
            rig.frame(vec![rig.press(at, false)]);
        }
        assert_eq!(rig.value, 0.0, "a double click resets it");
        rig.ctx
            .memory_mut(|memory| memory.request_focus(Id::new("knob")));
        rig.frame(Vec::new());
        rig.frame(vec![Event::Key {
            key: Key::ArrowUp,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        assert!((rig.value - 0.2).abs() < 1e-4, "up: {}", rig.value);
        assert!(
            crate::theme::rotary::holds_keys(&rig.ctx),
            "the mixer's arrows do not act"
        );
    }

    /// A stepped control sends only its steps: a drag moves it from step to
    /// step, and a value between steps shows as the nearest step on a log
    /// scale (a tie takes the lower), as the model reads it.
    #[test]
    fn a_stepped_control_sends_only_its_steps() {
        const STEPS: &[f32] = &[2.0, 4.0, 10.0];
        assert_eq!(
            nearest_step(STEPS, 3.0),
            1,
            "3 is nearer 4 than 2 on a log scale"
        );
        assert_eq!(nearest_step(STEPS, 1.0), 0);
        assert_eq!(nearest_step(STEPS, 20.0), 2);
        let mut rig = Rig::new(RATIO, 4.0, Some(STEPS));
        rig.frame(Vec::new());
        rig.drag(Vec2::new(0.0, -110.0));
        assert_eq!(rig.value, 10.0, "up a step");
        rig.drag(Vec2::new(0.0, 400.0));
        assert_eq!(rig.value, 2.0, "down to the first step");
    }

    /// Its accessible name is the parameter's whole name, and its value
    /// both the number and the reading.
    #[test]
    fn it_has_an_accessible_name_and_value() {
        let mut rig = Rig::new(DB, -3.0, None);
        rig.frame(Vec::new());
        let output = rig.output.take().expect("a frame");
        let update = output
            .platform_output
            .accesskit_update
            .expect("an AccessKit update");
        let node = (update.nodes.iter())
            .map(|(_, node)| node)
            .find(|node| node.label() == Some("Ratio"))
            .expect("a node named after the parameter");
        assert_eq!(node.role(), egui::accesskit::Role::Slider);
        assert_eq!(node.numeric_value(), Some(-3.0));
        assert_eq!(node.value(), Some("-3.0 dB"));
    }

    /// One wheel notch moves a stepped control one step, and a trackpad's
    /// small travel adds up to a step instead of moving several (or none).
    #[test]
    fn a_wheel_notch_moves_a_stepped_control_one_step() {
        const STEPS: &[f32] = &[2.0, 4.0, 10.0];
        let mut rig = Rig::new(RATIO, 2.0, Some(STEPS));
        rig.frame(vec![Event::PointerMoved(DIAL.center())]);
        let wheel = |unit, y| Event::MouseWheel {
            unit,
            delta: Vec2::new(0.0, y),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        rig.frame(vec![wheel(egui::MouseWheelUnit::Line, 1.0)]);
        assert_eq!(rig.value, 4.0, "one notch: one step");
        rig.frame(Vec::new());
        rig.frame(vec![wheel(egui::MouseWheelUnit::Point, 15.0)]);
        rig.frame(vec![wheel(egui::MouseWheelUnit::Point, 15.0)]);
        assert_eq!(
            rig.value, 4.0,
            "a trackpad's part of a notch moves nothing yet"
        );
        rig.frame(vec![wheel(egui::MouseWheelUnit::Point, 15.0)]);
        assert_eq!(rig.value, 10.0, "its parts add up to a step");
    }

    /// On a slow link a wheel notch is not lost: the place that it gave
    /// holds until the engine answers (here after 1.5 s), so a second notch
    /// moves on from it; once the show has the value, the show leads again.
    #[test]
    fn a_slow_engine_loses_no_notch() {
        let mut rig = Rig::new(DB, 0.0, None);
        rig.answers = false;
        let notch = || Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        rig.frame(vec![Event::PointerMoved(DIAL.center())]);
        rig.frame(vec![notch()]);
        for _ in 0..90 {
            rig.frame(Vec::new());
        }
        rig.frame(vec![notch()]);
        let [first, second] = rig.sent[..] else {
            panic!("two values sent: {:?}", rig.sent);
        };
        assert!(
            first > 0.0 && (second - 2.0 * first).abs() < 1e-3,
            "{first}, {second}"
        );
        // The engine answers; then another client's value shows.
        rig.value = second;
        rig.frame(Vec::new());
        rig.value = -5.0;
        rig.answers = true;
        rig.frame(Vec::new());
        rig.frame(vec![notch()]);
        assert!(
            (rig.value - (-5.0 + first)).abs() < 1e-3,
            "it moves on from the show: {}",
            rig.value
        );
    }

    /// A reset, a drag or a typed value replaces a kept wheel value: on a
    /// slow link, after a notch and then a reset that the engine answers,
    /// the next notch moves on from the reset, not from the old notch.
    #[test]
    fn a_reset_replaces_a_kept_notch() {
        let mut rig = Rig::new(DB, 0.0, None);
        rig.reset = -5.0;
        rig.answers = false;
        let notch = || Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        rig.frame(vec![Event::PointerMoved(DIAL.center())]);
        rig.frame(vec![notch()]);
        let step = rig.sent[0];
        for pressed in [true, false, true, false] {
            rig.frame(vec![rig.press(DIAL.center(), pressed)]);
        }
        assert_eq!(rig.sent.last(), Some(&-5.0), "the reset is sent");
        // The engine answers the reset.
        rig.value = -5.0;
        rig.answers = true;
        rig.frame(Vec::new());
        rig.frame(vec![notch()]);
        assert!(
            (rig.value - (-5.0 + step)).abs() < 1e-3,
            "it moves on from the reset: {}",
            rig.value
        );
    }
}
