//! The touch-and-slide fader: on a touch screen, the effect control that a
//! finger touched last (a value box or a face's knob) comes to a tall
//! fader beside the view's meters, which moves it finely and types a value.
//! Also what the effect controls share: what a control did in a frame
//! ([`Turned`]), and whether one holds the arrow keys ([`holds_keys`]).

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2, WidgetInfo};

use super::widgets::{
    drag_position, drag_speed, keep_drag, paint_text, typed_reading, typed_reset, typing_open,
};
use super::{LINE, Role, Token, radius, space};
use crate::scale::Scale;

/// The width of the touch-and-slide fader.
pub const SLIDE: f32 = 72.0;

/// The control that the touch-and-slide fader moves.
#[derive(Clone, Copy, Debug)]
pub struct Knob<'a> {
    /// Where the control keeps its drag and its typed value.
    pub id: Id,
    /// The name at the top of the fader.
    pub name: &'a str,
    /// The name for screen readers.
    pub full: &'a str,
    /// The value to show.
    pub value: f32,
    /// The mapping of the travel to values, and the reading.
    pub scale: Scale,
    /// The value of a reset.
    pub reset: f32,
    /// False: faint, and it takes no input.
    pub enabled: bool,
}

/// What an effect control did in one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Turned {
    /// The new value while the operator moves it.
    pub value: Option<f32>,
    /// True on the frame that a pointer or a finger takes the control.
    pub touched: bool,
}

/// The egui memory key of the effect control that has the keyboard.
pub(super) fn keys_id() -> Id {
    Id::new("rotary-keys")
}

/// True while an effect control (a value box or a face's knob) has the
/// keyboard focus: its arrow keys step it, so the mixer's arrow keys do not
/// act.
pub fn holds_keys(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<Id>(keys_id()))
        .is_some_and(|id| ctx.memory(|memory| memory.has_focus(id)))
}

/// Points of trackpad travel that make one notch of a mouse wheel.
const NOTCH: f32 = 40.0;
/// The longest time that a place a notch or a key gave holds while the
/// show does not reach it (a refused or a lost change), in seconds.
const PENDING: f64 = 3.0;

/// A place that a notch or a key gave a control, kept until the show has
/// its value ([`pending`]).
#[derive(Clone, Copy, Debug)]
struct Pending {
    /// The control's place, 0 to 1.
    place: f32,
    /// The value at that place, in the parameter's unit.
    value: f32,
    /// When it was kept, on the UI clock.
    at: f64,
}

/// The notches of wheel travel over a control in this frame: a mouse
/// wheel's whole notches, and a trackpad's travel in parts of a notch.
/// Sideways travel counts too (Shift turns the wheel sideways). The page
/// under the control does not scroll. Zero while the pointer is not over it.
pub fn wheel_notches(ui: &Ui, hovered: bool) -> f32 {
    if !hovered {
        return 0.0;
    }
    let notches = ui.input(|input| {
        (input.events.iter())
            .filter_map(|event| match event {
                egui::Event::MouseWheel { unit, delta, .. } => Some(match unit {
                    egui::MouseWheelUnit::Line => delta.x + delta.y,
                    egui::MouseWheelUnit::Point => (delta.x + delta.y) / NOTCH,
                    egui::MouseWheelUnit::Page => (delta.x + delta.y) * 10.0,
                }),
                _ => None,
            })
            .sum::<f32>()
    });
    if notches != 0.0 {
        ui.ctx()
            .input_mut(|input| input.smooth_scroll_delta = Vec2::ZERO);
    }
    notches
}

/// Whole notches for a stepped control: `notches` added to the parts of a
/// notch that `id` keeps from earlier frames; the rest stays kept, so a
/// trackpad's slow travel adds up and none is lost.
pub fn whole_notches(ui: &Ui, id: Id, notches: f32) -> f32 {
    if notches == 0.0 {
        return 0.0;
    }
    let key = id.with("notches");
    let total = ui.data(|data| data.get_temp::<f32>(key)).unwrap_or(0.0) + notches;
    let whole = total.trunc();
    ui.data_mut(|data| data.insert_temp(key, total - whole));
    whole
}

/// The place of control `id` whose show value is `value` at `place`: the
/// place that a notch or a key gave it, while the show does not have that
/// value yet (the engine's answer is on its way), else `place`. Every
/// effect control and the view's graph read it ([`pending_value`]), so a
/// turn on a slow link neither snaps back nor loses a notch.
pub fn pending(ui: &Ui, id: Id, (place, value): (f32, f32)) -> f32 {
    kept(ui, id, value).map_or(place, |pending| pending.place)
}

/// The value that a notch or a key gave control `id`, while the show's
/// `value` is not yet that value ([`pending`]).
pub fn pending_value(ui: &Ui, id: Id, value: f32) -> Option<f32> {
    kept(ui, id, value).map(|pending| pending.value)
}

/// The kept place of `id` while it holds: the show's `value` is not yet
/// its value, and it is younger than [`PENDING`]. Else it is forgotten.
fn kept(ui: &Ui, id: Id, value: f32) -> Option<Pending> {
    let key = id.with("pending");
    let kept = ui.data(|data| data.get_temp::<Pending>(key))?;
    let now = ui.input(|input| input.time);
    let reached = (kept.value - value).abs() <= 1e-4 * value.abs().max(1.0);
    if reached || now - kept.at >= PENDING || now < kept.at {
        ui.data_mut(|data| data.remove::<Pending>(key));
        return None;
    }
    Some(kept)
}

/// Keeps the place and the value that a notch or a key gave control `id`,
/// for [`pending`].
pub fn keep_pending(ui: &Ui, id: Id, (place, value): (f32, f32)) {
    let at = ui.input(|input| input.time);
    ui.data_mut(|data| data.insert_temp(id.with("pending"), Pending { place, value, at }));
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
