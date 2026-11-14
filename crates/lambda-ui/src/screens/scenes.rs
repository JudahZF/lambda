//! Scenes: Go, Previous, Next and Undo recall; the scene list with the
//! last and the next scene; store, update and recall; notes, the lock and
//! the ramp time; and the recall scope editor for a scene's scope and the
//! show's recall safes, with their FX rules (shown and removed here, added
//! from an insert).
//!
//! The engine runs every scene request and sends the result back as a
//! delta, so the screen always shows the engine's state.

use egui::{Rect, Sense, StrokeKind, Ui, Vec2};
use lambda_model::{Edit, FxId, ParamGroup, Ramp, RecallScope, Scene, SceneId, Show, StripRef};
use lambda_protocol::{Request, SceneRequest};

use crate::app::{Armed, Command, Cx};
use crate::scope::ScopeGrid;
use crate::screens::strip::width_name;
use crate::theme::widgets::{
    action, cell, large_button, list_row, note, number, paint_state, section, text, text_field,
    toggle, two_step,
};
use crate::theme::{HAIRLINE, LINE, ROW, Role, Token, space};

/// The width of the list and detail columns.
const COLUMN: f32 = 300.0;
/// The width of the strip names in the scope editor.
const NAME: f32 = 160.0;
/// The width of a group column in the scope editor.
const GROUP: f32 = 64.0;
/// The ramp times that the ramp row offers, in milliseconds.
const RAMPS: [u32; 7] = [0, 500, 1_000, 2_000, 3_000, 5_000, 10_000];
/// The width of the pointer words (`Next`, `Last`) at the left of a row.
const MARK: f32 = 76.0;
/// Why a control of a locked scene does nothing.
const LOCKED: &str = "This scene is locked. Unlock it to update it, change its scope or remove it.";

/// Which scope the editor shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScopeOf {
    /// The selected scene's scope: what it stores and recalls.
    #[default]
    Scene,
    /// The show's recall safes: what no recall changes.
    Safes,
}

/// The name and number draft while the operator edits a scene.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneDraft {
    /// The scene.
    pub scene: SceneId,
    /// The name.
    pub name: String,
    /// The scene number.
    pub number: u16,
}

/// The state of the Scenes screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScenesView {
    /// The selected scene. Until it exists (a store waits for the
    /// engine), the screen shows the first scene.
    pub selected: Option<SceneId>,
    /// The scope that the editor shows.
    pub scope: ScopeOf,
    /// The name for the next stored scene. Empty: `Scene n`.
    pub new_name: String,
    /// The draft while the operator renames a scene.
    pub draft: Option<SceneDraft>,
    /// The notes field: the scene and the text, which commits on Enter or
    /// when the field loses focus.
    pub notes: Option<(SceneId, String)>,
}

/// A ramp time as operators read it: `Cut`, `500 ms`, `2.0 s`.
pub fn ramp_label(ramp: Ramp) -> String {
    match ramp.ms() {
        0 => "Cut".to_owned(),
        ms if ms < 1_000 => format!("{ms} ms"),
        ms => format!("{:.1} s", f64::from(ms) / 1_000.0),
    }
}

/// The column label of a parameter group.
pub const fn group_name(group: ParamGroup) -> &'static str {
    match group {
        ParamGroup::Input => "Input",
        ParamGroup::Inserts => "Inserts",
        ParamGroup::FaderMute => "Fader",
        ParamGroup::Sends => "Sends",
        ParamGroup::Pan => "Pan",
        ParamGroup::Groups => "Groups",
        ParamGroup::Preamps => "Preamps",
    }
}

/// Draws the Scenes screen.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>) {
    let Some(show) = cx.mirror.show() else {
        text(ui, "No show yet.", Role::Body, Token::Dim);
        return;
    };
    let selected = cx
        .view
        .scenes
        .selected
        .and_then(|id| show.scene(id).ok())
        .or_else(|| show.scenes.first());
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.add_space(space::S16);
                ui.spacing_mut().item_spacing.x = space::S24;
                ui.vertical(|ui| {
                    ui.set_width(COLUMN);
                    list(ui, cx, show, selected.map(|scene| scene.id));
                });
                ui.vertical(|ui| {
                    ui.set_width(COLUMN);
                    if let Some(scene) = selected {
                        detail(ui, cx, show, scene);
                    } else {
                        section(ui, "Scene");
                        text(ui, "No scenes yet.", Role::Body, Token::Dim);
                    }
                });
                ui.vertical(|ui| {
                    scope_editor(ui, cx, show, selected);
                });
            });
            ui.add_space(space::S24);
        });
}

fn request(cx: &mut Cx<'_>, request: SceneRequest) {
    cx.commands.push(Command::Request(Request::Scene(request)));
}

/// Go, Previous, Next and Undo recall. Go names the next scene.
fn go(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let online = cx.online;
    let pointers = show.pointers;
    let next = pointers.next.and_then(|id| show.scene(id).ok());
    let label = next.map_or_else(
        || "Go".to_owned(),
        |scene| format!("Go: {} {}", scene.number, scene.name),
    );
    let hint = if next.is_some() {
        "Recalls the next scene, then makes the scene after it the next one."
    } else {
        "No next scene. Choose one with Next, or with Set as next on a scene."
    };
    if large_button(ui, &label, COLUMN, online && next.is_some())
        .on_hover_text(hint)
        .clicked()
    {
        request(cx, SceneRequest::Go);
    }
    ui.add_space(space::S4);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        if action(ui, "Previous", online, false).clicked() {
            request(cx, SceneRequest::Previous);
        }
        if action(ui, "Next", online, false).clicked() {
            request(cx, SceneRequest::Next);
        }
        ui.add_space(space::S8);
        let hint = if pointers.undo {
            "Sets back what the last recall changed, over its ramp time, also values changed since."
        } else {
            "No recall to undo."
        };
        if action(ui, "Undo recall", online && pointers.undo, false)
            .on_hover_text(hint)
            .clicked()
        {
            request(cx, SceneRequest::Undo);
        }
    });
}

/// Go, the scene list in number order with the last and the next scene in
/// words, and the store form.
fn list(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, shown: Option<SceneId>) {
    section(ui, "Scenes");
    go(ui, cx, show);
    ui.add_space(space::S12);
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut scenes: Vec<&Scene> = show.scenes.iter().collect();
    scenes.sort_by_key(|scene| scene.number);
    let pointers = show.pointers;
    for scene in scenes {
        let mark = match (
            pointers.last == Some(scene.id),
            pointers.next == Some(scene.id),
        ) {
            (true, true) => Some((Token::Accent, "Last, next", Token::Text)),
            (false, true) => Some((Token::Accent, "Next", Token::Text)),
            (true, false) => Some((Token::Success, "Last", Token::Dim)),
            (false, false) => None,
        };
        let label = format!("{:>3}  {}", scene.number, scene.name);
        let detail = if scene.locked {
            format!("Locked · {}", ramp_label(scene.ramp))
        } else {
            ramp_label(scene.ramp)
        };
        let current = shown == Some(scene.id);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let (rect, _) = ui.allocate_exact_size(Vec2::new(MARK, ROW), Sense::hover());
            if let Some((dot, word, token)) = mark {
                paint_state(ui, rect.left(), rect.center().y, dot, word, token, MARK);
            }
            if list_row(ui, &label, &detail, current, true).clicked() {
                cx.view.scenes.selected = Some(scene.id);
            }
        });
    }
    let number = show
        .scenes
        .iter()
        .map(|scene| scene.number)
        .max()
        .map_or(1, |n| n.saturating_add(1));
    ui.add_space(space::S12);
    ui.spacing_mut().item_spacing.y = space::S4;
    text(ui, "Store the current mix", Role::Label, Token::Dim);
    ui.horizontal(|ui| {
        let hint = format!("Scene {number}");
        text_field(ui, &mut cx.view.scenes.new_name, &hint, COLUMN - 72.0);
        if action(ui, "Store", cx.online, false).clicked() {
            let name = match cx.view.scenes.new_name.trim() {
                "" => hint,
                name => name.to_owned(),
            };
            let id = SceneId::generate();
            request(
                cx,
                SceneRequest::Store {
                    id,
                    number,
                    name,
                    ramp: Ramp::ZERO,
                    scope: RecallScope::everything(),
                },
            );
            cx.view.scenes.new_name.clear();
            cx.view.scenes.selected = Some(id);
        }
    });
    note(
        ui,
        "A new scene stores every group of every strip. Narrow its scope at the right.",
        Token::Dim,
    );
}

/// The selected scene: its name, the actions, the notes, the lock and the
/// ramp time.
fn detail(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, scene: &Scene) {
    let online = cx.online;
    section(ui, &format!("Scene {}", scene.number));
    let editing = &mut cx.view.scenes.draft;
    if let Some(draft) = editing.as_mut().filter(|draft| draft.scene == scene.id) {
        let mut done = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            number(ui, &mut draft.number, 0..=u16::MAX, 56.0);
            text_field(ui, &mut draft.name, "Scene name", COLUMN - 64.0);
        });
        ui.add_space(space::S4);
        ui.horizontal(|ui| {
            done = action(ui, "Done", online, false).clicked();
            cancel = action(ui, "Cancel", true, false).clicked();
        });
        if done {
            let name = draft.name.trim().to_owned();
            let changed = Scene {
                name: if name.is_empty() {
                    scene.name.clone()
                } else {
                    name
                },
                number: draft.number,
                ..scene.clone()
            };
            if changed != *scene {
                cx.transact(vec![Edit::PutScene(changed)]);
            }
            cx.view.scenes.draft = None;
        } else if cancel {
            cx.view.scenes.draft = None;
        }
    } else {
        text(ui, &scene.name, Role::Title, Token::Text);
        text(
            ui,
            format!("{} stored values", scene.values.len()),
            Role::Body,
            Token::Dim,
        );
    }
    ui.add_space(space::S8);
    actions(ui, cx, show, scene);
    section(ui, "Notes");
    notes(ui, cx, show, scene);
    ui.add_space(space::S8);
    let lock = toggle(ui, "Locked", online, scene.locked, Token::Warn, None).on_hover_text(
        "A locked scene keeps its stored values and its scope, and cannot be removed.",
    );
    if lock.clicked() {
        cx.transact(vec![Edit::PutScene(Scene {
            locked: !scene.locked,
            ..scene.clone()
        })]);
    }
    section(ui, "Ramp");
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        for ms in RAMPS {
            let ramp = Ramp::from_ms(ms).unwrap_or(Ramp::ZERO);
            let on = scene.ramp == ramp;
            if toggle(ui, &ramp_label(ramp), online, on, Token::Text, None).clicked() && !on {
                cx.transact(vec![Edit::PutScene(Scene {
                    ramp,
                    ..scene.clone()
                })]);
            }
        }
        if !RAMPS.contains(&scene.ramp.ms()) {
            toggle(ui, &ramp_label(scene.ramp), online, true, Token::Text, None);
        }
    });
    ui.add_space(space::S8);
    note(
        ui,
        "Levels ramp over this time. A mute that turns on changes at once; other switches change at the end.",
        Token::Dim,
    );
}

/// The notes field of `scene`. It commits on Enter or when it loses
/// focus; a draft of another scene commits to that scene first.
fn notes(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, scene: &Scene) {
    let view = &mut cx.view.scenes;
    let other = view.notes.take_if(|(id, _)| *id != scene.id);
    let draft = view
        .notes
        .get_or_insert_with(|| (scene.id, scene.notes.clone()));
    let response = text_field(ui, &mut draft.1, "Notes for the operator", COLUMN);
    let typed = draft.1.clone();
    if !response.has_focus() && !response.lost_focus() {
        draft.1.clone_from(&scene.notes);
    }
    let commits = other
        .into_iter()
        .chain(response.lost_focus().then_some((scene.id, typed)));
    for (id, text) in commits {
        let text = text.trim();
        if let Ok(scene) = show.scene(id)
            && scene.notes != text
        {
            cx.transact(vec![Edit::PutScene(Scene {
                notes: text.to_owned(),
                ..scene.clone()
            })]);
        }
    }
}

/// Recall, Set as next, Update, Rename and Remove. Update and Remove
/// change what cannot be undone, so each needs a second click; a locked
/// scene has neither.
fn actions(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, scene: &Scene) {
    let online = cx.online;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        if toggle(ui, "Recall", online, false, Token::Text, Some(72.0)).clicked() {
            request(cx, SceneRequest::Recall(scene.id));
        }
        let is_next = show.pointers.next == Some(scene.id);
        if action(ui, "Set as next", online && !is_next, false).clicked() {
            request(cx, SceneRequest::SetNext(Some(scene.id)));
        }
    });
    ui.add_space(space::S4);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        let update = Armed::UpdateScene(scene.id);
        if scene.locked {
            action(ui, "Update", false, false).on_hover_text(LOCKED);
        } else if two_step(
            ui,
            &mut cx.view.armed,
            update,
            "Update",
            "Confirm update",
            online,
        ) {
            request(cx, SceneRequest::Update(scene.id));
        }
        if action(ui, "Rename", online, false).clicked() {
            cx.view.scenes.draft = Some(SceneDraft {
                scene: scene.id,
                name: scene.name.clone(),
                number: scene.number,
            });
        }
        let remove = Armed::RemoveScene(scene.id);
        if scene.locked {
            action(ui, "Remove", false, false).on_hover_text(LOCKED);
        } else if two_step(
            ui,
            &mut cx.view.armed,
            remove,
            "Remove",
            "Confirm remove",
            online,
        ) {
            cx.transact(vec![Edit::RemoveScene(scene.id)]);
        }
    });
    if cx.view.armed == Some(Armed::UpdateScene(scene.id)) {
        ui.add_space(space::S4);
        note(
            ui,
            "Update replaces the stored values with the current mix. Esc cancels.",
            Token::Warn,
        );
    }
}

/// The state of one cell of the scope editor.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    Off,
    On,
    /// On through the every-strip row; not changeable here.
    Covered,
}

/// One cell of the scope editor: a filled box when on. A cell that is not
/// `enabled` does not react.
fn mark(ui: &mut Ui, mark: Mark, lit: Token, label: &str, enabled: bool) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(GROUP, LINE + HAIRLINE * 2.0), sense);
    if ui.is_rect_visible(rect) {
        let inner = Rect::from_center_size(rect.center(), Vec2::new(GROUP - space::S16, 10.0));
        let painter = ui.painter();
        match mark {
            Mark::On => {
                painter.rect_filled(inner, 0.0, lit.color());
            }
            Mark::Covered => {
                painter.rect_filled(inner, 0.0, Token::Faint.color());
            }
            Mark::Off => {
                let border = if enabled && response.hovered() {
                    Token::Dim
                } else {
                    Token::Faint
                };
                painter.rect_stroke(inner, 0.0, border.hairline(), StrokeKind::Inside);
            }
        }
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Checkbox,
            enabled,
            mark != Mark::Off,
            label,
        )
    });
    if enabled {
        response
    } else {
        response.on_hover_text(LOCKED)
    }
}

/// The scope editor: a row for every strip, a row per strip, a column per
/// parameter group.
fn scope_editor(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, scene: Option<&Scene>) {
    section(ui, "Recall scope");
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        for (label, of) in [
            ("Scene scope", ScopeOf::Scene),
            ("Recall safes", ScopeOf::Safes),
        ] {
            if toggle(
                ui,
                label,
                true,
                cx.view.scenes.scope == of,
                Token::Text,
                None,
            )
            .clicked()
            {
                cx.view.scenes.scope = of;
            }
        }
    });
    ui.add_space(space::S8);
    let locked = cx.view.scenes.scope == ScopeOf::Scene && scene.is_some_and(|s| s.locked);
    let (scope, lit) = match (cx.view.scenes.scope, scene) {
        (ScopeOf::Scene, Some(scene)) => {
            text(
                ui,
                format!("What {} stores and recalls.", scene.name),
                Role::Body,
                Token::Dim,
            );
            if scene.locked {
                note(
                    ui,
                    "Locked: unlock the scene to change its scope.",
                    Token::Warn,
                );
            }
            (&scene.scope, Token::Text)
        }
        (ScopeOf::Scene, None) => {
            text(
                ui,
                "Store a scene to edit its scope.",
                Role::Body,
                Token::Dim,
            );
            return;
        }
        (ScopeOf::Safes, _) => {
            text(
                ui,
                "What no recall changes, for every scene.",
                Role::Body,
                Token::Dim,
            );
            (&show.safes, Token::Warn)
        }
    };
    ui.add_space(space::S8);
    let grid = ScopeGrid::new(scope);
    let changed = grid_rows(ui, show, &grid, lit, !locked);
    let changed = fx_rules(ui, show, &grid, cx.view.scenes.scope, !locked)
        .or(changed)
        .filter(|_| cx.online);
    if let Some(next) = changed {
        let scope = next.scope();
        let scene_request = match (cx.view.scenes.scope, scene) {
            (ScopeOf::Scene, Some(scene)) => SceneRequest::Scope {
                scene: scene.id,
                scope,
            },
            _ => SceneRequest::Safes(scope),
        };
        request(cx, scene_request);
    }
}

/// An FX instance as the operator finds it: its strip, its insert number
/// and its name (a plug-in's own name).
fn fx_label(show: &Show, fx: FxId) -> String {
    let Ok(instance) = show.fx(fx) else {
        return "Missing FX".to_owned();
    };
    let name = instance
        .plugin
        .as_ref()
        .map_or(instance.kind.name(), |data| data.plugin.name.as_str());
    let place = show.fx_owner(fx).and_then(|strip| {
        let view = show.strip(strip).ok()?;
        let index = view.inserts().iter().position(|slot| *slot == Some(fx))?;
        Some(format!("{} · Insert {}", view.name(), index + 1))
    });
    place.map_or_else(|| name.to_owned(), |place| format!("{place} · {name}"))
}

/// The FX rules of the scope, one row each: the FX, what the rule does,
/// and Remove rule. Returns the grid without the rule after a click. The
/// insert menu adds rules. A list that is not `enabled` does not react.
fn fx_rules(
    ui: &mut Ui,
    show: &Show,
    grid: &ScopeGrid,
    of: ScopeOf,
    enabled: bool,
) -> Option<ScopeGrid> {
    if grid.fx_rules().is_empty() {
        return None;
    }
    let mut changed = None;
    ui.add_space(space::S8);
    cell(ui, "FX", NAME, Role::Label, Token::Dim);
    for &(fx, holds) in grid.fx_rules() {
        let effect = match (of, holds) {
            (ScopeOf::Safes, true) => "Safe",
            (ScopeOf::Safes, false) => "Not safe",
            (ScopeOf::Scene, true) => "Recalled",
            (ScopeOf::Scene, false) => "Not recalled",
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            cell(ui, &fx_label(show, fx), 2.0 * NAME, Role::Body, Token::Text);
            cell(ui, effect, 2.0 * GROUP, Role::Body, Token::Dim);
            let hint = if enabled {
                "The strip's rules decide for this FX again."
            } else {
                LOCKED
            };
            if action(ui, "Remove rule", enabled, false)
                .on_hover_text(hint)
                .clicked()
            {
                let mut next = grid.clone();
                next.remove_fx(fx);
                changed = Some(next);
            }
        });
    }
    changed
}

/// The grid of the scope editor. Returns the grid after a click. A grid
/// that is not `enabled` does not react.
fn grid_rows(
    ui: &mut Ui,
    show: &Show,
    grid: &ScopeGrid,
    lit: Token,
    enabled: bool,
) -> Option<ScopeGrid> {
    let mut changed: Option<ScopeGrid> = None;
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        cell(ui, "Strip", NAME, Role::Label, Token::Dim);
        for group in ParamGroup::ALL {
            cell(ui, group_name(group), GROUP, Role::Label, Token::Dim);
        }
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        cell(ui, "Every strip", NAME, Role::Title, Token::Text);
        for group in ParamGroup::ALL {
            let state = if grid.all().contains(group) {
                Mark::On
            } else {
                Mark::Off
            };
            let label = format!("Every strip {}", group_name(group));
            if mark(ui, state, lit, &label, enabled).clicked() {
                let mut next = grid.clone();
                next.toggle_all(group);
                changed = Some(next);
            }
        }
    });
    ui.add_space(space::S4);
    for strip in show.strips() {
        let strip_ref: StripRef = strip.strip_ref();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let name = format!("{}  {}", strip.name(), width_name(strip.width()));
            cell(ui, &name, NAME, Role::Body, Token::Text);
            for group in ParamGroup::ALL {
                if matches!(group, ParamGroup::Groups | ParamGroup::Preamps) {
                    // The groups and the preamps belong to no strip: only
                    // the every-strip row holds them.
                    cell(ui, "", GROUP, Role::Label, Token::Dim);
                    continue;
                }
                let state = if grid.all().contains(group) {
                    Mark::Covered
                } else if grid.holds(strip_ref, group) {
                    Mark::On
                } else {
                    Mark::Off
                };
                let label = format!("{} {}", strip.name(), group_name(group));
                if mark(ui, state, lit, &label, enabled).clicked() && state != Mark::Covered {
                    let mut next = grid.clone();
                    next.toggle(strip_ref, group);
                    changed = Some(next);
                }
            }
        });
    }
    changed
}
