//! The preset library: the popovers of the Library button of an effect
//! view, of "From library…" in the FX picker, and of a strip's Library.
//!
//! The engine keeps the presets (`PresetRequest`). A popover asks for the
//! list of its kind when it opens, page by page, and for the content of a
//! preset when it needs it. An answer comes in a later frame; until then
//! the popover says "Loading". A recall is not a request: the popover
//! builds the same changes as Paste ([`paste_insert`], [`paste_strip`])
//! and sends them.
//!
//! An effect's library applies a preset at once when the operator clicks
//! it, so the operator hears it (an audition). Revert puts back the
//! settings that the instance had when the popover opened. A strip's
//! library recalls only after a second click, as a recall replaces the
//! strip's inserts.

use std::collections::HashMap;

use egui::{Id, Pos2, Ui};
use lambda_model::{
    InsertSlot, MAX_PRESET_NAME_BYTES, Preset, PresetBody, PresetFx, PresetId, Show, StripPreset,
    StripRef,
};
use lambda_protocol::{PresetEntry, PresetFilter, PresetRequest, RequestId, Response};

use crate::app::{Armed, Command, Cx, Overlay, View, fx_name, send_changes};
use crate::edits::{Recall, copy_strip, paste_insert, paste_strip};
use crate::mirror::Notice;
use crate::screens::notice::{model_error_text, object_name};
use crate::theme::widgets::{
    action, list_row, note, popover_title, text, text_field, toggle, two_step,
};
use crate::theme::{Role, Token, space};

/// The height of the preset list before it scrolls.
const LIST_HEIGHT: f32 = 240.0;

/// What a preset request of the library asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    /// A page of the list of `filter`, from this offset.
    List(PresetFilter, u32),
    /// The content of a preset.
    Get(PresetId),
    /// A save, rename or delete of a preset. The list is asked for again
    /// after it.
    Change(PresetId),
}

impl Asked {
    fn of(request: &PresetRequest) -> Self {
        match request {
            PresetRequest::List { filter, offset } => Self::List(*filter, *offset),
            PresetRequest::Get(id) => Self::Get(*id),
            PresetRequest::Save(preset) => Self::Change(preset.id),
            PresetRequest::Rename { preset, .. } => Self::Change(*preset),
            PresetRequest::Delete(id) => Self::Change(*id),
        }
    }
}

/// A name that the operator types.
#[derive(Clone, Debug, PartialEq, Eq)]
enum NameForm {
    /// The name of a new user preset of the current settings.
    New(String),
    /// A new name for this user preset.
    Rename(PresetId, String),
}

/// The state of the open library popover. UI state; it starts again each
/// time a library opens.
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryView {
    /// The list that the popover shows.
    filter: Option<PresetFilter>,
    /// The entries of the list, from the pages that came.
    entries: Vec<PresetEntry>,
    /// The entries in the whole list, once the first page came.
    total: Option<u32>,
    /// True if the engine did not list its presets.
    failed: bool,
    /// The content of each preset that came. `None`: the engine has no
    /// such preset.
    contents: HashMap<PresetId, Option<Preset>>,
    /// Requests that are asked for and not answered yet. `None` until the
    /// request has an ID.
    asked: Vec<(Asked, Option<RequestId>)>,
    /// The selected preset.
    selected: Option<PresetId>,
    /// A preset to apply as soon as its content comes.
    apply: Option<PresetId>,
    /// An effect's settings when its library opened, for Revert.
    original: Option<PresetFx>,
    /// The name form, while it shows.
    form: Option<NameForm>,
    /// What a strip recall puts on the strip, of what the preset holds.
    recall: Recall,
    /// What a new strip preset holds. The inserts are always stored.
    store: Recall,
}

impl Default for LibraryView {
    fn default() -> Self {
        Self {
            filter: None,
            entries: Vec::new(),
            total: None,
            failed: false,
            contents: HashMap::new(),
            asked: Vec::new(),
            selected: None,
            apply: None,
            original: None,
            form: None,
            recall: Recall::PASTE,
            store: Recall::PASTE,
        }
    }
}

impl LibraryView {
    /// Notes the ID of a request that went out.
    pub fn sent(&mut self, id: RequestId, request: &PresetRequest) {
        let asked = Asked::of(request);
        if let Some((_, slot)) =
            (self.asked.iter_mut()).find(|(a, slot)| *a == asked && slot.is_none())
        {
            *slot = Some(id);
        }
    }

    /// The IDs of the requests that wait for an answer.
    pub fn waiting(&self) -> impl Iterator<Item = RequestId> + '_ {
        self.asked.iter().filter_map(|(_, id)| *id)
    }

    /// Takes the answer to request `id`: `None` if the link lost it. A
    /// failure is also the mirror's notice.
    pub fn answered(&mut self, id: RequestId, answer: Option<&Response>) {
        let Some(index) = self.asked.iter().position(|(_, asked)| *asked == Some(id)) else {
            return;
        };
        let (asked, _) = self.asked.remove(index);
        match (asked, answer) {
            (Asked::List(filter, offset), Some(answer)) => {
                let current = self.filter == Some(filter) && self.listed() == offset;
                match answer {
                    Response::PresetList(page) if current => {
                        self.entries.extend(page.entries.iter().cloned());
                        // An empty page ends the list, also when it shrank.
                        self.total = Some(if page.entries.is_empty() {
                            self.listed()
                        } else {
                            page.total
                        });
                    }
                    _ if current => {
                        self.failed = true;
                        self.total = Some(self.listed());
                    }
                    _ => {}
                }
            }
            (Asked::Get(preset), Some(answer)) => {
                let content = match answer {
                    Response::Preset(found) => Some(Preset::clone(found)),
                    _ => None,
                };
                if content.is_none() && self.apply == Some(preset) {
                    self.apply = None;
                }
                self.contents.insert(preset, content);
            }
            (Asked::Change(preset), answer) => {
                if answer.is_none_or(|answer| *answer == Response::Done) {
                    self.relist();
                    self.contents.remove(&preset);
                }
            }
            // A lost list page or content is asked for again.
            (Asked::List(..) | Asked::Get(_), None) => {}
        }
    }

    fn listed(&self) -> u32 {
        u32::try_from(self.entries.len()).unwrap_or(u32::MAX)
    }

    /// Forgets the list, so the popover asks for it again.
    fn relist(&mut self) {
        self.entries.clear();
        self.total = None;
        self.failed = false;
    }

    fn ask(&mut self, request: PresetRequest, commands: &mut Vec<Command>) {
        let asked = Asked::of(&request);
        if self.asked.iter().all(|(other, _)| *other != asked) {
            self.asked.push((asked, None));
            commands.push(Command::Preset(request));
        }
    }

    /// True once every page of the list came.
    fn complete(&self) -> bool {
        self.total.is_some_and(|total| self.listed() >= total)
    }

    /// Asks for the next page of the list while it is not complete.
    fn keep_listing(&mut self, online: bool, commands: &mut Vec<Command>) {
        let Some(filter) = self.filter else { return };
        let listing = self
            .asked
            .iter()
            .any(|(asked, _)| matches!(asked, Asked::List(f, _) if *f == filter));
        if online && !self.complete() && !listing {
            let offset = self.listed();
            self.ask(PresetRequest::List { filter, offset }, commands);
        }
    }

    /// The content of `preset`, once it came; asks for it until then.
    fn content(
        &mut self,
        preset: PresetId,
        online: bool,
        commands: &mut Vec<Command>,
    ) -> Content<'_> {
        if !self.contents.contains_key(&preset) {
            if online {
                self.ask(PresetRequest::Get(preset), commands);
            }
            return Content::Loading;
        }
        match self.contents.get(&preset) {
            Some(Some(found)) => Content::Found(found),
            _ => Content::Missing,
        }
    }

    fn entry(&self, preset: PresetId) -> Option<&PresetEntry> {
        self.entries.iter().find(|entry| entry.id == preset)
    }
}

/// The content of a preset as the library has it.
enum Content<'a> {
    /// Asked for; the answer did not come yet.
    Loading,
    /// The engine has no such preset.
    Missing,
    /// The preset.
    Found(&'a Preset),
}

/// Opens `overlay`, a library popover, at `pos` for the presets of
/// `filter`. `original` holds an effect's settings, for Revert; `save`
/// opens the form for a new preset with this name. Disarms any two-step
/// action, so no Confirm shows from before.
pub fn open(
    view: &mut View,
    overlay: Overlay,
    pos: Pos2,
    filter: PresetFilter,
    original: Option<PresetFx>,
    save: Option<String>,
) {
    // Requests in flight keep their place, so their answers are taken; one
    // that never went out is dropped, so it can be asked for again.
    let mut asked = std::mem::take(&mut view.library.asked);
    asked.retain(|(_, id)| id.is_some());
    view.library = LibraryView {
        filter: Some(filter),
        asked,
        original,
        form: save.map(NameForm::New),
        ..LibraryView::default()
    };
    view.armed = None;
    view.overlay = Some((overlay, pos));
}

/// The FX in `slot`, if any.
fn fx_in(show: &Show, slot: InsertSlot) -> Option<&lambda_model::FxInstance> {
    let id = (*show
        .strip(slot.strip)
        .ok()?
        .inserts()
        .get(usize::from(slot.index))?)?;
    show.fx(id).ok()
}

/// A name for a preset as typed: trimmed, or why it is not one.
fn preset_name(typed: &str) -> Result<String, &'static str> {
    let name = typed.trim();
    if name.is_empty() {
        Err("Enter a name.")
    } else if name.len() > MAX_PRESET_NAME_BYTES {
        Err("The name is too long: 64 bytes at most.")
    } else {
        Ok(name.to_owned())
    }
}

/// The name form: a field, `confirm` and Cancel. Returns the name when the
/// operator confirms it.
fn name_form(
    ui: &mut Ui,
    typed: &mut String,
    confirm: &str,
    online: bool,
) -> (Option<String>, bool) {
    let name = preset_name(typed);
    let mut done = None;
    let mut cancel = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S6;
        let field = text_field(ui, typed, "Preset name", 160.0);
        let enter = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let ready = online && name.is_ok();
        if action(ui, confirm, ready, false).clicked() || (enter && ready) {
            done = name.as_ref().ok().cloned();
        }
        if action(ui, "Cancel", true, false).clicked() {
            cancel = true;
        }
    });
    if let Err(why) = name.as_ref()
        && !typed.is_empty()
    {
        note(ui, why, Token::Warn);
    }
    ui.add_space(space::S8);
    (done, cancel)
}

/// The list of `rows`: name, detail and whether it can be picked, with a
/// hover. A click selects a row; returns it.
fn rows(ui: &mut Ui, id: Id, selected: Option<PresetId>, list: &[Row]) -> Option<PresetId> {
    let mut clicked = None;
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(LIST_HEIGHT)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for row in list {
                let response = list_row(
                    ui,
                    &row.name,
                    &row.detail,
                    selected == Some(row.id),
                    row.enabled,
                );
                let response = match &row.hint {
                    Some(hint) => response.on_hover_text(hint),
                    None => response,
                };
                if response.clicked() {
                    clicked = Some(row.id);
                }
            }
        });
    clicked
}

/// One row of a preset list.
struct Row {
    id: PresetId,
    name: String,
    detail: String,
    enabled: bool,
    hint: Option<String>,
}

/// "Factory", or nothing for a user preset.
fn origin(entry: &PresetEntry) -> &'static str {
    if entry.factory { "Factory" } else { "" }
}

/// The line under the list while it loads, or why it is empty.
fn list_state(ui: &mut Ui, library: &LibraryView, online: bool, shown: usize, empty: &str) {
    let (words, token) = if !online && !library.complete() {
        ("No engine.", Token::Dim)
    } else if !library.complete() {
        ("Loading presets…", Token::Dim)
    } else if library.failed {
        ("The engine did not list its presets.", Token::Warn)
    } else if shown == 0 {
        (empty, Token::Dim)
    } else {
        return;
    };
    text(ui, words, Role::Body, token);
}

/// Shows the result of a recall as the notice: the line, or why not.
fn notify(cx: &mut Cx<'_>, done: Result<String, String>) {
    let (line, refused) = match done {
        Ok(line) => (line, false),
        Err(line) => (line, true),
    };
    cx.commands.push(Command::Note(Notice::Note {
        title: "Library",
        line,
        refused,
    }));
}

/// The library of the FX in `slot`: the presets of its kind (of the same
/// plug-in for a plug-in). A click applies one at once. Returns false when
/// the popover closes.
pub fn fx_library(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, slot: InsertSlot) -> bool {
    let Some(fx) = fx_in(show, slot) else {
        return false;
    };
    let online = cx.online;
    let current = PresetFx::of(fx);
    popover_title(ui, "FX library", &fx_name(&current));
    let library = &mut cx.view.library;
    library.keep_listing(online, &mut cx.commands);
    // A plug-in preset fits only the same plug-in: the same class ID on
    // the same platform. A version change keeps its presets.
    let plugin = fx.plugin.as_ref().map(|data| &data.plugin);
    let mut rows_shown = Vec::new();
    let mut hidden = 0;
    let mut loading = false;
    let entries = library.entries.clone();
    for entry in &entries {
        if let Some(plugin) = plugin {
            match library.content(entry.id, online, &mut cx.commands) {
                Content::Loading => {
                    loading = true;
                    continue;
                }
                Content::Found(Preset {
                    body:
                        PresetBody::Fx(PresetFx {
                            plugin: Some(data), ..
                        }),
                    ..
                }) if data.plugin.class_id == plugin.class_id
                    && data.plugin.platform == plugin.platform => {}
                Content::Found(_) | Content::Missing => {
                    hidden += 1;
                    continue;
                }
            }
        }
        rows_shown.push(Row {
            id: entry.id,
            name: entry.name.clone(),
            detail: origin(entry).to_owned(),
            enabled: online,
            hint: None,
        });
    }
    if let Some(picked) = rows(
        ui,
        Id::new(("fx-library", slot)),
        library.selected,
        &rows_shown,
    ) {
        library.selected = Some(picked);
        library.apply = Some(picked);
        library.form = None;
        cx.view.armed = None;
    }
    let library = &mut cx.view.library;
    list_state(
        ui,
        library,
        online,
        rows_shown.len(),
        "No presets of this kind yet.",
    );
    if loading {
        text(ui, "Loading presets…", Role::Body, Token::Dim);
    }
    if hidden > 0 {
        let words = match hidden {
            1 => "1 preset of another plug-in is hidden.".to_owned(),
            hidden => format!("{hidden} presets of other plug-ins are hidden."),
        };
        note(ui, &words, Token::Dim);
    }
    // Audition: apply the picked preset once its content is here.
    apply(ui, cx, show, slot);
    ui.add_space(space::S8);
    let original = cx.view.library.original.clone();
    fx_actions(ui, cx, show, slot, &current, original.as_ref())
}

/// Applies the picked FX preset to `slot` once its content is here, as a
/// paste does; says "Loading" until then. Returns true when it sent the
/// changes.
fn apply(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, slot: InsertSlot) -> bool {
    let library = &mut cx.view.library;
    let Some(picked) = library.apply else {
        return false;
    };
    let preset = match library.content(picked, cx.online, &mut cx.commands) {
        Content::Loading => {
            text(ui, "Loading the preset…", Role::Body, Token::Dim);
            return false;
        }
        Content::Found(Preset {
            body: PresetBody::Fx(preset),
            ..
        }) => Some(preset.clone()),
        Content::Found(_) | Content::Missing => None,
    };
    cx.view.library.apply = None;
    match preset.map(|preset| paste_insert(show, slot, &preset)) {
        Some(Ok(changes)) => {
            send_changes(cx, changes);
            true
        }
        Some(Err(error)) => {
            notify(cx, Err(model_error_text(&error, Some(show))));
            false
        }
        None => false,
    }
}

/// The actions under an effect's list: Revert and Save as new, then for a
/// selected user preset Rename, Overwrite and Delete, and Close. Returns
/// false when the popover closes.
fn fx_actions(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    slot: InsertSlot,
    current: &PresetFx,
    original: Option<&PresetFx>,
) -> bool {
    let online = cx.online;
    if form(ui, cx, || PresetBody::Fx(current.clone())) {
        return true;
    }
    let selected = cx
        .view
        .library
        .selected
        .and_then(|id| cx.view.library.entry(id))
        .cloned();
    let mut open = true;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S6;
        let differs = original.is_some_and(|then| !same_settings(then, current));
        if action(ui, "Revert", online && differs, false)
            .on_hover_text("Put back the settings from when the library opened")
            .clicked()
            && let Some(then) = original
        {
            cx.view.library.selected = None;
            match paste_insert(show, slot, then) {
                Ok(changes) => send_changes(cx, changes),
                Err(error) => notify(cx, Err(model_error_text(&error, Some(show)))),
            }
        }
        if action(ui, "Save as new…", online, false)
            .on_hover_text("Store the current settings as a new preset")
            .clicked()
        {
            cx.view.library.form = Some(NameForm::New(String::new()));
        }
    });
    if let Some(entry) = &selected {
        let body = PresetBody::Fx(current.clone());
        user_actions(ui, cx, entry, body);
    }
    ui.add_space(space::S8);
    if action(ui, "Close  Esc", true, false)
        .on_hover_text("The applied preset stays")
        .clicked()
    {
        open = false;
    }
    open
}

/// True if `a` and `b` set the same values: a value that a map leaves out
/// is the catalogue default.
fn same_settings(a: &PresetFx, b: &PresetFx) -> bool {
    a.kind == b.kind
        && a.bypass == b.bypass
        && a.plugin == b.plugin
        && a.kind
            .params()
            .iter()
            .all(|desc| a.params.value(desc).to_bits() == b.params.value(desc).to_bits())
}

/// The name form, while it shows: Save for a new preset of `body`, or Done
/// for a rename. Returns true while it shows.
fn form(ui: &mut Ui, cx: &mut Cx<'_>, body: impl FnOnce() -> PresetBody) -> bool {
    let online = cx.online;
    let library = &mut cx.view.library;
    let (typed, confirm) = match &mut library.form {
        None => return false,
        Some(NameForm::New(typed)) => (typed, "Save"),
        Some(NameForm::Rename(_, typed)) => (typed, "Done"),
    };
    text(
        ui,
        if confirm == "Save" {
            "New preset"
        } else {
            "Rename preset"
        },
        Role::Label,
        Token::Dim,
    );
    let (done, cancel) = name_form(ui, typed, confirm, online);
    if cancel {
        library.form = None;
    }
    let Some(name) = done else { return true };
    let request = match library.form.take() {
        Some(NameForm::New(_)) => {
            let id = PresetId::generate();
            library.selected = Some(id);
            PresetRequest::Save(Box::new(Preset {
                id,
                name,
                factory: false,
                body: body(),
            }))
        }
        Some(NameForm::Rename(preset, _)) => PresetRequest::Rename { preset, name },
        None => return false,
    };
    library.ask(request, &mut cx.commands);
    true
}

/// Rename, Overwrite and Delete of the selected preset `entry`; a factory
/// preset is read-only and offers none. Overwrite stores `body` in its
/// place.
fn user_actions(ui: &mut Ui, cx: &mut Cx<'_>, entry: &PresetEntry, body: PresetBody) {
    let online = cx.online;
    if entry.factory {
        note(
            ui,
            "A factory preset is read-only. Save as new to keep a change.",
            Token::Dim,
        );
        return;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S6;
        if action(ui, "Rename", online, false).clicked() {
            cx.view.armed = None;
            cx.view.library.form = Some(NameForm::Rename(entry.id, entry.name.clone()));
        }
        let overwrite = two_step(
            ui,
            &mut cx.view.armed,
            Armed::OverwritePreset(entry.id),
            "Overwrite",
            "Confirm overwrite",
            online,
        );
        if overwrite {
            let preset = Preset {
                id: entry.id,
                name: entry.name.clone(),
                factory: false,
                body,
            };
            cx.view
                .library
                .ask(PresetRequest::Save(Box::new(preset)), &mut cx.commands);
        }
        if two_step(
            ui,
            &mut cx.view.armed,
            Armed::DeletePreset(entry.id),
            "Delete",
            "Confirm delete",
            online,
        ) {
            cx.view.library.selected = None;
            cx.view
                .library
                .ask(PresetRequest::Delete(entry.id), &mut cx.commands);
        }
    });
    match cx.view.armed {
        Some(Armed::OverwritePreset(id)) if id == entry.id => note(
            ui,
            &format!(
                "Overwrite stores the current settings in {}. Esc cancels.",
                entry.name
            ),
            Token::Warn,
        ),
        Some(Armed::DeletePreset(id)) if id == entry.id => note(
            ui,
            &format!(
                "Delete removes {} from the library. Esc cancels.",
                entry.name
            ),
            Token::Warn,
        ),
        _ => {}
    }
}

/// The FX presets for the empty position `slot`, of the kinds that the
/// engine runs. A click adds the FX with the preset's settings and closes
/// the popover. Returns false when it closes.
pub fn add_from_library(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, slot: InsertSlot) -> bool {
    let online = cx.online;
    let strip = object_name(Some(show), &[], slot.strip.into());
    popover_title(
        ui,
        "Add from library",
        &format!("{strip}, insert {}", slot.index + 1),
    );
    let library = &mut cx.view.library;
    library.keep_listing(online, &mut cx.commands);
    let shown: Vec<Row> = library
        .entries
        .iter()
        .filter_map(|entry| {
            let lambda_model::PresetKind::Fx(kind) = entry.kind else {
                return None;
            };
            cx.mirror.runs_fx(kind).then(|| Row {
                id: entry.id,
                name: entry.name.clone(),
                detail: match (kind, entry.factory) {
                    (kind, true) => format!("{} · Factory", kind.name()),
                    (kind, false) => kind.name().to_owned(),
                },
                enabled: online,
                hint: None,
            })
        })
        .collect();
    if let Some(picked) = rows(ui, Id::new(("add-library", slot)), library.selected, &shown) {
        library.selected = Some(picked);
        library.apply = Some(picked);
    }
    list_state(
        ui,
        &cx.view.library,
        online,
        shown.len(),
        "No FX presets yet.",
    );
    let mut open = !apply(ui, cx, show, slot);
    ui.add_space(space::S8);
    if action(ui, "Cancel  Esc", true, false).clicked() {
        open = false;
    }
    open
}

/// The strip library of `strip`: its strip presets, Save strip as
/// preset, and for the selected preset what to recall and Recall (two
/// steps). A preset that fills a position that the strip lacks is
/// disabled with the reason. Returns false when the popover closes.
pub fn strip_library(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef) -> bool {
    let Ok(view) = show.strip(strip) else {
        return false;
    };
    let online = cx.online;
    let name = view.name().to_owned();
    let positions = view.inserts().len();
    popover_title(ui, "Strip library", &name);
    let library = &mut cx.view.library;
    library.keep_listing(online, &mut cx.commands);
    let shown = strip_rows(library, &name, positions, online, &mut cx.commands);
    if let Some(picked) = rows(
        ui,
        Id::new(("strip-library", strip)),
        library.selected,
        &shown,
    ) {
        library.selected = Some(picked);
        library.form = None;
        cx.view.armed = None;
    }
    list_state(
        ui,
        &cx.view.library,
        online,
        shown.len(),
        "No strip presets yet.",
    );
    ui.add_space(space::S8);
    let store = store_switches(ui, cx, strip);
    let stored = copy_strip(show, strip).ok().map(|mut preset| {
        preset.input = preset.input.filter(|_| store.input);
        preset.label = preset.label.filter(|_| store.label);
        preset
    });
    if let Some(stored) = stored.clone()
        && form(ui, cx, || PresetBody::Strip(stored))
    {
        return true;
    }
    let selected = cx.view.library.selected.and_then(|id| {
        let library = &cx.view.library;
        Some((
            library.entry(id)?.clone(),
            library.contents.get(&id)?.clone()?,
        ))
    });
    if let Some((entry, full)) = selected
        && full.fits(positions)
        && let PresetBody::Strip(preset) = full.body
    {
        recall(ui, cx, show, strip, &entry, &preset);
        // Overwrite keeps what the preset holds: the inserts, and the input
        // values and the label if it held them.
        if let Ok(mut now) = copy_strip(show, strip) {
            now.input = now.input.filter(|_| preset.input.is_some());
            now.label = now.label.filter(|_| preset.label.is_some());
            user_actions(ui, cx, &entry, PresetBody::Strip(now));
        }
    }
    ui.add_space(space::S8);
    let mut open = true;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S6;
        if action(ui, "Save strip as preset…", online, false)
            .on_hover_text("Store this strip's processing as a new preset")
            .clicked()
        {
            cx.view.armed = None;
            cx.view.library.form = Some(NameForm::New(name.clone()));
        }
        if action(ui, "Close  Esc", true, false).clicked() {
            open = false;
        }
    });
    open
}

/// The rows of the strip presets for a strip `name` with `positions`
/// insert positions. A preset that fills a position the strip lacks is
/// disabled, with the reason. Asks for the content of each preset.
fn strip_rows(
    library: &mut LibraryView,
    name: &str,
    positions: usize,
    online: bool,
    commands: &mut Vec<Command>,
) -> Vec<Row> {
    let entries = library.entries.clone();
    let mut shown = Vec::new();
    for entry in &entries {
        let (detail, enabled, hint) = match library.content(entry.id, online, commands) {
            Content::Loading => ("Loading".to_owned(), false, None),
            Content::Missing => ("Missing".to_owned(), false, None),
            Content::Found(full) if full.fits(positions) => {
                (origin(entry).to_owned(), online, None)
            }
            Content::Found(Preset {
                body: PresetBody::Strip(preset),
                ..
            }) => {
                let last = preset
                    .inserts
                    .iter()
                    .rposition(Option::is_some)
                    .map_or(0, |at| at + 1);
                (
                    format!("Needs insert {last}"),
                    false,
                    Some(format!(
                        "It fills insert {last}, and {name} has {positions} insert positions"
                    )),
                )
            }
            Content::Found(_) => continue,
        };
        shown.push(Row {
            id: entry.id,
            name: entry.name.clone(),
            detail,
            enabled,
            hint,
        });
    }
    shown
}

/// While the form for a new strip preset shows, what it stores: the
/// inserts always, and switches for the input values and pan (a channel)
/// and the name and colour. Returns the choice.
fn store_switches(ui: &mut Ui, cx: &mut Cx<'_>, strip: StripRef) -> Recall {
    let store = cx.view.library.store;
    if !matches!(cx.view.library.form, Some(NameForm::New(_))) {
        return store;
    }
    text(ui, "Store", Role::Label, Token::Dim);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(space::S4, space::S4);
        toggle(ui, "Inserts", false, true, Token::Text, None)
            .on_hover_text("A strip preset always holds the inserts");
        let library = &mut cx.view.library;
        if matches!(strip, StripRef::Channel(_))
            && toggle(ui, "Input and pan", true, store.input, Token::Text, None).clicked()
        {
            library.store.input = !store.input;
        }
        if toggle(ui, "Name and colour", true, store.label, Token::Text, None).clicked() {
            library.store.label = !store.label;
        }
    });
    ui.add_space(space::S8);
    store
}

/// What to recall of the selected strip preset, as switches for what it
/// holds, then Recall and Confirm recall.
fn recall(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    strip: StripRef,
    entry: &PresetEntry,
    preset: &StripPreset,
) {
    let online = cx.online;
    let switches = cx.view.library.recall;
    text(ui, "Recall options", Role::Label, Token::Dim);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(space::S4, space::S4);
        let library = &mut cx.view.library;
        if toggle(ui, "Inserts", true, switches.inserts, Token::Text, None).clicked() {
            library.recall.inserts = !switches.inserts;
        }
        if preset.input.is_some()
            && matches!(strip, StripRef::Channel(_))
            && toggle(ui, "Input and pan", true, switches.input, Token::Text, None).clicked()
        {
            library.recall.input = !switches.input;
        }
        if preset.label.is_some()
            && toggle(
                ui,
                "Name and colour",
                true,
                switches.label,
                Token::Text,
                None,
            )
            .clicked()
        {
            library.recall.label = !switches.label;
        }
    });
    ui.add_space(space::S4);
    let target = object_name(Some(show), &[], strip.into());
    if two_step(
        ui,
        &mut cx.view.armed,
        Armed::RecallStrip(strip),
        "Recall",
        "Confirm recall",
        online,
    ) {
        let done = paste_strip(show, strip, preset, switches)
            .map(|changes| {
                send_changes(cx, changes);
                format!("Recalled {} to {target}", entry.name)
            })
            .map_err(|error| model_error_text(&error, Some(show)));
        notify(cx, done);
    }
    if cx.view.armed == Some(Armed::RecallStrip(strip)) {
        let words = if switches.inserts {
            format!("Recall replaces the inserts of {target}. Esc cancels.")
        } else {
            format!("Recall sets {target} from {}. Esc cancels.", entry.name)
        };
        note(ui, &words, Token::Warn);
    }
    ui.add_space(space::S8);
}
