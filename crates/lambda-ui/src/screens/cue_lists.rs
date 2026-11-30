//! The Cue lists tab of the Scenes screen: the show's cue lists, and the
//! editor of one list: its name, Active, Remove, and its cues, each with
//! a cue number (such as `12.5`), a name, its scene, Up, Down and Remove.
//! "Add scene" puts the selected scene at the end, so a scene can be in a
//! list more than once and in several lists.
//!
//! A list is a show object: each change is one `PutCueList` edit, and the
//! list shows what the engine committed. Up and Down move a cue by touch
//! as by mouse.

use egui::{Ui, Vec2};
use lambda_model::{CueList, CueListId, Edit, ListCue, ListCueId, MAX_CUES, Scene, Show};
use lambda_protocol::SceneRequest;

use super::scenes::request;
use crate::app::{Armed, Cx};
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    ButtonKind, action_toggle, button, cell, list_row, note, number, section, text, text_field,
    two_step,
};
use crate::theme::{CONTROL, Role, Token, least, space};

/// A text field of the editor that the operator types in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    /// The name of a list.
    List(CueListId),
    /// The number of a cue.
    Number(ListCueId),
    /// The name of a cue.
    Name(ListCueId),
}

/// The drafts of the cue list editor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListsDraft {
    /// The list that the editor shows.
    pub editing: Option<CueListId>,
    /// The field that the operator types in, and its text.
    pub typed: Option<(Field, String)>,
    /// The cue that "Move to…" moves, and the place typed for it (1 is
    /// the top).
    pub moving: Option<(ListCueId, usize)>,
}

/// A text field that commits on Enter or when it loses focus. Returns the
/// new text then, when it differs from `value`.
fn field(
    ui: &mut Ui,
    typed: &mut Option<(Field, String)>,
    key: Field,
    value: &str,
    (hint, width): (&str, f32),
) -> Option<String> {
    let mut text = match typed {
        Some((at, text)) if *at == key => text.clone(),
        _ => value.to_owned(),
    };
    let response = text_field(ui, &mut text, hint, width);
    if response.has_focus() {
        *typed = Some((key, text.clone()));
    }
    if response.lost_focus() {
        typed.take_if(|(at, _)| *at == key);
        let text = text.trim();
        return (text != value).then(|| text.to_owned());
    }
    None
}

/// Draws the cue lists and the editor of one; `selected` is the scene that
/// "Add scene" adds.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, selected: Option<&Scene>) {
    let online = cx.online;
    section(ui, "Cue lists");
    note(
        ui,
        "A cue list holds scenes in any order, each as a cue with a number and a name. While a list is active, Go, Next and Previous follow it, on every client, MIDI, OSC and the control surface.",
        Token::Dim,
    );
    ui.spacing_mut().item_spacing.y = 0.0;
    let editing = cx.view.scenes.lists.editing;
    for list in &show.cue_lists {
        let active = show.pointers.list == Some(list.id);
        let cues = match list.cues.len() {
            1 => "1 cue".to_owned(),
            count => format!("{count} cues"),
        };
        let detail = if active {
            format!("{cues} · Active")
        } else {
            cues
        };
        if list_row(ui, &list.name, &detail, editing == Some(list.id), true).clicked() {
            cx.view.scenes.lists.editing = Some(list.id);
        }
    }
    ui.spacing_mut().item_spacing.y = space::S4;
    if show.cue_lists.is_empty() {
        text(ui, "No cue lists yet.", Role::Body, Token::Dim);
    }
    ui.add_space(space::S8);
    let room = show.cue_lists.len() < lambda_model::MAX_CUE_LISTS;
    if button(ui, "New cue list", ButtonKind::Outline, online && room).clicked() {
        let id = CueListId::generate();
        let list = CueList {
            id,
            name: format!("List {}", show.cue_lists.len() + 1),
            cues: Vec::new(),
        };
        cx.transact(vec![Edit::PutCueList(list)]);
        cx.view.scenes.lists.editing = Some(id);
    }
    let list = (cx.view.scenes.lists.editing).and_then(|id| show.cue_list(id).ok());
    if let Some(list) = list {
        editor(ui, cx, show, list, selected);
    }
}

/// The editor of `list`.
fn editor(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, list: &CueList, selected: Option<&Scene>) {
    let online = cx.online;
    section(ui, &list.name);
    let put = |cues: Vec<ListCue>| {
        Edit::PutCueList(CueList {
            cues,
            ..list.clone()
        })
    };
    let mut edit = None;
    let width = ui.available_width().min(280.0);
    let typed = &mut cx.view.scenes.lists.typed;
    if let Some(name) = field(
        ui,
        typed,
        Field::List(list.id),
        &list.name,
        ("List name", width),
    ) && !name.is_empty()
    {
        edit = Some(Edit::PutCueList(CueList {
            name,
            ..list.clone()
        }));
    }
    ui.add_space(space::S4);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        let active = show.pointers.list == Some(list.id);
        let hint = "While on, Go, Next and Previous follow this list, from its first cue.";
        // As high as the actions beside it.
        if action_toggle(ui, "Active", online, active, Token::Accent)
            .hint(hint)
            .clicked()
        {
            let list = (!active).then_some(list.id);
            request(cx, SceneRequest::ActivateList(list));
        }
        let room = list.cues.len() < MAX_CUES;
        if let Some(scene) = selected {
            let label = format!("Add scene {} {}", scene.number, scene.name);
            if button(ui, &label, ButtonKind::Outline, online && room).clicked() {
                let mut cues = list.cues.clone();
                cues.push(ListCue {
                    id: ListCueId::generate(),
                    scene: scene.id,
                    number: String::new(),
                    name: String::new(),
                });
                edit = Some(put(cues));
            }
        }
        if two_step(
            ui,
            &mut cx.view.armed,
            Armed::RemoveCueList(list.id),
            "Remove list",
            "Confirm remove",
            online,
        ) {
            edit = Some(Edit::RemoveCueList(list.id));
            cx.view.scenes.lists.editing = None;
        }
    });
    if selected.is_none() {
        note(ui, "Store a scene to add it to the list.", Token::Dim);
    }
    ui.add_space(space::S8);
    // The rows scroll across on a narrow screen, so the columns stay.
    egui::ScrollArea::horizontal()
        .id_salt("cue-rows")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for at in 0..list.cues.len() {
                if let Some(cues) = cue_row(ui, cx, show, list, at) {
                    edit = Some(put(cues));
                }
            }
        });
    if list.cues.is_empty() {
        text(ui, "No cues yet.", Role::Body, Token::Dim);
    }
    if let Some(edit) = edit {
        cx.transact(vec![edit]);
    }
}

/// The widths of the columns of a cue row: place, number, name, scene,
/// Up, Down and Remove. Each control keeps its column whatever the texts.
const COLUMNS: [f32; 8] = [40.0, 84.0, 180.0, 200.0, 64.0, 80.0, 112.0, 160.0];

/// Draws `add` in a column of `width`, as high as a control, at the
/// left of it.
fn column(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    let height = CONTROL;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::hover());
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    add(&mut cell);
}

/// The row of the cue at `at` of `list`, in fixed columns: its place,
/// number, name, scene, Up, Down, "Move to…" and Remove (a second click
/// confirms); where they do not fit, the scene and the actions on a
/// second line. Returns the list's cues after a change.
#[allow(clippy::too_many_lines, reason = "one row of fixed columns")]
fn cue_row(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    list: &CueList,
    at: usize,
) -> Option<Vec<ListCue>> {
    let online = cx.online;
    let cue = &list.cues[at];
    let scene = show.scene(cue.scene).ok();
    let scene_name = scene.map_or_else(
        || "Missing scene".to_owned(),
        |s| format!("Scene {} {}", s.number, s.name),
    );
    let [
        place_width,
        number_width,
        name_width,
        scene_width,
        up,
        down,
        move_to,
        remove,
    ] = COLUMNS;
    let mut changed = None;
    let narrow = ui.available_width() < COLUMNS.iter().sum::<f32>() + space::S4 * 7.0;
    // The scene, Up, Down, "Move to…" and Remove.
    let rest = |ui: &mut Ui, cx: &mut Cx<'_>, changed: &mut Option<Vec<ListCue>>| {
        column(ui, scene_width, |ui| {
            cell(ui, &scene_name, scene_width, Role::Body, Token::Dim);
        });
        for (label, to, width) in [("Up", at.checked_sub(1), up), ("Down", Some(at + 1), down)] {
            let to = to.filter(|to| *to < list.cues.len());
            column(ui, width, |ui| {
                if button(ui, label, ButtonKind::Outline, online && to.is_some()).clicked()
                    && let Some(to) = to
                {
                    let mut cues = list.cues.clone();
                    cues.swap(at, to);
                    *changed = Some(cues);
                }
            });
        }
        column(ui, move_to, |ui| {
            let moving = cx
                .view
                .scenes
                .lists
                .moving
                .is_some_and(|(id, _)| id == cue.id);
            let hint = "Moves this cue to a place that you type.";
            if button(
                ui,
                "Move to…",
                ButtonKind::Outline,
                online && list.cues.len() > 1,
            )
            .hint(hint)
            .clicked()
            {
                cx.view.scenes.lists.moving = (!moving).then_some((cue.id, at + 1));
            }
        });
        column(ui, remove, |ui| {
            let armed = Armed::RemoveCue(cue.id);
            if two_step(
                ui,
                &mut cx.view.armed,
                armed,
                "Remove",
                "Confirm remove",
                online,
            ) {
                let mut cues = list.cues.clone();
                cues.remove(at);
                *changed = Some(cues);
            }
        });
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        column(ui, place_width, |ui| {
            text(ui, format!("{}.", at + 1), Role::Mono, Token::Dim);
        });
        let typed = &mut cx.view.scenes.lists.typed;
        let mut number = None;
        column(ui, number_width, |ui| {
            let at = ("No.", number_width - space::S16);
            number = field(ui, typed, Field::Number(cue.id), &cue.number, at);
        });
        let mut name = None;
        let hint = scene.map_or("Cue name", |scene| scene.name.as_str());
        column(ui, name_width, |ui| {
            let at = (hint, name_width - space::S16);
            name = field(ui, typed, Field::Name(cue.id), &cue.name, at);
        });
        if number.is_some() || name.is_some() {
            let mut cues = list.cues.clone();
            cues[at] = ListCue {
                number: number.unwrap_or_else(|| cue.number.clone()),
                name: name.unwrap_or_else(|| cue.name.clone()),
                ..cue.clone()
            };
            changed = Some(cues);
        }
        if !narrow {
            rest(ui, cx, &mut changed);
        }
    });
    if narrow {
        // Too narrow for one line (a tablet's right pane): the
        // scene and the actions take a second line under the fields.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
            ui.add_space(place_width);
            rest(ui, cx, &mut changed);
        });
    }
    if let Some(cues) = move_line(ui, cx, list, at, place_width) {
        changed = Some(cues);
    }
    changed
}

/// The line of "Move to…" under the row of the cue at `at`, while it is
/// open: the place to type, Move (or Enter) and Cancel. Returns the
/// list's cues after a move.
fn move_line(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    list: &CueList,
    at: usize,
    indent: f32,
) -> Option<Vec<ListCue>> {
    let cue = &list.cues[at];
    let (_, mut place) = (cx.view.scenes.lists.moving).filter(|(id, _)| *id == cue.id)?;
    let mut done = false;
    let mut cancel = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        column(ui, indent, |_| {});
        text(
            ui,
            format!("Move cue {} to place", at + 1),
            Role::Body,
            Token::Text,
        );
        let width = least(Vec2::new(56.0, 0.0)).x;
        let field = number(ui, "Place", &mut place, 1..=list.cues.len(), 1.0, width);
        // Enter on the number pad sets the place and moves the cue.
        let entered = field.changed() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        text(
            ui,
            format!("of {}", list.cues.len()),
            Role::Body,
            Token::Dim,
        );
        done = entered || button(ui, "Move", ButtonKind::Outline, cx.online).clicked();
        cancel = button(ui, "Cancel", ButtonKind::Ghost, true).clicked();
    });
    cx.view.scenes.lists.moving = (!done && !cancel).then_some((cue.id, place));
    (done && place != at + 1).then(|| {
        let mut cues = list.cues.clone();
        let moved = cues.remove(at);
        cues.insert((place - 1).min(cues.len()), moved);
        cues
    })
}
