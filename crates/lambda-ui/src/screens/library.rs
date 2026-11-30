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
//!
//! Under the list, Export keeps the selected user preset as a preset file,
//! Export all keeps every user preset in one file, and Import sends a
//! preset file to the engine, through the operator's files
//! ([`FileLink`]). The engine builds and reads the files, with the bytes of
//! their plug-in states, chunk by chunk. Import checks the file first, as
//! the engine will, and asks for a second click when its presets replace
//! or have the names of presets in the library.

use std::collections::HashMap;

use egui::{Id, Pos2, Ui};
use lambda_model::{
    InsertSlot, MAX_PRESET_NAME_BYTES, PRESET_FILE_FORMAT, Preset, PresetBody, PresetFile,
    PresetFileError, PresetFx, PresetId, Show, StripPreset, StripRef,
};
use lambda_protocol::{
    Chunk, Failure, MAX_CHUNK, MAX_PRESET_FILE_BYTES, PresetEntry, PresetFilter, PresetRequest,
    RequestId, Response,
};

use crate::app::{Armed, Command, Cx, Overlay, View, fx_name, send_changes};
use crate::edits::{Recall, copy_strip, paste_insert, paste_strip};
use crate::link::{FileAnswer, FileKind, FileLink};
use crate::mirror::Notice;
use crate::screens::notice::{model_error_text, object_name};
use crate::theme::widgets::{
    action, list_row, note, popover_title, text, text_field, toggle, two_step,
};
use crate::theme::{ROW, Role, Token, space};

/// The height of the preset list before it scrolls.
const LIST_HEIGHT: f32 = ROW * 10.0;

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
    /// A chunk of the transfer that runs: an export, an import, or a page
    /// of the whole list that an import is checked against.
    Transfer,
}

impl Asked {
    fn of(request: &PresetRequest) -> Self {
        match request {
            PresetRequest::List { filter, offset } => Self::List(*filter, *offset),
            PresetRequest::Get(id) => Self::Get(*id),
            PresetRequest::Save(preset) => Self::Change(preset.id),
            PresetRequest::Rename { preset, .. } => Self::Change(*preset),
            PresetRequest::Delete(id) => Self::Change(*id),
            PresetRequest::Export { .. } | PresetRequest::Import(_) => Self::Transfer,
        }
    }
}

/// A preset file export or import, from the first request to the file.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Transfer {
    /// The engine sends the file of one user preset, or with `None` of
    /// every one, chunk by chunk.
    Export {
        /// The preset, or `None`: every user preset.
        preset: Option<PresetId>,
        /// The file name to offer.
        file: String,
        /// The bytes that came.
        bytes: Vec<u8>,
        /// The file size; 0 before the first chunk.
        total: u64,
    },
    /// The file waits for the operator to keep it.
    Saving,
    /// The operator chooses a file to import.
    Choosing,
    /// The whole list comes, page by page, to check the file against.
    Checking(Box<Import>, Vec<PresetEntry>),
    /// The file replaces presets or doubles their names: it waits for a
    /// second click. True once the popover armed the confirmation.
    Confirm(Box<Import>, bool),
    /// The file goes to the engine, chunk by chunk.
    Import(Box<Import>),
}

/// A preset file to import, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Import {
    /// The file name.
    file: String,
    /// The presets of the file: ID and name.
    presets: Vec<(PresetId, String)>,
    /// Why it needs a confirmation, or empty.
    conflict: String,
    /// The file.
    bytes: Vec<u8>,
    /// The bytes sent.
    sent: u64,
}

impl Import {
    /// Checks `bytes`, the file `file`, as the engine will, so the operator
    /// learns at once what is wrong.
    fn check(file: String, bytes: Vec<u8>) -> Result<Self, String> {
        if bytes.len() as u64 > MAX_PRESET_FILE_BYTES {
            return Err(format!("{file} is larger than an engine takes (32 MiB)."));
        }
        let presets = PresetFile::load(&bytes).map_err(|error| match error {
            PresetFileError::NotPresets => format!("{file} is not a Lambda preset file."),
            PresetFileError::Newer(format) => format!(
                "{file} is from a newer Lambda (preset format {format}; this app reads up to \
                 {PRESET_FILE_FORMAT}). Update this app and the engine to import it."
            ),
            PresetFileError::Factory(name) => {
                format!("{file} holds the factory preset \"{name}\", which every engine has.")
            }
            PresetFileError::Invalid { name, error } => {
                format!("{file} has a preset that is not valid: \"{name}\", {error}.")
            }
        })?;
        if presets.is_empty() {
            return Err(format!("{file} holds no presets."));
        }
        Ok(Self {
            file,
            presets: (presets.into_iter())
                .map(|preset| (preset.id, preset.name))
                .collect(),
            conflict: String::new(),
            bytes,
            sent: 0,
        })
    }

    /// Finds the presets of the file that replace a user preset of `known`
    /// (the same ID) or have the name of one, and says so.
    fn against(mut self, known: &[PresetEntry]) -> Self {
        let mut replaced = Vec::new();
        let mut named = Vec::new();
        for (id, name) in &self.presets {
            if let Some(same) = known.iter().find(|entry| entry.id == *id) {
                replaced.push(format!("\"{}\"", same.name));
            } else if known.iter().any(|entry| entry.name == *name) {
                named.push(format!("\"{name}\""));
            }
        }
        let list = |names: &[String]| match names {
            [one] => one.clone(),
            [first, second] => format!("{first} and {second}"),
            [first, rest @ ..] => format!("{first} and {} more", rest.len()),
            [] => String::new(),
        };
        self.conflict = match (replaced.is_empty(), named.is_empty()) {
            (true, true) => String::new(),
            (false, true) => format!("It replaces {}, with the same ID.", list(&replaced)),
            (true, false) => format!(
                "The library has other presets named {}; both stay.",
                list(&named)
            ),
            (false, false) => format!(
                "It replaces {}, with the same ID. The library has other presets named {}; \
                 both stay.",
                list(&replaced),
                list(&named)
            ),
        };
        self
    }

    /// The import of the next chunk.
    fn next(&mut self) -> PresetRequest {
        let start = usize::try_from(self.sent).unwrap_or(usize::MAX);
        let end = self.bytes.len().min(start.saturating_add(MAX_CHUNK));
        let data = self.bytes.get(start..end).unwrap_or_default().to_vec();
        let chunk = Chunk {
            offset: self.sent,
            total: self.bytes.len() as u64,
            data,
        };
        self.sent = end as u64;
        PresetRequest::Import(chunk)
    }

    /// The presets of the file, in words: `"Vocal comp"` or `12 presets`.
    fn what(&self) -> String {
        match self.presets.as_slice() {
            [(_, name)] => format!("\"{name}\""),
            presets => format!("{} presets", presets.len()),
        }
    }
}

/// A failure of a preset transfer, in words.
const fn failure_text(failure: Failure) -> &'static str {
    match failure {
        Failure::BadDocument => "the engine does not read this file (a newer build, or not valid).",
        Failure::PresetNotFound => "the preset is gone.",
        Failure::ReadOnly => "a factory preset does not export or import.",
        Failure::TooLarge => "the presets are larger than one file takes (32 MiB).",
        Failure::Storage => "the engine could not store or read the presets.",
        Failure::UploadBusy => "the engine takes no more uploads now; try again later.",
        Failure::UploadExpired => "the engine waited too long for the next part; try again.",
        Failure::ChunkOrder => "the transfer lost its order; try again.",
        Failure::ViewOnly | Failure::MixOnly => "this client may not change the presets.",
        _ => "the engine refused it.",
    }
}

/// A name for a file: the characters that file systems refuse become `-`.
fn file_name(name: &str) -> String {
    let name: String = (name.chars())
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '-'
            } else {
                c
            }
        })
        .collect();
    if name.trim().is_empty() {
        "preset".to_owned()
    } else {
        name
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
    /// The export or import that runs. It goes on while the popover is
    /// closed.
    transfer: Option<Transfer>,
    /// The result of the last export or import, and true if it failed.
    outcome: Option<(String, bool)>,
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
            transfer: None,
            outcome: None,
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
    /// failure is also the mirror's notice. Returns the next request of
    /// the transfer that runs, to send at once.
    pub fn answered(&mut self, id: RequestId, answer: Option<&Response>) -> Option<PresetRequest> {
        let index = self
            .asked
            .iter()
            .position(|(_, asked)| *asked == Some(id))?;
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
            (Asked::Transfer, answer) => {
                let next = self.transfer_answered(answer)?;
                self.asked.push((Asked::of(&next), None));
                return Some(next);
            }
            // A lost list page or content is asked for again.
            (Asked::List(..) | Asked::Get(_), None) => {}
        }
        None
    }

    /// Takes the answer to a chunk of the transfer that runs, and returns
    /// the next request.
    fn transfer_answered(&mut self, answer: Option<&Response>) -> Option<PresetRequest> {
        match (self.transfer.take(), answer) {
            (
                Some(Transfer::Export {
                    preset,
                    file,
                    mut bytes,
                    ..
                }),
                Some(Response::PresetChunk(chunk)),
            ) if chunk.offset == bytes.len() as u64 => {
                bytes.extend_from_slice(&chunk.data);
                let offset = bytes.len() as u64;
                let more = offset < chunk.total && !chunk.data.is_empty();
                self.transfer = Some(Transfer::Export {
                    preset,
                    file,
                    bytes,
                    total: chunk.total,
                });
                more.then_some(PresetRequest::Export { preset, offset })
            }
            (Some(Transfer::Checking(import, mut known)), Some(Response::PresetList(page))) => {
                known.extend(page.entries.iter().filter(|entry| !entry.factory).cloned());
                let listed = page
                    .offset
                    .saturating_add(u32::try_from(page.entries.len()).unwrap_or(u32::MAX));
                if !page.entries.is_empty() && listed < page.total {
                    self.transfer = Some(Transfer::Checking(import, known));
                    return Some(PresetRequest::List {
                        filter: PresetFilter::All,
                        offset: listed,
                    });
                }
                let import = (*import).against(&known);
                if import.conflict.is_empty() {
                    return Some(self.start_import(import));
                }
                self.transfer = Some(Transfer::Confirm(Box::new(import), false));
                None
            }
            (Some(Transfer::Import(mut import)), Some(Response::Done)) => {
                if import.sent < import.bytes.len() as u64 {
                    let next = import.next();
                    self.transfer = Some(Transfer::Import(import));
                    return Some(next);
                }
                self.outcome = Some((
                    format!("Imported {} from {}.", import.what(), import.file),
                    false,
                ));
                // A preset of the file may replace one whose content came.
                self.contents.clear();
                self.relist();
                None
            }
            (transfer, answer) => {
                let what = match transfer {
                    Some(Transfer::Export { .. }) => "Export",
                    _ => "Import",
                };
                let why = match answer {
                    Some(Response::Failed(failure)) => failure_text(*failure),
                    None => "the link to the engine closed.",
                    Some(_) => "the engine sent an answer out of order.",
                };
                self.outcome = Some((format!("{what} failed: {why}"), true));
                None
            }
        }
    }

    /// Starts the import of a checked file: returns its first chunk.
    fn start_import(&mut self, mut import: Import) -> PresetRequest {
        let first = import.next();
        self.outcome = None;
        self.transfer = Some(Transfer::Import(Box::new(import)));
        first
    }

    /// Starts the export of user preset `preset`, or with `None` of every
    /// user preset, to offer as `file`.
    fn export(&mut self, preset: Option<PresetId>, file: String, commands: &mut Vec<Command>) {
        self.outcome = None;
        self.transfer = Some(Transfer::Export {
            preset,
            file,
            bytes: Vec::new(),
            total: 0,
        });
        self.asked.push((Asked::Transfer, None));
        commands.push(Command::Preset(PresetRequest::Export { preset, offset: 0 }));
    }

    /// Takes the answer of the file dialog that the library opened, and
    /// hands a complete export to it. Returns the first request of an
    /// import's check. Any screen calls it each frame.
    pub fn follow_files(
        &mut self,
        files: Option<&mut (dyn FileLink + '_)>,
    ) -> Option<PresetRequest> {
        let files = files?;
        if let Some(Transfer::Export {
            file, bytes, total, ..
        }) = &mut self.transfer
            && *total > 0
            && bytes.len() as u64 == *total
        {
            files.save(FileKind::Presets, file, std::mem::take(bytes));
            self.transfer = Some(Transfer::Saving);
        }
        if !matches!(self.transfer, Some(Transfer::Saving | Transfer::Choosing)) {
            return None;
        }
        let answer = files.poll()?;
        self.transfer = None;
        match answer {
            FileAnswer::Saved(place) => {
                self.outcome = Some((format!("Exported to {place}."), false));
            }
            FileAnswer::Cancelled => self.outcome = None,
            FileAnswer::Failed(why) => self.outcome = Some((format!("{why}."), true)),
            FileAnswer::Opened { name, bytes } => match Import::check(name, bytes) {
                Err(why) => self.outcome = Some((why, true)),
                Ok(import) => {
                    self.transfer = Some(Transfer::Checking(Box::new(import), Vec::new()));
                    let first = PresetRequest::List {
                        filter: PresetFilter::All,
                        offset: 0,
                    };
                    self.asked.push((Asked::Transfer, None));
                    return Some(first);
                }
            },
        }
        None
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
    // that never went out is dropped, so it can be asked for again. A
    // transfer goes on, with its result.
    let mut asked = std::mem::take(&mut view.library.asked);
    asked.retain(|(_, id)| id.is_some());
    view.library = LibraryView {
        filter: Some(filter),
        asked,
        original,
        form: save.map(NameForm::New),
        transfer: view.library.transfer.take(),
        outcome: view.library.outcome.take(),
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
    files(ui, cx, selected.as_ref());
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

/// Export of the selected user preset, Export all and Import, through the
/// operator's files; then the transfer that runs, its confirmation, and the
/// result of the last one. Off in an app without file access.
fn files(ui: &mut Ui, cx: &mut Cx<'_>, selected: Option<&PresetEntry>) {
    let online = cx.online;
    let files = cx.files.is_some();
    let library = &mut cx.view.library;
    let free = library.transfer.is_none();
    let user = selected.filter(|entry| !entry.factory);
    let export_all = lambda_protocol::Request::Preset(PresetRequest::Export {
        preset: None,
        offset: 0,
    });
    let denied = crate::screens::access::refused(cx.mirror.access(), &export_all, "export presets");
    let online = online && denied.is_none();
    ui.add_space(space::S4);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S6;
        let hover = if files {
            "Keep the selected user preset as a file"
        } else {
            "This app has no file access"
        };
        let export = action(
            ui,
            "Export…",
            online && files && free && user.is_some(),
            false,
        )
        .on_hover_text(hover)
        .on_disabled_hover_text(match &denied {
            Some(denied) => denied.as_str(),
            None if user.is_none() && files => "Select a user preset to export",
            None => hover,
        });
        if export.clicked()
            && let Some(entry) = user
        {
            let file = format!("{}.presets", file_name(&entry.name));
            library.export(Some(entry.id), file, &mut cx.commands);
        }
        if action(ui, "Export all…", online && files && free, false)
            .on_hover_text("Keep every user preset in one file")
            .on_disabled_hover_text(
                denied
                    .as_deref()
                    .unwrap_or("Keep every user preset in one file"),
            )
            .clicked()
        {
            let file = "Lambda presets.presets".to_owned();
            library.export(None, file, &mut cx.commands);
        }
        if action(ui, "Import…", online && files && free, false)
            .on_hover_text("Add the presets of a preset file to the library")
            .clicked()
            && let Some(files) = cx.files.as_deref_mut()
        {
            library.outcome = None;
            library.transfer = Some(Transfer::Choosing);
            files.open(FileKind::Presets);
        }
    });
    transfer_state(ui, cx);
}

/// The preset transfer that runs, its confirmation, and the result of the
/// last one.
fn transfer_state(ui: &mut Ui, cx: &mut Cx<'_>) {
    let online = cx.online;
    let library = &mut cx.view.library;
    let kilobytes = |bytes: u64| bytes.div_ceil(1024);
    let line = match &library.transfer {
        Some(Transfer::Export { bytes, total, .. }) => Some(format!(
            "Exporting: {} of {} KB",
            kilobytes(bytes.len() as u64),
            kilobytes(*total)
        )),
        Some(Transfer::Saving) => Some("Choose where to keep the file.".to_owned()),
        Some(Transfer::Choosing) => Some("Choose a preset file to import.".to_owned()),
        Some(Transfer::Checking(import, _)) => Some(format!("Checking {}…", import.file)),
        Some(Transfer::Import(import)) => Some(format!(
            "Importing {}: {} of {} KB",
            import.what(),
            kilobytes(import.sent),
            kilobytes(import.bytes.len() as u64)
        )),
        Some(Transfer::Confirm(..)) | None => None,
    };
    if let Some(line) = line {
        note(ui, &line, Token::Text);
        ui.ctx().request_repaint();
    }
    if let Some(Transfer::Confirm(import, armed)) = &mut library.transfer {
        note(
            ui,
            &format!("{}: {}", import.file, import.conflict),
            Token::Warn,
        );
        // Import… was the first click: the prompt shows Confirm import.
        if !*armed {
            *armed = true;
            cx.view.armed = Some(Armed::ImportPresets);
        }
        let mut start = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S6;
            start = two_step(
                ui,
                &mut cx.view.armed,
                Armed::ImportPresets,
                "Import",
                "Confirm import",
                online,
            );
            cancel = action(ui, "Cancel", true, false).clicked();
        });
        let library = &mut cx.view.library;
        if start && let Some(Transfer::Confirm(import, _)) = library.transfer.take() {
            let first = library.start_import(*import);
            library.asked.push((Asked::Transfer, None));
            cx.commands.push(Command::Preset(first));
        } else if cancel || cx.view.armed != Some(Armed::ImportPresets) {
            // Esc or another action disarms the confirmation: that cancels
            // the import too.
            library.transfer = None;
            if cancel {
                cx.view.armed = None;
            }
            library.outcome = Some(("Import cancelled.".to_owned(), false));
        }
    }
    if let Some((line, failed)) = &cx.view.library.outcome {
        let token = if *failed {
            Token::Fault
        } else {
            Token::Success
        };
        note(ui, line, token);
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
/// steps). Returns false when the popover closes.
pub fn strip_library(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef) -> bool {
    let Ok(view) = show.strip(strip) else {
        return false;
    };
    let online = cx.online;
    let name = view.name().to_owned();
    popover_title(ui, "Strip library", &name);
    let library = &mut cx.view.library;
    library.keep_listing(online, &mut cx.commands);
    let shown = strip_rows(library, online, &mut cx.commands);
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
    let mut entry = None;
    if let Some((selected, full)) = selected
        && let PresetBody::Strip(preset) = full.body
    {
        recall(ui, cx, show, strip, &selected, &preset);
        // Overwrite keeps what the preset holds: the inserts, and the input
        // values and the label if it held them.
        if let Ok(mut now) = copy_strip(show, strip) {
            now.input = now.input.filter(|_| preset.input.is_some());
            now.label = now.label.filter(|_| preset.label.is_some());
            user_actions(ui, cx, &selected, PresetBody::Strip(now));
        }
        entry = Some(selected);
    }
    files(ui, cx, entry.as_ref());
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

/// The rows of the strip presets. Asks for the content of each preset.
fn strip_rows(library: &mut LibraryView, online: bool, commands: &mut Vec<Command>) -> Vec<Row> {
    let entries = library.entries.clone();
    let mut shown = Vec::new();
    for entry in &entries {
        let (detail, enabled) = match library.content(entry.id, online, commands) {
            Content::Loading => ("Loading".to_owned(), false),
            Content::Missing => ("Missing".to_owned(), false),
            Content::Found(_) => (origin(entry).to_owned(), online),
        };
        shown.push(Row {
            id: entry.id,
            name: entry.name.clone(),
            detail,
            enabled,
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
        // The line shows once the engine committed the recall.
        match paste_strip(show, strip, preset, switches) {
            Ok(changes) => cx.commands.push(Command::Changes(
                changes,
                Some(Notice::Note {
                    title: "Library",
                    line: format!("Recalled {} to {target}", entry.name),
                    refused: false,
                }),
            )),
            Err(error) => notify(cx, Err(model_error_text(&error, Some(show)))),
        }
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
