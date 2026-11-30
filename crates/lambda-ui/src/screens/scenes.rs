//! Scenes: Go, Previous, Next and Undo recall, always in view; the scene
//! list in number order, or the active cue list; and, for the selected
//! scene, four tabs: Scene (recall, update, duplicate, rename, remove,
//! notes, lock, ramp time and scene actions), Scope (the recall
//! scope editor for its scope and the show's recall safes, with what the
//! scene stores, and Capture), Tools (Copy scope and Update across scenes)
//! and Cue lists.
//!
//! The transport and the list are in a column at the left, the tabs at
//! the right. Each area scrolls by itself, so every control can be
//! reached, and every control is at least 48 px (`theme::TARGET`).
//!
//! The engine runs every scene request and sends the result back as a
//! delta, so the screen always shows the engine's state.

use egui::{Pos2, Rect, Sense, StrokeKind, Ui, Vec2};
use lambda_model::{
    BusParam, ChannelParam, Edit, FxId, GroupSet, ListCueId, MAX_RAMP_MS, MAX_SCENE_ACTIONS,
    MidiAction, ObjectRef, ParamGroup, ParamRef, ParamValue, Ramp, RecallScope, Scene, SceneId,
    SceneSet, ScopeRule, Show, SoftKeyAction, SourceSide, Strip, StripRef, StripSet,
};
use lambda_protocol::{Request, SceneCapture, SceneRequest};

use crate::app::{Armed, Command, Cx};
use crate::scale::{Curve, Format, Scale};
use crate::scope::ScopeGrid;
use crate::screens::strip::width_name;
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    ButtonKind, action, action_width, button, card_columns, card_heading, cell, focus_outline,
    galley, list_row, note, number, paint_state, paint_text, parse_value, section, tabs, text,
    text_field, titled_card, toggle, two_step,
};
use crate::theme::{HAIRLINE, ROW, Role, Token, least, radius, space};

/// The width of the list column.
const COLUMN: f32 = 320.0;
/// The width of a group column in the scope editor.
const GROUP: f32 = 80.0;
/// The ramp times that the ramp row offers, in milliseconds.
const RAMPS: [u32; 7] = [0, 500, 1_000, 2_000, 3_000, 5_000, 10_000];
/// The width of the pointer words (`Next`, `Last`) at the left of a row.
const MARK: f32 = 76.0;
/// Why a control of a locked scene does nothing.
pub(crate) const LOCKED: &str =
    "This scene is locked. Unlock it to update it, change its scope or remove it.";
/// The egui memory key of the Capture that waits for its second click.
const CAPTURE_ARMED: &str = "scope-capture";

/// Which scope the editor shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScopeOf {
    /// The selected scene's scope: what it stores and recalls.
    #[default]
    Scene,
    /// The show's recall safes: what no recall changes.
    Safes,
}

/// The tab of the selected scene.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SceneTab {
    /// Its actions, notes, lock, ramp, and its messages.
    #[default]
    Scene,
    /// The recall scope editor.
    Scope,
    /// Copy scope and Update across scenes.
    Tools,
    /// The cue lists.
    Lists,
}

impl SceneTab {
    const ALL: [Self; 4] = [Self::Scene, Self::Scope, Self::Tools, Self::Lists];

    const fn label(self) -> &'static str {
        match self {
            Self::Scene => "Scene",
            Self::Scope => "Scope",
            Self::Tools => "Tools",
            Self::Lists => "Cue lists",
        }
    }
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
    /// The selected cue of the active list, when the operator chose a cue.
    pub cue: Option<ListCueId>,
    /// The tab that shows.
    pub tab: SceneTab,
    /// The scope that the editor shows.
    pub scope: ScopeOf,
    /// The name for the next stored scene. Empty: `Scene n`.
    pub new_name: String,
    /// The draft while the operator renames a scene.
    pub draft: Option<SceneDraft>,
    /// The notes field: the scene and the text, which commits on Enter or
    /// when the field loses focus.
    pub notes: Option<(SceneId, String)>,
    /// The number for the next stored scene, once the operator typed one.
    /// `None`: one above the highest number.
    pub new_number: Option<u16>,
    /// The typed ramp time, until Enter sets it.
    pub ramp_text: String,
    /// True if Recall needs a second click ("Ask before recall"). Go does not.
    /// `None` until the operator sets it: on for a remote client, off on
    /// the engine's own screen ([`confirm_recall`]).
    pub confirm_recall: Option<bool>,
    /// The drafts of Copy scope and Update across scenes.
    pub tools: super::scene_tools::ToolsDraft,
    /// The drafts of the cue list editor.
    pub lists: super::cue_lists::ListsDraft,
    /// The draft of a MIDI or OSC send and of an OSC target.
    pub sends: super::scene_sends::SendDraft,
    /// The picker of "Add an action…" while it is open, with the object
    /// that it shows the states of.
    pub action_picker: Option<Option<super::softkeys::Owner>>,
}

/// The name of a copy of the scene `name`: `{name} copy`, with `name` cut
/// at a character boundary so that it stays within the text limit.
fn copy_name(name: &str) -> String {
    const COPY: &str = " copy";
    let kept = name.floor_char_boundary(lambda_model::MAX_TEXT_BYTES - COPY.len());
    format!("{}{COPY}", &name[..kept])
}

/// The scene other than `except` that has `number`, if any: scene numbers
/// are unique in a show.
fn holder(show: &Show, number: u16, except: Option<SceneId>) -> Option<&Scene> {
    (show.scenes.iter()).find(|scene| scene.number == number && Some(scene.id) != except)
}

/// The words that say that `holder` has the number already.
fn taken(holder: &Scene) -> String {
    format!(
        "Scene {} is {}. Choose a free number.",
        holder.number, holder.name
    )
}

/// The ramp time that `text` gives: `cut`, or a number with an optional
/// unit (`1500`, `1500 ms`, `45 s`), up to [`MAX_RAMP_MS`]. `None` when it
/// does not read.
fn parse_ramp(text: &str) -> Option<Ramp> {
    if text.trim().eq_ignore_ascii_case("cut") {
        return Some(Ramp::ZERO);
    }
    #[allow(clippy::cast_precision_loss, reason = "MAX_RAMP_MS is exact in f32")]
    let scale = Scale {
        min: 0.0,
        max: MAX_RAMP_MS as f32,
        curve: Curve::Linear,
        format: Format::Ms,
    };
    let ms = parse_value(&scale, text)?;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "parse_value clamps to 0..=MAX_RAMP_MS"
    )]
    Ramp::from_ms(ms.round() as u32)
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
        ParamGroup::Names => "Names",
        ParamGroup::Membership => "Members",
    }
}

/// What a column of the scope editor holds, for its hover text.
const fn group_hint(group: ParamGroup) -> &'static str {
    match group {
        ParamGroup::Input => "Source A/B, trim, polarity, alignment and delay.",
        ParamGroup::Inserts => "FX parameters and bypass, automix weight and bypass.",
        ParamGroup::FaderMute => "Fader and mute.",
        ParamGroup::Sends => "Send level, pan, tap and on.",
        ParamGroup::Pan => "Pan, balance and position.",
        ParamGroup::Groups => "DCA faders and mutes, mute group and automix switches.",
        ParamGroup::Preamps => "Preamp gain and pad. Never phantom power or the high-pass filter.",
        ParamGroup::Names => "The strip's name and colour.",
        ParamGroup::Membership => {
            "The strip's DCA and mute groups. A strip that changes group moves to its new level over the ramp."
        }
    }
}

/// How the operator reads a cue of the active list (`Q 12.5 Verse`; the
/// scene's name when the cue has none) or, with no such cue, a scene
/// (`12 Verse`).
pub(crate) fn cue_label(show: &Show, cue: Option<ListCueId>, scene: &Scene) -> String {
    let listed = (show.active_list()).and_then(|list| list.cue(cue?));
    match listed {
        Some(cue) => {
            let name = if cue.name.is_empty() {
                &scene.name
            } else {
                &cue.name
            };
            if cue.number.is_empty() {
                format!("Q {name}")
            } else {
                format!("Q {} {name}", cue.number)
            }
        }
        None => format!("{} {}", scene.number, scene.name),
    }
}

/// Draws the Scenes screen.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>) {
    let Some(show) = cx.mirror.show() else {
        text(ui, "No show yet.", Role::Body, Token::Dim);
        return;
    };
    let selected = (cx.view.scenes.selected)
        .and_then(|id| show.scene(id).ok())
        .or_else(|| show.scenes.first());
    // A gap at the foot keeps a row that scrolls out of view clear of the
    // bars under the screen.
    let mut area = ui
        .available_rect_before_wrap()
        .shrink2(Vec2::new(space::S16, 0.0));
    area.max.y -= space::S24;
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(area));
    let ui = &mut inner;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = space::S24;
        ui.vertical(|ui| {
            ui.set_width(COLUMN);
            transport(ui, cx, show, COLUMN);
            let height = ui.available_height();
            scroll_list(ui, cx, show, selected, height);
        });
        ui.vertical(|ui| pane(ui, cx, show, selected));
    });
}

pub(crate) fn request(cx: &mut Cx<'_>, request: SceneRequest) {
    cx.commands.push(Command::Request(Request::Scene(request)));
}

/// True if Go acts now: the client may recall scenes, the link is up, the
/// show has a next scene, and no scene request of this client waits for
/// its answer (the next scene may be about to change). The one rule of
/// every Go: the Scenes screen, the soft key bar and a Go soft key.
pub fn can_go(cx: &Cx<'_>, show: &Show) -> bool {
    cx.online
        && cx
            .mirror
            .access()
            .allows(&Request::Scene(SceneRequest::Next))
        && show.pointers.next.is_some_and(|id| show.scene(id).is_ok())
        && !cx.mirror.scene_waits()
}

/// Recalls the next scene when Go acts ([`can_go`]). The request names the
/// scene, so the engine recalls that scene or none. Go needs no second
/// click.
pub fn go(cx: &mut Cx<'_>, show: &Show) {
    if can_go(cx, show)
        && let Some(go) = lambda_protocol::guarded_go(show)
    {
        request(cx, go);
    }
}

/// Go, as wide as its area and the tallest control of the screen, names
/// what it recalls and whether it waits; then Previous, Next and Undo
/// recall; then the ramp that runs and the recall fault, if any. Go sends
/// the ID of the scene that it names, so the engine recalls that scene or
/// none. While a scene request of this client waits for its answer, Go
/// waits too: the next scene that it shows may be about to change.
fn transport(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, width: f32) {
    let online = cx.online;
    let pointers = show.pointers;
    let next = pointers.next.and_then(|id| show.scene(id).ok());
    let waiting = cx.mirror.scene_waits();
    let label = match next {
        Some(scene) if waiting => format!("Go: {} · waiting", cue_label(show, pointers.cue, scene)),
        Some(scene) => format!("Go: {}", cue_label(show, pointers.cue, scene)),
        None => "Go".to_owned(),
    };
    let hint = match next {
        Some(_) if waiting => "Waits for the engine's answer to the last scene request.",
        Some(_) if pointers.list.is_some() => {
            "Recalls the next cue, then makes the cue after it the next one."
        }
        Some(_) => "Recalls the next scene, then makes the scene after it the next one.",
        None => "No next scene. Choose one with Next, or with Set as next on a scene.",
    };
    ui.add_space(space::S8);
    if go_button(ui, &label, width, can_go(cx, show))
        .hint(hint)
        .clicked()
    {
        go(cx, show);
    }
    ui.add_space(space::S4);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        if button(ui, "Previous", ButtonKind::Outline, online).clicked() {
            request(cx, SceneRequest::Previous);
        }
        if button(ui, "Next", ButtonKind::Outline, online).clicked() {
            request(cx, SceneRequest::Next);
        }
        let hint = if pointers.undo {
            "Sets back what the last recall changed, over its ramp time, also values changed since. Scene actions stay."
        } else {
            "No recall to undo."
        };
        let undo = online && pointers.undo;
        if button(ui, "Undo recall", ButtonKind::Outline, undo)
            .hint(hint)
            .clicked()
        {
            request(cx, SceneRequest::Undo);
        }
    });
    if let Some(ends) = cx.mirror.ramp_ends().filter(|ends| *ends > cx.now) {
        let left = format!("Ramp · {:.1} s left", ends - cx.now);
        text(ui, left, Role::Body, Token::Accent);
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    }
    if let Some(fault) = (cx.mirror.host()).and_then(|(report, _)| report.recall.as_ref()) {
        let scene = (fault.scene.and_then(|id| show.scene(id).ok())).map_or_else(
            || "The undo".to_owned(),
            |s| format!("Scene {} {}", s.number, s.name),
        );
        let count = fault.sets.len();
        let values = if count == 1 { "value" } else { "values" };
        if count > 0 {
            let line = format!("{scene}: {count} {values} did not change. The notice names them.");
            note(ui, &line, Token::Warn);
        }
        for unsent in &fault.unsent {
            note(ui, &format!("{scene}: not sent: {unsent}."), Token::Warn);
        }
    }
}

/// The Go button, `width` wide, its label in the title face.
fn go_button(ui: &mut Ui, label: &str, width: f32, enabled: bool) -> egui::Response {
    let height = 72.0;
    let token = if enabled {
        Token::AccentText
    } else {
        Token::Faint
    };
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    if ui.is_rect_visible(rect) {
        let fill = match (enabled, response.hovered()) {
            (false, _) => Token::SegmentOff.color(),
            (true, false) => Token::Accent.color(),
            (true, true) => Token::Accent.color().gamma_multiply(0.85),
        };
        ui.painter().rect_filled(rect, radius::CONTROL, fill);
        let shown = galley(ui, label, Role::Title, token, width - space::S16);
        ui.painter()
            .galley(rect.center() - shown.size() / 2.0, shown, token.color());
        focus_outline(ui, &response, rect);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response
}

/// What Go follows, then the list and the store form in their own scroll
/// area, `height` high at most.
fn scroll_list(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, selected: Option<&Scene>, height: f32) {
    let top = ui.min_rect().bottom();
    order_row(ui, cx, show);
    let used = ui.min_rect().bottom() - top;
    egui::ScrollArea::vertical()
        .id_salt("scene-list")
        .max_height((height - used).max(120.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            list(ui, cx, show, selected.map(|scene| scene.id));
            ui.add_space(space::S8);
        });
}

/// What Go follows: scene numbers, or one cue list. A click makes a list
/// the active list (`ActivateList`) for every client and surface.
fn order_row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    ui.add_space(space::S8);
    if show.cue_lists.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        let active = show.pointers.list;
        let numbers = toggle(
            ui,
            "Numbers",
            cx.online,
            active.is_none(),
            Token::Text,
            None,
        )
        .hint("Go, Next and Previous follow scene numbers.");
        if numbers.clicked() && active.is_some() {
            request(cx, SceneRequest::ActivateList(None));
        }
        for list in &show.cue_lists {
            let on = active == Some(list.id);
            let hint = "Go, Next and Previous follow this cue list, from its first cue.";
            if toggle(ui, &list.name, cx.online, on, Token::Accent, None)
                .hint(hint)
                .clicked()
                && !on
            {
                request(cx, SceneRequest::ActivateList(Some(list.id)));
            }
        }
    });
    ui.add_space(space::S4);
}

/// One row of the list: the pointer words at the left, then the row.
fn list_line(
    ui: &mut Ui,
    mark: Option<(Token, &str, Token)>,
    label: &str,
    detail: &str,
    on: bool,
) -> bool {
    let height = ROW;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(MARK, height), Sense::hover());
        if let Some((dot, word, token)) = mark {
            paint_state(ui, rect.left(), rect.center().y, dot, word, token, MARK);
        }
        list_row(ui, label, detail, on, true).clicked()
    })
    .inner
}

/// The pointer words of a row that is the last, the next, or both.
const fn pointer_mark(last: bool, next: bool) -> Option<(Token, &'static str, Token)> {
    match (last, next) {
        (true, true) => Some((Token::Accent, "Last, next", Token::Text)),
        (false, true) => Some((Token::Accent, "Next", Token::Text)),
        (true, false) => Some((Token::Success, "Last", Token::Dim)),
        (false, false) => None,
    }
}

/// The scene list in number order, or the cues of the active list with
/// the next cue marked. A click selects a scene for editing; it does not
/// recall it.
fn list(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, shown: Option<SceneId>) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let pointers = show.pointers;
    let detail = |scene: &Scene| {
        if scene.locked {
            format!("Locked · {}", ramp_label(scene.ramp))
        } else {
            ramp_label(scene.ramp)
        }
    };
    if let Some(list) = show.active_list() {
        for cue in &list.cues {
            let Ok(scene) = show.scene(cue.scene) else {
                continue;
            };
            let at = pointer_mark(
                pointers.last_cue == Some(cue.id),
                pointers.cue == Some(cue.id),
            );
            let label = cue_label(show, Some(cue.id), scene);
            let words = format!("Scene {} · {}", scene.number, detail(scene));
            let chosen = cx.view.scenes.cue;
            let on = chosen == Some(cue.id) || (chosen.is_none() && shown == Some(scene.id));
            if list_line(ui, at, &label, &words, on) {
                cx.view.scenes.selected = Some(scene.id);
                cx.view.scenes.cue = Some(cue.id);
            }
        }
        if list.cues.is_empty() {
            note(
                ui,
                "This list has no cues. Add scenes in Cue lists.",
                Token::Dim,
            );
        }
    } else {
        let mut scenes: Vec<&Scene> = show.scenes.iter().collect();
        scenes.sort_by_key(|scene| scene.number);
        for scene in scenes {
            let at = pointer_mark(
                pointers.last == Some(scene.id),
                pointers.next == Some(scene.id),
            );
            let label = format!("{:>3}  {}", scene.number, scene.name);
            if list_line(ui, at, &label, &detail(scene), shown == Some(scene.id)) {
                cx.view.scenes.selected = Some(scene.id);
                cx.view.scenes.cue = None;
            }
        }
        if show.scenes.is_empty() {
            note(ui, "No scenes yet. Store one in the Scene tab.", Token::Dim);
        }
    }
}

/// The store form: a number (one above the highest at first), a name and
/// Store. A number that a scene has already turns Store off.
fn store_form(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let highest =
        (show.scenes.iter().map(|scene| scene.number).max()).map_or(1, |n| n.saturating_add(1));
    let mut number = cx.view.scenes.new_number.unwrap_or(highest);
    let holder = holder(show, number, None);
    ui.spacing_mut().item_spacing.y = space::S4;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        if number_field(ui, &mut number).changed() {
            cx.view.scenes.new_number = Some(number);
        }
        let hint = format!("Scene {number}");
        // The name takes the row that Store leaves.
        let width = (ui.available_width() - action_width(ui, "Store") - space::S8).max(120.0);
        text_field(ui, &mut cx.view.scenes.new_name, &hint, width);
        let store = cx.online && holder.is_none();
        if button(ui, "Store", ButtonKind::Primary, store).clicked() {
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
            cx.view.scenes.new_number = None;
            cx.view.scenes.selected = Some(id);
        }
    });
    if let Some(holder) = holder {
        note(ui, &taken(holder), Token::Warn);
    }
    note(
        ui,
        "A new scene stores every group of every strip but names and members. Type a number between two scenes to put it between them.",
        Token::Dim,
    );
}

/// True if Recall needs a second click: the operator's choice, else on
/// for a remote client and off on the engine's own screen, where the
/// operator is at the desk.
fn confirm_recall(cx: &Cx<'_>) -> bool {
    cx.view.scenes.confirm_recall.unwrap_or(!cx.local)
}

/// A scene number field.
pub(crate) fn number_field(ui: &mut Ui, value: &mut u16) -> egui::Response {
    let width = least(Vec2::new(56.0, 0.0)).x;
    number(ui, "Scene number", value, 0..=u16::MAX, 1.0, width)
        .hint("The scene number. With no cue list, the list and Go follow number order.")
}

/// The tabs of the selected scene and the tab that shows, in a scroll area
/// of its own.
fn pane(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, selected: Option<&Scene>) {
    ui.add_space(space::S8);
    let labels = SceneTab::ALL.map(SceneTab::label);
    let at = SceneTab::ALL
        .iter()
        .position(|tab| *tab == cx.view.scenes.tab);
    if let Some(index) = tabs(ui, &labels, at.unwrap_or(0)) {
        cx.view.scenes.tab = SceneTab::ALL[index];
    }
    ui.add_space(space::S8);
    match cx.view.scenes.tab {
        // The scope editor scrolls both ways by itself.
        SceneTab::Scope => scope_editor(ui, cx, show, selected),
        tab => {
            egui::ScrollArea::vertical()
                .id_salt("scene-pane")
                .auto_shrink(false)
                .show(ui, |ui| {
                    match (tab, selected) {
                        (SceneTab::Scene, scene) => scene_cards(ui, cx, show, scene),
                        (SceneTab::Tools, Some(scene)) => {
                            super::scene_tools::show(ui, cx, show, scene);
                        }
                        (SceneTab::Lists, _) => super::cue_lists::show(ui, cx, show, selected),
                        _ => {
                            section(ui, "Scene");
                            text(ui, "No scenes yet.", Role::Body, Token::Dim);
                        }
                    }
                    ui.add_space(space::S24);
                });
        }
    }
}

/// The Scene tab in two columns of cards, as on Setup: Store and the
/// selected scene at the left, its ramp and its actions at the right.
fn scene_cards(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, scene: Option<&Scene>) {
    card_columns(ui, 2, |ui, column, width| match (column, scene) {
        (0, scene) => {
            titled_card(ui, width, "Store the current mix", |ui| {
                store_form(ui, cx, show);
            });
            let title = scene.map_or_else(
                || "Scene".to_owned(),
                |scene| format!("Scene {}", scene.number),
            );
            titled_card(ui, width, &title, |ui| match scene {
                Some(scene) => detail(ui, cx, show, scene),
                None => text(ui, "No scenes yet.", Role::Body, Token::Dim),
            });
        }
        (_, Some(scene)) => {
            titled_card(ui, width, "Ramp", |ui| ramp_row(ui, cx, scene));
            titled_card(ui, width, "Actions and messages", |ui| {
                scene_actions(ui, cx, show, scene);
            });
        }
        (_, None) => {}
    });
}

/// The selected scene: its name, the actions, the notes and the lock.
fn detail(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, scene: &Scene) {
    let online = cx.online;
    let editing = &mut cx.view.scenes.draft;
    if let Some(draft) = editing.as_mut().filter(|draft| draft.scene == scene.id) {
        let mut done = false;
        let mut cancel = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(space::S8);
            number_field(ui, &mut draft.number);
            let width = (ui.available_width() - space::S8).clamp(120.0, 260.0);
            text_field(ui, &mut draft.name, "Scene name", width);
        });
        let holder = holder(show, draft.number, Some(scene.id));
        if let Some(holder) = holder {
            note(ui, &taken(holder), Token::Warn);
        }
        ui.add_space(space::S4);
        ui.horizontal(|ui| {
            done = button(ui, "Done", ButtonKind::Outline, online && holder.is_none()).clicked();
            cancel = button(ui, "Cancel", ButtonKind::Ghost, true).clicked();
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
        // The head's counts: a list needs no body.
        let counts = scene.counts;
        let names = (counts.names > 0).then(|| format!(" · {} names", counts.names));
        let members =
            (counts.members > 0).then(|| format!(" · groups of {} strips", counts.members));
        let stored = format!(
            "{} stored values{}{}",
            counts.values,
            names.unwrap_or_default(),
            members.unwrap_or_default()
        );
        text(ui, stored, Role::Body, Token::Dim);
    }
    ui.add_space(space::S8);
    actions(ui, cx, show, scene);
    card_heading(ui, "Notes");
    notes(ui, cx, show, scene);
    ui.add_space(space::S8);
    let lock = toggle(ui, "Locked", online, scene.locked, Token::Warn, None)
        .hint("A locked scene keeps its stored values and its scope, and cannot be removed.");
    if lock.clicked() {
        cx.transact(vec![Edit::PutScene(Scene {
            locked: !scene.locked,
            ..scene.clone()
        })]);
    }
}

/// The ramp time of `scene`: a chip for each common time, and a field for
/// any time up to [`MAX_RAMP_MS`].
fn ramp_row(ui: &mut Ui, cx: &mut Cx<'_>, scene: &Scene) {
    let online = cx.online;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        let ramps = RAMPS.map(|ms| Ramp::from_ms(ms).unwrap_or(Ramp::ZERO));
        let labels = ramps.map(ramp_label);
        let labels = labels.each_ref().map(String::as_str);
        let at = ramps.iter().position(|ramp| *ramp == scene.ramp);
        if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, online) {
            let ramp = ramps[index];
            cx.transact(vec![Edit::PutScene(Scene {
                ramp,
                ..scene.clone()
            })]);
        }
        if !RAMPS.contains(&scene.ramp.ms()) {
            crate::theme::widgets::choice(ui, &[&ramp_label(scene.ramp)], Some(0), online);
        }
    });
    ui.add_space(space::S4);
    let typed = &mut cx.view.scenes.ramp_text;
    let width = ui.available_width();
    let field = text_field(ui, typed, "Type a time: 45 s, 1500 ms", width);
    let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
    let ramp = parse_ramp(typed);
    if entered
        && online
        && let Some(ramp) = ramp
    {
        typed.clear();
        if ramp != scene.ramp {
            cx.transact(vec![Edit::PutScene(Scene {
                ramp,
                ..scene.clone()
            })]);
        }
    } else if !typed.trim().is_empty() && ramp.is_none() {
        note(
            ui,
            "Type a time from 0 to 600 s, such as 45 s or 1500 ms, then Enter.",
            Token::Warn,
        );
    }
    ui.add_space(space::S8);
    note(
        ui,
        "Levels ramp over this time. A switch that closes a path changes at once, and one that opens a path at the end; a fade-in opens at once and a fade-out closes at the end.",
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
    let width = ui.available_width();
    let response = text_field(ui, &mut draft.1, "Notes for the operator", width);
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

/// Recall, Set as next and Duplicate, the "Ask before recall" switch, then
/// Update, Rename and Remove.
fn actions(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, scene: &Scene) {
    let online = cx.online;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        let recall = if confirm_recall(cx) {
            two_step(
                ui,
                &mut cx.view.armed,
                Armed::RecallScene(scene.id),
                "Recall",
                "Confirm recall",
                online,
            )
        } else {
            action(ui, "Recall", online, false).clicked()
        };
        if recall {
            request(cx, SceneRequest::Recall(scene.id));
        }
        // With an active list: the cue of this scene that the operator
        // chose; else the engine picks the cue after the last one.
        let cue = cx.view.scenes.cue.filter(|cue| {
            (show.active_list())
                .and_then(|list| list.cue(*cue))
                .is_some_and(|listed| listed.scene == scene.id)
        });
        let is_next = match cue {
            Some(cue) => show.pointers.cue == Some(cue),
            None => show.pointers.next == Some(scene.id),
        };
        if action(ui, "Set as next", online && !is_next, false).clicked() {
            let next = match cue {
                Some(cue) => SceneRequest::SetNextCue(cue),
                None => SceneRequest::SetNext(Some(scene.id)),
            };
            request(cx, next);
        }
        // A copy takes the first free number after the scene.
        let free = (scene.number.saturating_add(1)..=u16::MAX)
            .find(|number| holder(show, *number, None).is_none());
        let duplicate = action(ui, "Duplicate", online && free.is_some(), false)
            .hint("A copy of this scene, unlocked, with the next free number.");
        if let Some(number) = free.filter(|_| duplicate.clicked()) {
            let id = SceneId::generate();
            cx.transact(vec![Edit::PutScene(Scene {
                id,
                number,
                name: copy_name(&scene.name),
                locked: false,
                ..scene.clone()
            })]);
            cx.view.scenes.selected = Some(id);
        }
    });
    let confirm = confirm_recall(cx);
    let hint = "When on, Recall needs a second click. Go always recalls at once. On by default on a remote client, off on the engine's own screen; this client keeps its choice while it runs.";
    if toggle(ui, "Ask before recall", true, confirm, Token::Text, None)
        .hint(hint)
        .clicked()
    {
        cx.view.scenes.confirm_recall = Some(!confirm);
    }
    ui.add_space(space::S4);
    change_row(ui, cx, scene);
}

/// Update, Rename and Remove of `scene`. Update and Remove change what
/// cannot be undone, so each needs a second click; a locked scene has
/// neither.
fn change_row(ui: &mut Ui, cx: &mut Cx<'_>, scene: &Scene) {
    let online = cx.online;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        let update = Armed::UpdateScene(scene.id);
        if scene.locked {
            action(ui, "Update", false, false).hint(LOCKED);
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
            action(ui, "Remove", false, false).hint(LOCKED);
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
            "Update stores the current mix in every group of the scope, in place of the stored values. Esc cancels.",
            Token::Warn,
        );
    }
}

/// The action of a scene in words, as the state that it sets: `Mute Lead
/// Vox`, `Unmute Lead Vox`, `Talkback on`, `Clear solo`, `All to B`.
fn action_label(show: &Show, action: &SoftKeyAction) -> String {
    let SoftKeyAction::Control(MidiAction::SetTo { target, value }) = *action else {
        return super::softkeys::action_name(show, action);
    };
    let strip = |strip: ObjectRef| super::notice::object_name(Some(show), &[], strip);
    match (target, value) {
        (ParamRef::Channel(id, ChannelParam::Mute), ParamValue::Switch(on)) => {
            format!(
                "{} {}",
                if on { "Mute" } else { "Unmute" },
                strip(ObjectRef::Channel(id))
            )
        }
        (ParamRef::Bus(id, BusParam::Mute), ParamValue::Switch(on)) => {
            format!(
                "{} {}",
                if on { "Mute" } else { "Unmute" },
                strip(ObjectRef::Bus(id))
            )
        }
        (ParamRef::DcaMute(id), ParamValue::Switch(on)) => {
            format!(
                "{} {}",
                if on { "Mute" } else { "Unmute" },
                strip(ObjectRef::Dca(id))
            )
        }
        (_, ParamValue::Switch(on)) => {
            let name = super::notice::param_name(Some(show), target);
            let mut chars = name.chars();
            let name: String = (chars.next().into_iter())
                .flat_map(char::to_uppercase)
                .chain(chars)
                .collect();
            format!("{name} {}", if on { "on" } else { "off" })
        }
        _ => super::softkeys::action_name(show, action),
    }
}

/// How many set actions and messages `scene` has, in words:
/// `2 set actions · 1 MIDI or OSC message`, or `No actions or messages.`
fn actions_count(scene: &Scene) -> String {
    let words = |count: usize, one: &str, many: &str| match count {
        1 => format!("1 {one}"),
        count => format!("{count} {many}"),
    };
    match (scene.actions.len(), scene.sends.len()) {
        (0, 0) => "No actions or messages.".to_owned(),
        (actions, 0) => words(actions, "set action", "set actions"),
        (0, sends) => words(sends, "MIDI or OSC message", "MIDI or OSC messages"),
        (actions, sends) => format!(
            "{} · {}",
            words(actions, "set action", "set actions"),
            words(sends, "MIDI or OSC message", "MIDI or OSC messages")
        ),
    }
}

/// The actions that run with each recall of `scene`, in order, each with Remove
/// (a second click confirms), "Add an action…" and its picker, then the
/// scene's MIDI and OSC messages.
fn scene_actions(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, scene: &Scene) {
    let online = cx.online;
    note(
        ui,
        "Each sets a state, in order, once, on the engine in control, with the recall; a scene holds one action for each target, so a second recall gives the same show. An action changes no recall-safe control. Undo recall does not take them back.",
        Token::Dim,
    );
    text(ui, actions_count(scene), Role::Body, Token::Text);
    let put = |actions: Vec<SoftKeyAction>| {
        Edit::PutScene(Scene {
            actions,
            ..scene.clone()
        })
    };
    let mut edit = None;
    ui.spacing_mut().item_spacing.y = space::S4;
    for (at, action) in scene.actions.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            let name = action_label(show, action);
            text(ui, format!("{}. {name}", at + 1), Role::Body, Token::Text);
            let armed = Armed::RemoveAction(scene.id, at);
            if two_step(
                ui,
                &mut cx.view.armed,
                armed,
                "Remove",
                "Confirm remove",
                online,
            ) {
                let mut actions = scene.actions.clone();
                actions.remove(at);
                edit = Some(put(actions));
            }
        });
    }
    let room = scene.actions.len() + scene.sends.len() < MAX_SCENE_ACTIONS;
    ui.add_space(space::S8);
    let open = cx.view.scenes.action_picker;
    let label = if open.is_some() {
        "Close the picker"
    } else {
        "Add an action…"
    };
    if button(ui, label, ButtonKind::Outline, online).clicked() {
        cx.view.scenes.action_picker = if open.is_some() { None } else { Some(None) };
    }
    if let Some(owner) = open
        && let Some(action) = action_picker(ui, cx, show, owner)
    {
        // One action for each target: an action for a target that the
        // scene sets already takes the place of that action.
        let target = lambda_model::action_target(&action);
        let replaced =
            (scene.actions.iter()).position(|old| lambda_model::action_target(old) == target);
        if room || replaced.is_some() {
            let mut actions = scene.actions.clone();
            match replaced {
                Some(at) => actions[at] = action,
                None => actions.push(action),
            }
            edit = Some(put(actions));
        }
    }
    if open.is_some() && !room {
        note(
            ui,
            "This scene has 8 actions and messages: a new one only takes the place of one for the same target.",
            Token::Warn,
        );
    }
    if let Some(edit) = edit {
        cx.transact(vec![edit]);
    }
    super::scene_sends::show(ui, cx, show, scene);
}

/// The picker of "Add an action…": Clear solo, All to A, All to B, then
/// the objects of the show and the states that each can be set to (the
/// target rows of the soft key editor, worded as states). Returns the
/// action that the operator picked; it takes the place of the scene's
/// action for the same target, if any.
fn action_picker(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    owner: Option<super::softkeys::Owner>,
) -> Option<SoftKeyAction> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        for action in [
            SoftKeyAction::ClearSolo,
            SoftKeyAction::AllSources(SourceSide::A),
            SoftKeyAction::AllSources(SourceSide::B),
        ] {
            if button(
                ui,
                &action_label(show, &action),
                ButtonKind::Outline,
                cx.online,
            )
            .clicked()
            {
                picked = Some(action);
            }
        }
    });
    text(
        ui,
        "Or set a state: pick an object, then the state.",
        Role::Label,
        Token::Dim,
    );
    let label = |control: &MidiAction| action_label(show, &SoftKeyAction::Control(*control));
    // Only what a scene can run: a state, never a level.
    let allowed =
        |control: &MidiAction| lambda_model::scene_can_run(&SoftKeyAction::Control(*control));
    match super::softkeys::control_rows(ui, show, (owner, false, None), &label, &allowed) {
        Some(super::softkeys::ControlPick::Owner(owner, _)) => {
            cx.view.scenes.action_picker = Some(Some(owner));
        }
        Some(super::softkeys::ControlPick::Control(control)) => {
            picked = Some(SoftKeyAction::Control(control));
        }
        None => {}
    }
    picked.filter(|action| lambda_model::scene_can_run(action) && cx.online)
}

/// The state of one cell of the scope editor, in words for its hover and
/// its accessible name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    /// Not in scope, nothing stored (for the safes: not safe).
    Off,
    /// In scope with stored values: a recall sets them (for the safes:
    /// safe). `covered`: through the every-strip row.
    On { covered: bool },
    /// In scope with no stored values: a recall sets nothing there until a
    /// Capture or an Update stores them.
    Empty { covered: bool },
    /// Stored but not in scope: kept, and not recalled.
    Kept,
}

impl Mark {
    /// The mark of a group that is `in_scope` (through every strip:
    /// `covered`) and `stored` (always for the safes).
    const fn of(in_scope: bool, covered: bool, stored: bool) -> Self {
        match (in_scope, stored) {
            (true, true) => Self::On { covered },
            (true, false) => Self::Empty { covered },
            (false, true) => Self::Kept,
            (false, false) => Self::Off,
        }
    }

    const fn words(self, safes: bool) -> &'static str {
        match (self, safes) {
            (Self::Off, true) => "not safe",
            (Self::On { .. }, true) => "safe",
            (Self::Off, false) => "off",
            (Self::On { .. }, false) => "recalls",
            (Self::Empty { .. }, _) => "in scope, nothing stored",
            (Self::Kept, _) => "stored, not recalled",
        }
    }
}

/// Why a strip cell under the every-strip row is on, and what a click does.
const COVERED: &str = "On through Every strip. A click takes this strip out: the group then lists every other strip, so strips added later do not get it.";

/// Paints `mark` in `inner`: a filled box (on), an outlined box with a bar
/// (on through every strip), an outlined warn box with a diagonal (in
/// scope, nothing stored), an outlined box with a dot (stored, not
/// recalled), an outlined box (off).
fn paint_mark(ui: &Ui, inner: Rect, mark: Mark, lit: Token, border: Token) {
    let painter = ui.painter();
    match mark {
        Mark::On { covered: false } => {
            painter.rect_filled(inner, 0.0, lit.color());
        }
        Mark::On { covered: true } => {
            painter.rect_stroke(inner, 0.0, border.hairline(), StrokeKind::Inside);
            let bar = Rect::from_center_size(inner.center(), Vec2::new(inner.width(), 4.0));
            painter.rect_filled(bar, 0.0, lit.color());
        }
        Mark::Empty { .. } => {
            painter.rect_stroke(inner, 0.0, Token::Warn.hairline(), StrokeKind::Inside);
            painter.line_segment(
                [inner.left_bottom(), inner.right_top()],
                egui::Stroke::new(HAIRLINE * 1.5, Token::Warn.color()),
            );
        }
        Mark::Kept => {
            painter.rect_stroke(inner, 0.0, border.hairline(), StrokeKind::Inside);
            painter.circle_filled(inner.center(), 2.5, Token::Dim.color());
        }
        Mark::Off => {
            painter.rect_stroke(inner, 0.0, border.hairline(), StrokeKind::Inside);
        }
    }
}

/// One cell of the scope editor, `size` large. A cell that is not
/// `enabled` does not react.
fn mark(
    ui: &mut Ui,
    size: Vec2,
    (mark, safes): (Mark, bool),
    lit: Token,
    label: &str,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let inner = Rect::from_center_size(rect.center(), Vec2::new(GROUP - space::S24, 10.0));
        let border = if enabled && response.hovered() {
            Token::Dim
        } else {
            Token::Faint
        };
        paint_mark(ui, inner, mark, lit, border);
        focus_outline(ui, &response, inner);
    }
    let words = mark.words(safes);
    let on = matches!(mark, Mark::On { .. } | Mark::Empty { .. });
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Checkbox,
            enabled,
            on,
            format!("{label}: {words}"),
        )
    });
    let hint = match mark {
        _ if !enabled => LOCKED,
        Mark::On { covered: true } => COVERED,
        Mark::Empty { .. } => {
            "In scope, but the scene stores nothing here: it recalls nothing here until Capture or Update stores the current values."
        }
        Mark::Kept => {
            "The scene stores values here, but its scope does not hold them: it keeps them and does not recall them."
        }
        Mark::On { covered: false } if safes => "Safe: no recall changes it.",
        Mark::On { covered: false } => "Recalls the stored values.",
        Mark::Off if safes => "Not safe.",
        Mark::Off => "Off: not stored, not recalled.",
    };
    response.hint(hint)
}

/// The legend of the scope editor: each mark and its words.
fn legend(ui: &mut Ui, safes: bool, lit: Token) {
    let marks: &[Mark] = if safes {
        &[
            Mark::On { covered: false },
            Mark::On { covered: true },
            Mark::Off,
        ]
    } else {
        &[
            Mark::On { covered: false },
            Mark::Empty { covered: false },
            Mark::Kept,
            Mark::Off,
        ]
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(space::S12, space::S4);
        for mark in marks {
            let words = match mark {
                Mark::On { covered: true } => "through Every strip",
                mark => mark.words(safes),
            };
            let width = galley(ui, words, Role::Label, Token::Dim, f32::INFINITY)
                .size()
                .x;
            let (rect, _) = ui.allocate_exact_size(Vec2::new(28.0 + width, 18.0), Sense::hover());
            let sample = Rect::from_min_size(
                Pos2::new(rect.left(), rect.center().y - 5.0),
                Vec2::new(22.0, 10.0),
            );
            paint_mark(ui, sample, *mark, lit, Token::Faint);
            paint_text(
                ui,
                Pos2::new(rect.left() + 28.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                words,
                Role::Label,
                Token::Dim,
                width + 1.0,
            );
        }
    });
}

/// The scope editor: the Scene scope or Recall safes switch and the
/// legend, then the grid, which scrolls both ways in its own area with
/// the strip names pinned. For a scene, a cell shows whether the scene
/// stores values there, and Capture stores the current values of a column
/// or a row in it.
fn scope_editor(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, scene: Option<&Scene>) {
    ui.add_space(space::S8);
    let choices = [ScopeOf::Scene, ScopeOf::Safes];
    let at = choices.iter().position(|of| *of == cx.view.scenes.scope);
    let labels = ["Scene scope", "Recall safes"];
    if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, true) {
        cx.view.scenes.scope = choices[index];
    }
    ui.add_space(space::S4);
    let of = cx.view.scenes.scope;
    let (scope, lit, scene) = match (of, scene) {
        (ScopeOf::Scene, Some(scene)) => {
            let line = format!("What {} stores and recalls.", scene.name);
            text(ui, line, Role::Body, Token::Dim);
            if scene.locked {
                note(
                    ui,
                    "Locked: unlock the scene to change its scope.",
                    Token::Warn,
                );
            }
            (&scene.scope, Token::Text, Some(scene))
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
            let line = "What no recall changes, for every scene.";
            text(ui, line, Role::Body, Token::Dim);
            note(
                ui,
                "A recall-safe member of a gang stays out of recalls and scene actions while its gang mates move.",
                Token::Dim,
            );
            (&show.safes, Token::Warn, None)
        }
    };
    legend(ui, scene.is_none(), lit);
    if scene.is_some() {
        note(
            ui,
            "A scene stores only the groups that were in its scope at Store, Update or Capture. Capture stores a column or a row now and keeps every other stored value.",
            Token::Dim,
        );
    }
    ui.add_space(space::S4);
    let grid = ScopeGrid::new(scope);
    let enabled = cx.online && !scene.is_some_and(|scene| scene.locked);
    let outcome = egui::ScrollArea::vertical()
        .id_salt("scope-rows")
        .auto_shrink(false)
        .show(ui, |ui| {
            let outcome = grid_rows(ui, show, &grid, scene, lit, enabled);
            let fx = fx_rules(ui, show, &grid, scene, enabled);
            ui.add_space(space::S24);
            fx.or(outcome)
        })
        .inner;
    match (outcome, scene) {
        (Some(Outcome::Scope(next)), Some(scene)) => request(
            cx,
            SceneRequest::Scope {
                scene: scene.id,
                scope: next.scope(),
            },
        ),
        (Some(Outcome::Scope(next)), None) => request(cx, SceneRequest::Safes(next.scope())),
        (Some(Outcome::Capture(part)), Some(scene)) => request(
            cx,
            SceneRequest::Capture(SceneCapture {
                part,
                scenes: SceneSet::Only(vec![scene.id]),
                reference: None,
            }),
        ),
        _ => {}
    }
}

/// What a click in the scope editor asks for.
enum Outcome {
    /// The scope or the safes after the click.
    Scope(ScopeGrid),
    /// A capture of this part of the mix into the scene.
    Capture(RecallScope),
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

/// The FX rules of the scope, one row each: the FX, what the rule does
/// (for a scene, also when it stores none of the values), and Remove rule.
/// The insert menu adds rules.
fn fx_rules(
    ui: &mut Ui,
    show: &Show,
    grid: &ScopeGrid,
    scene: Option<&Scene>,
    enabled: bool,
) -> Option<Outcome> {
    if grid.fx_rules().is_empty() {
        return None;
    }
    let mut changed = None;
    ui.add_space(space::S8);
    text(ui, "FX", Role::Label, Token::Dim);
    let stored = scene.map(Scene::stored);
    for &(fx, holds) in grid.fx_rules() {
        let held = (stored.as_ref()).is_none_or(|stored| stored.holds_fx(fx, show.fx_owner(fx)));
        let effect = match (scene.is_some(), holds, held) {
            (false, true, _) => "Safe",
            (false, false, _) => "Not safe",
            (true, true, true) => "Recalled",
            (true, true, false) => "In scope, nothing stored",
            (true, false, _) => "Not recalled",
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(space::S8);
            text(ui, fx_label(show, fx), Role::Body, Token::Text);
            text(ui, effect, Role::Body, Token::Dim);
            let hint = if enabled {
                "The strip's rules decide for this FX again."
            } else {
                LOCKED
            };
            if button(ui, "Remove rule", ButtonKind::Outline, enabled)
                .hint(hint)
                .clicked()
            {
                let mut next = grid.clone();
                next.remove_fx(fx);
                changed = Some(Outcome::Scope(next));
            }
        });
    }
    changed
}

/// The scope's FX rules for the instances on `strips`, for a capture.
fn fx_part(show: &Show, grid: &ScopeGrid, strips: &[StripRef]) -> Vec<ScopeRule> {
    (grid.fx_rules().iter())
        .filter(|(fx, _)| (show.fx_owner(*fx)).is_some_and(|strip| strips.contains(&strip)))
        .map(|&(fx, holds)| ScopeRule {
            strips: StripSet::Fx(fx),
            groups: if holds {
                GroupSet::INSERTS
            } else {
                GroupSet::EMPTY
            },
        })
        .collect()
}

/// The part of the mix that Capture of the column `group` stores: the
/// group of every strip that the scope holds it for. `None` when it holds
/// it for no strip.
fn column_part(show: &Show, grid: &ScopeGrid, group: ParamGroup) -> Option<RecallScope> {
    let groups = GroupSet::EMPTY.with(group);
    let strips: Vec<StripRef> = (show.strips().map(Strip::strip_ref))
        .filter(|strip| grid.holds(*strip, group))
        .collect();
    let rule = if grid.all().contains(group) {
        ScopeRule {
            strips: StripSet::All,
            groups,
        }
    } else if group.of_strip() && !strips.is_empty() {
        ScopeRule {
            strips: StripSet::Only(strips.clone()),
            groups,
        }
    } else {
        return None;
    };
    let mut rules = vec![rule];
    if group == ParamGroup::Inserts {
        rules.extend(fx_part(show, grid, &strips));
    }
    Some(RecallScope(rules))
}

/// The part of the mix that Capture of the row of `strip` stores: each
/// group of the strip that the scope holds. `None` when it holds none.
fn row_part(
    show: &Show,
    grid: &ScopeGrid,
    strip: StripRef,
    row: &[ParamGroup],
) -> Option<RecallScope> {
    let groups: GroupSet = (row.iter().copied())
        .filter(|group| grid.holds(strip, *group))
        .collect();
    if groups == GroupSet::EMPTY {
        return None;
    }
    let mut rules = vec![ScopeRule {
        strips: StripSet::Only(vec![strip]),
        groups,
    }];
    if groups.contains(ParamGroup::Inserts) {
        rules.extend(fx_part(show, grid, &[strip]));
    }
    Some(RecallScope(rules))
}

/// Capture for `part`, `size` large: the first click arms it (`Confirm`),
/// the second asks for the capture.
fn capture_button(
    ui: &mut Ui,
    (key, size): (&str, Vec2),
    part: RecallScope,
    enabled: bool,
    outcome: &mut Option<Outcome>,
) {
    let id = egui::Id::new(CAPTURE_ARMED);
    let armed = ui.ctx().data(|data| data.get_temp::<String>(id));
    let on = armed.as_deref() == Some(key);
    let label = if on { "Confirm" } else { "Capture" };
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let body = rect.shrink2(Vec2::new(space::S4, 0.0));
        let (fill, token) = match (enabled, on) {
            (false, _) => (None, Token::Faint),
            (true, true) => (Some(Token::Accent), Token::AccentText),
            (true, false) => (response.hovered().then_some(Token::HoverFill), Token::Text),
        };
        if let Some(fill) = fill {
            ui.painter().rect_filled(body, radius::SMALL, fill.color());
        }
        ui.painter().rect_stroke(
            body,
            radius::SMALL,
            Token::Hairline.hairline(),
            StrokeKind::Inside,
        );
        paint_text(
            ui,
            body.center(),
            egui::Align2::CENTER_CENTER,
            label,
            Role::Body,
            token,
            body.width(),
        );
        focus_outline(ui, &response, body);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    let hint = "Stores the current values of this part in the scene and keeps every other stored value. A second click confirms.";
    if response.hint(hint).clicked() {
        if on {
            ui.ctx().data_mut(|data| data.remove::<String>(id));
            *outcome = Some(Outcome::Capture(part));
        } else {
            ui.ctx()
                .data_mut(|data| data.insert_temp(id, key.to_owned()));
        }
    }
}

/// The grid of the scope editor: the strip names pinned in a column at
/// the left, and the cells in a scroll area across. For a scene that is
/// not locked, Capture under each column header and at the end of each
/// row stores the current values of that part in it (a second click
/// confirms). Returns what a click asks for. A grid that is not `enabled`
/// does not react.
#[allow(
    clippy::too_many_lines,
    reason = "the two halves of one grid, row by row"
)]
fn grid_rows(
    ui: &mut Ui,
    show: &Show,
    grid: &ScopeGrid,
    scene: Option<&Scene>,
    lit: Token,
    enabled: bool,
) -> Option<Outcome> {
    let height = ROW;
    let size = Vec2::new(GROUP, height);
    let name_width = if ui.available_width() < 600.0 {
        120.0
    } else {
        160.0
    };
    let stored = scene.map(Scene::stored);
    let safes = scene.is_none();
    let capture = scene.is_some_and(|scene| !scene.locked);
    let strips: Vec<StripRef> = show.strips().map(Strip::strip_ref).collect();
    // The groups and the preamps belong to no strip: only the every-strip
    // row holds them.
    let row: Vec<ParamGroup> = (ParamGroup::ALL.into_iter())
        .filter(|group| group.of_strip())
        .collect();
    let mut outcome = None;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        // The pinned names: as high as the cells' rows.
        ui.vertical(|ui| {
            ui.set_width(name_width);
            cell(ui, "Strip", name_width, Role::Label, Token::Dim);
            if capture {
                ui.add_space(height);
            }
            let (every, _) = ui.allocate_exact_size(Vec2::new(name_width, height), Sense::hover());
            paint_text(
                ui,
                every.left_center(),
                egui::Align2::LEFT_CENTER,
                "Every strip",
                Role::Title,
                Token::Text,
                name_width,
            );
            ui.add_space(space::S4);
            for strip in show.strips() {
                let strip_ref = strip.strip_ref();
                let name = format!("{}  {}", strip.name(), width_name(strip.width()));
                let at = Vec2::new(name_width, height);
                if row_name(ui, &name, at, enabled).clicked() {
                    let mut next = grid.clone();
                    next.toggle_row(strip_ref, &row, &strips);
                    outcome = Some(Outcome::Scope(next));
                }
            }
        });
        egui::ScrollArea::horizontal()
            .id_salt("scope-cells")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        for group in ParamGroup::ALL {
                            cell(ui, group_name(group), GROUP, Role::Label, Token::Dim);
                        }
                    });
                    if capture {
                        ui.horizontal(|ui| {
                            for group in ParamGroup::ALL {
                                match column_part(show, grid, group) {
                                    Some(part) => {
                                        let key = format!("column {}", group_name(group));
                                        let at = (key.as_str(), size);
                                        capture_button(ui, at, part, enabled, &mut outcome);
                                    }
                                    None => {
                                        ui.allocate_exact_size(size, Sense::hover());
                                    }
                                }
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        for group in ParamGroup::ALL {
                            let in_scope = grid.all().contains(group);
                            let held = (stored.as_ref()).is_none_or(|stored| {
                                if group.of_strip() {
                                    strips.iter().any(|strip| stored.holds(*strip, group))
                                } else {
                                    stored.holds_shared(group)
                                }
                            });
                            let state = (Mark::of(in_scope, false, held), safes);
                            let label = format!("Every strip {}", group_name(group));
                            let response = mark(ui, size, state, lit, &label, enabled);
                            let response = if enabled {
                                response.hint(group_hint(group))
                            } else {
                                response
                            };
                            if response.clicked() {
                                let mut next = grid.clone();
                                next.toggle_all(group);
                                outcome = Some(Outcome::Scope(next));
                            }
                        }
                    });
                    ui.add_space(space::S4);
                    for strip in show.strips() {
                        let strip_ref = strip.strip_ref();
                        ui.horizontal(|ui| {
                            for group in ParamGroup::ALL {
                                if !row.contains(&group) {
                                    ui.allocate_exact_size(size, Sense::hover());
                                    continue;
                                }
                                let covered = grid.all().contains(group);
                                let in_scope = grid.holds(strip_ref, group);
                                let held = (stored.as_ref())
                                    .is_none_or(|stored| stored.holds(strip_ref, group));
                                let state = (Mark::of(in_scope, covered, held), safes);
                                let label = format!("{} {}", strip.name(), group_name(group));
                                if mark(ui, size, state, lit, &label, enabled).clicked() {
                                    let mut next = grid.clone();
                                    next.toggle(strip_ref, group, &strips);
                                    outcome = Some(Outcome::Scope(next));
                                }
                            }
                            let part = row_part(show, grid, strip_ref, &row);
                            if let Some(part) = part.filter(|_| capture) {
                                ui.add_space(space::S8);
                                let key = format!("row {strip_ref:?}");
                                let at = (key.as_str(), size);
                                capture_button(ui, at, part, enabled, &mut outcome);
                            }
                        });
                    }
                });
            });
    });
    outcome
}

/// The name of a strip row, `size` large: a click turns every group of
/// the row on, or off when the row holds them all. A name that is not
/// `enabled` does not react.
fn row_name(ui: &mut Ui, name: &str, size: Vec2, enabled: bool) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let token = if enabled && response.hovered() {
        Token::Accent
    } else {
        Token::Text
    };
    paint_text(
        ui,
        rect.left_center(),
        egui::Align2::LEFT_CENTER,
        name,
        Role::Body,
        token,
        size.x - space::S4,
    );
    focus_outline(ui, &response, rect);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, name));
    if enabled {
        response.hint("A click turns every group of this strip on, or off when all are on.")
    } else {
        response.hint(LOCKED)
    }
}

#[cfg(test)]
mod tests {
    /// Finding A6: Duplicate of a scene with a name at the text limit
    /// failed. The copy's name stays within the limit and cuts the name
    /// at a character boundary.
    #[test]
    fn a_copy_of_a_long_name_stays_within_the_text_limit() {
        let name = "é".repeat(lambda_model::MAX_TEXT_BYTES / 2);
        let copy = super::copy_name(&name);
        assert!(copy.len() <= lambda_model::MAX_TEXT_BYTES);
        assert!(copy.ends_with("é copy"));
        assert_eq!(super::copy_name("Verse"), "Verse copy");
    }
}
