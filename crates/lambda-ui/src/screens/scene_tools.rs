//! The Tools tab of the Scenes screen: Copy scope (the selected scene's
//! scope to other scenes) and Update across scenes (the current values of
//! chosen groups and strips into other scenes, absolute or relative to the
//! selected scene). Both act on every scene, a range of numbers, or picked
//! scenes; a locked scene is skipped and named. One FX goes into scenes
//! from its insert menu (Update in scenes…), on the same request.
//!
//! Each tool asks for a second click that names how many scenes change:
//! there is no undo of it. The engine writes the bodies of an update on its
//! storage thread; the tool says so while it waits.

use egui::{Ui, Vec2};
use lambda_model::{
    GroupSet, ParamGroup, RecallScope, Scene, SceneId, SceneSet, ScopeRule, Show, StripRef,
    StripSet,
};
use lambda_protocol::{Request, SceneCapture, SceneRequest};

use super::scenes::{group_name, number_field};
use crate::app::{Armed, Command, Cx};
use crate::mirror::Notice;
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{action, list_row, note, section, text, toggle, two_step};
use crate::theme::{Role, Token, space};

/// Which scenes a tool acts on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Range {
    /// Every scene.
    #[default]
    All,
    /// The scenes whose numbers are from the first to the last.
    Numbers(u16, u16),
    /// The picked scenes.
    Picked(Vec<SceneId>),
}

/// The drafts of the tools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolsDraft {
    /// The scenes.
    pub range: Range,
    /// The groups that Update across scenes stores.
    pub groups: GroupSet,
    /// The strips that it stores; `None`: every strip.
    pub strips: Option<Vec<StripRef>>,
    /// True: relative to the selected scene.
    pub relative: bool,
    /// The tool whose request waits for the engine's answer.
    pub sent: Option<Tool>,
}

/// A tool of the tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    /// Copy scope.
    Copy,
    /// Update across scenes.
    Update,
}

impl Default for ToolsDraft {
    fn default() -> Self {
        Self {
            range: Range::All,
            groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
            strips: None,
            relative: false,
            sent: None,
        }
    }
}

/// The scene set of `range`.
fn scene_set(range: &Range) -> SceneSet {
    match range {
        Range::All => SceneSet::All,
        Range::Numbers(first, last) => SceneSet::Numbers {
            first: *first.min(last),
            last: *first.max(last),
        },
        Range::Picked(ids) => SceneSet::Only(ids.clone()),
    }
}

/// `1 scene` or `3 scenes`.
fn scenes_word(count: usize) -> String {
    match count {
        1 => "1 scene".to_owned(),
        count => format!("{count} scenes"),
    }
}

/// Draws the tools for the selected `scene`.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, scene: &Scene) {
    // The answer came: the notice says what the engine did, or why not.
    if !cx.mirror.scene_waits() {
        cx.view.scenes.tools.sent = None;
    }
    section(ui, "Scenes to change");
    range(ui, cx, show);
    let set = scene_set(&cx.view.scenes.tools.range);
    let chosen = show.scene_set(&set).unwrap_or_default();
    let (locked, open): (Vec<&Scene>, Vec<&Scene>) = chosen.into_iter().partition(|s| s.locked);
    let skipped = (!locked.is_empty()).then(|| {
        let names: Vec<String> = (locked.iter())
            .map(|s| format!("{} {}", s.number, s.name))
            .collect();
        format!(
            ", skips {} locked: {}",
            scenes_word(locked.len()),
            names.join(", ")
        )
    });
    let skipped = skipped.unwrap_or_default();
    copy_scope(ui, cx, scene, &set, &open, &skipped);
    update_across(ui, cx, show, scene, &set, open.len(), &skipped);
}

/// The range chooser: every scene, a range of numbers, or picked scenes.
fn range(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let tools = &mut cx.view.scenes.tools;
    let numbers = (show.scenes.iter().map(|s| s.number).min())
        .zip(show.scenes.iter().map(|s| s.number).max());
    let at = match tools.range {
        Range::All => 0,
        Range::Numbers(..) => 1,
        Range::Picked(_) => 2,
    };
    let labels = ["All scenes", "Numbers", "Picked"];
    match crate::theme::widgets::choice(ui, &labels, Some(at), true) {
        Some(0) => tools.range = Range::All,
        Some(1) => {
            let (first, last) = numbers.unwrap_or((1, 1));
            tools.range = Range::Numbers(first, last);
        }
        Some(_) => tools.range = Range::Picked(Vec::new()),
        None => {}
    }
    match &mut tools.range {
        Range::All => {}
        Range::Numbers(first, last) => {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(space::S8);
                text(ui, "From", Role::Body, Token::Dim);
                number_field(ui, first);
                text(ui, "to", Role::Body, Token::Dim);
                number_field(ui, last);
            });
        }
        Range::Picked(ids) => {
            let mut scenes: Vec<&Scene> = show.scenes.iter().collect();
            scenes.sort_by_key(|scene| scene.number);
            ui.spacing_mut().item_spacing.y = 0.0;
            for scene in scenes {
                let label = format!("{} {}", scene.number, scene.name);
                let detail = if scene.locked { "Locked" } else { "" };
                let on = ids.contains(&scene.id);
                if list_row(ui, &label, detail, on, !scene.locked).clicked() {
                    if on {
                        ids.retain(|id| *id != scene.id);
                    } else {
                        ids.push(scene.id);
                    }
                }
            }
            ui.spacing_mut().item_spacing.y = space::S4;
        }
    }
}

/// Copy scope: the scope of `scene` into each open scene of `set` but
/// itself.
fn copy_scope(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    scene: &Scene,
    set: &SceneSet,
    open: &[&Scene],
    skipped: &str,
) {
    section(ui, "Copy scope");
    let count = open
        .iter()
        .filter(|s| s.id != scene.id && s.scope != scene.scope)
        .count();
    let others = open.iter().filter(|s| s.id != scene.id).count();
    // Say why nothing would change: "to 0 scenes" alone does not.
    let line = match (count, others) {
        (0, 0) => format!("No other open scene in this range{skipped}."),
        (0, _) => format!(
            "Every other open scene in this range has the scope of {} {} already{skipped}.",
            scene.number, scene.name
        ),
        _ => format!(
            "Copies the scope of {} {} to {}{skipped}. Their stored values stay.",
            scene.number,
            scene.name,
            scenes_word(count)
        ),
    };
    note(ui, &line, Token::Dim);
    if cx.view.scenes.tools.sent == Some(Tool::Copy) {
        action(ui, "Copying…", false, true).hint("Waits for the engine's answer.");
        return;
    }
    let label = format!("Copy to {}", scenes_word(count));
    let confirm = format!("Confirm: copy to {}", scenes_word(count));
    let enabled = cx.online && count > 0 && cx.view.scenes.tools.sent.is_none();
    let armed = &mut cx.view.armed;
    if two_step(ui, armed, Armed::CopyScope, &label, &confirm, enabled) {
        let request = SceneRequest::CopyScope {
            from: scene.id,
            to: set.clone(),
        };
        let line = format!("Copied the scope to {}{skipped}.", scenes_word(count));
        let done = Notice::Note {
            title: "Copy scope",
            line,
            refused: false,
        };
        cx.commands
            .push(Command::Noted(Request::Scene(request), done));
        cx.view.scenes.tools.sent = Some(Tool::Copy);
    }
}

/// The part of the mix of the draft: its strip groups for its strips (or
/// every strip), and its groups and preamps, which belong to no strip.
fn part(draft: &ToolsDraft) -> RecallScope {
    let strip_groups: GroupSet = (ParamGroup::ALL.into_iter())
        .filter(|group| group.of_strip() && draft.groups.contains(*group))
        .collect();
    let shared: GroupSet = (ParamGroup::ALL.into_iter())
        .filter(|group| !group.of_strip() && draft.groups.contains(*group))
        .collect();
    let mut rules = Vec::new();
    if strip_groups != GroupSet::EMPTY {
        rules.push(ScopeRule {
            strips: draft.strips.clone().map_or(StripSet::All, StripSet::Only),
            groups: strip_groups,
        });
    }
    if shared != GroupSet::EMPTY {
        rules.push(ScopeRule {
            strips: StripSet::All,
            groups: shared,
        });
    }
    RecallScope(rules)
}

/// Update across scenes: the groups, the strips, absolute or relative,
/// and the update with its second click.
fn update_across(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    scene: &Scene,
    set: &SceneSet,
    count: usize,
    skipped: &str,
) {
    section(ui, "Update across scenes");
    note(
        ui,
        "Stores the current values of the chosen groups and strips in each scene and keeps every other stored value. To update one FX, use Update in scenes… in its insert menu.",
        Token::Dim,
    );
    let tools = &mut cx.view.scenes.tools;
    part_picker(ui, show, scene, tools);
    let part = part(tools);
    let reference = tools.relative.then_some(scene.id);
    let waiting = cx.view.scenes.tools.sent == Some(Tool::Update);
    let label = format!("Update {}", scenes_word(count));
    let confirm = format!("Confirm: update {}", scenes_word(count));
    let enabled = cx.online && count > 0 && !part.0.is_empty();
    if waiting {
        action(ui, "Updating…", false, true).hint("Waits for the engine's answer.");
    } else if two_step(
        ui,
        &mut cx.view.armed,
        Armed::UpdateScenes,
        &label,
        &confirm,
        enabled && cx.view.scenes.tools.sent.is_none(),
    ) {
        let request = SceneRequest::Capture(SceneCapture {
            part,
            scenes: set.clone(),
            reference,
        });
        let line = format!("Updated {}{skipped}.", scenes_word(count));
        let done = Notice::Note {
            title: "Update across scenes",
            line,
            refused: false,
        };
        cx.commands
            .push(Command::Noted(Request::Scene(request), done));
        cx.view.scenes.tools.sent = Some(Tool::Update);
    }
    if waiting {
        text(
            ui,
            "Writing the scenes… The engine answers when every scene is stored.",
            Role::Body,
            Token::Accent,
        );
    } else if count > 0 {
        note(
            ui,
            &format!(
                "Changes {}{skipped}. There is no undo of it.",
                scenes_word(count)
            ),
            Token::Dim,
        );
    } else {
        note(ui, "No scene to change in this range.", Token::Dim);
    }
}

/// The groups, the strips, and absolute or relative to `scene`, of
/// Update across scenes.
fn part_picker(ui: &mut Ui, show: &Show, scene: &Scene, tools: &mut ToolsDraft) {
    text(ui, "Groups", Role::Label, Token::Dim);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        for group in ParamGroup::ALL {
            let on = tools.groups.contains(group);
            if toggle(ui, group_name(group), true, on, Token::Text, None).clicked() {
                tools.groups = (ParamGroup::ALL.into_iter())
                    .filter(|g| tools.groups.contains(*g) != (*g == group))
                    .collect();
            }
        }
    });
    text(ui, "Strips", Role::Label, Token::Dim);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        let every = tools.strips.is_none();
        if toggle(ui, "Every strip", true, every, Token::Text, None).clicked() {
            tools.strips = if every { Some(Vec::new()) } else { None };
        }
        if let Some(strips) = &mut tools.strips {
            for strip in show.strips() {
                let at = strip.strip_ref();
                let on = strips.contains(&at);
                if toggle(ui, strip.name(), true, on, Token::Text, None).clicked() {
                    if on {
                        strips.retain(|listed| *listed != at);
                    } else {
                        strips.push(at);
                    }
                }
            }
        }
    });
    text(ui, "Values", Role::Label, Token::Dim);
    let relative = format!("Relative to {} {}", scene.number, scene.name);
    let labels = ["As they are now", relative.as_str()];
    let at = Some(usize::from(tools.relative));
    if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, true) {
        tools.relative = index == 1;
    }
    if tools.relative {
        note(
            ui,
            &format!(
                "Each fader, send level and DCA fader that a scene stores moves by its change since {} {}, in dB. Nothing else changes, and a scene that does not store a level does not get it.",
                scene.number, scene.name
            ),
            Token::Dim,
        );
    }
}
