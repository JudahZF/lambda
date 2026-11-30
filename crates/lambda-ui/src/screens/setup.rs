//! Setup: five sections on a rail at the left ([`Section`]), each with a
//! row of sub-tabs ([`Page`]). A page shows its parts as cards of at most
//! [`CARD`] wide, in columns from the left, and scrolls on its own when it
//! is taller than the window. Show: the running show; the show library
//! and the autosaves. Audio: the clock source and network audio; the
//! preamps; the preamp drivers. Control: the MIDI map, a new binding and
//! the MIDI ports; the control surface; OSC and the object renderers.
//! Engine: the engine settings, costs and the session; plug-ins and the
//! Windows plug-in VM; the engine's status. Clients: the remote clients.
//! This client's display scale and surface lock are in the top bar's
//! Screen panel ([`crate::screens::screen`]).
//!
//! The show name, the clock source, the rate, the MIDI map and OSC are part
//! of the show, so each change is a transaction. A new clock source, a new
//! rate, or a new PTP domain of the AES67 clock, restarts the engine, so it
//! needs a confirmation. "Audio and I/O" lists the devices as clock
//! sources, with the rate, the block size and the channels; with the AES67
//! clock it shows the PTP state, the grandmaster and the offset from it.
//! The remote preamps follow, with the owner switch of each target, the
//! link of a driver preamp and "Move to…" ([`preamps`]), then the installed
//! preamp driver packages ([`drivers`]).
//! The host settings ([`host`]) are host requests: the engine name,
//! workers and budget, the block size, the MIDI inputs and outputs, the network audio
//! interfaces, a new plug-in scan and a new session. The show library uses show
//! requests: list, save, save as, load, rename and delete, and export and
//! import through the operator's files ([`FileLink`]). Under it, the
//! autosaves of the running show can load in its place. New show makes a
//! show from a starter in place of the running show; like Load and Delete,
//! it needs a confirmation. MIDI learn binds the next MIDI message that the
//! engine's inputs receive while Control shows; the host report says if
//! they run.
//! The VM shows on a host that has one: its state, its live ports, a needed
//! update and a running installer, with Restart and Reset. Reset deletes
//! the plug-ins and licences on C:, so it needs a second click. An installer
//! dropped on the window goes to the VM in any section.

mod drivers;
pub mod host;
mod preamps;
mod remote;
mod renderers;
mod surface;

use std::num::NonZeroU16;

use egui::{Align2, Pos2, Rect, Sense, Ui, Vec2};
use lambda_dsp::{ParamDesc, ParamId, ParamKind};
use lambda_model::{
    BusParam, ChannelParam, ClockSource, CueParam, Edit, FxId, GeneratorParam, MidiAction,
    MidiMessage, MidiPattern, ObjectRef, OscSettings, ParamRef, ParamValue, PtpDomain, SceneStep,
    SendParam, Show, ShowId, Solo, SourceSide, Starter, StereoMode, Strip, StripRef, TalkbackParam,
    Tap, ValueSpec,
};
use lambda_model::{FORMAT_VERSION, LoadError, load_show};
use lambda_protocol::{
    AutosaveEntry, BackendKind, BudgetBasis, Chunk, DspTime, EngineKind, Failure, HostRequest,
    InputReport, MAX_CHUNK, MAX_SHOW_BYTES, Request, RequestId, Response, ScreenRequest, ShowEntry,
    ShowRequest, VmRequest, VmState,
};

use crate::app::{Armed, Command, Cx, View};
use crate::edits::{MessageKind, MidiControl, NewBinding, ParamUse, bind, uses};
use crate::install::{InstallSource, Installer};
use crate::link::{FileAnswer, FileKind, FileLink};
use crate::mirror::Notice;
use crate::picture::Shown;
use crate::screens::editor::mode_name;
use crate::screens::notice::object_name;
use crate::screens::patch::{backend_kind, clock_identity, ptp_state};
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    action, action_toggle, action_width, card_columns, card_heading, cell, focus_outline,
    free_height, guard_note, list_row, note, number, paint_text, text, text_field, titled_card,
    toggle, two_step,
};
use crate::theme::{CONTROL, LINE, ROW, Role, Token, radius, space};

/// The gap between the rail and the pages, and under the sub-tabs.
const GAP: f32 = space::S16;
/// The width of a label in a card's row.
const LABEL: f32 = 190.0;
/// The width of the section rail.
const RAIL: f32 = 176.0;
/// The width of a load bar.
const BAR: f32 = 96.0;
/// A load at or above this share of its budget shows as a warning.
const WARN_LOAD: f64 = 0.85;

/// The state of the Setup screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetupView {
    /// The new MIDI binding.
    pub binding: NewBinding,
    /// True while MIDI learn waits for a message.
    pub learning: bool,
    /// The OSC port draft, while it differs from the show.
    pub osc_port: Option<u16>,
    /// The clock source that the operator picked, until they switch to it
    /// or cancel.
    pub clock: Option<ClockSource>,
    /// The name draft while the operator renames the show.
    pub show_name: Option<String>,
    /// The name draft while the operator saves the show under a new name.
    pub save_as: Option<String>,
    /// The new-show form while it is open.
    pub new_show: Option<NewShow>,
    /// The engine's show library.
    pub library: ShowLibrary,
    /// The host settings drafts.
    pub host: host::HostView,
    /// The object renderer form.
    pub renderers: renderers::RenderersView,
    /// The Mackie Control surface ports that the operator picks.
    pub surface: surface::SurfaceView,
    /// The open pickers of the preamp list.
    pub preamps: preamps::PreampsView,
    /// True while the VM section shows the VM screen.
    pub vm_screen: bool,
    /// The paired clients and the access to give.
    pub remote: remote::RemoteView,
    /// The section that shows.
    pub section: Section,
    /// The page that shows, while it is a page of `section`; else the
    /// section's first page shows.
    pub page: Option<Page>,
}

impl SetupView {
    /// The page that shows: the picked one, or the first of the section.
    pub fn page(&self) -> Page {
        self.page
            .filter(|page| page.section() == self.section)
            .unwrap_or(self.section.pages()[0])
    }
}

/// What the new-show form asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewShow {
    /// The name.
    pub name: String,
    /// The content.
    pub starter: Starter,
}

impl Default for NewShow {
    fn default() -> Self {
        Self {
            name: "New show".to_owned(),
            starter: Starter::FrontOfHouse,
        }
    }
}

/// The name of a starter, and one line of what it holds.
pub const fn starter_text(starter: Starter) -> (&'static str, &'static str) {
    match starter {
        Starter::Empty => ("Empty", "No strips. The Standard channel template only."),
        Starter::MainOnly => ("Main only", "A stereo main bus on outputs 1–2."),
        Starter::FrontOfHouse => (
            "Front of house",
            "Main, a channel per input (up to 16), 4 monitor mixes, reverb and delay.",
        ),
        Starter::Monitors => (
            "Monitors",
            "A channel per input (up to 16), a monitor mix per output (up to 8).",
        ),
    }
}

impl SetupView {
    /// Forgets what belongs to the engine of the old link: learn, drafts
    /// and the show library. The binding form stays.
    pub fn forget_engine(&mut self) {
        // A link can give MIDI messages that came before it was in use.
        self.learning = false;
        self.osc_port = None;
        self.clock = None;
        self.show_name = None;
        self.save_as = None;
        self.new_show = None;
        self.library = ShowLibrary::default();
        self.host = host::HostView::default();
        self.renderers = renderers::RenderersView::default();
        self.surface = surface::SurfaceView::default();
        self.preamps = preamps::PreampsView::default();
        self.vm_screen = false;
        self.remote = remote::RemoteView::default();
    }
}

/// What a show request of the library asked: the list, the autosaves, a
/// chunk of an export or import, or a change after which the screen asks
/// for both lists again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    List,
    Autosaves,
    Chunk,
    Change,
}

/// A show export or import, from the first request to the file.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Transfer {
    /// The engine sends the stored show, chunk by chunk.
    Export {
        /// The show.
        id: ShowId,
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
    /// A show file to import whose ID or name is in the library: it waits
    /// for the operator to confirm.
    Confirm(Box<Import>),
    /// The show file goes to the engine, chunk by chunk.
    Import(Box<Import>),
}

/// What an answer of the file dialog did.
enum Answered {
    /// A result of the export or import shows in the library.
    Outcome,
    /// The first chunk request of an import.
    Import(ShowRequest),
    /// An import waits for its confirmation.
    Confirm,
}

/// A show file to import.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Import {
    /// The show name in the file.
    name: String,
    /// Why it needs a confirmation: the library has its ID or its name.
    conflict: String,
    /// The document.
    bytes: Vec<u8>,
    /// The bytes sent.
    sent: u64,
}

impl Import {
    /// The upload of the next chunk.
    fn next(&mut self) -> ShowRequest {
        let start = usize::try_from(self.sent).unwrap_or(usize::MAX);
        let end = self.bytes.len().min(start.saturating_add(MAX_CHUNK));
        let data = self.bytes.get(start..end).unwrap_or_default().to_vec();
        let chunk = Chunk {
            offset: self.sent,
            total: self.bytes.len() as u64,
            data,
        };
        self.sent = end as u64;
        ShowRequest::Upload(chunk)
    }
}

/// The engine's stored shows and autosaves, as the last lists gave them,
/// and the show export or import that runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShowLibrary {
    /// The stored shows. `None` until a list comes, and after a save or a
    /// load, so the screen asks again.
    entries: Option<Vec<ShowEntry>>,
    /// The autosave generations of the running show, newest first. `None`
    /// as `entries`.
    autosaves: Option<Vec<AutosaveEntry>>,
    /// The show request that waits for its answer.
    waiting: Option<(RequestId, Asked)>,
    /// The selected stored show.
    selected: Option<ShowId>,
    /// The selected autosave, by the hash of its file: its number moves
    /// when the engine writes a new one.
    autosave: Option<lambda_model::StateHash>,
    /// The name draft while the operator renames the selected stored show.
    name: Option<String>,
    /// The export or import that runs.
    transfer: Option<Transfer>,
    /// The result of the last export or import, and true if it failed.
    outcome: Option<(String, bool)>,
}

impl ShowLibrary {
    /// The show request that waits for its answer.
    pub fn waiting(&self) -> Option<RequestId> {
        self.waiting.map(|(id, _)| id)
    }

    /// Records a show request that went to the engine as `id`.
    pub fn sent(&mut self, id: RequestId, request: &ShowRequest) {
        let asked = match request {
            ShowRequest::List => Asked::List,
            ShowRequest::Autosaves => Asked::Autosaves,
            ShowRequest::Upload(_) | ShowRequest::Download { .. } => Asked::Chunk,
            ShowRequest::Save
            | ShowRequest::Load(_)
            | ShowRequest::LoadAutosave(_)
            | ShowRequest::New { .. }
            | ShowRequest::SaveAs { .. }
            | ShowRequest::Delete(_)
            | ShowRequest::Rename { .. } => Asked::Change,
        };
        self.waiting = Some((id, asked));
    }

    /// Takes the answer to the waiting request; `None` when no answer will
    /// come because the link closed. Returns the next chunk request of an
    /// export or import. A failure is the mirror's notice; a failed list
    /// leaves the library empty, so the screen does not ask again at once.
    pub fn answered(&mut self, answer: Option<&Response>) -> Option<ShowRequest> {
        let (_, asked) = self.waiting.take()?;
        match (asked, answer) {
            (Asked::List, Some(Response::ShowList(entries))) => {
                self.entries = Some(entries.clone());
            }
            (Asked::List, Some(_)) => self.entries = Some(Vec::new()),
            (Asked::Autosaves, Some(Response::Autosaves(entries))) => {
                self.autosaves = Some(entries.clone());
            }
            (Asked::Autosaves, Some(_)) => self.autosaves = Some(Vec::new()),
            (Asked::Chunk, answer) => return self.chunk_answered(answer),
            _ => {
                self.entries = None;
                self.autosaves = None;
            }
        }
        None
    }

    /// Takes the answer to a chunk request of the transfer that runs.
    fn chunk_answered(&mut self, answer: Option<&Response>) -> Option<ShowRequest> {
        match (self.transfer.take(), answer) {
            (
                Some(Transfer::Export {
                    id,
                    file,
                    mut bytes,
                    ..
                }),
                Some(Response::ShowChunk(chunk)),
            ) if chunk.offset == bytes.len() as u64 => {
                bytes.extend_from_slice(&chunk.data);
                let offset = bytes.len() as u64;
                let more = offset < chunk.total && !chunk.data.is_empty();
                self.transfer = Some(Transfer::Export {
                    id,
                    file,
                    bytes,
                    total: chunk.total,
                });
                more.then_some(ShowRequest::Download { show: id, offset })
            }
            (Some(Transfer::Import(mut import)), Some(Response::Done)) => {
                if import.sent < import.bytes.len() as u64 {
                    let next = import.next();
                    self.transfer = Some(Transfer::Import(import));
                    return Some(next);
                }
                self.outcome = Some((
                    format!("Imported \"{}\" to the library.", import.name),
                    false,
                ));
                self.entries = None;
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

    /// Takes the answer of the file dialog, and hands a complete export to
    /// it. Returns what the answer did, if it did more than cancel.
    fn follow_files(&mut self, files: Option<&mut (dyn FileLink + '_)>) -> Option<Answered> {
        let files = files?;
        if let Some(Transfer::Export {
            file, bytes, total, ..
        }) = &mut self.transfer
            && *total > 0
            && bytes.len() as u64 == *total
        {
            files.save(FileKind::Show, file, std::mem::take(bytes));
            self.transfer = Some(Transfer::Saving);
        }
        // Only the dialog that the library opened: the preset library uses
        // the same file link.
        if !matches!(self.transfer, Some(Transfer::Saving | Transfer::Choosing)) {
            return None;
        }
        let answer = files.poll()?;
        self.transfer = None;
        match answer {
            FileAnswer::Saved(place) => {
                self.outcome = Some((format!("Exported to {place}."), false));
            }
            FileAnswer::Cancelled => {
                self.outcome = None;
                return None;
            }
            FileAnswer::Failed(why) => self.outcome = Some((format!("{why}."), true)),
            FileAnswer::Opened { name, bytes } => match self.check(&name, bytes) {
                Err(why) => self.outcome = Some((why, true)),
                Ok(import) if import.conflict.is_empty() => {
                    return Some(Answered::Import(self.start_import(import)));
                }
                Ok(import) => {
                    self.transfer = Some(Transfer::Confirm(Box::new(import)));
                    return Some(Answered::Confirm);
                }
            },
        }
        Some(Answered::Outcome)
    }

    /// Checks a file to import as the engine will, so the operator learns
    /// at once what is wrong, and finds an ID or a name that the library
    /// has.
    fn check(&self, file: &str, bytes: Vec<u8>) -> Result<Import, String> {
        let show = load_show(&bytes).map_err(|error| match error {
            LoadError::Format(format) if format > FORMAT_VERSION => format!(
                "{file} is from a newer Lambda (show format {format}; this app reads up to \
                 {FORMAT_VERSION}). Update this app and the engine to import it."
            ),
            LoadError::Format(format) => {
                format!("{file} has show format {format}, which this app does not read.")
            }
            LoadError::Cbor(_) => format!("{file} is not a Lambda show file."),
            LoadError::Invalid(error) => format!("{file} is not a valid show: {error}."),
        })?;
        if bytes.len() as u64 > MAX_SHOW_BYTES {
            return Err(format!("{file} is larger than an engine takes."));
        }
        let entries = self.entries.as_deref().unwrap_or_default();
        let conflict = if let Some(same) = entries.iter().find(|entry| entry.id == show.id) {
            format!(
                "It replaces the stored show \"{}\", which has the same ID.",
                same.name
            )
        } else if entries.iter().any(|entry| entry.name == show.name) {
            format!(
                "The library has another show named \"{}\"; both stay.",
                show.name
            )
        } else {
            String::new()
        };
        Ok(Import {
            name: show.name,
            conflict,
            bytes,
            sent: 0,
        })
    }

    /// Starts to send `import`. Returns its first chunk request.
    fn start_import(&mut self, mut import: Import) -> ShowRequest {
        let first = import.next();
        self.outcome = None;
        self.transfer = Some(Transfer::Import(Box::new(import)));
        first
    }
}

/// A failure of a show transfer, in words.
const fn failure_text(failure: Failure) -> &'static str {
    match failure {
        Failure::BadDocument => "the engine does not read this show (a newer build, or not valid).",
        Failure::StateNotFound => "the file lacks the bytes of a plug-in state.",
        Failure::Storage => "the engine could not store or read the show.",
        Failure::ShowNotFound => "the stored show is gone.",
        Failure::UploadBusy => "the engine takes no more uploads now; try again later.",
        Failure::UploadExpired => "the upload stopped for too long.",
        Failure::ChunkOrder => "the transfer went out of order or is too large.",
        _ => "the engine refused it.",
    }
}

/// Draws the Setup screen.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>) {
    let Some(show) = cx.mirror.show() else {
        text(ui, "No show yet.", Role::Body, Token::Dim);
        return;
    };
    host::ask(cx);
    library_ask(cx);
    if let Some(report) = cx.mirror.vm() {
        let free = report.state == VmState::Ready && !report.installing;
        install_drop(ui, cx, free);
    }
    ui.add_space(space::S12);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(space::S12);
        rail(ui, cx);
        ui.add_space(GAP);
        ui.vertical(|ui| {
            let pages = cx.view.setup.section.pages();
            let labels: Vec<&str> = pages.iter().map(|page| page.label()).collect();
            let shown = cx.view.setup.page();
            let at = pages.iter().position(|other| *other == shown).unwrap_or(0);
            if let Some(index) = crate::theme::widgets::tabs(ui, &labels, at) {
                open_page(cx.view, pages[index]);
            }
            ui.add_space(GAP);
            // The page of this frame, after a click on the rail or a tab.
            let page = cx.view.setup.page();
            // Learn binds only while its form shows.
            if page != Page::Midi {
                cx.view.setup.learning = false;
            }
            learn(cx, show);
            let vm_screen =
                page == Page::Plugins && cx.view.setup.vm_screen && cx.mirror.vm().is_some();
            egui::ScrollArea::vertical()
                .id_salt(("setup", page.label()))
                .auto_shrink(false)
                .show(ui, |ui| {
                    if vm_screen {
                        vm_screen_panel(ui, cx);
                        ui.add_space(GAP);
                    }
                    cards(ui, cx, show, page.columns());
                    ui.add_space(space::S12);
                });
        });
    });
}

/// The section rail: one button of [`CONTROL`] height for each section,
/// the shown one filled with the accent, as the mixer's layer rail.
fn rail(ui: &mut Ui, cx: &mut Cx<'_>) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = space::S6;
        for section in Section::ALL {
            let (rect, response) = ui.allocate_exact_size(Vec2::new(RAIL, CONTROL), Sense::click());
            let on = section == cx.view.setup.section;
            let painter = ui.painter();
            if on {
                painter.rect_filled(rect, radius::CONTROL, Token::Accent.color());
            } else if response.hovered() {
                painter.rect_filled(rect, radius::CONTROL, Token::HoverFill.color());
            }
            let (role, token) = match (on, response.hovered()) {
                (true, _) => (Role::Strong, Token::AccentText),
                (false, true) => (Role::Body, Token::Text),
                (false, false) => (Role::Body, Token::Dim),
            };
            paint_text(
                ui,
                Pos2::new(rect.left() + space::S16, rect.center().y),
                Align2::LEFT_CENTER,
                section.label(),
                role,
                token,
                rect.width() - space::S16 * 2.0,
            );
            focus_outline(ui, &response, rect);
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::WidgetType::Button, true, on, section.label())
            });
            if response.clicked() {
                open_section(cx.view, section);
            }
        }
    });
}

/// The cards of a page, a column each of `columns` ([`card_columns`]). A
/// part that does not show today has no card.
fn cards(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, columns: &[&[Part]]) {
    card_columns(ui, columns.len(), |ui, column, width| {
        for part in columns[column] {
            if part.shows(cx) {
                titled_card(ui, width, part.title(), |ui| draw(ui, cx, show, *part));
            }
        }
    });
}

/// Shows `page` of Setup. What waits for a second click on the page that
/// goes (a confirmation, Revoke, a picked clock source, an import with a
/// conflict) would wait out of sight for one click, so it ends. An arm of
/// "Measure again" stays when Engine › Session, its place, opens.
pub fn open_page(view: &mut View, page: Page) {
    if view.setup.section == page.section() && view.setup.page() == page {
        return;
    }
    view.setup.section = page.section();
    view.setup.page = Some(page);
    // "Measure again" is where the budget notice's Setup goes: an arm from
    // the notice stays in sight there.
    let measure = view.armed == Some(Armed::Host(host::Armed::MeasureCosts));
    if !(measure && page == Page::Session) {
        view.armed = None;
    }
    view.setup.remote.revoke = None;
    view.setup.clock = None;
    // The library is where an import's confirmation shows.
    if page != Page::Library && matches!(view.setup.library.transfer, Some(Transfer::Confirm(_))) {
        view.setup.library.transfer = None;
    }
}

/// Shows `section` of Setup on its first page ([`open_page`]), unless it
/// shows already.
pub fn open_section(view: &mut View, section: Section) {
    if view.setup.section != section {
        open_page(view, section.pages()[0]);
    }
}

/// A part of the Setup screen. One shows at a time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    /// The running show, the show library and the autosaves.
    #[default]
    Show,
    /// Audio and I/O with the clock, the preamps, the preamp drivers and
    /// network audio.
    Audio,
    /// The MIDI map, MIDI ports, the control surface, OSC and the object
    /// renderers.
    Control,
    /// The engine settings and costs, plug-ins, the plug-in VM, the
    /// session, then the engine's status.
    Engine,
    /// This client's display scale and surface lock, then the
    /// remote clients.
    Clients,
}

impl Section {
    /// Every section, in screen order.
    pub const ALL: [Self; 5] = [
        Self::Show,
        Self::Audio,
        Self::Control,
        Self::Engine,
        Self::Clients,
    ];

    /// Its name in the section picker.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Show => "Show",
            Self::Audio => "Audio",
            Self::Control => "Control",
            Self::Engine => "Engine",
            Self::Clients => "Clients",
        }
    }

    /// Its pages, in the order of its sub-tabs.
    pub const fn pages(self) -> &'static [Page] {
        match self {
            Self::Show => &[Page::RunningShow, Page::Library],
            Self::Audio => &[Page::Devices, Page::Preamps, Page::Drivers],
            Self::Control => &[Page::Midi, Page::Surface, Page::Osc],
            Self::Engine => &[Page::Session, Page::Plugins, Page::Status],
            Self::Clients => &[Page::Clients],
        }
    }
}

/// A sub-tab of a Setup section: a page of cards that belong together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    /// The running show.
    RunningShow,
    /// The show library and the autosaves.
    Library,
    /// The clock source, the audio device and network audio.
    Devices,
    /// The remote preamps.
    Preamps,
    /// The preamp driver packages.
    Drivers,
    /// The MIDI map, a new binding and the MIDI ports.
    Midi,
    /// The Mackie Control surface.
    Surface,
    /// OSC and the object renderers.
    Osc,
    /// The engine settings and costs, and a new session.
    Session,
    /// Plug-ins and the Windows plug-in VM.
    Plugins,
    /// What the engine reports: capabilities, DSP time and backends.
    Status,
    /// The remote clients and a code for a new one.
    Clients,
}

impl Page {
    /// Its name in the sub-tabs.
    pub const fn label(self) -> &'static str {
        match self {
            Self::RunningShow => "Running show",
            Self::Library => "Library",
            Self::Devices => "Devices and network",
            Self::Preamps => "Preamps",
            Self::Drivers => "Preamp drivers",
            Self::Midi => "MIDI",
            Self::Surface => "Surface",
            Self::Osc => "OSC",
            Self::Session => "Session",
            Self::Plugins => "Plug-ins",
            Self::Status => "Status",
            Self::Clients => "Remote clients",
        }
    }

    /// The section that holds it.
    pub const fn section(self) -> Section {
        match self {
            Self::RunningShow | Self::Library => Section::Show,
            Self::Devices | Self::Preamps | Self::Drivers => Section::Audio,
            Self::Midi | Self::Surface | Self::Osc => Section::Control,
            Self::Session | Self::Plugins | Self::Status => Section::Engine,
            Self::Clients => Section::Clients,
        }
    }

    /// Its cards, a column each where they fit.
    const fn columns(self) -> &'static [&'static [Part]] {
        match self {
            Self::RunningShow => &[&[Part::RunningShow]],
            Self::Library => &[&[Part::Library], &[Part::Autosaves]],
            Self::Devices => &[&[Part::AudioIo], &[Part::Network]],
            Self::Preamps => &[&[Part::Preamps]],
            Self::Drivers => &[&[Part::Drivers]],
            Self::Midi => &[
                &[Part::MidiMap, Part::NewBinding],
                &[Part::MidiInputs, Part::MidiOutputs],
            ],
            Self::Surface => &[&[Part::Surface], &[Part::SurfaceUnit]],
            Self::Osc => &[&[Part::Osc], &[Part::Renderers]],
            Self::Session => &[&[Part::Engine], &[Part::Session]],
            Self::Plugins => &[&[Part::Plugins], &[Part::Vm]],
            Self::Status => &[&[Part::Status, Part::Backends], &[Part::DspTime]],
            Self::Clients => &[&[Part::Remote], &[Part::NewClient]],
        }
    }
}

/// One card of a page.
#[derive(Clone, Copy)]
enum Part {
    RunningShow,
    Library,
    Autosaves,
    AudioIo,
    Preamps,
    Drivers,
    Network,
    MidiMap,
    NewBinding,
    MidiInputs,
    MidiOutputs,
    Surface,
    SurfaceUnit,
    Osc,
    Renderers,
    Engine,
    Session,
    Plugins,
    Vm,
    Status,
    DspTime,
    Backends,
    Remote,
    NewClient,
}

impl Part {
    /// The title of its card.
    const fn title(self) -> &'static str {
        match self {
            Self::RunningShow => "Running show",
            Self::Library => "Show library",
            Self::Autosaves => "Autosaves",
            Self::AudioIo => "Audio device",
            Self::Preamps => "Preamps",
            Self::Drivers => "Preamp drivers",
            Self::Network => "Network audio",
            Self::MidiMap => "MIDI map",
            Self::NewBinding => "New binding",
            Self::MidiInputs => "MIDI inputs",
            Self::MidiOutputs => "MIDI outputs",
            Self::Surface => "Mackie Control surface",
            Self::SurfaceUnit => "Ports of the unit in Edit",
            Self::Osc => "OSC",
            Self::Renderers => "Object renderers",
            Self::Engine => "Engine",
            Self::Session => "Session",
            Self::Plugins => "Plug-ins",
            Self::Vm => "Windows VM",
            Self::Status => "Status",
            Self::DspTime => "DSP time",
            Self::Backends => "Backends",
            Self::Remote => "Remote clients",
            Self::NewClient => "A new client",
        }
    }

    /// True when it has a card: the VM on a host that has one, and a new
    /// client while the remote clients show.
    fn shows(self, cx: &Cx<'_>) -> bool {
        match self {
            Self::Vm => cx.mirror.vm().is_some(),
            Self::NewClient => remote::shows_clients(cx),
            _ => true,
        }
    }
}

/// Draws `part`.
fn draw(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, part: Part) {
    match part {
        Part::RunningShow => running_show(ui, cx, show),
        Part::Library => library(ui, cx, show),
        Part::Autosaves => autosaves(ui, cx),
        Part::AudioIo => audio_io(ui, cx, show),
        Part::Preamps => preamps::list(ui, cx, show),
        Part::Drivers => drivers::list(ui, cx),
        Part::Network => host::network(ui, cx, show),
        Part::MidiMap => midi_map(ui, cx, show),
        Part::NewBinding => new_binding(ui, cx, show),
        Part::MidiInputs => host::midi_ports(ui, cx, host::Direction::Inputs),
        Part::MidiOutputs => host::midi_ports(ui, cx, host::Direction::Outputs),
        Part::Surface => surface::show(ui, cx),
        Part::SurfaceUnit => surface::unit_card(ui, cx),
        Part::Osc => osc(ui, cx, show),
        Part::Renderers => renderers::list(ui, cx, show),
        Part::Engine => engine(ui, cx, show),
        Part::Session => host::restart(ui, cx),
        Part::Plugins => host::plugins(ui, cx, show),
        Part::Vm => vm(ui, cx),
        Part::Status => engine_status(ui, cx, show),
        Part::DspTime => telemetry(ui, cx, show),
        Part::Backends => backends(ui, cx),
        Part::Remote => remote::list(ui, cx, show),
        Part::NewClient => remote::new_client(ui, cx, show),
    }
}

/// Binds the MIDI message that came while learn waits.
fn learn(cx: &mut Cx<'_>, show: &Show) {
    let setup = &mut cx.view.setup;
    let Some(pattern) = cx.midi.filter(|_| setup.learning) else {
        return;
    };
    setup.binding.learn(pattern);
    setup.learning = false;
    if let Some(edit) = setup
        .binding
        .control
        .and_then(|control| bind(show, pattern, control))
    {
        cx.transact(vec![edit]);
    }
}

/// A status row: a dim label and a value.
fn status(ui: &mut Ui, label: &str, value: &str, token: Token) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        cell(ui, label, LABEL, Role::Body, Token::Dim);
        let room = ui.available_width();
        cell(ui, value, room, Role::Body, token);
    });
}

/// A status row with a load bar: `share` of the budget, then the reading.
fn load(ui: &mut Ui, label: &str, share: f64, value: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        cell(ui, label, LABEL, Role::Body, Token::Dim);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(BAR, LINE), Sense::hover());
        let track = Rect::from_center_size(rect.center(), Vec2::new(BAR, 6.0));
        let warn = share >= WARN_LOAD;
        #[allow(clippy::cast_possible_truncation, reason = "a share of 0 to 1")]
        let filled = track.width() * share.clamp(0.0, 1.0) as f32;
        let painter = ui.painter();
        painter.rect_filled(track, 0.0, Token::SegmentOff.color());
        painter.rect_filled(
            Rect::from_min_size(track.min, Vec2::new(filled, track.height())),
            0.0,
            if warn { Token::Warn } else { Token::Text }.color(),
        );
        let token = if warn { Token::Warn } else { Token::Text };
        let room = ui.available_width();
        cell(ui, value, room, Role::Body, token);
    });
}

/// Microseconds from nanoseconds, as text.
fn micros(ns: u32) -> String {
    format!("{:.0} µs", f64::from(ns) / 1_000.0)
}

/// The engine settings: where the costs come from, the admitted load,
/// then name, workers and budget with Revert and Apply.
fn engine(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let mirror = cx.mirror;
    let Some(caps) = mirror.capabilities() else {
        text(ui, "No capabilities yet.", Role::Body, Token::Dim);
        return;
    };
    let basis = match caps.budget.basis {
        BudgetBasis::Estimate => ("Estimated costs", Token::Warn),
        BudgetBasis::Measured => ("Measured on this machine", Token::Text),
    };
    host::costs(ui, cx, basis);
    if let Some(admitted) = mirror.load().filter(|load| load.budget_ns > 0) {
        let share = f64::from(admitted.used_ns) / f64::from(admitted.budget_ns);
        load(
            ui,
            "Admitted",
            share,
            &format!("{:.0}% of budget", share * 100.0),
        );
    }
    host::engine(ui, cx, show, caps);
}

/// What the engine reports and does not take a change: capabilities,
/// telemetry and backends.
fn engine_status(ui: &mut Ui, cx: &Cx<'_>, show: &Show) {
    let Some(caps) = cx.mirror.capabilities() else {
        text(ui, "No capabilities yet.", Role::Body, Token::Dim);
        return;
    };
    let hz = show.rate.hz();
    let ms = |samples: u32| f64::from(samples) * 1_000.0 / f64::from(hz);
    let kind = match caps.kind {
        EngineKind::Pc => "PC engine",
        EngineKind::Qubit => "Qubit",
    };
    status(ui, "Kind", kind, Token::Text);
    let rates: Vec<String> = caps
        .rates
        .iter()
        .map(|rate| format!("{}", rate.hz() / 1_000))
        .collect();
    status(
        ui,
        "Rates",
        &format!("{} kHz", rates.join(", ")),
        Token::Text,
    );
    let block = u32::from(caps.block_frames);
    status(
        ui,
        "Block",
        &format!("{block} frames, {:.2} ms", ms(block)),
        Token::Text,
    );
    status(
        ui,
        "Latency",
        &format!("{} samples, {:.2} ms", caps.latency, ms(caps.latency)),
        Token::Text,
    );
}

/// The backends that the engine reports.
fn backends(ui: &mut Ui, cx: &Cx<'_>) {
    let Some(caps) = cx.mirror.capabilities() else {
        text(ui, "No capabilities yet.", Role::Body, Token::Dim);
        return;
    };
    if caps.backends.is_empty() {
        text(ui, "None reported.", Role::Body, Token::Dim);
    }
    for backend in &caps.backends {
        status(
            ui,
            backend_kind(backend.kind),
            &format!(
                "{}, {} in, {} out",
                backend.name, backend.inputs, backend.outputs
            ),
            Token::Text,
        );
    }
}

/// How far the upload of a VM installer is, or how to start one.
fn install(ui: &mut Ui, cx: &Cx<'_>) {
    let megabytes = |bytes: u64| bytes.div_ceil(1024 * 1024);
    if let Some(progress) = cx.mirror.install() {
        let line = format!(
            "Sending {}: {} of {} MB",
            progress.name,
            megabytes(progress.sent),
            megabytes(progress.total)
        );
        note(ui, &line, Token::Text);
        ui.ctx().request_repaint();
        return;
    }
    note(
        ui,
        "To install a plug-in or a licence manager, drop its installer (.exe or .msi) on \
         this window. It runs on the VM screen.",
        Token::Dim,
    );
}

/// An installer for the VM: the file that the operator drops on the window,
/// in any section of Setup, goes to the engine, which runs it in the VM
/// when `free` (the VM is ready and runs no other installer). Engine then
/// shows, with the upload's progress.
fn install_drop(ui: &Ui, cx: &mut Cx<'_>, free: bool) {
    let Some(file) = ui.input(|input| input.raw.dropped_files.first().cloned()) else {
        return;
    };
    if cx.mirror.install().is_some() {
        cx.commands.push(Command::Note(Notice::Note {
            title: "Install",
            line: "An installer is already being sent.".to_owned(),
            refused: true,
        }));
        return;
    }
    if !(free && cx.online) {
        cx.commands.push(Command::Note(Notice::Note {
            title: "Install",
            line: "The VM is not ready for an installer.".to_owned(),
            refused: true,
        }));
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    let path = file.path.clone();
    #[cfg(target_arch = "wasm32")]
    let path: Option<std::path::PathBuf> = None;
    let name = (path.as_deref())
        .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or(file.name);
    let installer_ext = std::path::Path::new(&name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("msi"));
    if !installer_ext {
        cx.commands.push(Command::Note(Notice::Note {
            title: "Install",
            line: format!("{name}: only .exe and .msi installers can run in the VM."),
            refused: true,
        }));
        return;
    }
    let source = match (file.bytes, path) {
        (Some(bytes), _) => InstallSource::Bytes(bytes),
        #[cfg(not(target_arch = "wasm32"))]
        (None, Some(path)) => InstallSource::Path(path),
        _ => return,
    };
    (cx.commands).push(Command::Install(Installer { name, source }));
    // The upload's progress shows under the VM.
    open_page(cx.view, Page::Plugins);
}

/// The VM screen, docked full width at the top of Engine › Plug-ins, so
/// guest desktops, installers and licence managers show at full
/// resolution.
fn vm_screen_panel(ui: &mut Ui, cx: &mut Cx<'_>) {
    let mut take = false;
    let width = ui.available_width() - space::S12;
    titled_card(ui, width, "VM screen", |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            if action(ui, "Hide screen", true, true).clicked() {
                cx.view.setup.vm_screen = false;
            }
            let held = (cx.mirror.picture())
                .is_some_and(|picture| picture.shown == Shown::VmScreen && !picture.control);
            if held && action(ui, "Take control", cx.online, false).clicked() {
                take = true;
            }
            note(
                ui,
                "Installers, licence managers and the windows of VM plug-ins. Click it to \
                 type in it; Esc gives the keys back.",
                Token::Dim,
            );
        });
        super::plugin::docked(ui, cx, Shown::VmScreen);
    });
    if take {
        let open = HostRequest::VmScreen(ScreenRequest::Open);
        cx.commands.push(Command::Request(Request::Host(open)));
    }
}

/// The Windows plug-in VM, on a host that has one: its state, its live
/// ports, a needed update and a running installer, then Restart and Reset,
/// the VM screen toggle and the installer drop.
fn vm(ui: &mut Ui, cx: &mut Cx<'_>) {
    let Some(report) = cx.mirror.vm() else {
        return;
    };
    let (state, token) = match report.state {
        VmState::Off => ("Off, starting again", Token::Warn),
        VmState::Starting => ("Starting", Token::Warn),
        VmState::Ready => ("Ready", Token::Text),
        VmState::Failed => ("Failed: restart it", Token::Fault),
    };
    status(ui, "State", state, token);
    let live = usize::from(report.ports).saturating_sub(report.dead_ports.len());
    let (ports_text, token) = if report.dead_ports.is_empty() {
        (format!("{live} of {} live", report.ports), Token::Text)
    } else {
        let dead: Vec<String> = report.dead_ports.iter().map(u16::to_string).collect();
        (
            format!(
                "{live} of {} live (dead: {})",
                report.ports,
                dead.join(", ")
            ),
            Token::Warn,
        )
    };
    status(ui, "Ports", &ports_text, token);
    if report.update_needed {
        note(
            ui,
            "Update needed: restart the VM to run its plug-ins again.",
            Token::Warn,
        );
    }
    if report.installing {
        note(
            ui,
            "Installing: VM plug-ins pass dry audio until the installer ends.",
            Token::Warn,
        );
    }
    let resetting = cx.view.armed == Some(Armed::ResetVm);
    if resetting {
        note(
            ui,
            "Reset the VM? Its plug-ins and licences on C: are deleted. Licences on the iLok \
             key stay.",
            Token::Warn,
        );
    }
    let mut request = None;
    // This client takes the screen when it opens it.
    let mut take = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        let shown = cx.view.setup.vm_screen;
        let picture = Request::Host(HostRequest::VmScreen(ScreenRequest::Picture { full: true }));
        let denied =
            crate::screens::access::refused(cx.mirror.access(), &picture, "see the VM screen");
        if !shown
            && action(ui, "Show screen", cx.online && denied.is_none(), false)
                .why(denied.as_deref().unwrap_or("Offline"))
                .clicked()
        {
            cx.view.setup.vm_screen = true;
            take = true;
        }
        if two_step(
            ui,
            &mut cx.view.armed,
            Armed::RestartVm,
            "Restart VM",
            "Confirm restart",
            cx.online,
        ) {
            request = Some(VmRequest::Restart);
        }
        if two_step(
            ui,
            &mut cx.view.armed,
            Armed::ResetVm,
            "Reset VM",
            "Confirm reset",
            cx.online,
        ) {
            request = Some(VmRequest::Reset);
        }
    });
    if let Some(request) = request {
        host::send_request(cx, host::Group::Vm, HostRequest::Vm(request));
    }
    guard_note(
        ui,
        "VM plug-ins pass dry audio while the VM restarts.",
        cx.view.armed == Some(Armed::RestartVm),
    );
    host::outcome(ui, cx, host::Group::Vm);
    install(ui, cx);
    if take {
        let open = HostRequest::VmScreen(ScreenRequest::Open);
        cx.commands.push(Command::Request(Request::Host(open)));
    }
}

/// DSP time per block and per worker, deadline misses, underruns and the
/// Tunnel counters, from the latest telemetry.
fn telemetry(ui: &mut Ui, cx: &Cx<'_>, show: &Show) {
    let Some(caps) = cx.mirror.capabilities() else {
        text(ui, "No capabilities yet.", Role::Body, Token::Dim);
        return;
    };
    let block_ms = f64::from(caps.block_frames) * 1_000.0 / f64::from(show.rate.hz());
    let Some(telemetry) = cx.mirror.telemetry() else {
        text(ui, "No telemetry yet.", Role::Body, Token::Dim);
        return;
    };
    let period_ns = block_ms * 1_000_000.0;
    let row = |ui: &mut Ui, label: &str, time: DspTime| {
        let share = f64::from(time.max_ns) / period_ns;
        let value = format!("{} avg, {} max", micros(time.mean_ns), micros(time.max_ns));
        load(ui, label, share, &value);
    };
    row(ui, "Per block", telemetry.block);
    for (index, worker) in telemetry.workers.iter().enumerate() {
        row(ui, &format!("Worker {}", index + 1), *worker);
    }
    if telemetry.workers.len() != usize::from(caps.workers) {
        text(
            ui,
            "Telemetry does not cover every worker.",
            Role::Body,
            Token::Dim,
        );
    }
    let count = |n: u64| if n > 0 { Token::Warn } else { Token::Text };
    let misses = telemetry.deadline_misses;
    status(ui, "Deadline misses", &misses.to_string(), count(misses));
    let underruns = telemetry.underruns;
    status(ui, "Underruns", &underruns.to_string(), count(underruns));
    if let Some(tunnel) = telemetry.tunnel {
        status(
            ui,
            "Tunnel late",
            &tunnel.late.to_string(),
            count(tunnel.late),
        );
        status(
            ui,
            "Tunnel lost",
            &tunnel.lost.to_string(),
            count(tunnel.lost),
        );
    }
}

/// The running show: its name, Rename, Save and Save as to the library,
/// and New show.
fn running_show(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let online = cx.online;
    let setup = &mut cx.view.setup;
    if let Some(draft) = &mut setup.show_name {
        match name_draft(ui, draft, "Show name", "Done", online) {
            Draft::Typing => {}
            Draft::Cancel => setup.show_name = None,
            Draft::Done(name) => {
                setup.show_name = None;
                if name != show.name {
                    cx.transact(vec![Edit::RenameShow(name)]);
                }
            }
        }
    } else if let Some(draft) = &mut setup.save_as {
        match name_draft(ui, draft, "New name", "Save", online) {
            Draft::Typing => {}
            Draft::Cancel => setup.save_as = None,
            Draft::Done(name) => {
                setup.save_as = None;
                cx.commands
                    .push(Command::Show(ShowRequest::SaveAs { name }));
            }
        }
    } else {
        let room = ui.available_width();
        cell(ui, &show.name, room, Role::Strong, Token::Text);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            if action(ui, "Rename", online, false).clicked() {
                setup.show_name = Some(show.name.clone());
            }
            if action(ui, "Save", online, false)
                .hint("Store the running show in the engine's show library")
                .clicked()
            {
                cx.commands.push(Command::Show(ShowRequest::Save));
            }
            if action(ui, "Save as…", online, false)
                .hint("Store the running show as a new show, under a new name")
                .clicked()
            {
                setup.save_as = Some(format!("{} copy", show.name));
            }
            if action(ui, "New show…", online, setup.new_show.is_some()).clicked() {
                setup.new_show = match setup.new_show {
                    Some(_) => None,
                    None => Some(NewShow::default()),
                };
            }
        });
    }
    ui.add_space(space::S4);
    note(
        ui,
        "The engine keeps the running show on its own. Save stores a copy in the library.",
        Token::Dim,
    );
    new_show(ui, cx);
}

/// What the operator did with a name draft this frame.
enum Draft {
    /// Still typing.
    Typing,
    /// Cancel, or confirm with no name.
    Cancel,
    /// Confirm, or Enter, with this name.
    Done(String),
}

/// A name field with `confirm` and Cancel.
fn name_draft(ui: &mut Ui, draft: &mut String, hint: &str, confirm: &str, online: bool) -> Draft {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        let room = ui.available_width()
            - action_width(ui, confirm)
            - action_width(ui, "Cancel")
            - space::S8 * 2.0;
        let field = text_field(ui, draft, hint, room);
        let enter = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if action(ui, confirm, online, false).clicked() || (enter && online) {
            let name = draft.trim().to_owned();
            if name.is_empty() {
                Draft::Cancel
            } else {
                Draft::Done(name)
            }
        } else if action(ui, "Cancel", true, false).clicked() {
            Draft::Cancel
        } else {
            Draft::Typing
        }
    })
    .inner
}

/// The new-show form: the name, the starters, and Create, which replaces
/// the running show after a confirmation.
fn new_show(ui: &mut Ui, cx: &mut Cx<'_>) {
    let online = cx.online;
    let Some(form) = &mut cx.view.setup.new_show else {
        return;
    };
    ui.add_space(space::S8);
    text(ui, "New show", Role::Label, Token::Dim);
    let room = ui.available_width();
    text_field(ui, &mut form.name, "Show name", room);
    ui.add_space(space::S4);
    ui.spacing_mut().item_spacing.y = 0.0;
    for starter in Starter::ALL {
        let (name, line) = starter_text(starter);
        if list_row(ui, name, "", form.starter == starter, true).clicked() {
            form.starter = starter;
        }
        text(ui, line, Role::Label, Token::Dim);
    }
    ui.spacing_mut().item_spacing.y = space::S4;
    ui.add_space(space::S8);
    let name = form.name.trim().to_owned();
    let starter = form.starter;
    let armed = &mut cx.view.armed;
    let mut close = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        let enabled = online && !name.is_empty();
        if two_step(
            ui,
            armed,
            Armed::NewShow,
            "Create",
            "Confirm new show",
            enabled,
        ) {
            cx.commands
                .push(Command::Show(ShowRequest::New { name, starter }));
            close = true;
        }
        if action(ui, "Cancel", true, false).clicked() {
            close = true;
        }
    });
    if close {
        cx.view.setup.new_show = None;
        cx.view.armed = None;
    } else if cx.view.armed == Some(Armed::NewShow) {
        note(
            ui,
            "A new show replaces the running show, with its scenes and patch. \
             Save first to keep it. Esc cancels.",
            Token::Warn,
        );
    }
}

/// The show library: the stored shows; Load and Delete with a
/// confirmation, Rename and Export for the selected show, Import and
/// Refresh. Asks for the list when it has none. Then the autosaves.
fn library(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let online = cx.online;
    let library = &mut cx.view.setup.library;
    let Some(entries) = &library.entries else {
        let message = if online {
            "Reading the library."
        } else {
            "No engine."
        };
        text(ui, message, Role::Body, Token::Dim);
        return;
    };
    if entries.is_empty() {
        text(ui, "No stored shows.", Role::Body, Token::Dim);
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    for entry in entries {
        let detail = if entry.id == show.id { "running" } else { "" };
        let current = library.selected == Some(entry.id);
        if list_row(ui, &entry.name, detail, current, true).clicked() {
            library.selected = Some(entry.id);
        }
    }
    let selected = library
        .selected
        .filter(|id| entries.iter().any(|entry| entry.id == *id));
    ui.add_space(space::S8);
    ui.spacing_mut().item_spacing.y = space::S4;
    if let (Some(id), Some(draft)) = (selected, &mut library.name) {
        match name_draft(ui, draft, "Show name", "Done", online) {
            Draft::Typing => {}
            Draft::Cancel => library.name = None,
            Draft::Done(name) => {
                library.name = None;
                cx.commands
                    .push(Command::Show(ShowRequest::Rename { show: id, name }));
            }
        }
        return;
    }
    let selected_name = selected
        .and_then(|id| entries.iter().find(|entry| entry.id == id))
        .map(|entry| entry.name.clone());
    library_actions(ui, cx, selected.zip(selected_name));
    let armed =
        |this: fn(ShowId) -> Armed| selected.is_some_and(|id| cx.view.armed == Some(this(id)));
    if armed(Armed::LoadShow) {
        note(
            ui,
            "Load replaces the running show, with its scenes and patch. \
             Save first to keep it. Esc cancels.",
            Token::Warn,
        );
    } else if armed(Armed::DeleteShow) {
        note(
            ui,
            "Delete removes the stored show. The running show stays. Esc cancels.",
            Token::Warn,
        );
    }
    transfer(ui, cx);
}

/// Follows an export or import through the operator's files, and asks for
/// the library and the autosaves, in any section of Setup.
fn library_ask(cx: &mut Cx<'_>) {
    // An answer of the dialog (other than Cancel) shows in the library:
    // the result, the import's progress or its confirmation.
    if let Some(answered) = (cx.view.setup.library).follow_files(cx.files.as_deref_mut()) {
        open_page(cx.view, Page::Library);
        match answered {
            Answered::Outcome => {}
            Answered::Import(first) => cx.commands.push(Command::Show(first)),
            Answered::Confirm => cx.view.armed = Some(Armed::ImportShow),
        }
    }
    let library = &cx.view.setup.library;
    if cx.online && library.waiting.is_none() {
        if library.entries.is_none() {
            cx.commands.push(Command::Show(ShowRequest::List));
        } else if library.autosaves.is_none() {
            cx.commands.push(Command::Show(ShowRequest::Autosaves));
        }
    }
}

/// The actions of the library: Load, Rename, Delete and Export of the
/// `selected` stored show (its ID and name), Import and Refresh.
fn library_actions(ui: &mut Ui, cx: &mut Cx<'_>, selected: Option<(ShowId, String)>) {
    let online = cx.online;
    // One transfer at a time; the files link must exist.
    let free = online && cx.view.setup.library.transfer.is_none();
    let files = cx.files.is_some();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if let Some((id, name)) = selected {
            let load = Armed::LoadShow(id);
            if two_step(ui, &mut cx.view.armed, load, "Load", "Confirm load", online) {
                cx.commands.push(Command::Show(ShowRequest::Load(id)));
            }
            if action(ui, "Rename", online, false).clicked() {
                cx.view.setup.library.name = Some(name.clone());
            }
            let delete = Armed::DeleteShow(id);
            if two_step(
                ui,
                &mut cx.view.armed,
                delete,
                "Delete",
                "Confirm delete",
                online,
            ) {
                cx.commands.push(Command::Show(ShowRequest::Delete(id)));
            }
            let download = Request::Show(ShowRequest::Download {
                show: id,
                offset: 0,
            });
            let denied =
                crate::screens::access::refused(cx.mirror.access(), &download, "export shows");
            let hint = if files {
                "Keep a copy of the stored show as a file on this device"
            } else {
                NO_FILES
            };
            if action(ui, "Export…", free && files && denied.is_none(), false)
                .hint(hint)
                .why(denied.as_deref().unwrap_or(hint))
                .clicked()
            {
                let library = &mut cx.view.setup.library;
                library.outcome = None;
                library.transfer = Some(Transfer::Export {
                    id,
                    file: format!("{}.show", file_name(&name)),
                    bytes: Vec::new(),
                    total: 0,
                });
                (cx.commands).push(Command::Show(ShowRequest::Download {
                    show: id,
                    offset: 0,
                }));
            }
        } else {
            action(ui, "Load", false, false);
            action(ui, "Rename", false, false);
            action(ui, "Delete", false, false);
            action(ui, "Export…", false, false);
        }
        if action(ui, "Import…", free && files, false)
            .hint(if files {
                "Add a show file from this device to the engine's library"
            } else {
                NO_FILES
            })
            .clicked()
            && let Some(files) = cx.files.as_deref_mut()
        {
            files.open(FileKind::Show);
            let library = &mut cx.view.setup.library;
            library.outcome = None;
            library.transfer = Some(Transfer::Choosing);
        }
        if action(ui, "Refresh", online, false).clicked() {
            cx.view.setup.library.entries = None;
            cx.view.setup.library.autosaves = None;
        }
    });
}

/// Why Export and Import are off in an app without file access.
const NO_FILES: &str = "This app cannot reach files on this device";

/// A show name as a file name: the characters that a file system or a
/// browser refuses become `-`.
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
        "show".to_owned()
    } else {
        name
    }
}

/// The export or import that runs, its confirmation, and the result of the
/// last one.
fn transfer(ui: &mut Ui, cx: &mut Cx<'_>) {
    let kilobytes = |bytes: u64| bytes.div_ceil(1024);
    let library = &mut cx.view.setup.library;
    let line = match &library.transfer {
        Some(Transfer::Export { bytes, total, .. }) => Some(format!(
            "Exporting: {} of {} KB",
            kilobytes(bytes.len() as u64),
            kilobytes(*total)
        )),
        Some(Transfer::Saving) => Some("Choose where to keep the file.".to_owned()),
        Some(Transfer::Choosing) => Some("Choose a show file to import.".to_owned()),
        Some(Transfer::Import(import)) => Some(format!(
            "Importing \"{}\": {} of {} KB",
            import.name,
            kilobytes(import.sent),
            kilobytes(import.bytes.len() as u64)
        )),
        Some(Transfer::Confirm(_)) | None => None,
    };
    if let Some(line) = line {
        note(ui, &line, Token::Text);
        ui.ctx().request_repaint();
    }
    if let Some(Transfer::Confirm(import)) = &library.transfer {
        note(ui, &import.conflict, Token::Warn);
        let mut start = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            start = two_step(
                ui,
                &mut cx.view.armed,
                Armed::ImportShow,
                "Import",
                "Confirm import",
                cx.online,
            );
            cancel = action(ui, "Cancel", true, false).clicked();
        });
        let library = &mut cx.view.setup.library;
        if start && let Some(Transfer::Confirm(import)) = library.transfer.take() {
            let first = library.start_import(*import);
            cx.commands.push(Command::Show(first));
        } else if cancel || cx.view.armed.is_none() {
            // Esc disarms the confirmation: that cancels the import too.
            library.transfer = None;
            cx.view.armed = None;
        }
    }
    if let Some((line, failed)) = &cx.view.setup.library.outcome {
        let token = if *failed {
            Token::Fault
        } else {
            Token::Success
        };
        note(ui, line, token);
    }
}

/// The autosave generations of the running show, newest first, with "Load
/// this autosave" for the selected one after a confirmation.
fn autosaves(ui: &mut Ui, cx: &mut Cx<'_>) {
    let online = cx.online;
    let library = &mut cx.view.setup.library;
    let entries = match &library.autosaves {
        Some(entries) if !entries.is_empty() => entries,
        // One line, so the column stays short.
        Some(_) => return text(ui, "None yet.", Role::Body, Token::Dim),
        None => return text(ui, "Reading the autosaves.", Role::Body, Token::Dim),
    };
    ui.spacing_mut().item_spacing.y = 0.0;
    for entry in entries {
        let label = format!("{} · {}", entry.generation, entry.name);
        let detail = utc_text(entry.saved);
        let current = library.autosave == Some(entry.hash);
        if list_row(ui, &label, &detail, current, true).clicked() {
            library.autosave = Some(entry.hash);
        }
    }
    ui.spacing_mut().item_spacing.y = space::S4;
    ui.add_space(space::S8);
    // A list after a new autosave may no longer hold the one picked.
    let selected =
        (library.autosave).filter(|hash| entries.iter().any(|entry| entry.hash == *hash));
    ui.horizontal(|ui| match selected {
        Some(hash) => {
            let load = Armed::LoadAutosave(hash);
            if two_step(
                ui,
                &mut cx.view.armed,
                load,
                "Load this autosave",
                "Confirm load",
                online,
            ) {
                (cx.commands).push(Command::Show(ShowRequest::LoadAutosave(hash)));
            }
        }
        None => {
            action(ui, "Load this autosave", false, false);
        }
    });
    if selected.is_some_and(|hash| cx.view.armed == Some(Armed::LoadAutosave(hash))) {
        note(
            ui,
            "Load replaces the running show, with its scenes and patch. \
             Save first to keep it. Esc cancels.",
            Token::Warn,
        );
    } else {
        note(
            ui,
            "The engine keeps the running show of the last half hour, and of its last runs, \
             in up to three autosaves.",
            Token::Dim,
        );
    }
}

/// A time in seconds since the Unix epoch, as `2026-11-25 14:03 UTC`.
fn utc_text(seconds: u64) -> String {
    // Howard Hinnant's days-to-civil algorithm.
    let days = i64::try_from(seconds / 86_400).unwrap_or(0) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let minutes = seconds % 86_400 / 60;
    format!(
        "{year}-{month:02}-{day:02} {:02}:{:02} UTC",
        minutes / 60,
        minutes % 60
    )
}

/// Audio and I/O: the clock source (a local device by name, Tunnel, or
/// AES67 with its PTP domain), the extra Core Audio devices, Refresh, the
/// show rate, the block size and the channels. AES67 is a choice only when the engine runs it. With the
/// AES67 clock, the PTP state follows the devices.
fn audio_io(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let caps = cx.mirror.capabilities();
    let mut choices: Vec<(ClockSource, String, String)> = caps
        .map(|caps| {
            caps.backends
                .iter()
                .filter(|backend| !matches!(backend.kind, BackendKind::Tunnel | BackendKind::Aes67))
                .map(|backend| {
                    let detail = format!(
                        "{}, {} in, {} out",
                        backend_kind(backend.kind),
                        backend.inputs,
                        backend.outputs
                    );
                    (
                        ClockSource::Local(backend.name.clone()),
                        backend.name.clone(),
                        detail,
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    if let ClockSource::Local(name) = &show.clock
        && !choices.iter().any(|(source, ..)| *source == show.clock)
    {
        choices.push((show.clock.clone(), name.clone(), "not found".to_owned()));
    }
    choices.push((
        ClockSource::Tunnel,
        "Tunnel".to_owned(),
        "network clock".to_owned(),
    ));
    // The domain of the AES67 choice: the picked one, else the show's.
    let domain = match (&cx.view.setup.clock, &show.clock) {
        (Some(ClockSource::Aes67 { domain }), _) | (_, ClockSource::Aes67 { domain }) => *domain,
        _ => PtpDomain::default(),
    };
    let runs_aes67 = caps.is_some_and(|caps| caps.aes67.is_some());
    let aes67_clock = matches!(show.clock, ClockSource::Aes67 { .. });
    if runs_aes67 || aes67_clock {
        let detail = if runs_aes67 {
            format!("PTP domain {}", domain.get())
        } else {
            "not run by this engine".to_owned()
        };
        choices.push((ClockSource::Aes67 { domain }, "AES67".to_owned(), detail));
    }
    for (source, label, detail) in choices {
        // A new domain is a new AES67 clock, but the row stays current.
        let current =
            show.clock == source || (matches!(source, ClockSource::Aes67 { .. }) && aes67_clock);
        if list_row(ui, &label, &detail, current, cx.online).clicked() {
            cx.view.setup.clock = (!current).then_some(source);
        }
    }
    ui.add_space(space::S8);
    ui.spacing_mut().item_spacing.y = space::S4;
    let picked_aes67 = matches!(cx.view.setup.clock, Some(ClockSource::Aes67 { .. }));
    if runs_aes67 && (aes67_clock || picked_aes67) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            cell(ui, "PTP domain", LABEL, Role::Body, Token::Dim);
            let mut value = domain.get();
            number(ui, "PTP domain", &mut value, 0..=PtpDomain::MAX, 1.0, 48.0);
            if value != domain.get()
                && let Some(domain) = PtpDomain::new(value)
            {
                let source = ClockSource::Aes67 { domain };
                cx.view.setup.clock = (source != show.clock).then_some(source);
            }
        });
        ui.add_space(space::S4);
    }
    if action(ui, "Refresh", cx.online, false)
        .hint("List the audio devices and MIDI inputs again")
        .clicked()
    {
        cx.commands
            .push(Command::Request(Request::Host(HostRequest::Devices)));
        cx.commands
            .push(Command::Request(Request::Host(HostRequest::Read)));
    }
    confirm_clock(ui, cx);
    host::devices(ui, cx, show);
    card_heading(ui, "Clock");
    if aes67_clock {
        ptp(ui, cx);
    }
    host::audio(ui, cx, show);
    note(
        ui,
        "One clock domain per show: the other backend is not available in this show.",
        Token::Dim,
    );
}

/// The confirmation of the clock source that the operator picked: Switch
/// or Cancel.
fn confirm_clock(ui: &mut Ui, cx: &mut Cx<'_>) {
    if let Some(source) = cx.view.setup.clock.clone() {
        let label = match &source {
            ClockSource::Local(name) => name.clone(),
            ClockSource::Tunnel => "Tunnel".to_owned(),
            ClockSource::Aes67 { domain } => format!("AES67, PTP domain {}", domain.get()),
        };
        note(
            ui,
            &format!("Switch the clock to {label}? Audio stops while the engine restarts."),
            Token::Warn,
        );
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            if action(ui, "Switch", cx.online, true).clicked() {
                cx.transact(vec![Edit::SetClock(source)]);
                cx.view.setup.clock = None;
            }
            if action(ui, "Cancel", true, false).clicked() {
                cx.view.setup.clock = None;
            }
        });
        ui.add_space(space::S4);
    }
}

/// The PTP state of the AES67 clock: the state, the grandmaster and the
/// offset from it.
fn ptp(ui: &mut Ui, cx: &Cx<'_>) {
    let Some(report) = cx.mirror.aes67() else {
        status(ui, "PTP", "No report yet", Token::Dim);
        return;
    };
    let (state, token) = ptp_state(report.ptp);
    status(ui, "PTP", state, token);
    let grandmaster = report
        .grandmaster
        .map_or_else(|| "None".to_owned(), clock_identity);
    status(ui, "Grandmaster", &grandmaster, Token::Text);
    let offset = cx
        .mirror
        .telemetry()
        .and_then(|telemetry| telemetry.aes67.as_ref())
        .and_then(|aes67| aes67.offset_ns);
    if let Some(ns) = offset {
        status(ui, "Offset", &format!("{ns} ns"), Token::Text);
    }
    ui.add_space(space::S4);
}

/// The OSC settings: listen on or off, and the UDP port.
fn osc(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let settings = show.osc;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        cell(ui, "Listen", LABEL, Role::Body, Token::Dim);
        let label = if settings.enabled { "On" } else { "Off" };
        if toggle(
            ui,
            label,
            cx.online,
            settings.enabled,
            Token::Text,
            Some(48.0),
        )
        .clicked()
        {
            cx.transact(vec![Edit::SetOsc(OscSettings {
                enabled: !settings.enabled,
                ..settings
            })]);
        }
    });
    ui.add_space(space::S4);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        cell(ui, "UDP port", LABEL, Role::Body, Token::Dim);
        let mut port = cx.view.setup.osc_port.unwrap_or(settings.port.get());
        number(ui, "OSC UDP port", &mut port, 1..=u16::MAX, 1.0, 64.0);
        cx.view.setup.osc_port = (port != settings.port.get()).then_some(port);
        if let Some(port) = cx.view.setup.osc_port.and_then(NonZeroU16::new)
            && action(ui, "Apply", cx.online, false).clicked()
        {
            cx.transact(vec![Edit::SetOsc(OscSettings { port, ..settings })]);
            cx.view.setup.osc_port = None;
        }
    });
}

/// A MIDI pattern as operators read it: `Ch 1  CC 7`.
pub fn pattern_text(pattern: MidiPattern) -> String {
    let channel = pattern.channel.get() + 1;
    let (kind, number) = match pattern.message {
        MidiMessage::ControlChange(n) => ("CC", n),
        MidiMessage::Note(n) => ("Note", n),
        MidiMessage::ProgramChange(n) => ("PC", n),
        MidiMessage::PitchBend => return format!("Ch {channel}  Pitch bend"),
    };
    format!("Ch {channel}  {kind} {}", number.get())
}

/// A channel parameter as the MIDI map names it.
const fn channel_param_word(param: ChannelParam) -> &'static str {
    match param {
        ChannelParam::Source => "source",
        ChannelParam::Trim => "trim",
        ChannelParam::InvertLeft => "polarity",
        ChannelParam::InvertRight => "right polarity",
        ChannelParam::Align => "alignment",
        ChannelParam::Mute => "mute",
        ChannelParam::Fader => "fader",
        ChannelParam::Pan => "pan",
        ChannelParam::StereoMode => "stereo mode",
        ChannelParam::StereoWidth => "stereo width",
        ChannelParam::Azimuth => "azimuth",
        ChannelParam::Elevation => "elevation",
        ChannelParam::Divergence => "divergence",
        ChannelParam::CentreShare => "centre share",
        ChannelParam::Spread => "spread",
        ChannelParam::Distance => "distance",
    }
}

/// A bus parameter as the MIDI map names it.
const fn bus_param_word(param: BusParam) -> &'static str {
    match param {
        BusParam::Mute => "mute",
        BusParam::Fader => "fader",
        BusParam::Pan => "pan",
        BusParam::Trim => "trim",
        BusParam::InvertLeft => "polarity",
        BusParam::InvertRight => "right polarity",
        BusParam::Delay => "delay",
        BusParam::FollowPan => "follow pan",
    }
}

/// A parameter as the MIDI map names it: what it is, then whose it is:
/// `bypass`, `Compressor on Vox insert 1`.
fn param_text(show: &Show, target: ParamRef) -> (String, String) {
    let name = |object: ObjectRef| object_name(Some(show), &[], object);
    let what = match target {
        ParamRef::Channel(_, param) => channel_param_word(param).to_owned(),
        ParamRef::Bus(_, param) => bus_param_word(param).to_owned(),
        ParamRef::Send { to, param, .. } => {
            let what = match param {
                SendParam::Level => "level",
                SendParam::Pan => "pan",
                SendParam::Tap => "tap",
                SendParam::On => "on",
                SendParam::Azimuth => "azimuth",
                SendParam::Elevation => "elevation",
                SendParam::Divergence => "divergence",
                SendParam::CentreShare => "centre share",
                SendParam::Spread => "spread",
                SendParam::Lfe => "LFE level",
            };
            format!("send to {} {what}", name(ObjectRef::Bus(to)))
        }
        ParamRef::Fx(id, param) => fx_desc(show, id, param).map_or_else(
            || format!("parameter {}", param.0),
            |desc| desc.name.to_owned(),
        ),
        ParamRef::FxBypass(_) => "bypass".to_owned(),
        ParamRef::Solo(_) | ParamRef::SoloB(_) => "solo".to_owned(),
        ParamRef::CueLevel | ParamRef::CueLevelB => "cue level".to_owned(),
        ParamRef::Plugin(_, param) => format!("parameter {}", param.0),
        ParamRef::DcaFader(_) => "fader".to_owned(),
        ParamRef::DcaMute(_) => "mute".to_owned(),
        ParamRef::MuteGroup(_) | ParamRef::AutomixGroup(_, lambda_model::AutomixGroupParam::On) => {
            "on".to_owned()
        }
        ParamRef::AutomixGroup(_, lambda_model::AutomixGroupParam::Threshold) => {
            "NOM threshold".to_owned()
        }
        ParamRef::AutomixGroup(_, lambda_model::AutomixGroupParam::NomStep) => {
            "NOM step".to_owned()
        }
        ParamRef::Cue(param) | ParamRef::CueB(param) => param.words().to_owned(),
        ParamRef::Generator(param) => match param {
            GeneratorParam::On => "on",
            GeneratorParam::Kind => "kind",
            GeneratorParam::Frequency => "frequency",
            GeneratorParam::Level => "level",
        }
        .to_owned(),
        ParamRef::Talkback(param) => match param {
            TalkbackParam::On => "on",
            TalkbackParam::Level => "level",
        }
        .to_owned(),
        ParamRef::AutomixMember(_, param) => match param {
            lambda_model::AutomixMemberParam::Weight => "automix weight",
            lambda_model::AutomixMemberParam::Bypass => "automix bypass",
            lambda_model::AutomixMemberParam::Chair => "automix chair",
        }
        .to_owned(),
        ParamRef::Preamp(_, param) => (lambda_model::PREAMP_PARAMS.iter())
            .find(|desc| desc.id == param)
            .map_or_else(
                || "preamp model".to_owned(),
                |desc| format!("preamp model {}", desc.name.to_lowercase()),
            ),
    };
    let whose = match target {
        ParamRef::Fx(id, _) | ParamRef::FxBypass(id) | ParamRef::Plugin(id, _) => {
            name(ObjectRef::Fx(id))
        }
        ParamRef::CueLevel | ParamRef::Cue(_) => "cue".to_owned(),
        ParamRef::CueLevelB | ParamRef::CueB(_) => "Cue B".to_owned(),

        ParamRef::Generator(_) => "generator".to_owned(),
        ParamRef::Talkback(_) => "talkback".to_owned(),
        ParamRef::DcaFader(id) | ParamRef::DcaMute(id) => name(ObjectRef::Dca(id)),
        ParamRef::MuteGroup(id) => name(ObjectRef::MuteGroup(id)),
        ParamRef::AutomixGroup(id, _) => name(ObjectRef::AutomixGroup(id)),
        _ => show
            .owner(&target)
            .map_or_else(|| "a removed strip".to_owned(), |strip| name(strip.into())),
    };
    (what, whose)
}

/// The catalogue descriptor of an FX parameter.
fn fx_desc(show: &Show, fx: FxId, param: ParamId) -> Option<&'static ParamDesc> {
    show.fx(fx)
        .ok()?
        .kind
        .params()
        .iter()
        .find(|desc| desc.id == param)
}

/// A fixed value in words: `on`, `B`, `PFL`, or the label of an FX choice.
fn value_text(show: &Show, target: ParamRef, value: ParamValue) -> String {
    match value {
        ParamValue::Switch(on) => if on { "on" } else { "off" }.to_owned(),
        ParamValue::Source(SourceSide::A) => "A".to_owned(),
        ParamValue::Source(SourceSide::B) => "B".to_owned(),
        ParamValue::Tap(Tap::PreFader) => "pre-fader".to_owned(),
        ParamValue::Tap(Tap::PostFader) => "post-fader".to_owned(),
        ParamValue::Solo(Solo::Off) => "off".to_owned(),
        ParamValue::Solo(Solo::Pfl) => "PFL".to_owned(),
        ParamValue::Solo(Solo::Afl) => "AFL".to_owned(),
        ParamValue::Number(n)
            if matches!(target, ParamRef::Channel(_, ChannelParam::StereoMode)) =>
        {
            StereoMode::from_number(n)
                .map_or_else(|| n.to_string(), |mode| mode_name(mode).to_owned())
        }
        ParamValue::Number(n) => {
            let desc = match target {
                ParamRef::Fx(fx, param) => fx_desc(show, fx, param),
                _ => None,
            };
            match desc.map(|desc| desc.kind) {
                Some(ParamKind::Toggle) => if n > 0.0 { "on" } else { "off" }.to_owned(),
                Some(ParamKind::Choice(labels)) => labels
                    .iter()
                    .zip(0_u16..)
                    .find(|(_, index)| ParamValue::Number(f32::from(*index)) == value)
                    .map_or_else(|| n.to_string(), |(label, _)| (*label).to_owned()),
                _ => n.to_string(),
            }
        }
    }
}

/// What a MIDI action does, in words: `Kick fader`, `Recall 3 Verse`,
/// `toggle bypass, Compressor on Vox insert 1`, `set source to B, Vox`,
/// `Scene: Go`, `Clear solo`.
pub fn action_text(show: &Show, action: &MidiAction) -> String {
    let strip = |strip: StripRef| object_name(Some(show), &[], strip.into());
    match *action {
        MidiAction::SetParam {
            target: ParamRef::CueLevel,
            ..
        } => "Cue level".to_owned(),
        MidiAction::SetParam { target, .. } => match (target, show.owner(&target)) {
            (
                ParamRef::Channel(_, ChannelParam::Fader | ChannelParam::Pan)
                | ParamRef::Bus(_, BusParam::Fader | BusParam::Pan),
                Some(owner),
            ) => format!("{} {}", strip(owner), param_text(show, target).0),
            (_, None) => "A removed parameter".to_owned(),
            _ => {
                let (what, whose) = param_text(show, target);
                format!("{what}, {whose}")
            }
        },
        MidiAction::ToggleMute(target) => format!("{} mute", strip(target)),
        MidiAction::RecallScene(id) => show.scene(id).map_or_else(
            |_| "Recall a removed scene".to_owned(),
            |scene| format!("Recall {} {}", scene.number, scene.name),
        ),
        MidiAction::Toggle(target) => {
            let (what, whose) = param_text(show, target);
            format!("toggle {what}, {whose}")
        }
        MidiAction::SetTo { target, value } => {
            let (what, whose) = param_text(show, target);
            format!("set {what} to {}, {whose}", value_text(show, target, value))
        }
        MidiAction::Scene(step) => format!("Scene: {}", step_text(step)),
        MidiAction::ClearSolo => "Clear solo".to_owned(),
    }
}

/// A scene step in words.
const fn step_text(step: SceneStep) -> &'static str {
    match step {
        SceneStep::Go => "Go",
        SceneStep::Next => "Next",
        SceneStep::Previous => "Previous",
        SceneStep::Undo => "Undo",
    }
}

/// The MIDI map: one row per binding, in match order.
fn midi_map(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    if show.midi.0.is_empty() {
        text(ui, "No bindings.", Role::Body, Token::Dim);
    }
    for (index, binding) in show.midi.0.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            cell(
                ui,
                &pattern_text(binding.pattern),
                112.0,
                Role::Body,
                Token::Text,
            );
            cell(
                ui,
                &format!("→ {}", action_text(show, &binding.action)),
                248.0,
                Role::Body,
                Token::Text,
            );
            if two_step(
                ui,
                &mut cx.view.armed,
                Armed::RemoveBinding(index),
                "Remove",
                "Confirm remove",
                cx.online,
            ) {
                let mut map = show.midi.clone();
                map.0.retain(|other| other != binding);
                cx.transact(vec![Edit::SetMidiMap(map)]);
            }
        });
        ui.add_space(space::S4);
    }
}

/// The kind of a control, for the control toggles.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ControlKind {
    Fader,
    Pan,
    Mute,
    Scene,
    Step,
    CueLevel,
    ClearSolo,
    Param,
}

impl ControlKind {
    const ALL: [(Self, &'static str); 8] = [
        (Self::Fader, "Fader"),
        (Self::Pan, "Pan"),
        (Self::Mute, "Mute"),
        (Self::Scene, "Recall scene"),
        (Self::Step, "Scene step"),
        (Self::CueLevel, "Cue level"),
        (Self::ClearSolo, "Clear solo"),
        (Self::Param, "Parameter"),
    ];

    const fn of(control: MidiControl) -> Self {
        match control {
            MidiControl::Fader(_) => Self::Fader,
            MidiControl::Pan(_) => Self::Pan,
            MidiControl::Mute(_) => Self::Mute,
            MidiControl::Scene(_) => Self::Scene,
            MidiControl::Step(_) => Self::Step,
            MidiControl::CueLevel => Self::CueLevel,
            MidiControl::ClearSolo => Self::ClearSolo,
            MidiControl::Param(..) => Self::Param,
        }
    }

    /// The control of this kind on `strip`, or on the first scene, or Go.
    /// For `Param`, the first parameter of the strip with its default use.
    fn control(self, show: &Show, strip: Option<StripRef>) -> Option<MidiControl> {
        let strip = strip.or_else(|| show.strips().next().map(Strip::strip_ref));
        match self {
            Self::Fader => strip.map(MidiControl::Fader),
            Self::Pan => strip.map(MidiControl::Pan),
            Self::Mute => strip.map(MidiControl::Mute),
            Self::Scene => show
                .scenes
                .first()
                .map(|scene| MidiControl::Scene(scene.id)),
            Self::Step => Some(MidiControl::Step(SceneStep::Go)),
            Self::CueLevel => Some(MidiControl::CueLevel),
            Self::ClearSolo => Some(MidiControl::ClearSolo),
            Self::Param => param_control(show, *show.strip_params(strip?).first()?),
        }
    }
}

/// `target` with the first use that it offers.
fn param_control(show: &Show, target: ParamRef) -> Option<MidiControl> {
    let (_, spec) = show.param(&target).ok()?;
    Some(MidiControl::Param(target, *uses(&spec).first()?))
}

/// The strip of a strip control.
fn control_strip(show: &Show, control: Option<MidiControl>) -> Option<StripRef> {
    match control {
        Some(MidiControl::Fader(strip) | MidiControl::Pan(strip) | MidiControl::Mute(strip)) => {
            Some(strip)
        }
        Some(MidiControl::Param(target, _)) => show.owner(&target),
        _ => None,
    }
}

/// A use in words, for its toggle: `Range`, `Toggle`, `Set to B`.
fn use_text(show: &Show, target: ParamRef, how: ParamUse, spec: &ValueSpec) -> String {
    match how {
        ParamUse::Range if matches!(spec, ValueSpec::Number { whole: true, .. }) => {
            "Step".to_owned()
        }
        ParamUse::Range => "Range".to_owned(),
        ParamUse::Toggle => "Toggle".to_owned(),
        ParamUse::SetTo(value) => format!("Set to {}", value_text(show, target, value.value())),
    }
}

/// The form for a new binding: the control, then the message by hand or
/// by MIDI learn.
#[allow(clippy::too_many_lines, reason = "one form, top to bottom")]
fn new_binding(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let form = &mut cx.view.setup.binding;
    let strip = control_strip(show, form.control);
    let kind = form.control.map(ControlKind::of);
    let labels = ControlKind::ALL.map(|(_, label)| label);
    let at = ControlKind::ALL
        .iter()
        .position(|(choice, _)| kind == Some(*choice));
    if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, true) {
        form.control = ControlKind::ALL[index].0.control(show, strip);
    }
    ui.add_space(space::S8);
    // The targets take the free height of the page, less the form's rows
    // under them.
    egui::ScrollArea::vertical()
        .id_salt("midi-targets")
        .max_height(free_height(ui, ROW * 4.0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            match form.control {
                Some(
                    MidiControl::Fader(_)
                    | MidiControl::Pan(_)
                    | MidiControl::Mute(_)
                    | MidiControl::Param(..),
                ) => {
                    let Some(kind) = kind else { return };
                    // Parameters that no strip holds, first: the list of strips
                    // can be longer than the box.
                    if kind == ControlKind::Param
                        && list_row(ui, GLOBAL_PARAMS, "", strip.is_none(), true).clicked()
                        && strip.is_some()
                    {
                        form.control = global_params(show).into_iter().next();
                    }
                    for target in show.strips() {
                        let target = target.strip_ref();
                        let name = object_name(Some(show), &[], target.into());
                        if list_row(ui, &name, "", strip == Some(target), true).clicked() {
                            form.control = kind.control(show, Some(target));
                        }
                    }
                }
                Some(MidiControl::Scene(current)) => {
                    for scene in &show.scenes {
                        let label = format!("{:>3}  {}", scene.number, scene.name);
                        if list_row(ui, &label, "", current == scene.id, true).clicked() {
                            form.control = Some(MidiControl::Scene(scene.id));
                        }
                    }
                }
                Some(MidiControl::Step(current)) => {
                    for step in SceneStep::ALL {
                        if list_row(ui, step_text(step), "", current == step, true).clicked() {
                            form.control = Some(MidiControl::Step(step));
                        }
                    }
                }
                Some(MidiControl::CueLevel | MidiControl::ClearSolo) => {}
                None => text(
                    ui,
                    "Pick what the binding controls.",
                    Role::Body,
                    Token::Dim,
                ),
            }
        });
    if let Some(MidiControl::Param(current, how)) = form.control {
        let targets = strip.map_or_else(
            || {
                global_params(show)
                    .into_iter()
                    .filter_map(control_target)
                    .collect()
            },
            |strip| show.strip_params(strip),
        );
        param_picker(ui, form, show, &targets, current, how);
    }
    ui.add_space(space::S8);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        // A cell, so the label is centred on the row as the field is.
        cell(ui, "Ch", 24.0, Role::Body, Token::Dim);
        number(ui, "MIDI channel", &mut form.channel, 1..=16, 1.0, 40.0);
        ui.add_space(space::S8);
        let kinds = [
            MessageKind::ControlChange,
            MessageKind::Note,
            MessageKind::ProgramChange,
            MessageKind::PitchBend,
        ];
        let at = kinds.iter().position(|kind| *kind == form.kind);
        if let Some(index) =
            crate::theme::widgets::choice(ui, &["CC", "Note", "PC", "Bend"], at, true)
        {
            form.kind = kinds[index];
        }
        if form.kind != MessageKind::PitchBend {
            ui.add_space(space::S8);
            number(ui, "Message number", &mut form.number, 0..=127, 1.0, 48.0);
        }
    });
    ui.add_space(space::S8);
    let pattern = form.pattern();
    let control = form.control;
    learn_and_add(ui, cx, show, pattern, control);
}

/// The row of the target list for the parameters that no strip holds.
const GLOBAL_PARAMS: &str = "Groups, monitor and signals";

/// The bindings of the parameters that no strip holds, each with its first
/// use: every DCA fader and mute, every mute group switch, the cue monitor
/// values, the generator and talkback. A parameter that MIDI cannot bind is
/// left out.
fn global_params(show: &Show) -> Vec<MidiControl> {
    let cue = [
        CueParam::Dim,
        CueParam::DimLevel,
        CueParam::Mono,
        CueParam::PflTrim,
    ]
    .map(ParamRef::Cue);
    let generator = [
        GeneratorParam::On,
        GeneratorParam::Kind,
        GeneratorParam::Frequency,
        GeneratorParam::Level,
    ]
    .map(ParamRef::Generator);
    let talkback = [TalkbackParam::On, TalkbackParam::Level].map(ParamRef::Talkback);
    (show.group_params().into_iter())
        .chain(cue)
        .chain(generator)
        .chain(talkback)
        .filter_map(|target| param_control(show, target))
        .collect()
}

/// The parameter of a parameter control.
const fn control_target(control: MidiControl) -> Option<ParamRef> {
    match control {
        MidiControl::Param(target, _) => Some(target),
        _ => None,
    }
}

/// The parameters in `targets`, then what the binding does to the one
/// picked: a range or a step for a number, Toggle or Set to for the other
/// values.
fn param_picker(
    ui: &mut Ui,
    form: &mut NewBinding,
    show: &Show,
    targets: &[ParamRef],
    current: ParamRef,
    how: ParamUse,
) {
    ui.add_space(space::S8);
    egui::ScrollArea::vertical()
        .id_salt("midi-params")
        .max_height(free_height(ui, ROW * 5.0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for &target in targets {
                let (what, whose) = param_text(show, target);
                // A strip's own parameter needs no owner: the strip is
                // picked above.
                let label = match target {
                    ParamRef::Channel(..) | ParamRef::Bus(..) | ParamRef::Send { .. } => what,
                    ParamRef::Solo(_) if show.owner(&target).is_some() => what,
                    _ => format!("{what}, {whose}"),
                };
                if list_row(ui, &label, "", current == target, true).clicked() {
                    form.control = param_control(show, target);
                }
            }
        });
    let Ok((_, spec)) = show.param(&current) else {
        return;
    };
    ui.add_space(space::S8);
    let choices = uses(&spec);
    let labels: Vec<String> = (choices.iter())
        .map(|choice| use_text(show, current, *choice, &spec))
        .collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let at = choices.iter().position(|choice| *choice == how);
    if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, true) {
        form.control = Some(MidiControl::Param(current, choices[index]));
    }
}

/// Learn, Add binding, and a hint that says what Learn can hear.
fn learn_and_add(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    pattern: Option<MidiPattern>,
    control: Option<MidiControl>,
) {
    let online = cx.online;
    let midi = cx.mirror.host().map(|(report, _)| &report.midi);
    // With no MIDI input set, no message can come.
    let can_learn = online && midi != Some(&InputReport::Off);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        let learning = cx.view.setup.learning;
        let label = if learning { "Listening" } else { "Learn" };
        // As high as "Add binding" beside it.
        if action_toggle(ui, label, can_learn || learning, learning, Token::Warn)
            .hint("Bind the next MIDI message that the engine receives")
            .clicked()
        {
            cx.view.setup.learning = !learning && can_learn;
        }
        let edit = pattern
            .zip(control)
            .and_then(|(pattern, control)| bind(show, pattern, control));
        if action(ui, "Add binding", online && edit.is_some(), false).clicked()
            && let Some(edit) = edit
        {
            cx.transact(vec![edit]);
        }
    });
    ui.add_space(space::S4);
    // A failed input can be one of several: the others still feed Learn.
    if let Some(InputReport::Failed(reason)) = midi {
        note(
            ui,
            &format!("An engine MIDI port failed: {reason}. Learn hears only the inputs that run."),
            Token::Warn,
        );
    }
    let hint = match (midi, cx.view.setup.learning, control) {
        (Some(InputReport::Off), ..) => {
            "The engine has no MIDI input set, so Learn hears nothing. \
             Enter the message by hand."
        }
        (_, true, None) => "Move a control. Pick what it controls, then Add binding.",
        (_, true, Some(_)) => "Move a control on the MIDI device to bind it.",
        (_, false, _) => "Learn binds the next MIDI message, or enter it by hand.",
    };
    note(ui, hint, Token::Dim);
}
