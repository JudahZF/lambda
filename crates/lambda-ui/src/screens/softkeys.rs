//! Soft keys: the bar over the name bar, what a press does, and the editor.
//!
//! The show keeps the keys ([`lambda_model::SoftKey`]), so every UI on the
//! engine has the same ones. A press turns into the request that the
//! action names, or into a change of UI state (a mix, a spill): [`press`]
//! is the one path of a click on the bar and of F1 to F12 (with Shift, 13
//! to 24). The bar lines up with the mixer: its "Soft keys…" entry sits
//! over the layer rail, and the keys start over the first column.

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{
    GroupRef, LayerItem, MAX_SOFT_KEYS, MidiAction, ObjectRef, ParamRef, ParamSet, ParamValue,
    SceneStep, Show, SoftKey, SoftKeyAction, SoftKeyId, Solo, SourceSide, StripRef, U7,
};
use lambda_protocol::{Request, SceneRequest};

use crate::app::{Armed, Command, Cx, Overlay};
use crate::edits::{ParamUse, uses};
use crate::screens::editor::PALETTE;
use crate::screens::mixer;
use crate::screens::notice::{capitalized, model_error_text, object_name, param_name};
use crate::screens::setup::action_text;
use crate::screens::strip::{STRIP_WIDTH, paint_rail, rail_colour};
use crate::theme::widgets::{
    action, list_row, note, paint_state, paint_text, popover_title, text, text_field, toggle,
    toggle_at, two_step,
};
use crate::theme::{HAIRLINE, LINE, Role, Token, radius, space};

/// The height of the soft key bar: a key of two lines and its gutters.
pub const BAR: f32 = KEY + space::S6 * 2.0;
/// The height of a key: its name and its state, each on a line.
const KEY: f32 = LINE * 2.0 + space::S4 * 2.0;

/// The state of the soft key editor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SoftKeysView {
    /// The key in the form: a new key, or a copy of a key of the show.
    pub draft: Option<SoftKey>,
    /// The object whose parameters the form lists, for a toggle or a
    /// fixed value.
    pub owner: Option<Owner>,
}

/// An object that has parameters for a soft key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// A channel or a bus.
    Strip(StripRef),
    /// A DCA or a mute group.
    Group(GroupRef),
    /// The cue bus.
    Cue,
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
fn action_name(show: &Show, action: &SoftKeyAction) -> String {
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
    Some(format!("{} {}", next.number, next.name))
}

fn look(cx: &Cx<'_>, show: &Show, key: &SoftKey) -> Look {
    let online = cx.online;
    let words = |words: String| Some((None, words));
    match key.action {
        SoftKeyAction::Control(MidiAction::Scene(step)) => {
            let next = next_scene(show);
            match step {
                SceneStep::Go => Look {
                    enabled: online && next.is_some(),
                    state: words(next.unwrap_or_else(|| "No next scene".to_owned())),
                    lit: None,
                },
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
                .filter(|strip| mixer::solo_of(show, strip.strip_ref()) != Solo::Off)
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
        SoftKeyAction::AllSources(side) => {
            let on = !show.channels.is_empty() && show.channels.iter().all(|ch| ch.source == side);
            switch_look(on, Token::Info, online)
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
        SoftKeyAction::Control(MidiAction::Scene(step)) => scene(
            cx,
            match step {
                SceneStep::Go => SceneRequest::Go,
                SceneStep::Next => SceneRequest::Next,
                SceneStep::Previous => SceneRequest::Previous,
                SceneStep::Undo => SceneRequest::Undo,
            },
        ),
        // A press is one trigger of the action, at full data.
        SoftKeyAction::Control(control) => {
            let value = control.target().and_then(|target| {
                let (current, spec) = show.param(&target).ok()?;
                let value = control.value(true, U7::new(U7::MAX)?, current, &spec)?;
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
        SoftKeyAction::AllSources(side) => {
            let sets: Vec<ParamSet> = show
                .channels
                .iter()
                .filter(|channel| channel.source != side)
                .map(|channel| ParamSet {
                    target: ParamRef::Channel(channel.id, lambda_model::ChannelParam::Source),
                    value: ParamValue::Source(side),
                    ramp: None,
                })
                .collect();
            if !sets.is_empty() {
                cx.commands.push(Command::Request(Request::Set(sets)));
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
        .on_hover_text("Set up keys for the actions you use most in a show");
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
    let (rail, strips, main) = mixer::split(row, show);
    let entry = toggle_at(
        ui,
        rail,
        Id::new("soft-keys-edit"),
        "Soft keys…",
        true,
        false,
        Token::Text,
    )
    .on_hover_text("Add, change, move or remove soft keys");
    if entry.clicked() {
        open_editor(cx, rail.left_top() - Vec2::new(0.0, 520.0));
    }
    let keys = Rect::from_min_max(strips.min, main.max);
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
    let response = response.on_hover_text(format!("{}: {label}", key_hint(index)));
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
}

impl Kind {
    const ALL: [(Self, &'static str); 8] = [
        (Self::Toggle, "Toggle"),
        (Self::SetTo, "Set to"),
        (Self::Step, "Scene step"),
        (Self::Recall, "Recall scene"),
        (Self::ClearSolo, "Clear solo"),
        (Self::Mix, "Mix"),
        (Self::Spill, "Spill"),
        (Self::Sources, "Sources"),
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
            SoftKeyAction::AllSources(_) => Self::Sources,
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
            Self::Sources => SoftKeyAction::AllSources(SourceSide::B),
        })
    }
}

/// The objects with parameters for a toggle or a fixed value, with their
/// names: the mute groups, the DCAs, the strips, then the cue bus.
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
        .chain(std::iter::once((Owner::Cue, "Cue".to_owned())))
        .collect()
}

/// The parameters of `owner`.
fn owner_params(show: &Show, owner: Owner) -> Vec<ParamRef> {
    match owner {
        Owner::Strip(strip) => show.strip_params(strip),
        Owner::Group(GroupRef::Dca(id)) => vec![ParamRef::DcaMute(id), ParamRef::DcaFader(id)],
        Owner::Group(GroupRef::Mute(id)) => vec![ParamRef::MuteGroup(id)],
        Owner::Cue => {
            use lambda_model::CueParam;
            vec![
                ParamRef::Cue(CueParam::Dim),
                ParamRef::Cue(CueParam::Mono),
                ParamRef::CueLevel,
                ParamRef::Cue(CueParam::DimLevel),
                ParamRef::Cue(CueParam::PflTrim),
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
        ParamRef::Cue(_) | ParamRef::CueLevel => Owner::Cue,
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
    egui::ScrollArea::vertical()
        .id_salt("soft-key-list")
        .max_height(LINE * 8.0)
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
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
            ui.painter()
                .rect_filled(rect.shrink(2.0), radius::SMALL, rail_colour(colour));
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
            if response.on_hover_text(hover).clicked() {
                draft.colour = pick;
            }
        }
    });
    ui.add_space(space::S6);
    text(ui, "Action", Role::Label, Token::Dim);
    let kind = Kind::of(&draft.action);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        for (choice, label) in Kind::ALL {
            let first = choice.first(show);
            if toggle(
                ui,
                label,
                first.is_some(),
                kind == choice,
                Token::Text,
                None,
            )
            .clicked()
                && kind != choice
                && let Some(action) = first
            {
                cx.view.soft_keys.owner = owner_of(show, &action);
                draft.action = action;
            }
        }
    });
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
    let rows = |ui: &mut Ui, salt: &str, add: &mut dyn FnMut(&mut Ui)| {
        egui::ScrollArea::vertical()
            .id_salt(("soft-key-target", salt))
            .max_height(LINE * 6.0)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                add(ui);
            });
    };
    match kind {
        Kind::Toggle | Kind::SetTo => {
            let current = owner_of(show, &draft.action);
            let picked = cx.view.soft_keys.owner.or(current);
            rows(ui, "owners", &mut |ui| {
                for (owner, label) in owners(show) {
                    if list_row(ui, &label, "", picked == Some(owner), true).clicked() {
                        cx.view.soft_keys.owner = Some(owner);
                        if let Some(first) = targets(show, owner, kind).first() {
                            draft.action = SoftKeyAction::Control(*first);
                        }
                    }
                }
            });
            let Some(owner) = picked else { return };
            ui.add_space(space::S6);
            rows(ui, "params", &mut |ui| {
                let targets = targets(show, owner, kind);
                if targets.is_empty() {
                    let what = if kind == Kind::Toggle {
                        "No switch here."
                    } else {
                        "No fixed value here."
                    };
                    text(ui, what, Role::Body, Token::Dim);
                }
                for control in targets {
                    let label = capitalized(action_text(show, &control));
                    let on = draft.action == SoftKeyAction::Control(control);
                    if list_row(ui, &label, "", on, true).clicked() {
                        draft.action = SoftKeyAction::Control(control);
                    }
                }
            });
        }
        Kind::Step => rows(ui, "steps", &mut |ui| {
            for step in SceneStep::ALL {
                let action = SoftKeyAction::Control(MidiAction::Scene(step));
                if list_row(ui, step_word(step), "", draft.action == action, true).clicked() {
                    draft.action = action;
                }
            }
        }),
        Kind::Recall => rows(ui, "scenes", &mut |ui| {
            for scene in &show.scenes {
                let action = SoftKeyAction::Control(MidiAction::RecallScene(scene.id));
                let label = format!("{:>3}  {}", scene.number, scene.name);
                if list_row(ui, &label, "", draft.action == action, true).clicked() {
                    draft.action = action;
                }
            }
        }),
        Kind::Mix => rows(ui, "mixes", &mut |ui| {
            for (item, label) in mix_items(show) {
                let action = SoftKeyAction::Mix(item);
                if list_row(ui, &label, "", draft.action == action, true).clicked() {
                    draft.action = action;
                }
            }
        }),
        Kind::Spill => rows(ui, "dcas", &mut |ui| {
            for dca in &show.dcas {
                let action = SoftKeyAction::Spill(dca.id);
                if list_row(ui, &dca.name, "", draft.action == action, true).clicked() {
                    draft.action = action;
                }
            }
        }),
        Kind::Sources => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S4;
                for (label, side) in [("All to A", SourceSide::A), ("All to B", SourceSide::B)] {
                    let action = SoftKeyAction::AllSources(side);
                    if toggle(ui, label, true, draft.action == action, Token::Text, None).clicked()
                    {
                        draft.action = action;
                    }
                }
            });
        }
        Kind::ClearSolo => note(
            ui,
            "Clears every solo, as Clear solo on the cue column.",
            Token::Dim,
        ),
    }
}
