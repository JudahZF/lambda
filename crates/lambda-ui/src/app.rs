//! The app frame: the top bar, the banners, the name bar, the current
//! screen and its overlays.
//!
//! A screen draws from the [`Mirror`] and the [`View`], and asks for engine
//! work by pushing [`Command`]s into its [`Cx`]. The app sends them after
//! the frame. So no screen holds the session while it draws.

use std::time::Duration;

use egui::{Align2, Color32, Pos2, Rect, Sense, Ui, UiBuilder, Vec2};
use lambda_model::{
    BusId, ChannelId, DcaId, DirectTap, Edit, FxId, FxKind, GroupRef, InsertSlot, IoChannel,
    LayerItem, MidiPattern, ModelError, OutputSource, ParamRef, ParamSet, ParamValue, PresetFx,
    PresetId, SceneId, SendParam, Show, ShowId, SoftKeyId, SourceSide, StreamId, StripRef,
    TemplateId,
};
use lambda_protocol::{
    ClientToken, EngineKind, PluginRequest, PresetRequest, Request, RequestId, ShowRequest,
};

use crate::connect::Connector;
use crate::edits::{
    Changes, Clipboard, Copied, NameStrips, NewBus, NewChannels, Recall, SendForm, copy_strip,
    paste_insert, paste_sends, paste_strip, reset_insert, reset_strip,
};
use crate::install::Installer;
use crate::link::{EngineLink, LinkState};
use crate::mirror::{Mirror, Notice};
use crate::network::NetworkLink;
use crate::screens;
use crate::screens::connect::ConnectView;
use crate::screens::library::LibraryView;
use crate::screens::network::NetworkView;
use crate::screens::notice::{model_error_text, object_name};
use crate::screens::plugin::PluginView;
use crate::screens::scenes::ScenesView;
use crate::screens::setup::SetupView;
use crate::screens::softkeys::SoftKeysView;
use crate::screens::strip::{adding_send, rail_colour};
use crate::session::Session;
use crate::theme::widgets::{cancel_typing, galley, paint_text, pill, tabs, text, toggle};
use crate::theme::{
    self, BANNER, CONTROL, DOT, HAIRLINE, NAME_BAR, Role, TOP_BAR, Token, radius, space,
};

/// A screen of the app. The head shows one tab per screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    /// Channel and bus strips with the main section.
    Mixer,
    /// One strip in full: base parameters, sends, inserts and FX.
    Strip,
    /// Every meter at once: channels, buses, outputs and the cue bus.
    Meters,
    /// Backend inputs to channel sources; buses, cue and channel direct
    /// outputs to outputs; AES67 streams.
    Patch,
    /// Scenes, recall scopes and recall safes.
    Scenes,
    /// Engine status, clock source and PTP, MIDI map and OSC.
    Setup,
    /// Tunnel routes into and out of the engine. Only with a
    /// [`NetworkLink`].
    Network,
    /// Engines to connect to. Only with a [`Connector`].
    Connect,
}

impl Screen {
    /// Every screen, in tab order.
    pub const ALL: [Self; 8] = [
        Self::Mixer,
        Self::Strip,
        Self::Meters,
        Self::Patch,
        Self::Scenes,
        Self::Setup,
        Self::Network,
        Self::Connect,
    ];

    /// The tab label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mixer => "Mixer",
            Self::Strip => "Strip",
            Self::Meters => "Meters",
            Self::Patch => "Patch",
            Self::Scenes => "Scenes",
            Self::Setup => "Setup",
            Self::Network => "Network",
            Self::Connect => "Connect",
        }
    }
}

/// A popover or modal. One shows at a time; Esc or an outside click
/// closes it.
#[derive(Clone, Debug, PartialEq)]
pub enum Overlay {
    /// The add-channels form.
    AddChannels(NewChannels),
    /// The add-bus form.
    AddBus(NewBus),
    /// The FX picker for an empty insert position.
    FxPicker(InsertSlot),
    /// The plug-in browser for an empty insert position: the engine's
    /// plug-in catalogue.
    PluginBrowser(InsertSlot),
    /// The bus picker for a new send from a strip.
    AddSend(StripRef),
    /// The strip picker for a new send to a bus.
    AddSource(BusId),
    /// Confirms the removal of a strip.
    RemoveStrip(StripRef),
    /// The backend inputs for one source of a channel.
    InputPicker(ChannelId, SourceSide),
    /// The outputs for a bus, the cue bus or a direct output: a new
    /// output, or with `Some(output)`, another output in place of that
    /// one, or none.
    OutputPicker(OutputSource, Option<IoChannel>),
    /// A new channel direct output: the tap, then the channel. The channel
    /// opens the [`Overlay::OutputPicker`] of that direct output.
    AddDirect(DirectTap),
    /// The alignment group of the output patch entry that starts at this
    /// output channel.
    OutputGroup(IoChannel),
    /// The source of the cue bus when no strip is soloed.
    CueSource,
    /// The first AES67 input of a receive of the stream that SAP announces
    /// as `session`: a new receive, or a move of the receive with `id`.
    ReceiveInput {
        /// The receive.
        id: StreamId,
        /// The session name of the stream.
        session: String,
    },
    /// The form for a new AES67 send, or for a change to a send.
    SendForm(SendForm),
    /// Every reason of the notice on the banner.
    Reasons,
    /// A strip's name, colour, place and removal.
    StripSettings(StripRef),
    /// A DCA or mute group's name, colour (a DCA) and removal.
    GroupSettings(GroupRef),
    /// The cue bus's dim level and PFL trim.
    Monitor,
    /// Names a run of strips of one kind with a prefix and a number.
    NameStrips(NameStrips),
    /// Saves a channel's inserts as a new template, under this name.
    SaveTemplate(ChannelId, String),
    /// The strip picker for a column of the shown layer.
    AssignColumn {
        /// The column.
        column: usize,
        /// True when a pick fills this column and the columns after it
        /// with the picked strip and the strips after it.
        fill: bool,
    },
    /// The shown layer's place and removal.
    LayerSettings,
    /// The preset library of the FX in this insert position.
    FxLibrary(InsertSlot),
    /// The FX presets for an empty insert position: a pick adds the FX.
    AddFromLibrary(InsertSlot),
    /// The strip presets of a strip: recall, save and change them.
    StripLibrary(StripRef),
    /// The soft key editor: the keys, and the form for one key.
    SoftKeys,
    /// The popover of the generator or of talkback.
    Signal(lambda_model::Signal),
    /// The insert menu of an insert position.
    SlotMenu(InsertSlot),
    /// The scenes that an FX's values go into.
    UpdateInScenes(screens::inserts::ScenePick),
}

/// A change that cannot be undone, after the first click on its action and
/// before the second. See [`crate::theme::widgets::two_step`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Armed {
    /// Remove a scene.
    RemoveScene(SceneId),
    /// Store the current mix into a scene, in place of its values.
    UpdateScene(SceneId),
    /// Remove an FX instance and its settings.
    RemoveFx(FxId),
    /// Paste an FX in place of the FX in this position and its settings.
    ReplaceFx(InsertSlot),
    /// Remove a send and its level.
    RemoveSend(StripRef, BusId),
    /// Load a stored show in place of the running show.
    LoadShow(ShowId),
    /// Make a new show in place of the running show.
    NewShow,
    /// Remove a stored show from the library.
    DeleteShow(ShowId),
    /// Remove an AES67 receive or send.
    RemoveStream(StreamId),
    /// Remove the layer at this index and its columns.
    RemoveLayer(usize),
    /// Remove a channel template.
    RemoveTemplate(TemplateId),
    /// Set the latency reserve of a plug-in, which recompiles the show.
    SetReserve(FxId),
    /// Change a strip between mono and stereo, which starts its processing
    /// again.
    SetWidth(StripRef),
    /// Set every band of a graphic EQ to 0 dB.
    FlatGraphicEq(FxId),
    /// Store the current settings in a user preset, in place of its own.
    OverwritePreset(PresetId),
    /// Remove a user preset from the engine's library.
    DeletePreset(PresetId),
    /// Recall a strip preset onto a strip, in place of its inserts.
    RecallStrip(StripRef),
    /// Remove a DCA or mute group; its members stay.
    RemoveGroup(GroupRef),
    /// Remove a soft key.
    RemoveSoftKey(SoftKeyId),
    /// Remove an output alignment group; its outputs return to the default
    /// group.
    RemoveAlignmentGroup(lambda_model::AlignmentGroupId),
    /// Remove an object renderer; its channels name no object after it.
    RemoveRenderer(lambda_model::RendererId),
    /// A host or driver change on the Setup screen.
    Host(screens::setup::host::Armed),
    /// Reset the Windows plug-in VM: its plug-ins and licences on C: are
    /// lost.
    ResetVm,
}

/// UI state that is not engine state.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    /// The screen that shows.
    pub screen: Screen,
    /// The selected strip, the primary of the selection: the strip page,
    /// the effect views and the keyboard use it.
    pub selected: Option<StripRef>,
    /// The other selected strips and groups, apart from the primary, in
    /// the order that they joined. A change to one selected strip through
    /// the shared paths goes to all of them (`docs/ui-design.md`, §3.4).
    pub extra: Vec<LayerItem>,
    /// The selected insert position of the selected strip.
    pub insert: Option<u8>,
    /// The open overlay and where it opens.
    pub overlay: Option<(Overlay, Pos2)>,
    /// The name draft while the operator renames the selected strip in
    /// its settings.
    pub rename: Option<String>,
    /// The name draft while the operator renames the selected strip in
    /// place, in the strip page header.
    pub title_edit: Option<String>,
    /// The armed change, if any. Esc disarms it.
    pub armed: Option<Armed>,
    /// The state of the Scenes screen.
    pub scenes: ScenesView,
    /// The state of the Setup screen.
    pub setup: SetupView,
    /// The state of the Patch screen.
    pub patch: crate::screens::patch::PatchView,
    /// The state of the Meters screen and the clip latches.
    pub meters: crate::screens::meters::MetersView,
    /// The state of the Network screen.
    pub network: NetworkView,
    /// The state of the Connect screen.
    pub connect: ConnectView,
    /// The tap that the operator last picked in Add direct output. The
    /// form opens with it, so many direct outputs patch with one tap.
    pub direct_tap: Option<DirectTap>,
    /// The AES67 receive delay draft in microseconds, while it differs
    /// from the show.
    pub receive_delay: Option<u32>,
    /// How the channel delay and the bus delay read: the unit and the air
    /// temperature. It lasts for the session.
    pub delay: crate::scale::DelayView,
    /// The plug-in catalogue and parameter lists.
    pub plugins: PluginView,
    /// The open preset library popover.
    pub library: LibraryView,
    /// The layer that the mixer and the name bar show: an index into
    /// [`screens::mixer::layers`].
    pub layer: usize,
    /// Layer edit mode: a click on a column picks its strip, and the rail
    /// offers New and the layer's settings.
    pub layer_edit: bool,
    /// The active mix: a bus whose sends the strip faders set, or a channel
    /// whose sends the bus faders set. `None`: each fader is its strip's.
    pub mix: Option<StripRef>,
    /// The active group mix: a DCA or mute group whose membership the
    /// strip columns show and set. At most one of `mix` and `group_mix`.
    pub group_mix: Option<GroupRef>,
    /// The send that a fader move adds in mix mode, until the show holds it.
    pub send_draft: Option<SendDraft>,
    /// The sends that the same move adds for the other selected strips.
    pub gang_drafts: Vec<SendDraft>,
    /// The armed verb of the top bar: the next click on a target acts.
    pub verb: Option<Verb>,
    /// What Copy copied, for Paste.
    pub clipboard: Option<Clipboard>,
    /// The DCA whose members the mixer shows in place of the shown layer.
    /// While it is on, [`View::layer`] is the page of the spill.
    pub spill: Option<Spill>,
    /// The state of the soft key editor.
    pub soft_keys: SoftKeysView,
}

/// A DCA spill: the mixer shows the DCA's members, page by page, in place
/// of the shown layer. UI state, not show state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spill {
    /// The DCA.
    pub dca: DcaId,
    /// The layer that shows again when the spill ends.
    pub layer: usize,
}

/// A verb of the top bar, as the Copy, Paste and Reset keys of a console.
/// Once armed, a click on a target does the verb in place of the target's
/// usual action. Copy disarms after one target; Paste and Reset stay armed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    /// Copies an insert, a strip's processing or a strip's sends.
    Copy,
    /// Pastes the clipboard onto targets of its kind.
    Paste,
    /// Sets an insert or a strip's processing to its defaults.
    Reset,
}

impl Verb {
    /// Every verb, in top bar order.
    pub const ALL: [Self; 3] = [Self::Copy, Self::Paste, Self::Reset];

    /// The label of the verb's button and the title of its notes.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Copy => "Copy",
            Self::Paste => "Paste",
            Self::Reset => "Reset",
        }
    }
}

/// What a verb acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// One insert position: an insert slot of a mixer column, or an insert
    /// block of the strip page.
    Insert(InsertSlot),
    /// The processing of a strip: its name tile, or its header on the
    /// strip page.
    Strip(StripRef),
    /// The sends of a strip: its Mix button.
    Sends(StripRef),
}

impl Target {
    /// True if the armed verb acts on this target of `show`. Copy needs an
    /// FX in an insert position; Paste needs a target of the clipboard's
    /// kind (an insert position that the strip has); Reset needs an FX or
    /// a strip. Paste and Reset need the link.
    pub fn armed(self, cx: &Cx<'_>, show: &Show) -> bool {
        let Some(verb) = cx.view.verb else {
            return false;
        };
        let position = |slot: InsertSlot| {
            show.strip(slot.strip)
                .ok()
                .and_then(|strip| strip.inserts().get(usize::from(slot.index)).copied())
        };
        let filled = |slot| matches!(position(slot), Some(Some(_)));
        let copied = cx.view.clipboard.as_ref().map(|clip| &clip.copied);
        match (verb, self) {
            (Verb::Copy, Self::Insert(slot)) => filled(slot),
            (Verb::Copy, _) => true,
            (Verb::Paste, target) => {
                cx.online
                    && match (copied, target) {
                        (Some(Copied::Insert(_)), Self::Insert(slot)) => position(slot).is_some(),
                        (Some(Copied::Strip(_)), Self::Strip(_))
                        | (Some(Copied::Sends(_)), Self::Sends(_)) => true,
                        _ => false,
                    }
            }
            (Verb::Reset, Self::Insert(slot)) => cx.online && filled(slot),
            (Verb::Reset, Self::Strip(_)) => cx.online,
            (Verb::Reset, Self::Sends(_)) => false,
        }
    }

    /// What a click on this target does while `verb` is armed, for its
    /// hover.
    pub const fn hint(verb: Verb) -> &'static str {
        match verb {
            Verb::Copy => "Copy this",
            Verb::Paste => "Paste here",
            Verb::Reset => "Reset to defaults",
        }
    }
}

/// Does the armed verb on `target` and shows one line of what it did, or
/// why it did not, as the notice.
pub fn act(cx: &mut Cx<'_>, show: &Show, target: Target) {
    let Some(verb) = cx.view.verb else {
        return;
    };
    let done = match verb {
        Verb::Copy => {
            cx.view.verb = None;
            copy(cx.view, show, target)
        }
        Verb::Paste => paste(cx, show, target),
        Verb::Reset => reset(cx, show, target),
    };
    let (line, refused) = match done {
        Ok(line) => (line, false),
        Err(line) => (line, true),
    };
    cx.commands.push(Command::Note(Notice::Note {
        title: verb.label(),
        line,
        refused,
    }));
}

/// The name of an insert position: `Vox insert 2`.
fn slot_name(show: &Show, slot: InsertSlot) -> String {
    format!(
        "{} insert {}",
        object_name(Some(show), &[], slot.strip.into()),
        u16::from(slot.index) + 1
    )
}

/// The name of an FX: its plug-in's name, or its kind's.
pub(crate) fn fx_name(copy: &PresetFx) -> String {
    copy.plugin.as_ref().map_or_else(
        || copy.kind.name().to_owned(),
        |data| data.plugin.name.clone(),
    )
}

/// The FX in `slot`, if any.
fn fx_in(show: &Show, slot: InsertSlot) -> Option<FxId> {
    show.strip(slot.strip)
        .ok()?
        .inserts()
        .get(usize::from(slot.index))
        .copied()
        .flatten()
}

/// Copies `target` into the clipboard. Returns the line to show.
pub(crate) fn copy(view: &mut View, show: &Show, target: Target) -> Result<String, String> {
    let error = |error: ModelError| model_error_text(&error, Some(show));
    let name = |strip: StripRef| object_name(Some(show), &[], strip.into());
    let (copied, label) = match target {
        Target::Insert(slot) => {
            let fx =
                fx_in(show, slot).ok_or_else(|| format!("{} is empty", slot_name(show, slot)))?;
            let copy = PresetFx::of(show.fx(fx).map_err(error)?);
            let label = format!("{} from {}", fx_name(&copy), slot_name(show, slot));
            (Copied::Insert(copy), label)
        }
        Target::Strip(strip) => (
            Copied::Strip(copy_strip(show, strip).map_err(error)?),
            format!("the processing of {}", name(strip)),
        ),
        Target::Sends(strip) => {
            let sends = show.strip(strip).map_err(error)?.sends().to_vec();
            let count = match sends.len() {
                1 => "1 send".to_owned(),
                count => format!("{count} sends"),
            };
            (
                Copied::Sends(sends),
                format!("{count} from {}", name(strip)),
            )
        }
    };
    let line = format!("Copied {label}");
    view.clipboard = Some(Clipboard { copied, label });
    Ok(line)
}

/// Sends `changes`: the transaction, then the parameter sets.
pub(crate) fn send_changes(cx: &mut Cx<'_>, changes: Changes) {
    if !changes.edits.is_empty() {
        cx.transact(changes.edits);
    }
    if !changes.sets.is_empty() {
        cx.commands
            .push(Command::Request(Request::Set(changes.sets)));
    }
}

/// Pastes the clipboard onto `target`. Returns the line to show.
fn paste(cx: &mut Cx<'_>, show: &Show, target: Target) -> Result<String, String> {
    let Some(clipboard) = cx.view.clipboard.clone() else {
        return Err("The clipboard is empty. Copy something first".to_owned());
    };
    let name = |strip: StripRef| object_name(Some(show), &[], strip.into());
    let label = &clipboard.label;
    let (changes, line) = match (&clipboard.copied, target) {
        (Copied::Insert(copy), Target::Insert(slot)) => (
            paste_insert(show, slot, copy),
            format!("Pasted {label} to {}", slot_name(show, slot)),
        ),
        (Copied::Strip(copy), Target::Strip(strip)) => {
            // Onto every selected strip when the tile is one of them, in
            // one transaction: all or nothing.
            let strips = gang_strips(cx.view, strip);
            let mut changes = Changes::default();
            for strip in &strips {
                let one =
                    paste_strip(show, *strip, copy, Recall::PASTE).map_err(
                        |error| match error {
                            ModelError::NoSuchSlot(slot) => format!(
                                "{} has no insert {}, which the copy fills. Nothing is pasted",
                                name(*strip),
                                u16::from(slot.index) + 1
                            ),
                            error => model_error_text(&error, Some(show)),
                        },
                    )?;
                changes.edits.extend(one.edits);
                changes.sets.extend(one.sets);
            }
            (
                Ok(changes),
                format!("Pasted {label} to {}", strips_name(show, &strips)),
            )
        }
        (Copied::Sends(sends), Target::Sends(strip)) => {
            let (changes, left_out) =
                paste_sends(show, strip, sends).map_err(|e| model_error_text(&e, Some(show)))?;
            let mut line = format!("Pasted {label} to {}", name(strip));
            let names: Vec<&str> = left_out
                .iter()
                .filter_map(|bus| show.bus(*bus).ok().map(|bus| bus.name.as_str()))
                .collect();
            if !names.is_empty() {
                line.push_str(". Left out the send to ");
                line.push_str(&names.join(", "));
                line.push_str(": it would make a loop");
            }
            if names.len() < left_out.len() {
                line += ". Left out sends to buses that are gone";
            }
            (Ok(changes), line)
        }
        _ => return Err(format!("{label} does not paste there")),
    };
    send_changes(cx, changes.map_err(|e| model_error_text(&e, Some(show)))?);
    Ok(line)
}

/// The strips that a verb on the name tile of `strip` acts on: every
/// selected strip when `strip` is one of them, else `strip` alone.
fn gang_strips(view: &View, strip: StripRef) -> Vec<StripRef> {
    view.gang(strip.into())
        .into_iter()
        .filter_map(LayerItem::strip)
        .collect()
}

/// The name of one strip, or the count of many: `Kick`, `3 strips`.
fn strips_name(show: &Show, strips: &[StripRef]) -> String {
    match strips {
        [strip] => object_name(Some(show), &[], (*strip).into()),
        strips => format!("{} strips", strips.len()),
    }
}

/// Resets `target` to its defaults. Returns the line to show.
fn reset(cx: &mut Cx<'_>, show: &Show, target: Target) -> Result<String, String> {
    let error = |error: ModelError| model_error_text(&error, Some(show));
    let (sets, line) = match target {
        Target::Insert(slot) => {
            let fx =
                fx_in(show, slot).ok_or_else(|| format!("{} is empty", slot_name(show, slot)))?;
            let plugin = show.fx(fx).is_ok_and(|fx| fx.kind == FxKind::Plugin);
            let line = if plugin {
                format!(
                    "Turned bypass off on {}. A plug-in keeps its own values",
                    slot_name(show, slot)
                )
            } else {
                format!("Reset {} to its defaults", slot_name(show, slot))
            };
            (reset_insert(show, fx).map_err(error)?, line)
        }
        Target::Strip(strip) => {
            let strips = gang_strips(cx.view, strip);
            let mut sets = Vec::new();
            for strip in &strips {
                sets.extend(reset_strip(show, *strip).map_err(error)?);
            }
            (
                sets,
                format!("Reset the processing of {}", strips_name(show, &strips)),
            )
        }
        Target::Sends(_) => return Err("Reset does not act on sends".to_owned()),
    };
    send_changes(
        cx,
        Changes {
            edits: Vec::new(),
            sets,
        },
    );
    Ok(line)
}

/// A send that a fader move adds in mix mode. It lives from the first move
/// until the show holds the send, and keeps the level of the latest move, so
/// the level that the operator dragged to is not lost while the engine
/// admits the send. While it lives, no other move adds the same send.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SendDraft {
    /// The sending strip.
    pub from: StripRef,
    /// The bus.
    pub to: BusId,
    /// The level of the latest move, dB.
    pub level_db: f32,
}

impl Default for View {
    fn default() -> Self {
        Self {
            screen: Screen::Mixer,
            selected: None,
            extra: Vec::new(),
            insert: None,
            overlay: None,
            rename: None,
            title_edit: None,
            armed: None,
            scenes: ScenesView::default(),
            setup: SetupView::default(),
            patch: crate::screens::patch::PatchView::default(),
            meters: crate::screens::meters::MetersView::default(),
            network: NetworkView::default(),
            connect: ConnectView::default(),
            direct_tap: None,
            receive_delay: None,
            delay: crate::scale::DelayView::default(),
            plugins: PluginView::default(),
            library: LibraryView::default(),
            layer: 0,
            layer_edit: false,
            mix: None,
            group_mix: None,
            send_draft: None,
            gang_drafts: Vec::new(),
            verb: None,
            clipboard: None,
            spill: None,
            soft_keys: SoftKeysView::default(),
        }
    }
}

impl View {
    /// Selects one strip: it is the primary, and no other strip stays
    /// selected. A new primary forgets the rename of the old one and keeps
    /// the selected insert position, so a step to the next strip opens the
    /// same insert there.
    pub fn select(&mut self, strip: StripRef) {
        self.extra.clear();
        self.set_primary(Some(strip));
    }

    /// Makes `strip` the primary and forgets the rename of the old one when
    /// it changes. The selected insert position stays: every strip has the
    /// same positions.
    fn set_primary(&mut self, strip: Option<StripRef>) {
        if self.selected != strip {
            self.selected = strip;
            self.rename = None;
            self.title_edit = None;
        }
    }

    /// Every selected strip and group: the primary first, then the others.
    pub fn selection(&self) -> Vec<LayerItem> {
        self.selected
            .map(LayerItem::from)
            .into_iter()
            .chain(self.extra.iter().copied())
            .collect()
    }

    /// True if `item` is selected.
    pub fn is_selected(&self, item: LayerItem) -> bool {
        self.selected.map(LayerItem::from) == Some(item) || self.extra.contains(&item)
    }

    /// What a change to `item` acts on: the whole selection when it holds
    /// `item`, else `item` alone.
    pub fn gang(&self, item: LayerItem) -> Vec<LayerItem> {
        if self.is_selected(item) {
            self.selection()
        } else {
            vec![item]
        }
    }

    /// Ctrl-click or Cmd-click: adds `item` to the selection or removes it.
    /// A strip that joins with no primary becomes the primary; when the
    /// primary leaves, the first other strip takes its place. A group is
    /// never the primary.
    pub fn toggle_selected(&mut self, item: LayerItem) {
        if self.selected.map(LayerItem::from) == Some(item) {
            let next = self.extra.iter().position(|item| item.strip().is_some());
            let next = next.and_then(|at| self.extra.remove(at).strip());
            self.set_primary(next);
        } else if let Some(at) = self.extra.iter().position(|other| *other == item) {
            self.extra.remove(at);
        } else if let (None, Some(strip)) = (self.selected, item.strip()) {
            self.set_primary(Some(strip));
        } else {
            self.extra.push(item);
        }
    }

    /// Shift-click: selects the items of `order` from the primary to `to`,
    /// both in, and the primary stays. With no primary in `order`, it adds
    /// `to` as [`Self::toggle_selected`] does.
    pub fn select_range(&mut self, order: &[LayerItem], to: LayerItem) {
        let from = self
            .selected
            .and_then(|strip| order.iter().position(|item| *item == strip.into()));
        let (Some(from), Some(at)) = (from, order.iter().position(|item| *item == to)) else {
            if !self.is_selected(to) {
                self.toggle_selected(to);
            }
            return;
        };
        let primary = order[from];
        self.extra = order[from.min(at)..=from.max(at)]
            .iter()
            .copied()
            .filter(|item| *item != primary)
            .collect();
    }

    /// Esc: keeps only the primary. Returns false when nothing else was
    /// selected.
    pub fn clear_extra(&mut self) -> bool {
        let cleared = !self.extra.is_empty();
        self.extra.clear();
        cleared
    }

    /// Makes `strip` the active mix and shows the mixer, where the mix
    /// works; or ends the mix when `strip` is the active mix.
    pub fn toggle_mix(&mut self, strip: StripRef) {
        self.group_mix = None;
        if self.mix == Some(strip) {
            self.mix = None;
        } else {
            self.mix = Some(strip);
            self.screen = Screen::Mixer;
        }
    }

    /// Spills `dca` onto the mixer's columns and shows the mixer; or ends
    /// the spill when it is the DCA that spills. Layer edit mode ends, as
    /// a spill is not a layer.
    pub fn toggle_spill(&mut self, dca: DcaId) {
        match self.spill {
            Some(spill) if spill.dca == dca => {
                self.end_spill();
            }
            spill => {
                let layer = spill.map_or(self.layer, |spill| spill.layer);
                self.spill = Some(Spill { dca, layer });
                self.layer = 0;
                self.layer_edit = false;
                self.screen = Screen::Mixer;
            }
        }
    }

    /// Ends the spill and shows the layer that showed before it. Returns
    /// false when no spill was on.
    pub fn end_spill(&mut self) -> bool {
        let Some(spill) = self.spill.take() else {
            return false;
        };
        self.layer = spill.layer;
        true
    }

    /// Makes `group` the active group mix and shows the mixer; or ends it
    /// when `group` is the active group mix.
    pub fn toggle_group_mix(&mut self, group: GroupRef) {
        self.mix = None;
        if self.group_mix == Some(group) {
            self.group_mix = None;
        } else {
            self.group_mix = Some(group);
            self.screen = Screen::Mixer;
        }
    }
}

/// Engine work that a screen asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// A request as it is.
    Request(Request),
    /// A transaction, based on the mirror's revision when it goes.
    Transact(Vec<Edit>),
    /// A show request. Its answer goes to the show library of the Setup
    /// screen.
    Show(ShowRequest),
    /// A plug-in request. Its answer goes to [`View::plugins`].
    Plugin(PluginRequest),
    /// A preset request. Its answer goes to [`View::library`].
    Preset(PresetRequest),
    /// A note of the UI, shown as the notice.
    Note(Notice),
    /// A host request from a Setup group; its outcome shows under that group.
    Host(screens::setup::host::Group, lambda_protocol::HostRequest),
    /// A file to run in the host's Windows plug-in VM.
    Install(Installer),
}

/// What a screen draws with.
pub struct Cx<'a> {
    /// The engine state.
    pub mirror: &'a Mirror,
    /// The UI state.
    pub view: &'a mut View,
    /// The work to send after the frame.
    pub commands: Vec<Command>,
    /// The UI time in seconds, for meters.
    pub now: f64,
    /// True while the link is open and the show is live.
    pub online: bool,
    /// The first MIDI message that the engine's inputs received this
    /// frame, for MIDI learn.
    pub midi: Option<MidiPattern>,
    /// True if this process hosts the engine ([`EngineLink::is_local`]), so
    /// the engine's screen is this screen.
    pub local: bool,
}

impl Cx<'_> {
    /// Asks to set one parameter, with no ramp.
    pub fn set(&mut self, target: ParamRef, value: ParamValue) {
        self.commands
            .push(Command::Request(Request::Set(vec![ParamSet {
                target,
                value,
                ramp: None,
            }])));
    }

    /// Asks for a transaction.
    pub fn transact(&mut self, edits: Vec<Edit>) {
        self.commands.push(Command::Transact(edits));
    }
}

/// How serious a [`HostNotice`] is: the colour of its title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeLevel {
    /// Something does not work, such as the local engine.
    Fault,
    /// Something waits or is missing, such as the audio device or MIDI.
    Warn,
}

/// What the operator can do about a [`HostNotice`], from its banner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeAction {
    /// Start the engine that this process hosts again, for example after
    /// it halted on DSP faults.
    RestartEngine,
    /// Return control to the main engine of a protected group: the app
    /// sends `Request::HandOver` to the backup engine in control.
    ReturnToMain,
}

impl NoticeAction {
    /// The label of the action.
    pub const fn label(self) -> &'static str {
        match self {
            Self::RestartEngine => "Restart engine",
            Self::ReturnToMain => "Return to main",
        }
    }
}

/// A state of an engine's host, such as an engine fault or a failed MIDI
/// input. It shows on its own banner while the state lasts. The app
/// makes these from the host report of its engine; the program around the
/// app adds its own in [`HostState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostNotice {
    /// The colour of the title.
    pub level: NoticeLevel,
    /// What the notice is about, such as `Engine` or `MIDI input`.
    pub title: &'static str,
    /// The message, in plain words.
    pub message: String,
    /// The action at the right of the banner, if any.
    pub action: Option<NoticeAction>,
}

/// A request from another client to pair with this machine. The operator
/// reads the code out to the person at that client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingRequest {
    /// The name of the client.
    pub name: String,
    /// The code to read out.
    pub code: String,
    /// The time until the request expires.
    pub expires_in: Duration,
}

/// What the operator did with a [`PairingRequest`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingAction {
    /// Close the request.
    Dismiss,
    /// Cancel the code and clear the wrong-code lock, then close the
    /// request. Paired clients stay paired.
    Reset,
}

/// What the operator asked of the program around the app in one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostAction {
    /// An answer to the pairing request.
    Pairing(PairingAction),
    /// The action of a host notice.
    Notice(NoticeAction),
}

/// What the program around the app shows through it in one frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostState {
    /// One banner each, under the notice of the engine and the notices
    /// of its host report.
    pub notices: Vec<HostNotice>,
    /// A pairing request, shown as a modal popover.
    pub pairing: Option<PairingRequest>,
}

/// The Lambda operator app.
pub struct LambdaApp {
    session: Session,
    view: View,
    network: Option<Box<dyn NetworkLink>>,
    connector: Option<Box<dyn Connector>>,
}

impl LambdaApp {
    /// An app on `link`. Installs the theme on `ctx`. `token` goes in
    /// the hello; the in-process link needs none.
    pub fn new(ctx: &egui::Context, link: Box<dyn EngineLink>, token: Option<ClientToken>) -> Self {
        theme::install(ctx);
        Self {
            session: Session::new(link, token),
            view: View::default(),
            network: None,
            connector: None,
        }
    }

    /// Adds the Network screen, on the engine's Tunnel control.
    #[must_use]
    pub fn with_network(mut self, network: Box<dyn NetworkLink>) -> Self {
        self.network = Some(network);
        self
    }

    /// Adds the Connect screen, which opens links through `connector`.
    #[must_use]
    pub fn with_connector(mut self, connector: Box<dyn Connector>) -> Self {
        self.connector = Some(connector);
        self
    }

    /// Talks to another engine: a new session on `link`. The screen stays;
    /// the strip selection, any overlay and MIDI learn go.
    pub fn replace_link(&mut self, link: Box<dyn EngineLink>, token: Option<ClientToken>) {
        self.session = Session::new(link, token);
        self.view.selected = None;
        self.view.extra.clear();
        self.view.insert = None;
        self.view.overlay = None;
        self.view.rename = None;
        self.view.title_edit = None;
        self.view.armed = None;
        self.view.mix = None;
        self.view.group_mix = None;
        self.view.send_draft = None;
        self.view.gang_drafts.clear();
        self.view.verb = None;
        self.view.clipboard = None;
        self.view.end_spill();
        self.view.soft_keys = SoftKeysView::default();
        self.view.scenes = ScenesView::default();
        // A new session counts its request IDs from 1 again.
        self.view.library = LibraryView::default();
        self.view.plugins = screens::plugin::PluginView::default();
        self.view.patch.group_name = None;
        self.view.patch.group_latency = None;
        self.view.receive_delay = None;
        self.view.setup.forget_engine();
    }

    /// True if the app has `screen`: the Network and Connect screens need
    /// what the desktop app gives.
    pub fn has_screen(&self, screen: Screen) -> bool {
        match screen {
            Screen::Network => self.network.is_some(),
            Screen::Connect => self.connector.is_some(),
            _ => true,
        }
    }

    /// The session.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// True if the notices show the host report of an engine in this
    /// process. Until then, the app that hosts the engine shows its state
    /// itself: a hello waits while the engine is down, so no report comes.
    pub fn shows_local_report(&self) -> bool {
        self.session.is_local()
            && self.session.link_state() == LinkState::Connected
            && self.session.mirror().host().is_some()
    }

    /// The session, to send requests from outside the screens.
    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    /// The UI state.
    pub fn view_mut(&mut self) -> &mut View {
        &mut self.view
    }

    /// Runs one frame with no host state. See [`Self::frame_with_host`].
    pub fn frame(&mut self, ui: &mut Ui) {
        self.frame_with_host(ui, &HostState::default());
    }

    /// Runs one frame: talks to the engine, then draws the app into `ui`,
    /// with the notices of the engine's host report, then the notices and
    /// pairing request of `host`. Returns what the operator asked of the
    /// host: an answer to the pairing request or the action of a notice.
    #[allow(clippy::too_many_lines, reason = "one frame, in order")]
    pub fn frame_with_host(&mut self, ui: &mut Ui, host: &HostState) -> Option<HostAction> {
        let now = ui.input(|input| input.time);
        self.session.pump(now);
        self.take_answers();
        if !self.has_screen(self.view.screen) {
            self.view.screen = Screen::Mixer;
        }
        let screens: Vec<Screen> = Screen::ALL
            .into_iter()
            .filter(|screen| self.has_screen(*screen))
            .collect();
        let link = self.session.link_state();
        let failure = self.session.link_failure();
        let midi = self.session.take_midi();
        let engine_notices = self.report_notices(link, now);
        // While the pairing modal shows, Esc is for it alone. Else it
        // cancels a typed value, closes the overlay, cancels a rename in
        // place, disarms a change, disarms the verb, ends the spill, keeps
        // only the primary of a selection of many, ends the mix, or
        // dismisses the notice: the first that applies.
        // While a plug-in's editor has the keys, Esc only takes them back.
        if host.pairing.is_none()
            && !screens::plugin::holds_keys(ui.ctx())
            && ui.input(|input| input.key_pressed(egui::Key::Escape))
            && !cancel_typing(ui.ctx())
            && self.view.overlay.take().is_none()
            && self.view.title_edit.take().is_none()
            && self.view.armed.take().is_none()
            && self.view.verb.take().is_none()
            && !self.view.end_spill()
            && !self.view.clear_extra()
            && self.view.mix.take().is_none()
            && self.view.group_mix.take().is_none()
        {
            self.session.dismiss_notice();
        }
        let pointer_down = ui.input(|input| input.pointer.any_down());
        let mut dismiss = false;
        let mut cx = Cx {
            mirror: self.session.mirror(),
            view: &mut self.view,
            commands: Vec::new(),
            now,
            online: link == LinkState::Connected && self.session.mirror().is_live(),
            midi,
            local: self.session.is_local(),
        };
        settle_mix(&mut cx, pointer_down);
        if host.pairing.is_none() {
            keyboard(ui, &mut cx);
        }
        bars(ui, &mut cx, link, &screens);
        let fault_panel = |id: egui::Id| {
            egui::Panel::top(id)
                .exact_size(BANNER)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(Token::Base.color()))
        };
        if link == LinkState::Disconnected {
            let connect = screens.contains(&Screen::Connect);
            fault_panel(egui::Id::new("link-fault")).show_inside(ui, |ui| {
                if screens::notice::link_line(ui, failure, connect) {
                    cx.view.screen = Screen::Connect;
                    cx.view.overlay = None;
                }
            });
        }
        if cx.mirror.notice().is_some() {
            fault_panel(egui::Id::new("fault"))
                .show_inside(ui, |ui| dismiss = screens::notice::fault_line(ui, &mut cx));
        }
        let mut host_action = None;
        for (index, notice) in engine_notices.iter().chain(&host.notices).enumerate() {
            fault_panel(egui::Id::new(("host-fault", index))).show_inside(ui, |ui| {
                if let Some(action) = screens::notice::host_line(ui, notice) {
                    host_action = Some(HostAction::Notice(action));
                }
            });
        }
        let mut new_link = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Token::Base.color()))
            .show_inside(ui, |ui| match cx.view.screen {
                Screen::Mixer => screens::mixer::show(ui, &mut cx),
                Screen::Strip => screens::editor::show(ui, &mut cx),
                Screen::Meters => screens::meters::show(ui, &mut cx),
                Screen::Patch => screens::patch::show(ui, &mut cx),
                Screen::Scenes => screens::scenes::show(ui, &mut cx),
                Screen::Setup => screens::setup::show(ui, &mut cx),
                Screen::Network => {
                    if let Some(network) = self.network.as_deref_mut() {
                        screens::network::show(ui, &mut cx, network);
                    }
                }
                Screen::Connect => {
                    if let Some(connector) = self.connector.as_deref_mut() {
                        new_link = screens::connect::show(ui, &mut cx, connector, link, failure);
                    }
                }
            });
        screens::overlay::show(ui.ctx(), &mut cx);
        let pairing = host
            .pairing
            .as_ref()
            .and_then(|request| screens::overlay::pairing(ui.ctx(), request))
            .map(HostAction::Pairing);
        let commands = std::mem::take(&mut cx.commands);
        if dismiss {
            self.session.dismiss_notice();
        }
        self.send(commands);
        if let Some(link) = new_link {
            self.replace_link(link, None);
        }
        // Meters move at the engine's 30 Hz frame rate.
        ui.ctx().request_repaint_after(Duration::from_millis(33));
        pairing.or(self.engine_action(host_action))
    }

    /// Sends the engine's own notice action to the engine; gives the others
    /// to the program around the app.
    fn engine_action(&mut self, action: Option<HostAction>) -> Option<HostAction> {
        if action == Some(HostAction::Notice(NoticeAction::ReturnToMain)) {
            // A closed link drops it; the top bar shows the link state.
            let _ = self.session.request(Request::HandOver);
            return None;
        }
        action
    }
}

impl LambdaApp {
    /// The notices of the engine's host report while the link is open.
    fn report_notices(&self, link: LinkState, now: f64) -> Vec<HostNotice> {
        let mirror = self.session.mirror();
        match (link, mirror.host()) {
            (LinkState::Connected, Some((report, at))) => screens::notice::report_notices(
                report,
                now - at,
                mirror.show(),
                self.session.is_local(),
            ),
            _ => Vec::new(),
        }
    }

    /// Gives the show library, the plug-in view and the preset library the
    /// answers to their requests, once they came or were lost with the
    /// link.
    fn take_answers(&mut self) {
        if let Some(id) = self.view.setup.library.waiting() {
            let answer = self.session.take_answer(id);
            if answer.is_some() || !self.session.mirror().pending().contains_key(&id) {
                self.view.setup.library.answered(answer.as_ref());
            }
        }
        let waiting: Vec<RequestId> = self.view.plugins.waiting().collect();
        for id in waiting {
            let answer = self.session.take_answer(id);
            if answer.is_some() || !self.session.mirror().pending().contains_key(&id) {
                self.view.plugins.answered(id, answer.as_ref());
            }
        }
        let waiting: Vec<RequestId> = self.view.library.waiting().collect();
        for id in waiting {
            let answer = self.session.take_answer(id);
            if answer.is_some() || !self.session.mirror().pending().contains_key(&id) {
                self.view.library.answered(id, answer.as_ref());
            }
        }
    }

    /// Sends the commands of a frame. A closed link drops them; the head
    /// shows the link state.
    fn send(&mut self, commands: Vec<Command>) {
        for command in commands {
            let _ = match command {
                Command::Note(note) => {
                    self.session.note(note);
                    continue;
                }
                Command::Install(installer) => {
                    self.session.install(installer);
                    continue;
                }
                Command::Request(request) => self.session.request(request),
                Command::Transact(edits) => self.session.transact(edits),
                Command::Show(request) => {
                    let asked = request.clone();
                    self.session
                        .request(Request::Show(request))
                        .inspect(|id| self.view.setup.library.sent(*id, &asked))
                }
                Command::Plugin(request) => {
                    let asked = request.clone();
                    match self.session.request(Request::Plugin(request)) {
                        Ok(id) => {
                            self.view.plugins.sent(id, &asked);
                            Ok(id)
                        }
                        Err(error) => {
                            self.view.plugins.failed(&asked);
                            Err(error)
                        }
                    }
                }
                Command::Preset(request) => {
                    let asked = request.clone();
                    self.session
                        .request(Request::Preset(request))
                        .inspect(|id| self.view.library.sent(*id, &asked))
                }
                Command::Host(group, request) => self
                    .session
                    .request(Request::Host(request))
                    .inspect(|id| self.view.setup.host.sent = Some((group, *id))),
            };
        }
    }
}

impl eframe::App for LambdaApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }
}

/// Keeps mix mode and the selection true to the show. The selection loses
/// the strips and groups that are gone. Ends a mix whose strip is gone, unless
/// a transaction in flight adds it (an FX return that its form put in mix
/// mode). Finishes a [`SendDraft`]: once the show holds the send, sets the
/// level of the latest move. A draft whose send the engine did not admit
/// goes when the pointer is up, so one drag adds a send once at most.
fn settle_mix(cx: &mut Cx<'_>, pointer_down: bool) {
    let Some(show) = cx.mirror.show() else {
        return;
    };
    cx.view
        .extra
        .retain(|item| match (item.strip(), item.group()) {
            (Some(strip), _) => show.strip(strip).is_ok(),
            (None, Some(group)) => show.members(group).is_ok(),
            (None, None) => false,
        });
    if let Some(mix) = cx.view.mix
        && show.strip(mix).is_err()
        && !cx.mirror.in_flight().any(|edit| {
            matches!((edit, mix), (Edit::AddBus { bus, .. }, StripRef::Bus(id)) if bus.id == id)
        })
    {
        cx.view.mix = None;
    }
    if let Some(group) = cx.view.group_mix
        && show.members(group).is_err()
    {
        cx.view.group_mix = None;
    }
    if cx
        .view
        .spill
        .is_some_and(|spill| show.dca(spill.dca).is_err())
    {
        cx.view.end_spill();
    }
    let mut sets = Vec::new();
    let mut keep = |draft: &SendDraft| {
        let send = show.strip(draft.from).ok().and_then(|strip| {
            strip
                .sends()
                .iter()
                .find(|send| send.bus == draft.to)
                .copied()
        });
        match send {
            Some(send) => {
                if send.level_db.total_cmp(&draft.level_db).is_ne() {
                    sets.push(ParamSet {
                        target: ParamRef::Send {
                            from: draft.from,
                            to: draft.to,
                            param: SendParam::Level,
                        },
                        value: ParamValue::Number(draft.level_db),
                        ramp: None,
                    });
                }
                false
            }
            None => pointer_down || adding_send(cx.mirror, draft.from, draft.to),
        }
    };
    cx.view.send_draft = cx.view.send_draft.filter(&mut keep);
    cx.view.gang_drafts.retain(keep);
    if !sets.is_empty() {
        cx.commands.push(Command::Request(Request::Set(sets)));
    }
}

/// The keys that press soft keys 1 to 12; with Shift, 13 to 24.
const F_KEYS: [egui::Key; 12] = [
    egui::Key::F1,
    egui::Key::F2,
    egui::Key::F3,
    egui::Key::F4,
    egui::Key::F5,
    egui::Key::F6,
    egui::Key::F7,
    egui::Key::F8,
    egui::Key::F9,
    egui::Key::F10,
    egui::Key::F11,
    egui::Key::F12,
];

/// The keys of the keyboard map (`docs/ui-design.md`, Keyboard). None acts
/// while a text field has focus or an overlay is open. Each does what the
/// pointer does on the same control, through the same code.
fn keyboard(ui: &Ui, cx: &mut Cx<'_>) {
    use egui::Key;
    if cx.view.overlay.is_some()
        || ui.ctx().text_edit_focused()
        || screens::plugin::holds_keys(ui.ctx())
    {
        return;
    }
    let Some(show) = cx.mirror.show() else {
        return;
    };
    let (pressed, modifiers) = ui.input(|input| {
        let pressed: Vec<Key> = input
            .events
            .iter()
            .filter_map(|event| match event {
                egui::Event::Key {
                    key, pressed: true, ..
                } => Some(*key),
                _ => None,
            })
            .collect();
        (pressed, input.modifiers)
    });
    // Ctrl, Cmd and Alt with a key belong to the system and the browser.
    if modifiers.command || modifiers.ctrl || modifiers.alt {
        return;
    }
    let shift = modifiers.shift;
    for key in pressed {
        if let Some(index) = F_KEYS.iter().position(|f| *f == key) {
            let index = if shift { index + F_KEYS.len() } else { index };
            if let Some(soft_key) = show.soft_keys.get(index) {
                screens::softkeys::press(cx, show, soft_key);
            }
            continue;
        }
        match key {
            Key::PageUp => screens::mixer::step_layer(show, cx.view, false),
            Key::PageDown => screens::mixer::step_layer(show, cx.view, true),
            Key::ArrowLeft => screens::mixer::select_next(show, cx.view, false),
            Key::ArrowRight => screens::mixer::select_next(show, cx.view, true),
            _ => {}
        }
        let Some(strip) = cx.view.selected else {
            continue;
        };
        let step = if shift { 0.1 } else { 0.5 };
        match key {
            Key::ArrowUp => screens::strip::nudge(cx, show, strip, step),
            Key::ArrowDown => screens::strip::nudge(cx, show, strip, -step),
            Key::M => screens::strip::press_mute(cx, show, strip.into()),
            _ => {}
        }
    }
}

/// The top bar, the name bar and the soft key bar over it, around every
/// screen. The soft key bar shows while the show has a soft key.
fn bars(ui: &mut Ui, cx: &mut Cx<'_>, link: LinkState, screens: &[Screen]) {
    let panel = |panel: egui::Panel, size| {
        panel
            .exact_size(size)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(Token::Base.color()))
    };
    panel(egui::Panel::top("head"), TOP_BAR).show_inside(ui, |ui| top_bar(ui, cx, link, screens));
    panel(egui::Panel::bottom("names"), NAME_BAR)
        .show_inside(ui, |ui| screens::names::show(ui, cx));
    if cx
        .mirror
        .show()
        .is_some_and(|show| !show.soft_keys.is_empty())
    {
        panel(egui::Panel::bottom("soft-keys"), screens::softkeys::BAR)
            .show_inside(ui, |ui| screens::softkeys::bar(ui, cx));
    }
}

/// The top bar: the wordmark, the show and the screen tabs at the left;
/// the engine readouts and the engine pill at the right. The readouts go
/// in order of need, health first; the ones that do not fit are left out
/// whole.
fn top_bar(ui: &mut Ui, cx: &mut Cx<'_>, link: LinkState, screens: &[Screen]) {
    let rect = ui.max_rect();
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - HAIRLINE / 2.0,
        Token::Hairline.hairline(),
    );
    let inner = rect.shrink2(Vec2::new(space::S12, 0.0));
    let mut left = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    left.spacing_mut().item_spacing.x = space::S6;
    text(&mut left, "λ", Role::Wordmark, Token::Accent);
    text(&mut left, "Lambda", Role::Wordmark, Token::Text);
    left.add_space(space::S12);
    if let Some(show) = cx.mirror.show() {
        text(&mut left, &show.name, Role::Body, Token::Text);
        let count = |count: usize, one: &str, many: &str| {
            format!("{count} {}", if count == 1 { one } else { many })
        };
        let counts = format!(
            "· {} · {}",
            count(show.channels.len(), "channel", "channels"),
            count(show.buses.len(), "bus", "buses")
        );
        text(&mut left, counts, Role::Body, Token::Dim);
        left.add_space(space::S12);
    }
    let labels: Vec<&str> = screens.iter().map(|screen| screen.label()).collect();
    let selected = screens
        .iter()
        .position(|screen| *screen == cx.view.screen)
        .unwrap_or(0);
    if let Some(index) = tabs(&mut left, &labels, selected)
        && let Some(screen) = screens.get(index)
    {
        cx.view.screen = *screen;
        cx.view.overlay = None;
    }
    left.add_space(space::S12);
    verbs(&mut left, cx);
    if cx
        .mirror
        .show()
        .is_some_and(|show| show.soft_keys.is_empty())
    {
        left.add_space(space::S12);
        screens::softkeys::entry(&mut left, cx);
    }
    mix_states(&mut left, cx);
    screens::signals::states(&mut left, cx);
    let right_rect = Rect::from_min_max(
        Pos2::new(left.min_rect().right() + space::S24, inner.top()),
        inner.max,
    );
    let mut right = ui.new_child(
        UiBuilder::new()
            .max_rect(right_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    right.set_clip_rect(right_rect.intersect(ui.clip_rect()));
    right.spacing_mut().item_spacing.x = space::S12;
    let (dot, engine) = engine_state(cx.mirror, link);
    pill(&mut right, dot, &engine);
    let mut room = right.available_width();
    let cells: Vec<_> = readouts(cx.mirror)
        .into_iter()
        .take_while(|(label, value, _)| {
            let width = readout_width(&right, label, value) + space::S12;
            let fits = width <= room;
            room -= width;
            fits
        })
        .collect();
    for (label, value, token) in cells.iter().rev() {
        readout(&mut right, label, value, *token);
    }
    ui.allocate_rect(rect, Sense::hover());
}

/// The count of a selection of many, then the active mix or group mix and
/// the spill in the top bar, if any (see [`mix_state`]).
fn mix_states(left: &mut Ui, cx: &mut Cx<'_>) {
    let selection = cx.view.selection();
    if selection.len() > 1 {
        let groups = selection
            .iter()
            .filter(|item| item.group().is_some())
            .count();
        let strips = selection.len() - groups;
        let count = |count: usize, one: &str, many: &str| match count {
            1 => format!("1 {one}"),
            count => format!("{count} {many}"),
        };
        let label = match (strips, groups) {
            (_, 0) => count(strips, "strip", "strips"),
            (0, _) => count(groups, "group", "groups"),
            _ => format!(
                "{} · {}",
                count(strips, "strip", "strips"),
                count(groups, "group", "groups")
            ),
        };
        left.add_space(space::S12);
        let hint = "A fader, Mute, solo or send change on one selected strip goes to all \
                    of them. Esc or Clear keeps only the primary strip.";
        if mix_state(left, &label, hint, Token::Accent.color(), "Clear") {
            cx.view.clear_extra();
        }
    }
    let mix = cx
        .view
        .mix
        .and_then(|mix| Some((mix, cx.mirror.show()?.strip(mix).ok()?)));
    if let Some((mix, strip)) = mix {
        left.add_space(space::S12);
        let colour = rail_colour(strip.colour());
        let name = strip.name();
        let hint = match mix {
            StripRef::Bus(_) => format!("The faders set the sends to {name}. Esc ends the mix."),
            StripRef::Channel(_) => {
                format!("The bus faders set the sends of {name}. Esc ends the mix.")
            }
        };
        if mix_state(left, &format!("Mix · {name}"), &hint, colour, "End mix") {
            cx.view.mix = None;
        }
    }
    let group = cx.view.group_mix.and_then(|group| {
        let show = cx.mirror.show()?;
        Some((
            show.group_name(group).ok()?,
            crate::screens::mixer::group_colour(show, group),
        ))
    });
    if let Some((name, colour)) = group {
        left.add_space(space::S12);
        let hint = format!(
            "A click on a strip's Member switch adds it to {name} or removes it. Esc ends the mix."
        );
        if mix_state(left, &format!("Mix · {name}"), &hint, colour, "End mix") {
            cx.view.group_mix = None;
        }
    }
    let spill = cx.view.spill.and_then(|spill| {
        let show = cx.mirror.show()?;
        let name = show.dca(spill.dca).ok()?.name.as_str();
        Some((
            name,
            screens::mixer::group_colour(show, GroupRef::Dca(spill.dca)),
        ))
    });
    if let Some((name, colour)) = spill {
        left.add_space(space::S12);
        let hint = format!(
            "The columns show the members of {name}. Page Up and Page Down step its pages. \
             Esc ends the spill."
        );
        if mix_state(left, &format!("Spill · {name}"), &hint, colour, "End spill") {
            cx.view.end_spill();
        }
    }
}

/// The active mix or the spill in the top bar: a box in the colour of its
/// strip or group with `label`, then `end`. The mixer's faders or columns
/// then mean something else, so it must not be missed. Returns true when
/// the operator ends it.
fn mix_state(ui: &mut Ui, label: &str, hint: &str, colour: Color32, end: &str) -> bool {
    let pad = space::S10;
    let text_galley = galley(ui, label, Role::Strong, Token::Text, 220.0);
    let size = Vec2::new(pad * 2.0 + DOT + space::S6 + text_galley.size().x, CONTROL);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, radius::CONTROL, Token::Surface.color());
    painter.rect_filled(rect, radius::CONTROL, colour.gamma_multiply(0.16));
    painter.rect_stroke(
        rect,
        radius::CONTROL,
        egui::Stroke::new(HAIRLINE, colour),
        egui::StrokeKind::Inside,
    );
    painter.circle_filled(
        Pos2::new(rect.left() + pad + DOT / 2.0, rect.center().y),
        DOT / 2.0,
        colour,
    );
    paint_text(
        ui,
        Pos2::new(rect.left() + pad + DOT + space::S6, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        Role::Strong,
        Token::Text,
        f32::INFINITY,
    );
    response
        .on_hover_text(hint)
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label));
    toggle(ui, end, true, false, Token::Text, None)
        .on_hover_text("Esc also ends it")
        .clicked()
}

/// Copy, Paste and Reset, then the armed verb and the clipboard in words.
/// A click arms a verb; a second click, or Esc, disarms it. Paste needs a
/// clipboard.
fn verbs(ui: &mut Ui, cx: &mut Cx<'_>) {
    ui.spacing_mut().item_spacing.x = space::S4;
    for verb in Verb::ALL {
        let enabled = verb != Verb::Paste || cx.view.clipboard.is_some();
        let on = cx.view.verb == Some(verb);
        let hint = match verb {
            Verb::Copy => "Copy an insert, a strip's processing (its name) or its sends (Mix)",
            Verb::Paste => "Paste onto as many targets as you click. Esc ends",
            Verb::Reset => "Set inserts or a strip's processing to the defaults. Esc ends",
        };
        if toggle(ui, verb.label(), enabled, on, Token::Accent, None)
            .on_hover_text(hint)
            .clicked()
        {
            cx.view.verb = if on { None } else { Some(verb) };
        }
    }
    let clipboard = cx.view.clipboard.as_ref();
    let targets = match clipboard.map(|clip| &clip.copied) {
        Some(Copied::Insert(_)) => "insert positions",
        Some(Copied::Strip(_)) => "strip names",
        Some(Copied::Sends(_)) => "Mix buttons",
        None => "targets",
    };
    let (words, token) = match (cx.view.verb, clipboard) {
        (Some(Verb::Copy), _) => (
            "Copy: click an insert, a strip name or Mix".to_owned(),
            Token::Text,
        ),
        (Some(Verb::Paste), Some(clip)) => (
            format!("Paste {}: click {targets}", clip.label),
            Token::Text,
        ),
        (Some(Verb::Reset), _) => (
            "Reset: click inserts or strip names".to_owned(),
            Token::Text,
        ),
        (_, Some(clip)) => (format!("Clipboard: {}", clip.label), Token::Dim),
        (_, None) => return,
    };
    ui.add_space(space::S4);
    let words = galley(ui, &words, Role::Body, token, 300.0);
    let (rect, response) = ui.allocate_exact_size(words.size(), Sense::hover());
    let full = words.job.text.clone();
    ui.painter().galley(rect.min, words, token.color());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &full));
}

/// The engine pill: a dot and the engine's kind and state.
fn engine_state(mirror: &Mirror, link: LinkState) -> (Token, String) {
    match link {
        LinkState::Connected if mirror.hello().is_some() => {
            let kind = match mirror.capabilities().map(|caps| caps.kind) {
                Some(EngineKind::Qubit) => "Qubit",
                _ => "PC",
            };
            (Token::Success, format!("{kind} · Online"))
        }
        LinkState::Connected | LinkState::Connecting => (Token::Warn, "Connecting".to_owned()),
        LinkState::Disconnected => (Token::Fault, "Offline".to_owned()),
    }
}

/// The width of a readout: its label, a gap and its value.
fn readout_width(ui: &Ui, label: &str, value: &str) -> f32 {
    let width = |text: &str| {
        galley(ui, text, Role::Mono, Token::Text, f32::INFINITY)
            .size()
            .x
    };
    width(label) + space::S4 + width(value)
}

/// One readout: a dim mono label, then the value in mono.
fn readout(ui: &mut Ui, label: &str, value: &str, token: Token) {
    let size = Vec2::new(readout_width(ui, label, value), theme::LINE);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let label_rect = paint_text(
        ui,
        rect.left_center(),
        egui::Align2::LEFT_CENTER,
        label,
        Role::Mono,
        Token::Dim,
        f32::INFINITY,
    );
    paint_text(
        ui,
        egui::Pos2::new(label_rect.right() + space::S4, rect.center().y),
        egui::Align2::LEFT_CENTER,
        value,
        Role::Mono,
        token,
        f32::INFINITY,
    );
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label);
        info.current_text_value = Some(value.to_owned());
        info
    });
}

/// The engine readouts of the top bar, in order of need: label, value and
/// colour.
fn readouts(mirror: &Mirror) -> Vec<(&'static str, String, Token)> {
    let capabilities = mirror.capabilities();
    let mut cells = Vec::new();
    if let Some(load) = mirror.load().filter(|load| load.budget_ns > 0) {
        let percent = f64::from(load.used_ns) * 100.0 / f64::from(load.budget_ns);
        let token = if percent >= 85.0 {
            Token::Warn
        } else {
            Token::Text
        };
        cells.push(("DSP", format!("{percent:.0}%"), token));
    }
    if let Some(telemetry) = mirror.telemetry() {
        let count = |count: u64| {
            let token = if count > 0 { Token::Warn } else { Token::Text };
            (count.to_string(), token)
        };
        let (misses, misses_token) = count(telemetry.deadline_misses);
        cells.push(("misses", misses, misses_token));
        let (underruns, underruns_token) = count(telemetry.underruns);
        cells.push(("underruns", underruns, underruns_token));
    }
    let applying = mirror
        .pending()
        .values()
        .any(|pending| matches!(pending, crate::mirror::Pending::Transaction(_)));
    if applying {
        cells.push(("transaction", "waiting".to_owned(), Token::Warn));
    }
    let rate = mirror.show().map(|show| show.rate.hz());
    if let Some(hz) = rate {
        cells.push(("rate", format!("{} kHz", hz / 1000), Token::Text));
    }
    if let Some(caps) = capabilities {
        let latency = rate.map_or_else(
            || format!("{} smp", caps.latency),
            |hz| format!("{:.2} ms", f64::from(caps.latency) * 1000.0 / f64::from(hz)),
        );
        cells.extend([
            ("block", caps.block_frames.to_string(), Token::Text),
            ("latency", latency, Token::Text),
            ("workers", caps.workers.to_string(), Token::Text),
        ]);
    }
    cells
}
