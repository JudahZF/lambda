//! The streamed plug-in editor, docked in the plug-in page, and the
//! touch-and-slide fader (`docs/ui-design.md` §5, "Plug-in editor"). The
//! screen of the host's Windows plug-in VM docks in Setup in the same way
//! ([`Shown::VmScreen`]).
//!
//! - **Picture.** The page asks for the picture of the editor
//!   ([`Mirror::watch_picture`]) while it shows it, and draws the windows
//!   that the mirror keeps: the editor, centred, and its pop-ups over it at
//!   their place. One window pixel is a whole number of screen pixels
//!   (`floor(pixels per point)`, at least 1), so the picture is sharp; a
//!   card that is too small scales it down to fit its width and the height
//!   under it less the fader, never up, so the card does not scroll. Each
//!   window is one texture; only the changed rectangles upload.
//! - **Input.** While this client holds the editor (`Picture::control`),
//!   the pointer, the wheel and the keys go to the plug-in: the pointer and
//!   the wheel while the pointer is over the picture (or a drag that
//!   started there goes on), the keys while the picture has the focus. A
//!   click on the picture gives it the focus; Esc, or a click elsewhere,
//!   takes it back. Lambda's own shortcuts do not fire while it has it
//!   ([`holds_keys`]). Positions go as pixels of the editor window. A touch
//!   is a pointer.
//! - **Touch and slide.** One large fader for the parameter that the
//!   operator touched last, in the plug-in's window (the engine's
//!   `PluginLive::touched`) or on a slider of the parameter list. A drag
//!   moves it relative to its value; Shift, or a finger far above or below
//!   the fader, moves it finely. An on/off parameter is a large toggle, a
//!   stepped one snaps to its steps.
//!
//! [`Mirror::watch_picture`]: crate::mirror::Mirror::watch_picture

use egui::{
    Align2, Color32, ColorImage, Event, Id, Key, Modifiers, PointerButton, Pos2, Rect, Sense,
    TextureHandle, TextureOptions, Ui, Vec2,
};
use lambda_model::{FxId, ParamRef, ParamValue, PluginFx, PluginParamId};
use lambda_protocol::{EditorButton, EditorInput, PluginParam};

use crate::app::{Command, Cx};
use crate::picture::{Shown, WindowPixels};
use crate::theme::widgets::{paint_text, text, toggle_at};
use crate::theme::{LINE, Role, Token, radius, space};

/// Points of wheel travel that make one notch.
const POINTS_PER_NOTCH: f32 = 40.0;

/// The height of the touch-and-slide fader.
const FADER: f32 = 56.0;

/// The least height that the picture gets when the page is short.
const LEAST_HEIGHT: f32 = 160.0;

/// Pointer distance from the fader, in points, at which a drag moves at a
/// tenth of its speed.
const FINE_DISTANCE: f32 = 120.0;

/// The ID of the flag that says the editor has the keys.
fn keys_id() -> Id {
    Id::new("plugin-editor-keys")
}

/// True while a streamed editor has the keyboard focus: Lambda's own
/// shortcuts do not fire then. The flag holds for the pass after the one
/// that drew the editor, so a page that closed does not keep it.
pub fn holds_keys(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<(bool, u64)>(keys_id()))
        .is_some_and(|(focused, pass)| focused && pass + 1 >= ctx.cumulative_pass_nr())
}

/// The texture of one window and the picture stream and version that it holds.
#[derive(Clone)]
struct Uploaded {
    texture: TextureHandle,
    stream: u64,
    seen: u64,
    linear: bool,
}

/// What the input pass keeps from frame to frame.
#[derive(Clone, Copy, Default)]
struct Held {
    /// A button went down on the picture and is not up yet.
    captured: bool,
    /// The modifiers that the plug-in has.
    modifiers: Modifiers,
    /// The last pointer position sent, in window pixels.
    sent: Option<(i16, i16)>,
    /// Wheel travel not sent yet, in notches.
    wheel: Vec2,
}

/// Where the windows are drawn this frame.
struct Placed {
    /// The editor window.
    editor: Rect,
    /// Points per window pixel.
    scale: f32,
    /// Each pop-up's rectangle and layer.
    popups: Vec<(Rect, egui::LayerId)>,
}

/// How long a plug-in page waits for the first picture of an open editor
/// before it says why there is none and shows the parameters.
pub(super) const PICTURE_WAIT: f64 = 5.0;

/// What [`docked`] shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::screens) enum Docked {
    /// The picture.
    Picture,
    /// A line that waits for the first picture.
    Waiting,
    /// Nothing: an editor's first picture did not come in
    /// [`PICTURE_WAIT`], and the page says why.
    Late,
}

/// The docked picture of `shown` (the editor of a plug-in, or the VM
/// screen) and its input. Shows a line while the picture has not come; an
/// editor's page waits [`PICTURE_WAIT`] for it, the VM screen's waits on.
pub(in crate::screens) fn docked(ui: &mut Ui, cx: &mut Cx<'_>, shown: Shown) -> Docked {
    cx.mirror.watch_picture(shown);
    let waiting = match shown {
        Shown::Editor(_) => "Waiting for the editor's picture…",
        Shown::VmScreen => "Waiting for the VM screen…",
    };
    let picture = (cx.mirror.picture()).filter(|picture| picture.shown == shown);
    let Some((picture, editor)) = picture.and_then(|picture| Some((picture, picture.editor()?)))
    else {
        let waited = waited(ui.ctx(), shown);
        if waited >= PICTURE_WAIT && shown != Shown::VmScreen {
            return Docked::Late;
        }
        text(ui, waiting, Role::Body, Token::Dim);
        // The page says why when the wait ends, also when nothing else moves.
        let left = (PICTURE_WAIT - waited).max(0.0);
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(left));
        return Docked::Waiting;
    };
    ui.ctx()
        .data_mut(|data| data.remove::<(f64, u64)>(waiting_id(shown)));
    let ctx = ui.ctx().clone();
    let pixels_per_point = ctx.pixels_per_point();
    let natural = Vec2::new(
        f32::from(editor.window.width),
        f32::from(editor.window.height),
    );
    // A whole number of screen pixels per window pixel: sharp.
    let sharp = pixels_per_point.floor().max(1.0) / pixels_per_point;
    let height = match shown {
        // The editor's card does not scroll: the picture takes the room
        // under it that the touch-and-slide fader leaves.
        Shown::Editor(_) => {
            let below = ui.spacing().item_spacing.y + space::S8 + FADER;
            // A scroll area's clip reaches past its view by this margin.
            let bottom = ui.clip_rect().bottom() - ui.visuals().clip_rect_margin;
            (bottom - ui.cursor().top() - below).floor()
        }
        // Setup scrolls: the screen takes the height that shows.
        Shown::VmScreen => ui.clip_rect().height() - FADER - space::S16,
    };
    let room = Vec2::new(ui.available_width(), height.max(LEAST_HEIGHT));
    let scale = (sharp * natural.x)
        .min(room.x)
        .min(room.y * natural.x / natural.y.max(1.0))
        / natural.x.max(1.0);
    let size = natural * scale;
    let (row, _) = ui.allocate_exact_size(Vec2::new(room.x, size.y), Sense::hover());
    let rect = Rect::from_center_size(row.center(), size);
    let linear = (scale - sharp).abs() > f32::EPSILON;
    let id = Id::new(("plugin-editor", shown));
    let response = ui.interact(rect, id, Sense::click_and_drag());
    let popups = paint_windows(ui, picture, rect, scale, linear, id.with("textures"));
    let placed = Placed {
        editor: rect,
        scale,
        popups,
    };
    let control = picture.control && cx.online;
    if control {
        forward(ui, cx, shown, &response, &placed);
    }
    let focused = control && response.has_focus();
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|data| data.insert_temp(keys_id(), (focused, pass)));
    // An editor's card says it, with "Take over", over the picture.
    if !picture.control && shown == Shown::VmScreen {
        text(
            ui,
            "Another client holds the VM screen.",
            Role::Body,
            Token::Dim,
        );
    }
    Docked::Picture
}

fn waiting_id(shown: Shown) -> Id {
    Id::new(("plugin-editor-waiting", shown))
}

/// Seconds that the page of `shown` has waited for its first picture. The
/// wait starts again when the page was not drawn in the pass before.
fn waited(ctx: &egui::Context, shown: Shown) -> f64 {
    let now = ctx.input(|input| input.time);
    let pass = ctx.cumulative_pass_nr();
    let id = waiting_id(shown);
    let since = ctx
        .data(|data| data.get_temp::<(f64, u64)>(id))
        .filter(|(_, last)| last + 1 >= pass)
        .map_or(now, |(since, _)| since);
    ctx.data_mut(|data| data.insert_temp(id, (since, pass)));
    now - since
}

/// Paints the windows of `picture`: the editor in `rect`, at `scale`
/// points per window pixel, and its pop-ups over it in areas of their own.
/// Keeps one texture per window under `textures_id`; those of closed
/// windows go. Returns each pop-up's rectangle and layer.
fn paint_windows(
    ui: &Ui,
    picture: &crate::picture::EditorPicture,
    rect: Rect,
    scale: f32,
    linear: bool,
    textures_id: Id,
) -> Vec<(Rect, egui::LayerId)> {
    let ctx = ui.ctx().clone();
    // One texture per window of this picture; those of closed windows go.
    let mut kept: Vec<(u32, Uploaded)> = ctx
        .data(|data| data.get_temp(textures_id))
        .unwrap_or_default();
    let textures: Vec<(u32, Uploaded)> = (picture.windows.iter())
        .filter_map(|window| {
            let old = (kept.iter().position(|(id, _)| *id == window.window.id))
                .map(|index| kept.swap_remove(index).1);
            Some((
                window.window.id,
                upload(&ctx, window, old, picture.stream, picture.version, linear)?,
            ))
        })
        .collect();
    let texture = |window: &WindowPixels| {
        (textures.iter())
            .find(|(id, _)| *id == window.window.id)
            .map(|(_, uploaded)| uploaded.texture.id())
    };
    if let Some(texture) = picture.editor().and_then(texture) {
        ui.painter().image(
            texture,
            rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    }
    let mut popups = Vec::new();
    for window in picture.windows.iter().skip(1) {
        let Some(texture) = texture(window) else {
            continue;
        };
        let at =
            rect.min + Vec2::new(f32::from(window.window.x), f32::from(window.window.y)) * scale;
        let popup = Vec2::new(
            f32::from(window.window.width),
            f32::from(window.window.height),
        );
        let shown = egui::Area::new(textures_id.with(("popup", window.window.id)))
            .order(egui::Order::Foreground)
            .fixed_pos(at)
            .show(&ctx, |ui| {
                ui.add(egui::Image::new((texture, popup * scale)).sense(Sense::hover()))
            });
        popups.push((shown.inner.rect, shown.response.layer_id));
    }
    ctx.data_mut(|data| data.insert_temp(textures_id, textures));
    popups
}

/// The texture of `window`: `kept` with the changes since its last upload,
/// or a new one.
fn upload(
    ctx: &egui::Context,
    window: &WindowPixels,
    kept: Option<Uploaded>,
    stream: u64,
    version: u64,
    linear: bool,
) -> Option<Uploaded> {
    let (width, height) = (
        usize::from(window.window.width),
        usize::from(window.window.height),
    );
    if width == 0 || height == 0 {
        return None;
    }
    let options = if linear {
        TextureOptions::LINEAR
    } else {
        TextureOptions::NEAREST
    };
    let areas = kept
        .as_ref()
        .filter(|kept| {
            kept.stream == stream
                && kept.seen <= version
                && kept.linear == linear
                && kept.texture.size() == [width, height]
        })
        .and_then(|kept| window.changed_since(kept.seen));
    let texture = match (kept, areas) {
        (Some(mut kept), Some(areas)) => {
            let stride = width * 4;
            for (x, y, w, h) in areas {
                let (x, y, w, h) = (
                    usize::from(x),
                    usize::from(y),
                    usize::from(w),
                    usize::from(h),
                );
                let mut part = Vec::with_capacity(w * h * 4);
                for row in y..y + h {
                    part.extend_from_slice(
                        &window.rgba[row * stride + x * 4..row * stride + (x + w) * 4],
                    );
                }
                kept.texture.set_partial(
                    [x, y],
                    ColorImage::from_rgba_unmultiplied([w, h], &part),
                    options,
                );
            }
            kept.texture
        }
        _ => ctx.load_texture(
            format!("plugin-editor-{}", window.window.id),
            ColorImage::from_rgba_unmultiplied([width, height], &window.rgba),
            options,
        ),
    };
    Some(Uploaded {
        texture,
        stream,
        seen: version,
        linear,
    })
}

/// Sends this frame's pointer, wheel and keys to the plug-in, as far as
/// they are the editor's.
#[allow(clippy::too_many_lines, reason = "one pass over egui's input events")]
fn forward(ui: &mut Ui, cx: &mut Cx<'_>, shown: Shown, response: &egui::Response, placed: &Placed) {
    let ctx = ui.ctx().clone();
    let held_id = Id::new(("plugin-editor-held", shown));
    let mut held: Held = ctx.data(|data| data.get_temp(held_id)).unwrap_or_default();
    let over = |position: Pos2| {
        let layer = ctx.layer_id_at(position);
        (placed.popups.iter()).any(|(rect, popup)| rect.contains(position) && layer == Some(*popup))
            || (placed.editor.contains(position) && layer == Some(ui.layer_id()))
    };
    let pixel = |position: Pos2| {
        let offset = (position - placed.editor.min) / placed.scale;
        (clamp(offset.x), clamp(offset.y))
    };
    let mut inputs = Vec::new();
    let mut moved = None;
    let focused = response.has_focus();
    let events = ui.input(|input| input.events.clone());
    let sync = |inputs: &mut Vec<EditorInput>, held: &mut Held, wanted: Modifiers| {
        for (was, is, keysym) in [
            (held.modifiers.shift, wanted.shift, 0xffe1),
            (held.modifiers.ctrl, wanted.ctrl, 0xffe3),
            (held.modifiers.alt, wanted.alt, 0xffe9),
        ] {
            if was != is {
                inputs.push(EditorInput::Key {
                    keysym,
                    pressed: is,
                });
            }
        }
        held.modifiers = wanted;
    };
    let modifiers = ui.input(|input| input.modifiers);
    for event in events {
        match event {
            Event::PointerMoved(position) if held.captured || over(position) => {
                moved = Some(pixel(position));
            }
            Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            } if (pressed && over(pos)) || (!pressed && held.captured) => {
                let Some(button) = editor_button(button) else {
                    continue;
                };
                let (x, y) = pixel(pos);
                if let Some((x, y)) = moved.take() {
                    inputs.push(EditorInput::Move { x, y });
                }
                sync(&mut inputs, &mut held, modifiers);
                inputs.push(EditorInput::Button {
                    x,
                    y,
                    button,
                    pressed,
                });
                held.sent = Some((x, y));
                held.captured = pressed;
                if pressed {
                    response.request_focus();
                }
            }
            Event::MouseWheel { unit, delta, .. } => {
                let Some(position) = ui.input(|input| input.pointer.hover_pos()) else {
                    continue;
                };
                if !over(position) {
                    continue;
                }
                let per_notch = match unit {
                    egui::MouseWheelUnit::Line => 1.0,
                    egui::MouseWheelUnit::Page => 10.0,
                    egui::MouseWheelUnit::Point => 1.0 / POINTS_PER_NOTCH,
                };
                // egui's wheel up is positive; the plug-in's down is.
                held.wheel -= delta * per_notch;
                let whole = Vec2::new(held.wheel.x.trunc(), held.wheel.y.trunc());
                held.wheel -= whole;
                if whole != Vec2::ZERO {
                    let (x, y) = pixel(position);
                    sync(&mut inputs, &mut held, modifiers);
                    inputs.push(EditorInput::Scroll {
                        x,
                        y,
                        dx: clamp(whole.x),
                        dy: clamp(whole.y),
                    });
                }
            }
            Event::Key {
                key: Key::Escape,
                pressed: true,
                ..
            } if focused => {
                response.surrender_focus();
            }
            Event::Key {
                key,
                pressed,
                modifiers,
                ..
            } if focused => {
                sync(&mut inputs, &mut held, modifiers);
                let shortcut = modifiers.ctrl || modifiers.alt || modifiers.command;
                if let Some(keysym) = keysym(key, shortcut) {
                    inputs.push(EditorInput::Key { keysym, pressed });
                }
            }
            Event::Text(typed) if focused && !typed.is_empty() => {
                inputs.push(EditorInput::Text(typed));
            }
            _ => {}
        }
    }
    if let Some(at) = moved.filter(|at| held.sent != Some(*at)) {
        inputs.push(EditorInput::Move { x: at.0, y: at.1 });
        held.sent = Some(at);
    }
    if focused {
        // Tab and the arrows belong to the plug-in while it has the keys.
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: false,
                },
            );
        });
    }
    if ui
        .input(|input| input.pointer.hover_pos())
        .is_some_and(over)
    {
        // The wheel turns the plug-in's control, not the page.
        ui.input_mut(|input| input.smooth_scroll_delta = Vec2::ZERO);
    }
    ctx.data_mut(|data| data.insert_temp(held_id, held));
    cx.commands.extend(
        inputs
            .into_iter()
            .map(|input| Command::Request(shown.input(input))),
    );
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "clamped to the i16 range before the cast"
)]
fn clamp(value: f32) -> i16 {
    value
        .round()
        .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
}

fn editor_button(button: PointerButton) -> Option<EditorButton> {
    match button {
        PointerButton::Primary => Some(EditorButton::Left),
        PointerButton::Middle => Some(EditorButton::Middle),
        PointerButton::Secondary => Some(EditorButton::Right),
        PointerButton::Extra1 | PointerButton::Extra2 => None,
    }
}

/// The X keysym of a key. A printable key goes as a key only with a
/// shortcut modifier; else its text comes as `Event::Text`.
fn keysym(key: Key, shortcut: bool) -> Option<u32> {
    let named = match key {
        Key::Enter => 0xff0d,
        Key::Tab => 0xff09,
        Key::Backspace => 0xff08,
        Key::Delete => 0xffff,
        Key::Insert => 0xff63,
        Key::Home => 0xff50,
        Key::End => 0xff57,
        Key::PageUp => 0xff55,
        Key::PageDown => 0xff56,
        Key::ArrowLeft => 0xff51,
        Key::ArrowUp => 0xff52,
        Key::ArrowRight => 0xff53,
        Key::ArrowDown => 0xff54,
        Key::F1 => 0xffbe,
        Key::F2 => 0xffbf,
        Key::F3 => 0xffc0,
        Key::F4 => 0xffc1,
        Key::F5 => 0xffc2,
        Key::F6 => 0xffc3,
        Key::F7 => 0xffc4,
        Key::F8 => 0xffc5,
        Key::F9 => 0xffc6,
        Key::F10 => 0xffc7,
        Key::F11 => 0xffc8,
        Key::F12 => 0xffc9,
        _ if shortcut => {
            let mut name = key.name().chars();
            return match (name.next(), name.next()) {
                (Some(character), None) if character.is_ascii_alphanumeric() => {
                    Some(u32::from(character.to_ascii_lowercase()))
                }
                _ => None,
            };
        }
        _ => return None,
    };
    Some(named)
}

/// The touch-and-slide fader of plug-in `fx`: one large control for the
/// parameter touched last, with its name and the plug-in's text. A hint
/// before anything was touched.
pub(super) fn touch_fader(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    fx: FxId,
    data: &PluginFx,
    params: &[PluginParam],
    editable: bool,
) {
    let touched = cx
        .view
        .plugins
        .touched(fx, cx.mirror.plugin(fx).and_then(|live| live.touched));
    let param = touched.and_then(|id| params.iter().find(|param| param.id == id));
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, FADER), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, radius::TILE, Token::Surface.color());
    painter.rect_stroke(
        rect,
        radius::TILE,
        Token::Hairline.hairline(),
        egui::StrokeKind::Inside,
    );
    let Some(param) = param.filter(|param| !param.read_only) else {
        paint_text(
            ui,
            rect.center(),
            Align2::CENTER_CENTER,
            "Touch a control in the plug-in's window: it comes here for fine control.",
            Role::Body,
            Token::Dim,
            rect.width() - space::S16,
        );
        return;
    };
    let value = data
        .values
        .0
        .get(&param.id)
        .copied()
        .unwrap_or(param.default);
    let reading = (cx.mirror.plugin(fx))
        .and_then(|live| live.texts.get(&param.id))
        .map_or_else(
            || format!("{value:.2}"),
            |(_, text)| super::with_unit(text, &param.unit),
        );
    let label = rect.shrink2(Vec2::new(space::S12, space::S6));
    paint_text(
        ui,
        Pos2::new(label.left(), label.top() + LINE / 2.0),
        Align2::LEFT_CENTER,
        &param.name,
        Role::Body,
        Token::Dim,
        label.width() / 2.0,
    );
    let id = Id::new(("plugin-touch-fader", fx, param.id));
    let enabled = editable && cx.online;
    if param.steps == 1 {
        let on = value >= 0.5;
        let toggle = Rect::from_min_max(Pos2::new(label.center().x, label.top()), label.max);
        if toggle_at(ui, toggle, id, &reading, enabled, on, Token::Info).clicked() {
            set(cx, fx, param.id, if on { 0.0 } else { 1.0 });
        }
        return;
    }
    paint_text(
        ui,
        Pos2::new(label.right(), label.top() + LINE / 2.0),
        Align2::RIGHT_CENTER,
        reading,
        Role::Mono,
        Token::Text,
        label.width() / 2.0,
    );
    let track = Rect::from_min_max(
        Pos2::new(label.left(), label.top() + LINE + space::S6),
        label.max,
    );
    if let Some(target) = slide(ui, id, track, value, param.steps, enabled) {
        set(cx, fx, param.id, target);
    }
}

/// The track of the touch-and-slide fader in `track`, at `value`. A drag
/// moves it relative to the value; Shift, or the pointer far above or
/// below the track, moves it at down to a tenth of the speed. Returns the
/// new value while it moves, snapped to `steps` when there are steps.
fn slide(ui: &Ui, id: Id, track: Rect, value: f32, steps: u32, enabled: bool) -> Option<f32> {
    let sense = if enabled {
        Sense::drag()
    } else {
        Sense::hover()
    };
    let response = ui.interact(track, id, sense);
    let drag_id = id.with("position");
    let mut position: f32 = ui
        .data(|data| data.get_temp(drag_id))
        .filter(|_| response.dragged())
        .unwrap_or(value);
    if response.dragged() {
        let finger = response.interact_pointer_pos().unwrap_or(track.center());
        let away = (finger.y - track.center().y).abs() / FINE_DISTANCE;
        let fine = ui.input(|input| input.modifiers.shift);
        let speed = if fine {
            0.1
        } else {
            1.0 / (1.0 + 9.0 * away.min(1.0))
        };
        position = (position + response.drag_delta().x / track.width() * speed).clamp(0.0, 1.0);
        ui.data_mut(|data| data.insert_temp(drag_id, position));
    }
    let target = if steps > 1 {
        #[allow(clippy::cast_precision_loss, reason = "step counts are small")]
        let steps = steps as f32;
        (position * steps).round() / steps
    } else {
        position
    };
    let painter = ui.painter();
    let bar = Rect::from_center_size(track.center(), Vec2::new(track.width(), 8.0));
    painter.rect_filled(bar, radius::SMALL, Token::SegmentOff.color());
    let shown = if response.dragged() { position } else { value };
    let fill = Rect::from_min_size(
        bar.min,
        Vec2::new(bar.width() * shown.clamp(0.0, 1.0), bar.height()),
    );
    painter.rect_filled(fill, radius::SMALL, Token::Info.color());
    let x = bar.left() + bar.width() * shown.clamp(0.0, 1.0);
    let thumb = Rect::from_center_size(
        Pos2::new(x, bar.center().y),
        Vec2::new(14.0, track.height()),
    );
    let token = if enabled { Token::Text } else { Token::Faint };
    painter.rect_filled(thumb, radius::SMALL, token.color());
    (response.dragged() && target.to_bits() != value.to_bits()).then_some(target)
}

/// A parameter set from the fader, which stays the touched parameter.
fn set(cx: &mut Cx<'_>, fx: FxId, param: PluginParamId, value: f32) {
    cx.set(ParamRef::Plugin(fx, param), ParamValue::Number(value));
}
