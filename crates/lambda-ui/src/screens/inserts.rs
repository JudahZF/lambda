//! What every insert position offers, on a mixer column's slot and on a
//! strip page block: the insert menu, the drag of an FX, and the popover
//! that copies an FX's values into scenes.
//!
//! The menu opens by a secondary click, a long press or the menu button of
//! the selected block. Its entries, each only where it applies: the
//! plug-in's window, Bypass, Disable, Copy, Paste FX, Paste settings,
//! Recall safe, Update in scenes…, Move left and right, and Remove. An
//! empty position has Add FX… and Paste FX.
//!
//! A drag moves an FX to an empty position of its strip, or of a strip of
//! the same width, or swaps it with an FX of its strip ([`move_insert`]).
//! With Alt (Option on macOS) held at the drop, it copies the FX to an
//! empty position, as Copy then Paste FX do. A drag starts only past
//! [`DRAG_THRESHOLD`], so a tap, a double-click and a long press stay what
//! they are.

use egui::{CornerRadius, DragAndDrop, Pos2, Response, Ui};
use lambda_model::{
    Edit, FxId, FxInstance, FxKind, InsertSlot, ParamRef, ParamValue, PresetFx, SceneId, Show,
};
use lambda_protocol::{EditorMode, EditorState, PluginRequest, Request, SceneRequest};

use crate::app::{self, Armed, Command, Cx, Overlay, Screen, Target, send_changes};
use crate::edits::{
    Copied, fx_safe, move_insert, paste_settings, replace_insert, settings_fit, with_fx_safe,
};
use crate::mirror::Notice;
use crate::screens::notice::object_name;
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{ButtonKind, button, drop_target, list_row, note, popover_title, text};
use crate::theme::{Role, Token, space};

/// How far, in points, the pointer moves from its press before a press on
/// an insert is a drag: egui's own click distance, so a press is either a
/// click or a drag.
pub const DRAG_THRESHOLD: f32 = 6.0;

/// The drag-and-drop payload of an FX drag: the position it left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DraggedFx(InsertSlot);

/// The scenes that "Update in scenes…" copies an FX's values into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScenePick {
    /// The FX instance.
    pub fx: FxId,
    /// Every scene that is not locked. Else the picked scenes.
    pub all: bool,
    /// The picked scenes, while `all` is false.
    pub picked: Vec<SceneId>,
}

/// The FX in `slot`, if any.
fn fx_in(show: &Show, slot: InsertSlot) -> Option<&FxInstance> {
    let id = show
        .strip(slot.strip)
        .ok()?
        .inserts()
        .get(usize::from(slot.index))
        .copied()??;
    show.fx(id).ok()
}

/// The FX copy in the clipboard, if it holds one.
fn copied_fx(cx: &Cx<'_>) -> Option<PresetFx> {
    match cx.view.clipboard.as_ref().map(|clip| &clip.copied) {
        Some(Copied::Insert(copy)) => Some(copy.clone()),
        _ => None,
    }
}

/// The menu, the drag and the drop of the insert position `slot` whose
/// tile, with corners `corner`, answered `response`. A secondary click or
/// a long press ([`LONG_PRESS`]) opens the menu. Returns true when one of
/// them acted, so the caller does not treat the response as a click. No
/// drag starts while a popover is open, so a long press that opens the
/// menu and then moves drags nothing.
pub fn gestures(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    response: &Response,
    (slot, corner): (InsertSlot, CornerRadius),
) -> bool {
    let moved = ui.input(|input| {
        let pointer = &input.pointer;
        pointer
            .press_origin()
            .zip(pointer.latest_pos())
            .is_some_and(|(from, to)| from.distance(to) >= DRAG_THRESHOLD)
    });
    match long_press(ui, response, moved) {
        Some(true) => {}
        Some(false) => return true,
        None if response.secondary_clicked() => {}
        None => {
            return drag_and_drop(ui, cx, show, response, (slot, corner), moved);
        }
    }
    let at = response
        .interact_pointer_pos()
        .unwrap_or_else(|| response.rect.left_bottom());
    open_menu(cx, slot, at);
    true
}

/// How long a press on an insert lasts, in seconds, before it opens the
/// insert menu.
pub const LONG_PRESS: f64 = 0.5;

/// The state of a long press on `response`: `Some(true)` in the frame that
/// a press reaches [`LONG_PRESS`] without a move, `Some(false)` while that
/// press lasts and in the frame that it ends (its release is not a tap),
/// `None` else. While a press waits, it asks for the frame at its end.
fn long_press(ui: &Ui, response: &Response, moved: bool) -> Option<bool> {
    let key = egui::Id::new("insert-long-press");
    if ui.data(|data| data.get_temp::<egui::Id>(key)) == Some(response.id) {
        if !ui.input(|input| input.pointer.any_down()) {
            ui.data_mut(|data| data.remove::<egui::Id>(key));
        }
        return Some(false);
    }
    if moved || !response.is_pointer_button_down_on() {
        return None;
    }
    let (now, start) = ui.input(|input| (input.time, input.pointer.press_start_time()));
    let left = LONG_PRESS - (now - start?);
    if left > 0.0 {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(left));
        return None;
    }
    ui.data_mut(|data| data.insert_temp(key, response.id));
    Some(true)
}

/// The drag and the drop of [`gestures`]. Returns true when one acted.
fn drag_and_drop(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    response: &Response,
    (slot, corner): (InsertSlot, CornerRadius),
    moved: bool,
) -> bool {
    let ctx = ui.ctx();
    if response.dragged()
        && moved
        && cx.online
        && cx.view.overlay.is_none()
        && fx_in(show, slot).is_some()
        && !DragAndDrop::has_any_payload(ctx)
    {
        DragAndDrop::set_payload(ctx, DraggedFx(slot));
    }
    let copy = ui.input(|input| input.modifiers.alt);
    if let Some(dragged) = response.dnd_hover_payload::<DraggedFx>()
        && let Some(words) = drop_words(show, dragged.0, slot, copy)
    {
        drop_target(ui, response.rect, corner, words);
    }
    if let Some(dragged) = response.dnd_release_payload::<DraggedFx>() {
        drop_fx(cx, show, dragged.0, slot, copy);
        return true;
    }
    response.dragged() || response.drag_stopped()
}

/// What a drop of the FX from `from` on `to` does, in words, or `None`
/// when it does nothing there.
fn drop_words(show: &Show, from: InsertSlot, to: InsertSlot, copy: bool) -> Option<&'static str> {
    let held = show
        .strip(to.strip)
        .ok()
        .and_then(|strip| strip.inserts().get(usize::from(to.index)).copied());
    if copy {
        return (held == Some(None)).then_some("Copy here");
    }
    move_insert(show, from, to)?;
    Some(if matches!(held, Some(Some(_))) {
        "Swap"
    } else {
        "Move here"
    })
}

/// Drops the FX from `from` on `to`: a copy (with Alt) into an empty
/// position, else a move or a swap. On the strip page, the dropped FX's
/// position becomes the selected insert.
fn drop_fx(cx: &mut Cx<'_>, show: &Show, from: InsertSlot, to: InsertSlot, copy: bool) {
    if drop_words(show, from, to, copy).is_none() || !cx.online {
        return;
    }
    if copy {
        let fx = fx_in(show, from).map(PresetFx::of);
        let Some(Ok(changes)) = fx.map(|fx| replace_insert(show, to, &fx)) else {
            return;
        };
        send_changes(cx, changes);
    } else if let Some(edits) = move_insert(show, from, to) {
        cx.transact(edits);
    }
    if cx.view.screen == Screen::Strip && cx.view.selected == Some(to.strip) {
        cx.view.insert = Some(to.index);
    }
}

/// Opens the insert menu of `slot` at `at`. A step of an earlier menu
/// that waited for its second click is forgotten.
pub fn open_menu(cx: &mut Cx<'_>, slot: InsertSlot, at: Pos2) {
    cx.view.armed = None;
    cx.view.overlay = Some((Overlay::SlotMenu(slot), at));
}

/// A menu row for a change that cannot be undone: the first click arms it
/// and shows `confirm`; the second returns true.
pub(super) fn two_step_row(
    cx: &mut Cx<'_>,
    ui: &mut Ui,
    this: Armed,
    label: &str,
    confirm: &str,
) -> bool {
    let confirming = cx.view.armed.as_ref() == Some(&this);
    let shown = if confirming { confirm } else { label };
    if !list_row(ui, shown, "", confirming, cx.online).clicked() {
        return false;
    }
    cx.view.armed = if confirming { None } else { Some(this) };
    confirming
}

/// Latency compensation, `✓` while on, for an FX with latency that is
/// not disabled: a native kind with latency at the show rate, or a plug-in
/// (its rack has latency). While it is off, a line says what that costs.
/// Returns true when a click sent the switch (a new plan).
fn compensation_row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, fx: &FxInstance) -> bool {
    let latency = fx.kind == FxKind::Plugin || fx.kind.latency(show.rate) > 0;
    if !latency || fx.disabled {
        return false;
    }
    let mark = if fx.uncompensated { "" } else { "✓" };
    if list_row(ui, "Latency compensation", mark, false, cx.online)
        .hint("On: the other paths wait for this FX, so every sum stays aligned")
        .clicked()
    {
        cx.transact(vec![Edit::SetFxUncompensated {
            fx: fx.id,
            uncompensated: !fx.uncompensated,
        }]);
        return true;
    }
    if fx.uncompensated {
        note(
            ui,
            "Off: the strip arrives late by this FX's latency. Where the same \
             signal reaches a sum by two paths, it can comb.",
            Token::Warn,
        );
    }
    false
}

/// The insert menu of `slot`. Returns the overlay that shows next: the
/// menu itself, another popover, or none when the menu closes.
#[allow(clippy::too_many_lines, reason = "the rows of the insert menu")]
pub fn menu(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, slot: InsertSlot) -> Option<Overlay> {
    let strip = object_name(Some(show), &[], slot.strip.into());
    let title = format!("Insert {}", u16::from(slot.index) + 1);
    let Some(fx) = fx_in(show, slot) else {
        popover_title(ui, &title, &strip);
        return empty_menu(ui, cx, show, slot);
    };
    popover_title(ui, &title, &format!("{} · {strip}", fx.name()));
    ui.spacing_mut().item_spacing.y = 0.0;
    let online = cx.online;
    let id = fx.id;
    if editor_rows(ui, cx, show, slot, fx) {
        return None;
    }
    // A disabled FX has no bypass to hear; a placeholder's is read-only.
    let bypass = if fx.bypass { "In" } else { "Bypass" };
    let runs = super::strip::runs_instance(cx, show, fx);
    if !fx.disabled && list_row(ui, bypass, "", false, online && runs).clicked() {
        cx.set(ParamRef::FxBypass(id), ParamValue::Switch(!fx.bypass));
        return None;
    }
    let (disable, detail) = if fx.disabled {
        ("Enable", "")
    } else {
        ("Disable", "No DSP, no latency")
    };
    if list_row(ui, disable, detail, false, online).clicked() {
        cx.transact(vec![Edit::SetFxDisabled {
            fx: id,
            disabled: !fx.disabled,
        }]);
        return None;
    }
    // The presets of the kind, also from the mixer without the card.
    if fx.kind != FxKind::Plugin {
        let row = list_row(ui, "Library…", "Presets", false, online);
        if row.clicked() {
            super::library::open(
                cx.view,
                Overlay::FxLibrary(slot),
                row.rect.left_bottom(),
                lambda_protocol::PresetFilter::Kind(fx.kind),
                Some(lambda_model::PresetFx::of(fx)),
                None,
            );
            return Some(Overlay::FxLibrary(slot));
        }
    }
    if compensation_row(ui, cx, show, fx) {
        return None;
    }
    if list_row(ui, "Copy", "", false, true).clicked() {
        copy(cx, show, slot);
        return None;
    }
    if fx.kind == FxKind::Plugin && fx.plugin.as_ref().is_some_and(|data| data.state.is_empty()) {
        note(
            ui,
            "Its state is not stored in the show: a copy holds its values only.",
            Token::Dim,
        );
    }
    if let Some(copy) = copied_fx(cx) {
        let replace = Armed::ReplaceFx(slot);
        if two_step_row(cx, ui, replace, "Paste FX", "Confirm: replaces this FX") {
            paste_fx(cx, show, slot, &copy);
            return None;
        }
        if settings_fit(fx, &copy) && list_row(ui, "Paste settings", "", false, online).clicked() {
            if let Some(changes) = paste_settings(fx, &copy) {
                send_changes(cx, changes);
            }
            return None;
        }
    }
    let safe = fx_safe(&show.safes, id);
    let mark = if safe { "✓" } else { "" };
    if list_row(ui, "Recall safe", mark, false, online)
        .hint("No scene recall changes this FX")
        .clicked()
    {
        let safes = with_fx_safe(&show.safes, id, !safe);
        let request = Request::Scene(SceneRequest::Safes(safes));
        cx.commands.push(Command::Request(request));
        return None;
    }
    if !show.scenes.is_empty() && list_row(ui, "Update in scenes…", "", false, online).clicked() {
        let pick = ScenePick {
            fx: id,
            all: true,
            picked: Vec::new(),
        };
        return Some(Overlay::UpdateInScenes(pick));
    }
    for (label, step) in [("Move left", -1), ("Move right", 1)] {
        let to = slot
            .index
            .checked_add_signed(step)
            .map(|index| InsertSlot { index, ..slot });
        let edits = to.and_then(|to| move_insert(show, slot, to));
        if let (Some(to), Some(edits)) = (to, edits)
            && list_row(ui, label, "", false, online).clicked()
        {
            cx.transact(edits);
            if cx.view.selected == Some(slot.strip) && cx.view.insert == Some(slot.index) {
                cx.view.insert = Some(to.index);
            }
            return None;
        }
    }
    if two_step_row(cx, ui, Armed::RemoveFx(id), "Remove", "Confirm remove") {
        cx.transact(vec![Edit::RemoveFx(id)]);
        return None;
    }
    Some(Overlay::SlotMenu(slot))
}

/// Open editor or Close editor: for a plug-in that runs, when the engine
/// shows editors and the plug-in did not say that it has none. Then, on
/// the open card of a plug-in whose editor the engine streams,
/// "Parameters" (`✓` while on): the card shows the parameter list in place
/// of the editor, as the card has no tabs. Returns true after a click.
fn editor_rows(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    slot: InsertSlot,
    fx: &FxInstance,
) -> bool {
    let mode = cx
        .mirror
        .capabilities()
        .and_then(|caps| caps.plugin_editors);
    if mode.is_none()
        || fx.kind != FxKind::Plugin
        || fx.disabled
        || !super::strip::runs_instance(cx, show, fx)
    {
        return false;
    }
    let state = cx.mirror.plugin(fx.id).map(|live| &live.editor);
    let (label, request) = match state {
        Some(EditorState::None) => return false,
        Some(EditorState::Open | EditorState::OnScreen) => {
            ("Close editor", PluginRequest::CloseEditor(fx.id))
        }
        _ => ("Open editor", PluginRequest::OpenEditor(fx.id)),
    };
    if list_row(ui, label, "", false, cx.online).clicked() {
        cx.view.plugins.ask(request, &mut cx.commands);
        return true;
    }
    let card = cx.view.screen == Screen::Strip
        && cx.view.selected == Some(slot.strip)
        && cx.view.insert == Some(slot.index);
    if !card || mode != Some(EditorMode::Stream) || state.is_none() {
        return false;
    }
    let mark = if cx.view.plugins.parameters {
        "✓"
    } else {
        ""
    };
    let row = list_row(ui, "Parameters", mark, false, true)
        .hint("The card shows the parameters, the latency and the costs in place of the editor");
    if row.clicked() {
        cx.view.plugins.parameters = !cx.view.plugins.parameters;
    }
    row.clicked()
}

/// The menu of an empty position: Add FX… and, with an FX copied, Paste
/// FX.
fn empty_menu(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, slot: InsertSlot) -> Option<Overlay> {
    ui.spacing_mut().item_spacing.y = 0.0;
    if list_row(ui, "Add FX…", "", false, cx.online).clicked() {
        return Some(Overlay::FxPicker(slot));
    }
    if let Some(copy) = copied_fx(cx)
        && list_row(ui, "Paste FX", "", false, cx.online).clicked()
    {
        paste_fx(cx, show, slot, &copy);
        return None;
    }
    Some(Overlay::SlotMenu(slot))
}

/// Copies the FX in `slot` into the clipboard and says so on the banner.
fn copy(cx: &mut Cx<'_>, show: &Show, slot: InsertSlot) {
    let (line, refused) = match app::copy(cx.view, show, Target::Insert(slot)) {
        Ok(line) => (line, false),
        Err(line) => (line, true),
    };
    cx.commands.push(Command::Note(Notice::Note {
        title: "Copy",
        line,
        refused,
    }));
}

/// Puts a new FX with the copy's settings in `slot`, in place of the FX
/// there, and says so on the banner.
fn paste_fx(cx: &mut Cx<'_>, show: &Show, slot: InsertSlot, copy: &PresetFx) {
    let Ok(changes) = replace_insert(show, slot, copy) else {
        return;
    };
    send_changes(cx, changes);
    if cx.view.selected == Some(slot.strip) {
        cx.view.insert = Some(slot.index);
    }
}

/// The popover of "Update in scenes…": All scenes, or the scenes that the
/// operator picks (a locked scene shows, but cannot be picked), the count
/// that changes, and Apply. Returns false when it closes.
pub fn update_in_scenes(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, pick: &mut ScenePick) -> bool {
    let Ok(fx) = show.fx(pick.fx) else {
        return false;
    };
    popover_title(ui, "Update in scenes", fx.name());
    text(
        ui,
        "Copies this FX's values, as they are now, into scenes.",
        Role::Body,
        Token::Dim,
    );
    ui.add_space(space::S8);
    let mut scenes: Vec<_> = show.scenes.iter().collect();
    scenes.sort_by_key(|scene| scene.number);
    let locked = scenes.iter().filter(|scene| scene.locked).count();
    ui.spacing_mut().item_spacing.y = 0.0;
    if list_row(ui, "All scenes", "", pick.all, true).clicked() {
        pick.all = true;
        pick.picked.clear();
    }
    egui::ScrollArea::vertical()
        .max_height(240.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for scene in &scenes {
                let label = format!("{} {}", scene.number, scene.name);
                let detail = if scene.locked { "Locked" } else { "" };
                let on = !pick.all && pick.picked.contains(&scene.id);
                if list_row(ui, &label, detail, on, !scene.locked).clicked() {
                    pick.all = false;
                    if on {
                        pick.picked.retain(|id| *id != scene.id);
                    } else {
                        pick.picked.push(scene.id);
                    }
                }
            }
        });
    let count = if pick.all {
        scenes.len() - locked
    } else {
        pick.picked.len()
    };
    let skipped = if pick.all { locked } else { 0 };
    ui.add_space(space::S8);
    text(
        ui,
        update_line("Updates", count, skipped),
        Role::Body,
        Token::Text,
    );
    ui.add_space(space::S8);
    let mut open = true;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if button(ui, "Apply", ButtonKind::Primary, cx.online && count > 0).clicked() {
            // One request for every scene tool: the engine writes the
            // bodies on its storage thread (Scenes, Update across scenes).
            let scenes = if pick.all {
                lambda_model::SceneSet::All
            } else {
                lambda_model::SceneSet::Only(pick.picked.clone())
            };
            let part = lambda_model::RecallScope(vec![lambda_model::ScopeRule {
                strips: lambda_model::StripSet::Fx(pick.fx),
                groups: lambda_model::GroupSet::INSERTS,
            }]);
            let request = Request::Scene(SceneRequest::Capture(lambda_protocol::SceneCapture {
                part,
                scenes,
                reference: None,
            }));
            // The banner says what was done once the engine answers.
            let done = Notice::Note {
                title: "Update in scenes",
                line: update_line("Updated", count, skipped),
                refused: false,
            };
            cx.commands.push(Command::Noted(request, done));
            open = false;
        }
        if button(ui, "Cancel", ButtonKind::Ghost, true).clicked() {
            open = false;
        }
    });
    open
}

/// `Updated 3 scenes, 1 locked scene skipped.`, with `verb` first.
fn update_line(verb: &str, count: usize, skipped: usize) -> String {
    let scenes = |count: usize, what: &str| match count {
        1 => format!("1 {what}scene"),
        count => format!("{count} {what}scenes"),
    };
    if skipped == 0 {
        format!("{verb} {}.", scenes(count, ""))
    } else {
        format!(
            "{verb} {}, {} skipped.",
            scenes(count, ""),
            scenes(skipped, "locked ")
        )
    }
}
