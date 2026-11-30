//! Soft keys: the bar over the name bar, what a press does, and the editor.
//!
//! The show keeps the keys ([`lambda_model::SoftKey`]), so every UI on the
//! engine has the same ones. A press turns into the request that the
//! action names, or into a change of UI state (a mix, a spill): [`press`]
//! is the one path of a click on the bar and of F1 to F12 (with Shift, 13
//! to 24). The bar lines up with the mixer: its "Soft keys…" entry sits
//! over the layer rail, and the keys start over the first column. For a
//! client that may recall scenes, the right end of the bar holds the next
//! scene, ‹, › and Go ([`scene_block`]).

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{
    CueId, GroupRef, LayerItem, MAX_SOFT_KEYS, MidiAction, ObjectRef, ParamRef, ParamValue,
    SceneStep, Show, SoftKey, SoftKeyAction, SoftKeyId, Solo, SourceSide, StripRef,
};
use lambda_protocol::{Request, SceneRequest};

use crate::app::{Armed, Command, Cx, Overlay};
use crate::edits::{ParamUse, uses};
use crate::screens::editor::PALETTE;
use crate::screens::mixer;
use crate::screens::notice::{capitalized, model_error_text, object_name, param_name};
use crate::screens::setup::action_text;
use crate::screens::strip::{STRIP_WIDTH, paint_rail, rail_colour};
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    action, choice, list_row, note, paint_state, paint_text, popover_room, popover_title, text,
    text_field, toggle, toggle_at, two_step,
};
use crate::theme::{HAIRLINE, LINE, ROW, Role, TARGET, Token, radius, space};

/// The height of the soft key bar: a key of two lines and its gutters.
pub const BAR: f32 = KEY + space::S6 * 2.0;
/// The height of a key: its name and its state, each on a line; a control
/// high.
const KEY: f32 = LINE * 2.0 + space::S4 * 2.0;

/// The state of the soft key editor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SoftKeysView {
    /// The key in the form: a new key, or a copy of a key of the show.
    pub draft: Option<SoftKey>,
    /// The object whose parameters the form lists, for a toggle or a
    /// fixed value.
    pub owner: Option<Owner>,
    /// True while the operator shows a folded soft key bar ([`folded`]).
    pub open: bool,
}

/// Under this window height the soft key bar folds to a "Soft keys"
/// switch in the top bar, so the faders keep their travel
/// (`docs/ui-design.md` §3.2). A 1920 × 1080 window at 100 % or 85 %
/// keeps its bar.
pub const FOLD_HEIGHT: f32 = 900.0;

/// True when the soft key bar folds: a window under [`FOLD_HEIGHT`].
pub fn folded(ctx: &egui::Context) -> bool {
    ctx.content_rect().height() < FOLD_HEIGHT
}

/// The switch of a folded soft key bar: lit while the bar shows. Nothing
/// when the bar does not fold or the show has no soft key.
pub fn fold_switch(ui: &mut Ui, cx: &mut Cx<'_>) {
    let keys = cx
        .mirror
        .show()
        .is_some_and(|show| !show.soft_keys.is_empty());
    if !keys || !folded(ui.ctx()) {
        return;
    }
    let open = cx.view.soft_keys.open;
    if toggle(ui, "Soft keys", true, open, Token::Accent, None)
        .hint("Show or hide the soft keys")
        .clicked()
    {
        cx.view.soft_keys.open = !open;
    }
}

/// An object that has parameters for a soft key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// A channel or a bus.
    Strip(StripRef),
    /// A DCA or a mute group.
    Group(GroupRef),
    /// A cue bus.
    Cue(CueId),
}

/// The name of soft key `index` on the keyboard: `F1` to `F12`, then
/// `⇧F1` to `⇧F12`.
pub fn key_hint(index: usize) -> String {
    if index < 12 {
        format!("F{}", index + 1)
    } else {
        format!("⇧F{}", index - 11)
    }
}

/// A key's name: its label, or one made from its action.
pub fn key_name(show: &Show, key: &SoftKey) -> String {
    let label = key.label.trim();
    if label.is_empty() {
        action_name(show, &key.action)
    } else {
        label.to_owned()
    }
}

/// The name of an object of a soft key.
fn name(show: &Show, object: ObjectRef) -> String {
    object_name(Some(show), &[], object)
}

/// The object of a layer item.
const fn item_object(item: LayerItem) -> ObjectRef {
    match item {
        LayerItem::Channel(id) => ObjectRef::Channel(id),
        LayerItem::Bus(id) => ObjectRef::Bus(id),
        LayerItem::Dca(id) => ObjectRef::Dca(id),
        LayerItem::MuteGroup(id) => ObjectRef::MuteGroup(id),
    }
}

/// A scene step in words.
const fn step_word(step: SceneStep) -> &'static str {
    match step {
        SceneStep::Go => "Go",
        SceneStep::Next => "Next scene",
        SceneStep::Previous => "Previous scene",
        SceneStep::Undo => "Undo recall",
    }
}

/// A short name made from an action: `Band`, `Kick mute`, `Go`,
/// `Recall 12`, `Mix Mon`, `Spill Drums`, `All to B`.
pub(crate) fn action_name(show: &Show, action: &SoftKeyAction) -> String {
    match *action {
        SoftKeyAction::Control(MidiAction::Toggle(ParamRef::MuteGroup(id))) => {
            name(show, ObjectRef::MuteGroup(id))
        }
        SoftKeyAction::Control(MidiAction::Toggle(target)) => {
            let text = param_name(Some(show), target);
            capitalized(text.trim_start_matches("the ").to_owned())
        }
        SoftKeyAction::Control(MidiAction::ToggleMute(strip)) => {
            format!("{} mute", name(show, strip.into()))
        }
        SoftKeyAction::Control(MidiAction::Scene(step)) => step_word(step).to_owned(),
        SoftKeyAction::Control(MidiAction::RecallScene(id)) => show
            .scene(id)
            .map_or_else(|_| "Recall".to_owned(), |s| format!("Recall {}", s.number)),
        SoftKeyAction::Control(action) => capitalized(action_text(show, &action)),
        SoftKeyAction::ClearSolo => "Clear solo".to_owned(),
        SoftKeyAction::Mix(item) => format!("Mix {}", name(show, item_object(item))),
        SoftKeyAction::Spill(dca) => format!("Spill {}", name(show, ObjectRef::Dca(dca))),
        SoftKeyAction::AllSources(SourceSide::A) => "All to A".to_owned(),
        SoftKeyAction::AllSources(SourceSide::B) => "All to B".to_owned(),
        SoftKeyAction::Lock => "Lock".to_owned(),
        SoftKeyAction::Soundcheck => "Soundcheck".to_owned(),
        SoftKeyAction::TapTempo => "Tap tempo".to_owned(),
    }
}

/// How a key looks now: its state line (a dot, if any, and words), the
/// colour it is lit in while its state is on, and whether a press acts.
struct Look {
    state: Option<(Option<Token>, String)>,
    lit: Option<Token>,
    enabled: bool,
}

/// The colour of a lit key whose action changes `target`: warn for a
/// mute, else info.
const fn lit_token(target: ParamRef) -> Token {
    match target {
        ParamRef::Channel(_, lambda_model::ChannelParam::Mute)
        | ParamRef::Bus(_, lambda_model::BusParam::Mute)
        | ParamRef::DcaMute(_)
        | ParamRef::MuteGroup(_) => Token::Warn,
        _ => Token::Info,
    }
}

/// An on or off state, lit in `token` while on.
fn switch_look(on: bool, token: Token, enabled: bool) -> Look {
    let (dot, word) = if on {
        (token, "On")
    } else {
        (Token::Faint, "Off")
    };
    Look {
        state: Some((Some(dot), word.to_owned())),
        lit: on.then_some(token),
        enabled,
    }
}

/// The next scene in words, `12 Interval`, or `No next scene`.
fn next_scene(show: &Show) -> Option<String> {
    let next = show.pointers.next.and_then(|id| show.scene(id).ok())?;
    Some(super::scenes::cue_label(show, show.pointers.cue, next))
}

/// The look of a Go, Next, Previous or Undo key.
fn step_look(cx: &Cx<'_>, show: &Show, step: SceneStep) -> Look {
    let online = cx.online;
    let words = |words: String| Some((None, words));
    let next = next_scene(show);
    match step {
        // As the Go button of the Scenes screen: Go waits while a scene
        // request waits, as the next scene may change.
        SceneStep::Go => {
            let waiting = cx.mirror.scene_waits();
            Look {
                enabled: super::scenes::can_go(cx, show),
                state: words(match next {
                    Some(next) if waiting => format!("{next} · waiting"),
                    Some(next) => next,
                    None => "No next scene".to_owned(),
                }),
                lit: None,
            }
        }
        SceneStep::Next | SceneStep::Previous => Look {
            state: words(next.map_or_else(
                || "No next scene".to_owned(),
                |next| format!("Next: {next}"),
            )),
            lit: None,
            enabled: online,
        },
        SceneStep::Undo => {
            let undo = show.pointers.undo;
            Look {
                state: words(if undo { "Can undo" } else { "Nothing to undo" }.to_owned()),
                lit: None,
                enabled: online && undo,
            }
        }
    }
}

fn look(cx: &Cx<'_>, show: &Show, key: &SoftKey) -> Look {
    let online = cx.online;
    match key.action {
        SoftKeyAction::Control(MidiAction::Scene(step)) => step_look(cx, show, step),
        SoftKeyAction::Control(MidiAction::RecallScene(id)) => {
            let last = show.pointers.last == Some(id);
            let scene = show.scene(id).map(|scene| scene.name.clone());
            Look {
                state: if last {
                    Some((Some(Token::Success), "Last".to_owned()))
                } else {
                    scene.ok().map(|name| (None, name))
                },
                lit: None,
                enabled: online,
            }
        }
        SoftKeyAction::Control(control) => {
            let current = control
                .target()
                .and_then(|target| Some((target, show.param(&target).ok()?.0)));
            match (control, current) {
                (MidiAction::SetTo { value, .. }, Some((target, current))) => {
                    let set = current == value;
                    Look {
                        state: Some((
                            Some(if set { lit_token(target) } else { Token::Faint }),
                            if set { "Set" } else { "Not set" }.to_owned(),
                        )),
                        lit: set.then_some(lit_token(target)),
                        enabled: online,
                    }
                }
                (_, Some((target, ParamValue::Switch(on)))) => {
                    switch_look(on, lit_token(target), online)
                }
                _ => Look {
                    state: None,
                    lit: None,
                    enabled: false,
                },
            }
        }
        SoftKeyAction::ClearSolo => {
            let soloed = show
                .strips()
                .filter(|strip| show.solo(cx.view.cue, strip.strip_ref()) != Solo::Off)
                .count();
            Look {
                state: Some(if soloed > 0 {
                    (Some(Token::Info), format!("Solo · {soloed}"))
                } else {
                    (Some(Token::Faint), "No solo".to_owned())
                }),
                lit: None,
                enabled: online && soloed > 0,
            }
        }
        SoftKeyAction::Mix(item) => {
            let on = match (item.strip(), item.group()) {
                (Some(strip), _) => cx.view.mix == Some(strip),
                (None, group) => group.is_some() && cx.view.group_mix == group,
            };
            switch_look(on, Token::Accent, true)
        }
        SoftKeyAction::Spill(dca) => {
            let on = cx.view.spill.is_some_and(|spill| spill.dca == dca);
            switch_look(on, Token::Accent, true)
        }
        // While the virtual soundcheck is on, only a channel's own switch
        // and Return to live change a source ([`Show::all_to`]).
        SoftKeyAction::AllSources(side) => switch_look(
            show.all_on(side),
            Token::Info,
            online && !show.soundcheck.is_on(),
        ),
        // While locked, the lock takes every press; the key needs no engine.
        SoftKeyAction::Lock => switch_look(cx.view.surface.is_locked(), Token::Warn, true),
        SoftKeyAction::Soundcheck => switch_look(show.soundcheck.is_on(), Token::Warn, online),
        // The Delays' tempo, lit while a count goes on.
        SoftKeyAction::TapTempo => {
            let tempo = show.delay_tempo();
            Look {
                state: Some((
                    None,
                    tempo.map_or_else(|| "No delay".to_owned(), |bpm| format!("{bpm:.1} BPM")),
                )),
                lit: cx.view.tap.counting(cx.now).then_some(Token::Accent),
                enabled: online && tempo.is_some(),
            }
        }
    }
}

/// Does what `key` does, when it can act now: the one path of a click on
/// the bar and of its F key.
pub fn press(cx: &mut Cx<'_>, show: &Show, key: &SoftKey) {
    if !look(cx, show, key).enabled {
        return;
    }
    let scene = |cx: &mut Cx<'_>, request| {
        cx.commands.push(Command::Request(Request::Scene(request)));
    };
    match key.action {
        SoftKeyAction::Control(MidiAction::RecallScene(id)) => scene(cx, SceneRequest::Recall(id)),
        // The key shows the next scene or cue, so Go names it.
        SoftKeyAction::Control(MidiAction::Scene(SceneStep::Go)) => super::scenes::go(cx, show),
        SoftKeyAction::Control(MidiAction::Scene(step)) => scene(
            cx,
            match step {
                SceneStep::Go => return,
                SceneStep::Next => SceneRequest::Next,
                SceneStep::Previous => SceneRequest::Previous,
                SceneStep::Undo => SceneRequest::Undo,
            },
        ),
        // A press is one trigger of the action, at full data.
        SoftKeyAction::Control(control) => {
            let value = control.target().and_then(|target| {
                let (current, spec) = show.param(&target).ok()?;
                let value = control.value(true, 1.0, current, &spec)?;
                Some((target, value))
            });
            if let Some((target, value)) = value {
                cx.set(target, value);
            }
        }
        SoftKeyAction::ClearSolo => cx.commands.push(Command::Request(Request::ClearSolo)),
        SoftKeyAction::Mix(item) => match (item.strip(), item.group()) {
            (Some(strip), _) => cx.view.toggle_mix(strip),
            (None, Some(group)) => cx.view.toggle_group_mix(group),
            (None, None) => {}
        },
        SoftKeyAction::Spill(dca) => cx.view.toggle_spill(dca),
        SoftKeyAction::Lock => cx.view.surface.lock(),
        // Start waits for the panel; Return to live needs no question.
        SoftKeyAction::Soundcheck if show.soundcheck.is_on() => cx
            .commands
            .push(Command::Request(Request::Soundcheck(false, Vec::new()))),
        SoftKeyAction::Soundcheck => {
            cx.view.screen = crate::app::Screen::Patch;
            cx.view.overlay = None;
            cx.view.patch.soundcheck = true;
        }
        // The engine resolves it when it commits.
        SoftKeyAction::AllSources(side) => {
            cx.commands
                .push(Command::Request(Request::AllSources(side)));
        }
        // From the second tap of a count, every Delay in one request.
        SoftKeyAction::TapTempo => {
            if let Some(bpm) = cx.view.tap.tap(cx.now) {
                let sets = show.tempo_sets(bpm);
                if !sets.is_empty() {
                    cx.commands.push(Command::Request(Request::Set(sets)));
                }
            }
        }
    }
}

/// "Soft keys…": opens the editor at `at`, with an empty form.
fn open_editor(cx: &mut Cx<'_>, at: Pos2) {
    cx.view.soft_keys = SoftKeysView::default();
    cx.view.overlay = Some((Overlay::SoftKeys, at));
}

/// The top bar's "Soft keys…" while the show has no soft key, so the bar
/// is hidden.
pub fn entry(ui: &mut Ui, cx: &mut Cx<'_>) {
    let response = toggle(ui, "Soft keys…", true, false, Token::Text, None)
        .hint("Set up keys for the actions you use most in a show");
    if response.clicked() {
        open_editor(cx, response.rect.left_bottom() + Vec2::new(0.0, space::S6));
    }
}

/// The soft key bar: "Soft keys…" over the layer rail, then one key per
/// soft key from the first column, each at most a column wide.
pub fn bar(ui: &mut Ui, cx: &mut Cx<'_>) {
    let full = ui.max_rect();
    ui.painter().hline(
        full.x_range(),
        full.top() + HAIRLINE / 2.0,
        Token::Hairline.hairline(),
    );
    let Some(show) = cx.mirror.show() else {
        return;
    };
    let row = Rect::from_min_max(
        Pos2::new(full.left() + space::S12, full.top() + space::S6),
        Pos2::new(full.right() - space::S12, full.bottom() - space::S6),
    );
    let layout = mixer::layout(row, show, cx.view);
    let rail = layout.rail;
    let entry = toggle_at(
        ui,
        rail,
        Id::new("soft-keys-edit"),
        "Soft keys…",
        true,
        false,
        Token::Text,
    )
    .hint("Add, change, move or remove soft keys");
    if entry.clicked() {
        open_editor(cx, rail.left_top() - Vec2::new(0.0, 520.0));
    }
    let mut keys = layout.body;
    // The next scene and Go take the right end, for a client that may
    // recall scenes, while the show has scenes.
    let scenes = !show.scenes.is_empty()
        && cx
            .mirror
            .access()
            .allows(&Request::Scene(SceneRequest::Next));
    if scenes {
        let block = Rect::from_min_max(Pos2::new(keys.right() - SCENE_BLOCK, keys.top()), keys.max);
        scene_block(ui, cx, show, block);
        keys.max.x = block.left() - space::S12;
    }
    let count = show.soft_keys.len();
    #[allow(clippy::cast_precision_loss, reason = "at most 24 keys")]
    let width = ((keys.width() - space::S6 * (count as f32 - 1.0)) / count as f32).min(STRIP_WIDTH);
    let mut left = keys.left();
    for (index, key) in show.soft_keys.iter().enumerate() {
        let rect =
            Rect::from_min_size(Pos2::new(left, keys.top()), Vec2::new(width, keys.height()));
        left += width + space::S6;
        if key_at(ui, cx, show, key, index, rect).clicked() {
            press(cx, show, key);
        }
    }
}

/// The width of the next scene's box in the scene block.
const NEXT: f32 = 250.0;
/// The width of Go in the scene block.
const GO: f32 = 112.0;
/// The width of the scene block of the bar: the next scene, ‹, › and Go.
const SCENE_BLOCK: f32 = NEXT + (KEY + space::S8) * 2.0 + space::S8 + GO;

/// The scene block in `rect`, at the right end of the bar: the next scene
/// (`Next scene` over its number and name; a tap opens Scenes), ‹ and ›
/// (the previous and the next scene become the next one), and Go, the
/// Scenes screen's Go ([`super::scenes::go`]) with its rule.
fn scene_block(ui: &Ui, cx: &mut Cx<'_>, show: &Show, rect: Rect) {
    let next = Rect::from_min_size(rect.min, Vec2::new(NEXT, rect.height()));
    next_scene_box(ui, cx, show, next);
    let mut left = next.right() + space::S8;
    for (arrow, request, hint) in [
        (
            "‹",
            SceneRequest::Previous,
            "The previous scene becomes the next one",
        ),
        (
            "›",
            SceneRequest::Next,
            "The scene after it becomes the next one",
        ),
    ] {
        let step = Rect::from_min_size(Pos2::new(left, rect.top()), Vec2::new(KEY, rect.height()));
        left = step.right() + space::S8;
        let id = Id::new(("bar-scene-step", arrow));
        if toggle_at(ui, step, id, arrow, cx.online, false, Token::Text)
            .hint(hint)
            .clicked()
        {
            cx.commands.push(Command::Request(Request::Scene(request)));
        }
    }
    let go = Rect::from_min_max(Pos2::new(rect.right() - GO, rect.top()), rect.max);
    go_key(ui, cx, show, go);
}

/// The next scene's box of the scene block in `rect`: `Next scene` (and
/// `waiting` while a scene request waits) over the next scene's number
/// and name, or `No next scene`. A tap opens Scenes.
fn next_scene_box(ui: &Ui, cx: &mut Cx<'_>, show: &Show, next: Rect) {
    let response = ui.interact(next, Id::new("bar-next-scene"), Sense::click());
    let fill = if response.hovered() {
        Token::HoverFill
    } else {
        Token::Surface
    };
    let painter = ui.painter();
    painter.rect_filled(next, radius::CONTROL, fill.color());
    painter.rect_stroke(
        next,
        radius::CONTROL,
        Token::Hairline.hairline(),
        egui::StrokeKind::Inside,
    );
    let inner = next.shrink2(Vec2::new(space::S10, space::S4));
    let waiting = cx.mirror.scene_waits();
    paint_text(
        ui,
        Pos2::new(inner.left(), inner.top() + LINE / 2.0),
        Align2::LEFT_CENTER,
        if waiting {
            "Next scene · waiting"
        } else {
            "Next scene"
        },
        Role::Label,
        Token::Dim,
        inner.width(),
    );
    let line = Rect::from_min_max(Pos2::new(inner.left(), inner.bottom() - LINE), inner.max);
    let scene = show.pointers.next.and_then(|id| show.scene(id).ok());
    let words = match scene {
        Some(scene) if show.pointers.list.is_none() => {
            crate::screens::strip::paint_head(
                ui,
                line,
                &scene.number.to_string(),
                &scene.name,
                line.right(),
            );
            format!("{} {}", scene.number, scene.name)
        }
        Some(scene) => {
            let label = super::scenes::cue_label(show, show.pointers.cue, scene);
            crate::screens::strip::paint_head(ui, line, "", &label, line.right());
            label
        }
        None => {
            let words = "No next scene";
            paint_text(
                ui,
                line.left_center(),
                Align2::LEFT_CENTER,
                words,
                Role::Body,
                Token::Dim,
                line.width(),
            );
            words.to_owned()
        }
    };
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            true,
            format!("Next scene {words}"),
        )
    });
    if response
        .hint(format!("Next scene: {words}. Open Scenes"))
        .clicked()
    {
        cx.view.screen = crate::app::Screen::Scenes;
        cx.view.overlay = None;
    }
}

/// Go of the scene block in `rect`: filled in the success colour while it
/// acts ([`super::scenes::can_go`]), else faint.
fn go_key(ui: &Ui, cx: &mut Cx<'_>, show: &Show, rect: Rect) {
    let enabled = super::scenes::can_go(cx, show);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, Id::new("bar-go"), sense);
    let (fill, text) = match (enabled, response.hovered()) {
        (false, _) => (Token::SegmentOff.color(), Token::Faint),
        (true, false) => (Token::Success.color(), Token::Base),
        (true, true) => (Token::Success.color().gamma_multiply(0.85), Token::Base),
    };
    ui.painter().rect_filled(rect, radius::CONTROL, fill);
    paint_text(
        ui,
        rect.center(),
        Align2::CENTER_CENTER,
        "Go",
        Role::Title,
        text,
        rect.width(),
    );
    crate::theme::widgets::focus_outline(ui, &response, rect);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, "Go"));
    let hint = if enabled {
        "Recalls the next scene, then makes the scene after it the next one."
    } else if cx.mirror.scene_waits() {
        "Waits for the engine's answer to the last scene request."
    } else {
        "No next scene. Choose one with ‹ and ›."
    };
    if response.hint(hint).clicked() {
        super::scenes::go(cx, show);
    }
}

/// One key in `rect`: its colour rail, its name and keyboard key, and its
/// state in words. It fills in its lit colour while its state is on.
fn key_at(
    ui: &Ui,
    cx: &Cx<'_>,
    show: &Show,
    key: &SoftKey,
    index: usize,
    rect: Rect,
) -> egui::Response {
    let look = look(cx, show, key);
    let sense = if look.enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, Id::new(("soft-key", key.id)), sense);
    let hovered = look.enabled && response.hovered();
    let painter = ui.painter();
    let fill = match (look.lit, hovered) {
        (Some(lit), _) => lit.tint(),
        (None, true) => Token::HoverFill,
        (None, false) => Token::Surface,
    };
    painter.rect_filled(rect, radius::CONTROL, fill.color());
    let border = look.lit.map_or(Token::Hairline.hairline(), |lit| {
        egui::Stroke::new(HAIRLINE, lit.color())
    });
    painter.rect_stroke(rect, radius::CONTROL, border, egui::StrokeKind::Inside);
    if let Some(colour) = key.colour {
        paint_rail(ui, rect, colour);
    }
    let inner = rect.shrink2(Vec2::new(space::S6, space::S4));
    let top = inner.top() + LINE / 2.0;
    // Dim text only on the surface, where it meets the contrast floor.
    let quiet = if fill == Token::Surface {
        Token::Dim
    } else {
        Token::Text
    };
    let hint = paint_text(
        ui,
        Pos2::new(inner.right(), top),
        Align2::RIGHT_CENTER,
        key_hint(index),
        Role::Label,
        if look.enabled { quiet } else { Token::Faint },
        inner.width() / 2.0,
    );
    let label = key_name(show, key);
    paint_text(
        ui,
        Pos2::new(inner.left(), top),
        Align2::LEFT_CENTER,
        &label,
        Role::Body,
        if look.enabled {
            Token::Text
        } else {
            Token::Faint
        },
        (hint.left() - inner.left() - space::S4).max(0.0),
    );
    let bottom = inner.bottom() - LINE / 2.0;
    match &look.state {
        Some((Some(dot), words)) => {
            paint_state(
                ui,
                inner.left(),
                bottom,
                *dot,
                words,
                Token::Text,
                inner.width(),
            );
        }
        Some((None, words)) => {
            paint_text(
                ui,
                Pos2::new(inner.left(), bottom),
                Align2::LEFT_CENTER,
                words,
                Role::Body,
                quiet,
                inner.width(),
            );
        }
        None => {}
    }
    let state = look.state.map(|(_, words)| words).unwrap_or_default();
    let response = response.hint(format!("{}: {label}", key_hint(index)));
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::selected(
            egui::WidgetType::Button,
            look.enabled,
            look.lit.is_some(),
            &label,
        );
        info.current_text_value = Some(state.clone());
        info
    });
    response
}

/// The kinds of action, as the editor offers them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Toggle,
    SetTo,
    Step,
    Recall,
    ClearSolo,
    Mix,
    Spill,
    Sources,
    Lock,
    Tap,
}

impl Kind {
    const ALL: [(Self, &'static str); 10] = [
        (Self::Toggle, "Toggle"),
        (Self::SetTo, "Set to"),
        (Self::Step, "Scene step"),
        (Self::Recall, "Recall scene"),
        (Self::ClearSolo, "Clear solo"),
        (Self::Mix, "Mix"),
        (Self::Spill, "Spill"),
        (Self::Sources, "Soundcheck"),
        (Self::Lock, "Lock"),
        (Self::Tap, "Tap tempo"),
    ];

    const fn of(action: &SoftKeyAction) -> Self {
        match action {
            SoftKeyAction::Control(MidiAction::SetTo { .. }) => Self::SetTo,
            SoftKeyAction::Control(MidiAction::Scene(_)) => Self::Step,
            SoftKeyAction::Control(MidiAction::RecallScene(_)) => Self::Recall,
            SoftKeyAction::Control(_) => Self::Toggle,
            SoftKeyAction::ClearSolo => Self::ClearSolo,
            SoftKeyAction::Mix(_) => Self::Mix,
            SoftKeyAction::Spill(_) => Self::Spill,
            SoftKeyAction::AllSources(_) | SoftKeyAction::Soundcheck => Self::Sources,
            SoftKeyAction::Lock => Self::Lock,
            SoftKeyAction::TapTempo => Self::Tap,
        }
    }

    /// The first action of this kind in `show`, or `None` when the show
    /// has nothing for it (no scene to recall, no DCA to spill).
    fn first(self, show: &Show) -> Option<SoftKeyAction> {
        let control = SoftKeyAction::Control;
        Some(match self {
            Self::Toggle | Self::SetTo => owners(show)
                .into_iter()
                .find_map(|(owner, _)| targets(show, owner, self).into_iter().next())
                .map(control)?,
            Self::Step => control(MidiAction::Scene(SceneStep::Go)),
            Self::Recall => control(MidiAction::RecallScene(show.scenes.first()?.id)),
            Self::ClearSolo => SoftKeyAction::ClearSolo,
            Self::Mix => SoftKeyAction::Mix(mix_items(show).first()?.0),
            Self::Spill => SoftKeyAction::Spill(show.dcas.first()?.id),
            Self::Sources => SoftKeyAction::Soundcheck,
            Self::Lock => SoftKeyAction::Lock,
            Self::Tap => SoftKeyAction::TapTempo,
        })
    }
}

/// The objects with parameters for a toggle or a fixed value, with their
/// names: the mute groups, the DCAs, the strips, then the two cue buses.
fn owners(show: &Show) -> Vec<(Owner, String)> {
    let groups = show
        .mute_groups
        .iter()
        .map(|group| GroupRef::Mute(group.id))
        .chain(show.dcas.iter().map(|dca| GroupRef::Dca(dca.id)))
        .map(|group| (Owner::Group(group), name(show, group.into())));
    let strips = show
        .strips()
        .map(|strip| (Owner::Strip(strip.strip_ref()), strip.name().to_owned()));
    groups
        .chain(strips)
        .chain(CueId::ALL.map(|cue| (Owner::Cue(cue), cue.name().to_owned())))
        .collect()
}

/// The parameters of `owner`.
fn owner_params(show: &Show, owner: Owner) -> Vec<ParamRef> {
    match owner {
        Owner::Strip(strip) => show.strip_params(strip),
        Owner::Group(GroupRef::Dca(id)) => vec![ParamRef::DcaMute(id), ParamRef::DcaFader(id)],
        Owner::Group(GroupRef::Mute(id)) => vec![ParamRef::MuteGroup(id)],
        Owner::Cue(cue) => {
            use lambda_model::CueParam;
            vec![
                ParamRef::cue_param(cue, CueParam::Dim),
                ParamRef::cue_param(cue, CueParam::Mono),
                ParamRef::cue_level(cue),
                ParamRef::cue_param(cue, CueParam::DimLevel),
                ParamRef::cue_param(cue, CueParam::PflTrim),
            ]
        }
    }
}

/// The MIDI actions of `kind` (a toggle or a fixed value) that a press of
/// a key can do on `owner`'s parameters, as the MIDI map offers them
/// ([`uses`]).
fn targets(show: &Show, owner: Owner, kind: Kind) -> Vec<MidiAction> {
    owner_params(show, owner)
        .into_iter()
        .filter_map(|target| Some((target, show.param(&target).ok()?.1)))
        .flat_map(|(target, spec)| {
            uses(&spec)
                .into_iter()
                .filter_map(move |how| match (kind, how) {
                    (Kind::Toggle, ParamUse::Toggle) => Some(MidiAction::Toggle(target)),
                    (Kind::SetTo, ParamUse::SetTo(value)) => Some(MidiAction::SetTo {
                        target,
                        value: value.value(),
                    }),
                    _ => None,
                })
        })
        .collect()
}

/// The owner of an action's parameter.
fn owner_of(show: &Show, action: &SoftKeyAction) -> Option<Owner> {
    let SoftKeyAction::Control(control) = action else {
        return None;
    };
    Some(match control.target()? {
        ParamRef::MuteGroup(id) => Owner::Group(GroupRef::Mute(id)),
        ParamRef::DcaMute(id) | ParamRef::DcaFader(id) => Owner::Group(GroupRef::Dca(id)),
        ParamRef::Cue(_) | ParamRef::CueLevel => Owner::Cue(CueId::A),
        ParamRef::CueB(_) | ParamRef::CueLevelB => Owner::Cue(CueId::B),
        target => Owner::Strip(show.owner(&target)?),
    })
}

/// What Mix can name: the strips, then the DCAs and the mute groups.
fn mix_items(show: &Show) -> Vec<(LayerItem, String)> {
    let strips = show
        .strips()
        .map(|strip| LayerItem::from(strip.strip_ref()));
    let groups = (show.dcas.iter().map(|dca| LayerItem::Dca(dca.id)))
        .chain(show.mute_groups.iter().map(|g| LayerItem::MuteGroup(g.id)));
    strips
        .chain(groups)
        .map(|item| (item, name(show, item_object(item))))
        .collect()
}

/// The soft key editor in a popover: the keys, "+ Add key", and the form
/// for the key picked or added. Returns true: it stays open until Esc or a
/// click outside.
pub fn editor(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) -> bool {
    let count = show.soft_keys.len();
    popover_title(ui, "Soft keys", &format!("{count} of {MAX_SOFT_KEYS}"));
    // The list takes the popover's room; while a key's form shows, three
    // rows, so the form has the rest.
    let open = cx.view.soft_keys.draft.is_some();
    let room = popover_room(ui.ctx()) - ROW * 3.0;
    egui::ScrollArea::vertical()
        .id_salt("soft-key-list")
        .max_height(if open { ROW * 3.0 } else { room.max(ROW * 3.0) })
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if show.soft_keys.is_empty() {
                text(ui, "No soft keys yet.", Role::Body, Token::Dim);
            }
            for (index, key) in show.soft_keys.iter().enumerate() {
                let current = cx
                    .view
                    .soft_keys
                    .draft
                    .as_ref()
                    .is_some_and(|draft| draft.id == key.id);
                let label = format!("{}  {}", key_hint(index), key_name(show, key));
                if list_row(ui, &label, "", current, true).clicked() {
                    cx.view.soft_keys.owner = owner_of(show, &key.action);
                    cx.view.soft_keys.draft = Some(key.clone());
                }
            }
        });
    ui.add_space(space::S8);
    let room = count < MAX_SOFT_KEYS;
    if action(ui, "+ Add key", cx.online && room, false).clicked() {
        let action = Kind::Toggle.first(show).unwrap_or(SoftKeyAction::ClearSolo);
        cx.view.soft_keys.owner = owner_of(show, &action);
        cx.view.soft_keys.draft = Some(SoftKey {
            id: SoftKeyId::generate(),
            label: String::new(),
            colour: None,
            action,
        });
    }
    if let Some(mut draft) = cx.view.soft_keys.draft.clone() {
        ui.add_space(space::S12);
        let keep = form(ui, cx, show, &mut draft);
        cx.view.soft_keys.draft = keep.then_some(draft);
    }
    true
}

/// The form for one key: label, colour, the kind of action and its
/// target, then Add key or Save, Cancel, and for a key of the show, Move
/// left and right and Remove (two steps). Returns false when the form
/// closes.
fn form(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, draft: &mut SoftKey) -> bool {
    let index = show.soft_keys.iter().position(|key| key.id == draft.id);
    let title = index.map_or_else(
        || "New key".to_owned(),
        |at| format!("Key {}", key_hint(at)),
    );
    popover_title(ui, &title, "");
    text(ui, "Label", Role::Label, Token::Dim);
    let hint = action_name(show, &draft.action);
    text_field(ui, &mut draft.label, &hint, ui.available_width());
    ui.add_space(space::S6);
    text(ui, "Colour", Role::Label, Token::Dim);
    ui.horizontal_wrapped(|ui| {
        for colour in PALETTE {
            // The first swatch, black, is no colour: the key's own.
            let pick = (colour != lambda_model::Colour::default()).then_some(colour);
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(TARGET), Sense::click());
            ui.painter()
                .rect_filled(rect.shrink(8.0), radius::SMALL, rail_colour(colour));
            let border = if draft.colour == pick {
                Some(Token::Text)
            } else if response.hovered() {
                Some(Token::Dim)
            } else {
                None
            };
            if let Some(border) = border {
                ui.painter().rect_stroke(
                    rect,
                    radius::SMALL,
                    border.hairline(),
                    egui::StrokeKind::Inside,
                );
            }
            let hover = if pick.is_some() {
                "Key colour"
            } else {
                "No colour"
            };
            if response.hint(hover).clicked() {
                draft.colour = pick;
            }
        }
    });
    ui.add_space(space::S6);
    text(ui, "Action", Role::Label, Token::Dim);
    let kind = Kind::of(&draft.action);
    // The kinds that the show has something for, and the key's own.
    let offered: Vec<(Kind, &str, Option<SoftKeyAction>)> = (Kind::ALL.into_iter())
        .map(|(choice, label)| (choice, label, choice.first(show)))
        .filter(|(choice, _, first)| first.is_some() || *choice == kind)
        .collect();
    let labels: Vec<&str> = offered.iter().map(|(_, label, _)| *label).collect();
    let picked = offered.iter().position(|(choice, ..)| *choice == kind);
    if let Some(index) = choice(ui, &labels, picked, true)
        && let Some((_, _, Some(action))) = offered.get(index).copied()
    {
        cx.view.soft_keys.owner = owner_of(show, &action);
        draft.action = action;
    }
    ui.add_space(space::S6);
    target_picker(ui, cx, show, draft, kind);
    ui.add_space(space::S8);
    let at = index.unwrap_or(show.soft_keys.len());
    let edit = lambda_model::Edit::PutSoftKey {
        key: draft.clone(),
        at: count_u32(at),
    };
    let changed = index.is_none_or(|at| show.soft_keys[at] != *draft);
    let error = show.clone().apply(std::slice::from_ref(&edit)).err();
    let mut keep = true;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        let label = if index.is_some() { "Save" } else { "Add key" };
        if action(ui, label, cx.online && changed && error.is_none(), false).clicked() {
            cx.transact(vec![edit.clone()]);
            keep = false;
        }
        if action(ui, "Cancel", true, false).clicked() {
            keep = false;
        }
    });
    if let Some(error) = &error {
        note(ui, &model_error_text(error, Some(show)), Token::Warn);
    }
    if let Some(at) = index
        && place_row(ui, cx, show, draft.id, at)
    {
        keep = false;
    }
    keep
}

/// Move left, Move right and Remove (two steps) of the key `id` at `at`.
/// Returns true when the operator removes it.
fn place_row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, id: SoftKeyId, at: usize) -> bool {
    let mut removed = false;
    ui.add_space(space::S6);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        let last = show.soft_keys.len().saturating_sub(1);
        for (label, to, enabled) in [
            ("Move left", at.saturating_sub(1), at > 0),
            ("Move right", at + 1, at < last),
        ] {
            if action(ui, label, cx.online && enabled, false).clicked() {
                cx.transact(vec![lambda_model::Edit::MoveSoftKey {
                    key: id,
                    to: count_u32(to),
                }]);
            }
        }
        if two_step(
            ui,
            &mut cx.view.armed,
            Armed::RemoveSoftKey(id),
            "Remove",
            "Confirm remove",
            cx.online,
        ) {
            cx.transact(vec![lambda_model::Edit::RemoveSoftKey(id)]);
            removed = true;
        }
    });
    removed
}

/// `count` as an edit position. A show holds at most 24 keys.
fn count_u32(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// The target of the draft's action, picked from the show: for a toggle
/// or a fixed value, the object then its parameter (and value); a scene
/// step; a scene; a strip or group to mix; a DCA to spill; a source.
fn target_picker(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, draft: &mut SoftKey, kind: Kind) {
    match kind {
        Kind::Toggle | Kind::SetTo => control_picker(ui, cx, show, draft, kind),
        Kind::Step => target_rows(ui, "steps", &mut |ui| {
            for step in SceneStep::ALL {
                let action = SoftKeyAction::Control(MidiAction::Scene(step));
                if list_row(ui, step_word(step), "", draft.action == action, true).clicked() {
                    draft.action = action;
                }
            }
        }),
        Kind::Recall => target_rows(ui, "scenes", &mut |ui| {
            for scene in &show.scenes {
                let action = SoftKeyAction::Control(MidiAction::RecallScene(scene.id));
                let label = format!("{:>3}  {}", scene.number, scene.name);
                if list_row(ui, &label, "", draft.action == action, true).clicked() {
                    draft.action = action;
                }
            }
        }),
        Kind::Mix => target_rows(ui, "mixes", &mut |ui| {
            for (item, label) in mix_items(show) {
                let action = SoftKeyAction::Mix(item);
                if list_row(ui, &label, "", draft.action == action, true).clicked() {
                    draft.action = action;
                }
            }
        }),
        Kind::Spill => target_rows(ui, "dcas", &mut |ui| {
            for dca in &show.dcas {
                let action = SoftKeyAction::Spill(dca.id);
                if list_row(ui, &dca.name, "", draft.action == action, true).clicked() {
                    draft.action = action;
                }
            }
        }),
        // A key of an older show keeps All to A or B until it is changed.
        Kind::Sources => {
            note(
                ui,
                "Opens the virtual soundcheck panel; while it is on, returns to live.",
                Token::Dim,
            );
            if let SoftKeyAction::AllSources(side) = draft.action {
                let side = if side == SourceSide::A { "A" } else { "B" };
                note(
                    ui,
                    &format!("This key puts channels on source {side}, as before."),
                    Token::Dim,
                );
                if toggle(ui, "Use virtual soundcheck", true, false, Token::Text, None).clicked() {
                    draft.action = SoftKeyAction::Soundcheck;
                }
            }
        }
        Kind::ClearSolo => note(
            ui,
            "Clears every solo, as Clear solo on the cue column.",
            Token::Dim,
        ),
        Kind::Lock => note(
            ui,
            "Locks this screen, with the PIN set in Setup, Clients, if any. Each UI locks on its own; a hardware surface ignores the key.",
            Token::Dim,
        ),
        Kind::Tap => note(
            ui,
            "Tap in time: from the second tap, every Delay takes the tempo, averaged over the last five taps. After a gap of 2.5 s, a tap starts a new count.",
            Token::Dim,
        ),
    }
}

/// The rows of the soft key editor that are not a target list: the
/// title, the key list, the label, the colour, the action, the buttons,
/// and the gaps between them.
const FORM_ROWS: f32 = 16.0;

/// A scroll list for one step of the target picker. The two lists of a
/// step share what the popover's room leaves after the form's other rows.
fn target_rows(ui: &mut Ui, salt: &str, add: &mut dyn FnMut(&mut Ui)) {
    let height = ((popover_room(ui.ctx()) - ROW * FORM_ROWS) / 2.0).max(ROW * 3.0);
    egui::ScrollArea::vertical()
        .id_salt(("soft-key-target", salt))
        .min_scrolled_height(height)
        .max_height(height)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui);
        });
}

/// The target of a toggle or a fixed value: the object, then its switch or
/// its parameter and value.
fn control_picker(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, draft: &mut SoftKey, kind: Kind) {
    let picked = cx
        .view
        .soft_keys
        .owner
        .or_else(|| owner_of(show, &draft.action));
    let current = match draft.action {
        SoftKeyAction::Control(control) => Some(control),
        _ => None,
    };
    let label = |control: &MidiAction| capitalized(action_text(show, control));
    let toggle = kind == Kind::Toggle;
    match control_rows(ui, show, (picked, toggle, current), &label, &|_| true) {
        Some(ControlPick::Owner(owner, first)) => {
            cx.view.soft_keys.owner = Some(owner);
            if let Some(first) = first {
                draft.action = SoftKeyAction::Control(first);
            }
        }
        Some(ControlPick::Control(control)) => draft.action = SoftKeyAction::Control(control),
        None => {}
    }
}

/// What a click in [`control_rows`] picked.
pub(crate) enum ControlPick {
    /// An object, and its first switch or fixed value, if any.
    Owner(Owner, Option<MidiAction>),
    /// A switch or a fixed value.
    Control(MidiAction),
}

/// The rows of a toggle (`toggle`) or a fixed value: the objects that have
/// one that `allowed` takes, then for
/// the `picked` object its switches or its parameters and values, each
/// named by `label`, those that `allowed` takes; `current` is lit. The
/// soft key editor and the actions of a scene share it.
pub(crate) fn control_rows(
    ui: &mut Ui,
    show: &Show,
    (picked, toggle, current): (Option<Owner>, bool, Option<MidiAction>),
    label: &dyn Fn(&MidiAction) -> String,
    allowed: &dyn Fn(&MidiAction) -> bool,
) -> Option<ControlPick> {
    let kind = if toggle { Kind::Toggle } else { Kind::SetTo };
    let mut pick = None;
    // An object with nothing that `allowed` takes is not offered.
    let first = |owner: Owner| (targets(show, owner, kind).into_iter()).find(|c| allowed(c));
    let all: Vec<(Owner, String)> = (owners(show).into_iter())
        .filter(|(owner, _)| first(*owner).is_some())
        .collect();
    target_rows(ui, "owners", &mut |ui| {
        // A heading over each kind of object.
        let mut heading = "";
        for (owner, name) in &all {
            let kind_name = match owner {
                Owner::Group(GroupRef::Dca(_)) => "DCAs",
                Owner::Group(GroupRef::Mute(_)) => "Mute groups",
                Owner::Strip(StripRef::Channel(_)) => "Channels",
                Owner::Strip(StripRef::Bus(_)) => "Buses",
                Owner::Cue(_) => "Cue buses",
            };
            if kind_name != heading {
                heading = kind_name;
                text(ui, kind_name, Role::Label, Token::Dim);
            }
            if list_row(ui, name, "", picked == Some(*owner), true).clicked() {
                pick = Some(ControlPick::Owner(*owner, first(*owner)));
            }
        }
    });
    let owner = picked?;
    ui.add_space(space::S6);
    // Which object the states below are of.
    if let Some((_, name)) = all.iter().find(|(o, _)| *o == owner) {
        text(ui, format!("States of {name}"), Role::Label, Token::Dim);
    }
    target_rows(ui, "params", &mut |ui| {
        let targets: Vec<MidiAction> = (targets(show, owner, kind).into_iter())
            .filter(|control| allowed(control))
            .collect();
        if targets.is_empty() {
            let what = if toggle {
                "No switch here."
            } else {
                "No fixed value here."
            };
            text(ui, what, Role::Body, Token::Dim);
        }
        for control in targets {
            if list_row(ui, &label(&control), "", current == Some(control), true).clicked() {
                pick = Some(ControlPick::Control(control));
            }
        }
    });
    pick
}

#[cfg(test)]
mod tests {
    use lambda_model::{ClockSource, SampleRate, ShowId};

    use super::*;

    /// Finding U10 (round 7): Cue B is an owner of soft key and scene
    /// action targets, with the same controls as Cue A, and a Cue B target
    /// names Cue B as its owner.
    #[test]
    fn cue_b_is_an_owner_with_the_controls_of_cue_a() {
        let show = Show::new(
            ShowId::generate(),
            "T",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let owners: Vec<Owner> = owners(&show).into_iter().map(|(owner, _)| owner).collect();
        assert!(owners.contains(&Owner::Cue(CueId::B)));
        let toggles = targets(&show, Owner::Cue(CueId::B), Kind::Toggle);
        assert_eq!(
            toggles.len(),
            targets(&show, Owner::Cue(CueId::A), Kind::Toggle).len()
        );
        let first = SoftKeyAction::Control(toggles[0]);
        assert_eq!(owner_of(&show, &first), Some(Owner::Cue(CueId::B)));
    }

    /// Finding D6 (pass 8): the picker lists no object that has no target
    /// that `allowed` takes, such as a cue bus for a scene action that
    /// refuses every cue switch.
    #[test]
    fn an_object_with_nothing_allowed_is_not_offered() {
        let show = Show::new(
            ShowId::generate(),
            "T",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let not_cue = |control: &MidiAction| {
            !matches!(
                owner_of(&show, &SoftKeyAction::Control(*control)),
                Some(Owner::Cue(_))
            )
        };
        let painted = |allowed: &dyn Fn(&MidiAction) -> bool| {
            let ctx = egui::Context::default();
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                control_rows(ui, &show, (None, true, None), &|_| String::new(), allowed);
            });
            (output.shapes.into_iter())
                .filter_map(|clipped| match clipped.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(painted(&|_| true).iter().any(|text| text == "Cue A"));
        let rows = painted(&not_cue);
        assert!(!rows.iter().any(|text| text.starts_with("Cue")), "{rows:?}");
    }
}
